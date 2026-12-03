//! The local helper figma.com talks to on 127.0.0.1:44950.
//!
//! Two jobs, one port (the port is fixed by Figma's page):
//! * **Local fonts** — the endpoints figma.com calls on its local font helper:
//!   `/figma/font-files` lists the fonts installed on this machine and
//!   `/figma/font-file?file=` serves one. To the page, FigRust is "a browser
//!   with the font helper installed".
//! * **Open in desktop app** — `/figma/desktop/*`, which figma.com probes from
//!   a regular browser, so file links clicked there open in FigRust.
//!
//! Only `https://*.figma.com` origins are answered; everything else gets 403.

use crate::bridge::{Bridge, UiCmd};
use axum::{
    Router,
    body::Body,
    extract::{Query, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const AGENT_PORT: u16 = 44950;
const AGENT_VERSION: u32 = 24;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FontFace {
    pub postscript: String,
    pub family: String,
    pub id: String,
    pub style: String,
    pub weight: u16,
    pub stretch: u16,
    pub italic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variation_axes: Option<Vec<Axis>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Axis {
    pub tag: String,
    pub name: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub hidden: bool,
}

pub type FontIndex = BTreeMap<String, Vec<FontFace>>;

#[derive(Clone)]
struct AgentState {
    bridge: Bridge,
    fonts_enabled: bool,
    desktop_enabled: bool,
    extra_dirs: Arc<Vec<PathBuf>>,
    fonts: Arc<Mutex<FontCache>>,
}

pub async fn serve(
    bridge: Bridge,
    fonts_enabled: bool,
    desktop_enabled: bool,
    extra_dirs: Vec<PathBuf>,
) -> anyhow::Result<()> {
    let state = AgentState {
        bridge,
        fonts_enabled,
        desktop_enabled,
        extra_dirs: Arc::new(extra_dirs),
        fonts: Arc::new(Mutex::new(FontCache::default())),
    };
    if fonts_enabled {
        // Index in the background so the first request is usually instant.
        let st = state.clone();
        tokio::task::spawn_blocking(move || {
            let started = std::time::Instant::now();
            let n = current_index(&st).len();
            log::info!("indexed {n} font files in {} ms", started.elapsed().as_millis());
        });
    }
    let app = Router::new()
        .route("/figma/version", get(version))
        .route("/figma/font-files", get(font_files))
        .route("/figma/font-file", get(font_file))
        .route("/figma/desktop/can-open-url", get(can_open))
        .route("/figma/desktop/open-url", get(open_url))
        .route("/figma/desktop/set-open-in-desktop-app-pref", post(|| async { axum::Json(json!({})) }))
        .fallback(|| async { (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "not found" }))) })
        .layer(middleware::from_fn(figma_only))
        .with_state(state);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", AGENT_PORT)).await {
        Ok(l) => l,
        Err(e) => {
            log::warn!(
                "port {AGENT_PORT} busy ({e}): another font helper (figma-agent-linux?) is running; \
                 local fonts come from it and \"Open in desktop app\" is unavailable"
            );
            // Not a failure: fonts come from the other helper.
            crate::health::set_fonts(crate::health::State::Running);
            return Ok(());
        }
    };
    log::info!("font/desktop helper on http://127.0.0.1:{AGENT_PORT}/figma");
    crate::health::set_fonts(crate::health::State::Running);
    axum::serve(listener, app).await?;
    Ok(())
}

fn is_figma_origin(origin: &str) -> bool {
    url::Url::parse(origin)
        .ok()
        .filter(|u| u.scheme() == "https")
        .and_then(|u| u.host_str().map(|h| h == "figma.com" || h.ends_with(".figma.com")))
        .unwrap_or(false)
}

