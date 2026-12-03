//! WebKit setup shared by every tab: one persistent context (cookies, local
//! storage, cache under XDG dirs), Figma-friendly settings, and the bits that
//! make a web page behave like a desktop app (popups, downloads, permissions).

use crate::settings::{self, Settings};
use base64::Engine as _;
use gtk::prelude::*;
use webkit2gtk::{
    CookieAcceptPolicy, CookieManagerExt, CookiePersistentStorage, DownloadExt,
    HardwareAccelerationPolicy, PermissionRequest, PermissionRequestExt, SettingsExt,
    SnapshotOptions, SnapshotRegion, URIRequestExt, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager, WebsiteDataManagerExt,
};

/// A modern Safari on Linux. WebKitGTK's own default claims "Version/60.5",
/// which some sites treat as an ancient browser.
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.4 Safari/605.1.15";

pub fn create_context() -> WebContext {
    let data = settings::data_dir().join("webkit");
    let cache = settings::cache_dir().join("webkit");
    let _ = std::fs::create_dir_all(&data);
    let _ = std::fs::create_dir_all(&cache);
    let manager = WebsiteDataManager::builder()
        .base_data_directory(data.to_string_lossy().as_ref())
        .base_cache_directory(cache.to_string_lossy().as_ref())
        .build();
    // Figma signs in through third-party flows (Google, SSO); tracking
    // prevention would drop the cookies those set.
    manager.set_itp_enabled(false);
    let context = WebContext::builder().website_data_manager(&manager).build();
    if let Some(cookies) = manager.cookie_manager() {
        cookies.set_persistent_storage(
            &data.join("cookies.sqlite").to_string_lossy(),
            CookiePersistentStorage::Sqlite,
        );
        cookies.set_accept_policy(CookieAcceptPolicy::Always);
    }
    context.set_cache_model(webkit2gtk::CacheModel::WebBrowser);
    context.set_spell_checking_enabled(true);
    context.connect_download_started(|_, download| {
        download.connect_decide_destination(|d, suggested| {
            let dir = dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
            let name = if suggested.is_empty() { "download" } else { suggested };
            let path = unique_path(&dir, name);
            log::info!("download → {}", path.display());
            d.set_destination(&glib::filename_to_uri(&path, None).map(|s| s.to_string()).unwrap_or_default());
            true
        });
        download.connect_finished(|d| {
            if let Some(dest) = d.destination() {
                notify("Download complete", &dest.replace("file://", ""));
            }
        });
    });
    context
}

fn unique_path(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let name = name.replace('/', "_");
    let mut path = dir.join(&name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.clone(), String::new()),
    };
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    path
}

pub fn notify(title: &str, body: &str) {
    if let Some(app) = gio::Application::default() {
        let n = gio::Notification::new(title);
        n.set_body(Some(body));
        app.send_notification(None, &n);
    }
}

pub fn web_settings(cfg: &Settings) -> webkit2gtk::Settings {
    let s = webkit2gtk::Settings::new();
    s.set_enable_webgl(true);
    s.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Always);
    s.set_enable_developer_extras(cfg.app.developer_tools);
    s.set_javascript_can_access_clipboard(true);
    s.set_javascript_can_open_windows_automatically(true);
    s.set_enable_back_forward_navigation_gestures(false);
    s.set_enable_smooth_scrolling(true);
    s.set_enable_media_stream(false);
    s.set_enable_webrtc(false);
    s.set_enable_encrypted_media(false);
    s.set_media_playback_requires_user_gesture(true);
    s.set_enable_page_cache(false);
    let ua = if cfg.app.user_agent.trim().is_empty() {
        DEFAULT_USER_AGENT
    } else {
        cfg.app.user_agent.trim()
    };
    s.set_user_agent(Some(ua));
    s
}

/// Fullscreen, pointer lock and clipboard are fine; everything else
/// (camera, location, notifications…) is refused.
pub fn handle_permission(request: &PermissionRequest) -> bool {
    let type_name = request.type_().name();
    let allowed = matches!(
        type_name,
        "WebKitPointerLockPermissionRequest" | "WebKitClipboardPermissionRequest"
    );
    if allowed {
        request.allow();
    } else {
        log::debug!("denied permission request {type_name}");
        request.deny();
    }
    true
}

/// Hosts whose popups must stay popups (OAuth / SSO hand back to the opener).
pub fn is_auth_host(host: &str) -> bool {
    const AUTH: &[&str] = &[
        "accounts.google.com",
        "appleid.apple.com",
        "login.microsoftonline.com",
        "login.live.com",
        "github.com",
    ];
    AUTH.contains(&host)
        || host.ends_with(".okta.com")
        || host.ends_with(".oktapreview.com")
        || host.ends_with(".auth0.com")
        || host.ends_with(".onelogin.com")
        || host.ends_with(".duosecurity.com")
        || host.ends_with(".pingidentity.com")
        || host.ends_with(".jumpcloud.com")
}

pub fn open_external(uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, None::<&gio::AppLaunchContext>) {
        log::warn!("open {uri}: {e}");
    }
}