async fn figma_only(req: Request, next: Next) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| h.starts_with("127.0.0.1") || h.starts_with("localhost"))
        .unwrap_or(false);
    log::debug!("helper {} {} (origin {:?})", req.method(), req.uri().path(), origin);
    let Some(origin) = origin.filter(|o| is_figma_origin(o) && host_ok) else {
        return (StatusCode::FORBIDDEN, axum::Json(json!({ "error": "origin not allowed" }))).into_response();
    };
    let mut res = if req.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&origin) {
        h.insert("Access-Control-Allow-Origin", v);
    }
    h.insert("Access-Control-Allow-Credentials", HeaderValue::from_static("true"));
    h.insert("Access-Control-Allow-Methods", HeaderValue::from_static("GET, POST, OPTIONS"));
    h.insert("Access-Control-Allow-Headers", HeaderValue::from_static("Content-Type"));
    h.insert("Access-Control-Allow-Private-Network", HeaderValue::from_static("true"));
    h.insert("Access-Control-Max-Age", HeaderValue::from_static("600"));
    h.insert("Vary", HeaderValue::from_static("Origin"));
    h.insert("X-Content-Type-Options", HeaderValue::from_static("nosniff"));
    res
}

async fn version() -> impl IntoResponse {
    axum::Json(json!({ "version": AGENT_VERSION }))
}

async fn font_files(State(st): State<AgentState>) -> Response {
    if !st.fonts_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let body = tokio::task::spawn_blocking(move || {
        let idx = current_index(&st);
        serde_json::to_vec(&json!({ "version": AGENT_VERSION, "fontFiles": &*idx })).unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Response::builder()
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

#[derive(serde::Deserialize)]
struct FileQuery {
    file: String,
}

async fn font_file(State(st): State<AgentState>, Query(q): Query<FileQuery>) -> Response {
    if !st.fonts_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Only files we listed: the query is a path, never trust it as one.
    let listed = st.fonts.lock().map(|c| c.index.contains_key(&q.file)).unwrap_or(false);
    if !listed {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::task::spawn_blocking(move || std::fs::read(&q.file)).await.unwrap_or_else(|e| Err(std::io::Error::other(e))) {
        Ok(bytes) => Response::builder()
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(serde::Deserialize)]
struct UrlQuery {
    url: Option<String>,
    #[serde(rename = "userID")]
    user_id: Option<String>,
}

fn known_user(st: &AgentState, user_id: Option<&str>) -> bool {
    let Some(id) = user_id.filter(|s| !s.is_empty()) else { return false };
    st.bridge.tabs.read().map(|s| s.user_ids.iter().any(|u| u == id)).unwrap_or(false)
}

async fn can_open(State(st): State<AgentState>, Query(q): Query<UrlQuery>) -> impl IntoResponse {
    let can = st.desktop_enabled
        && known_user(&st, q.user_id.as_deref())
        && q.url.as_deref().is_some_and(is_figma_origin);
    axum::Json(json!({ "canOpen": can }))
}

async fn open_url(State(st): State<AgentState>, Query(q): Query<UrlQuery>) -> impl IntoResponse {
    let target = q.url.unwrap_or_default();
    let allowed = url::Url::parse(&target)
        .ok()
        .filter(|u| u.username().is_empty() && u.password().is_none())
        .is_some_and(|u| is_figma_origin(&u.origin().ascii_serialization()));
    let opened = st.desktop_enabled && allowed && known_user(&st, q.user_id.as_deref());
    if opened {
        let _ = st.bridge.ui.send(UiCmd::OpenUrl(target)).await;
    }
    axum::Json(json!({ "opened": opened }))
}

// ── font scanning ───────────────────────────────────────────────────────────

fn font_dirs(extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".fonts"));
        dirs.push(home.join(".local/share/fonts"));
    }
    if let Some(data) = dirs::data_dir() {
        dirs.push(data.join("fonts"));
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_DIRS") {
        for d in xdg.split(':').filter(|d| !d.is_empty()) {
            dirs.push(Path::new(d).join("fonts"));
        }
    }
    dirs.extend(extra.iter().cloned());
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| d.is_dir() && seen.insert(d.canonicalize().unwrap_or_else(|_| d.clone())));
    dirs
}

/// The font index, kept fresh: fonts activated by a font manager while the
/// app runs (Fontin, FontBase…) show up on Figma's next request. Only new or
/// changed files are parsed again.
#[derive(Default)]
pub struct FontCache {
    /// path → (modified time, size, faces)
    files: HashMap<PathBuf, (Option<SystemTime>, u64, Vec<FontFace>)>,
    index: Arc<FontIndex>,
    checked: Option<Instant>,
}

/// Rescan at most this often; Figma asks for the list in bursts.
const RESCAN_EVERY: Duration = Duration::from_secs(3);

fn current_index(st: &AgentState) -> Arc<FontIndex> {
    let Ok(mut cache) = st.fonts.lock() else { return Arc::default() };
    if cache.checked.is_none_or(|t| t.elapsed() >= RESCAN_EVERY) {
        refresh(&mut cache, &st.extra_dirs);
        cache.checked = Some(Instant::now());
    }
    cache.index.clone()
}

fn refresh(cache: &mut FontCache, extra: &[PathBuf]) {
    let mut paths = Vec::new();
    for dir in font_dirs(extra) {
        walk(&dir, &mut paths, 0);
    }
    paths.extend(fontconfig_files());
    paths.sort();
    paths.dedup();

    let mut changed = paths.len() != cache.files.len();
    let mut files = HashMap::with_capacity(paths.len());
    for path in paths {
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let (mtime, len) = (meta.modified().ok(), meta.len());
        match cache.files.remove(&path) {
            Some(entry) if entry.0 == mtime && entry.1 == len => {
                files.insert(path, entry);
            }
            _ => {
                changed = true;
                let faces = std::fs::read(&path).map(|d| parse_faces(&d)).unwrap_or_default();
                files.insert(path, (mtime, len, faces));
            }
        }
    }
    // Entries still left in the old map are files that went away.
    if changed || !cache.files.is_empty() {
        let index: FontIndex = files
            .iter()
            .filter(|(_, (_, _, faces))| !faces.is_empty())
            .map(|(p, (_, _, faces))| (p.display().to_string(), faces.clone()))
            .collect();
        cache.index = Arc::new(index);
    }
    cache.files = files;
}

/// Every font file fontconfig knows: covers folders that font managers
/// register in its config (e.g. Fontin's `conf.d/90-fontin.conf`).
fn fontconfig_files() -> Vec<PathBuf> {
    let Ok(out) = std::process::Command::new("fc-list").args(["--format", "%{file}\n"]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            [".ttf", ".otf", ".ttc", ".otc"].iter().any(|e| lower.ends_with(e))
        })
        .map(PathBuf::from)
        .collect()
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: u32) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out, depth + 1);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc") {
                out.push(path);
            }
    }
}