/// Run `body` as an async function with one parameter, `args` (a JSON
/// string), and reply with the JSON of its awaited return value. Arguments
/// travel as a GVariant, never spliced into the source.
pub fn call_function(view: &WebView, body: &str, args: &str, reply: impl FnOnce(Result<String, String>) + 'static) {
    let dict = glib::VariantDict::new(None);
    dict.insert("args", args);
    let params = dict.end();
    view.call_async_javascript_function(
        body,
        Some(&params),
        None,
        None,
        None::<&gio::Cancellable>,
        move |res| {
            let out = match res {
                Ok(value) => {
                    use javascriptcore::ValueExt;
                    if value.is_undefined() {
                        Ok("null".to_string())
                    } else {
                        Ok(value.to_json(0).map(|s| s.to_string()).unwrap_or_else(|| "null".into()))
                    }
                }
                Err(e) => Err(e.message().to_string()),
            };
            reply(out);
        },
    );
}

/// Evaluate one expression in the page (awaited) and reply with its JSON.
pub fn eval_json(view: &WebView, expr: &str, reply: impl FnOnce(Result<String, String>) + 'static) {
    call_function(view, &format!("return await ({expr});"), "null", reply);
}

pub fn snapshot_png(view: &WebView, reply: impl FnOnce(Result<String, String>) + 'static) {
    view.snapshot(
        SnapshotRegion::Visible,
        SnapshotOptions::NONE,
        None::<&gio::Cancellable>,
        move |res| {
            let out = res.map_err(|e| e.message().to_string()).and_then(|surface| {
                let image = cairo::ImageSurface::try_from(surface).map_err(|_| "not an image surface".to_string())?;
                let mut png = Vec::new();
                image.write_to_png(&mut png).map_err(|e| e.to_string())?;
                Ok(base64::engine::general_purpose::STANDARD.encode(png))
            });
            reply(out);
        },
    );
}

pub fn request_uri(action: &webkit2gtk::NavigationAction) -> Option<String> {
    action.request().and_then(|r| r.uri()).map(|s| s.to_string())
}

#[allow(dead_code)]
pub fn is_main_window(w: &gtk::Window) -> bool {
    w.widget_name() == "figrust-main"
}

// ── local helper bridge ─────────────────────────────────────────────────────
//
// figma.com talks to a local font helper: at http://127.0.0.1:44950 in
// Chromium/Firefox, and at https://figmadaemon.com:44960 (a name for
// 127.0.0.1 with a certificate only Figma's installer has) in Safari/WebKit.
// Neither works from a WebKitGTK page (mixed content; no certificate), so
// this script hands those requests to the app, which sends them to its own
// helper and passes the response back.

/// Page-side half: `fetch` and `XMLHttpRequest` to the helper go through the
/// `figrustAgent` message handler; replies come back via `__figrustAgentReply`.
pub const AGENT_SHIM: &str = r#"
(() => {
    if (!/(^|\.)figma\.com$/.test(location.hostname)) return;
    const AGENT = /^(https?:\/\/(127\.0\.0\.1|localhost):44950|https:\/\/figmadaemon\.com:44960)\//;
    const pending = new Map();
    let seq = 0;
    Object.defineProperty(window, "__figrustAgentReply", {
        value: (id, res) => { const done = pending.get(id); if (done) { pending.delete(id); done(res); } },
    });
    const ask = (url, method, body) => new Promise((resolve) => {
        const id = ++seq;
        pending.set(id, resolve);
        window.webkit.messageHandlers.figrustAgent.postMessage(JSON.stringify({
            id, url: String(url), method: (method || "GET").toUpperCase(),
            body: typeof body === "string" ? body : null,
        }));
    });
    const bytes = (b64) => {
        const s = atob(b64 || "");
        const out = new Uint8Array(s.length);
        for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
        return out;
    };

    const fetch0 = window.fetch;
    window.fetch = function (input, init) {
        const url = typeof input === "string" ? input : input instanceof URL ? input.href : input && input.url;
        if (!url || !AGENT.test(url)) return fetch0.apply(this, arguments);
        const method = (init && init.method) || (input && input.method) || "GET";
        return ask(url, method, init && init.body).then((r) => {
            if (r.error) throw new TypeError(r.error);
            return new Response(r.status === 204 ? null : bytes(r.body), { status: r.status, headers: r.headers });
        });
    };

    const X = XMLHttpRequest.prototype;
    const open0 = X.open, send0 = X.send, header0 = X.getResponseHeader;
    X.open = function (method, url) {
        this.__figrust = AGENT.test(String(url)) ? { method, url: String(url) } : null;
        return open0.apply(this, arguments);
    };
    X.send = function (body) {
        const req = this.__figrust;
        if (!req) return send0.apply(this, arguments);
        ask(req.url, req.method, body).then((r) => {
            const set = (k, v) => Object.defineProperty(this, k, { value: v, configurable: true });
            if (r.error) {
                set("readyState", 4); set("status", 0);
                this.dispatchEvent(new Event("readystatechange"));
                this.dispatchEvent(new ProgressEvent("error"));
                this.dispatchEvent(new ProgressEvent("loadend"));
                return;
            }
            const data = bytes(r.body);
            const text = () => new TextDecoder().decode(data);
            const type = this.responseType;
            let response;
            if (type === "arraybuffer") response = data.buffer;
            else if (type === "blob") response = new Blob([data], { type: r.headers["content-type"] || "" });
            else if (type === "json") { try { response = JSON.parse(text()); } catch (e) { response = null; } }
            else response = text();
            set("readyState", 4); set("status", r.status); set("statusText", "");
            set("response", response);
            if (type === "" || type === "text") set("responseText", response);
            set("responseURL", req.url);
            this.getResponseHeader = (k) => r.headers[String(k).toLowerCase()] ?? null;
            this.getAllResponseHeaders = () => Object.entries(r.headers).map(([k, v]) => k + ": " + v).join("\r\n");
            this.dispatchEvent(new Event("readystatechange"));
            this.dispatchEvent(new ProgressEvent("load"));
            this.dispatchEvent(new ProgressEvent("loadend"));
        });
    };
    void header0;
})();
"#;