fn name_of(face: &ttf_parser::Face, id: u16) -> Option<String> {
    // Prefer an English (Windows US / Mac Roman) record, then anything readable.
    let names = face.names();
    let mut fallback = None;
    for i in 0..names.len() {
        let Some(n) = names.get(i) else { continue };
        if n.name_id != id {
            continue;
        }
        if let Some(s) = n.to_string().filter(|s| !s.is_empty()) {
            if n.language_id == 0x0409 || n.language_id == 0 {
                return Some(s);
            }
            fallback.get_or_insert(s);
        }
    }
    fallback
}

fn parse_faces(data: &[u8]) -> Vec<FontFace> {
    use ttf_parser::name_id;
    let count = ttf_parser::fonts_in_collection(data).unwrap_or(1);
    let mut faces = Vec::new();
    for i in 0..count {
        let Ok(face) = ttf_parser::Face::parse(data, i) else { continue };
        let family = name_of(&face, name_id::TYPOGRAPHIC_FAMILY).or_else(|| name_of(&face, name_id::FAMILY));
        let Some(family) = family else { continue };
        let style = name_of(&face, name_id::TYPOGRAPHIC_SUBFAMILY)
            .or_else(|| name_of(&face, name_id::SUBFAMILY))
            .unwrap_or_else(|| "Regular".into());
        let postscript = name_of(&face, name_id::POST_SCRIPT_NAME)
            .unwrap_or_else(|| format!("{family}-{style}").replace(' ', ""));
        let axes: Vec<Axis> = face
            .variation_axes()
            .into_iter()
            .map(|a| Axis {
                tag: a.tag.to_string(),
                name: name_of(&face, a.name_id).unwrap_or_else(|| a.tag.to_string()),
                value: a.def_value,
                min: a.min_value,
                max: a.max_value,
                default: a.def_value,
                hidden: a.hidden,
            })
            .collect();
        faces.push(FontFace {
            id: postscript.clone(),
            postscript,
            family,
            style,
            weight: face.weight().to_number(),
            stretch: face.width().to_number(),
            italic: face.is_italic(),
            variation_axes: if axes.is_empty() { None } else { Some(axes) },
        });
    }
    faces
}