const AGENT_REPLY: &str = "const a = JSON.parse(args); window.__figrustAgentReply(a.id, a); return null;";

thread_local! {
    static AGENT_SESSION: soup::Session = soup::Session::new();
}

/// App-side half of the helper bridge for `view`.
pub fn attach_agent_bridge(ucm: &webkit2gtk::UserContentManager, view: &WebView) {
    use webkit2gtk::UserContentManagerExt;
    ucm.register_script_message_handler("figrustAgent");
    let weak = glib::WeakRef::new();
    weak.set(Some(view));
    ucm.connect_script_message_received(Some("figrustAgent"), move |_, value| {
        let Some(view) = weak.upgrade() else { return };
        let raw = value.js_value().map(|v| javascriptcore::ValueExt::to_str(&v).to_string()).unwrap_or_default();
        let Ok(req) = serde_json::from_str::<serde_json::Value>(&raw) else { return };
        agent_request(&view, &req);
    });
}

fn agent_request(view: &WebView, req: &serde_json::Value) {
    use soup::prelude::*;
    let id = req.get("id").cloned().unwrap_or_default();
    let reply = {
        let view = view.clone();
        move |res: serde_json::Value| {
            let mut res = res;
            res["id"] = id;
            call_function(&view, AGENT_REPLY, &res.to_string(), |_| {});
        }
    };
    let url = req.get("url").and_then(|u| u.as_str()).unwrap_or_default();
    // Only the helper's own paths, on loopback, from a figma.com page.
    let target = url::Url::parse(url).ok().filter(|u| {
        let helper = match u.host_str() {
            Some("127.0.0.1" | "localhost") => u.port() == Some(crate::agent::AGENT_PORT),
            Some("figmadaemon.com") => u.port_or_known_default() == Some(44960),
            _ => false,
        };
        helper && u.path().starts_with("/figma/")
    });
    let origin = view
        .uri()
        .and_then(|u| url::Url::parse(&u).ok())
        .filter(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| h == "figma.com" || h.ends_with(".figma.com")))
        .map(|u| u.origin().ascii_serialization());
    let (Some(mut target), Some(origin)) = (target, origin) else {
        reply(serde_json::json!({ "error": "not allowed" }));
        return;
    };
    let _ = target.set_scheme("http");
    let _ = target.set_host(Some("127.0.0.1"));
    let _ = target.set_port(Some(crate::agent::AGENT_PORT));
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("GET");
    let method = if matches!(method, "GET" | "POST" | "HEAD") { method } else { "GET" };
    let Ok(msg) = soup::Message::new(method, target.as_str()) else {
        reply(serde_json::json!({ "error": "bad url" }));
        return;
    };
    if let Some(h) = msg.request_headers() {
        h.append("Origin", &origin);
    }
    if let Some(body) = req.get("body").and_then(|b| b.as_str()) {
        msg.set_request_body_from_bytes(Some("application/json"), Some(&glib::Bytes::from(body.as_bytes())));
    }
    log::debug!("helper bridge: {method} {}", target.path());
    let m = msg.clone();
    AGENT_SESSION.with(|session| {
        session.send_and_read_async(&msg, glib::Priority::DEFAULT, None::<&gio::Cancellable>, move |res| match res {
            Ok(bytes) => {
                let mut headers = serde_json::Map::new();
                if let Some(h) = m.response_headers() {
                    h.foreach(|k, v| {
                        headers.insert(k.to_ascii_lowercase(), serde_json::Value::String(v.to_string()));
                    });
                }
                let status = glib::translate::IntoGlib::into_glib(m.status()) as u32;
                reply(serde_json::json!({
                    "status": status,
                    "headers": headers,
                    "body": base64::engine::general_purpose::STANDARD.encode(&bytes),
                }));
            }
            Err(e) => reply(serde_json::json!({ "error": e.to_string() })),
        });
    });
}
