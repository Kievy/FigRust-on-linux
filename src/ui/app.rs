//! The main window: a native GTK tab strip over a `gtk::Stack` of WebViews.
//!
//! Only the tab in front is mapped, so background tabs stop drawing and cost
//! no GPU time.

use super::web;
use crate::bridge::{Bridge, TabInfo, UiCmd};
use crate::settings::Settings;
use crate::util;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use webkit2gtk::{LoadEvent, NavigationPolicyDecision, PolicyDecisionExt, PolicyDecisionType, WebContext, WebView, WebViewExt};

// GTK3 ignores CSS padding on EventBox/Box, so sizes and spacing are set
// in code (margins, size requests); CSS only paints.
const CSS: &str = r#"
.figrust-strip { background: #1e1e1e; }
.figrust-strip button { color: #e6e6e6; background: none; border: none; box-shadow: none; border-radius: 6px; padding: 4px 8px; min-height: 0; min-width: 0; }
.figrust-strip button:hover { background: rgba(255,255,255,0.08); }
.figrust-tab { background: transparent; border-radius: 6px 6px 0 0; }
.figrust-tab:hover { background: rgba(255,255,255,0.05); }
.figrust-tab label { color: #a6a6a6; font-size: 12px; }
.figrust-tab image { color: #a6a6a6; }
.figrust-tab.active, .figrust-tab.active:hover { background: #2c2c2c; }
.figrust-tab.active label, .figrust-tab.active image { color: #ffffff; }
.figrust-tab button.close { padding: 2px; border-radius: 4px; color: #8c8c8c; }
.figrust-tab button.close:hover { color: #ffffff; background: rgba(255,255,255,0.1); }
.figrust-status { color: #6b6b6b; font-size: 11px; font-weight: 600; }
.figrust-status.on { color: #8c8c8c; }
.figrust-light { color: #6b6b6b; font-size: 10px; }
.figrust-light.ok { color: #14ae5c; }
.figrust-light.bad { color: #f24822; }
"#;

pub struct Tab {
    pub id: u64,
    pub view: WebView,
    widget: gtk::EventBox,
    label: gtk::Label,
    /// The permanent first tab with the file browser (Figma desktop's Home).
    home: bool,
}

pub struct App {
    pub window: gtk::ApplicationWindow,
    strip: gtk::Box,
    stack: gtk::Stack,
    status: gtk::Label,
    light: gtk::Label,
    context: WebContext,
    web_settings: webkit2gtk::Settings,
    pub settings: RefCell<Settings>,
    tabs: RefCell<Vec<Tab>>,
    active: Cell<Option<u64>>,
    next_id: Cell<u64>,
    closed: RefCell<Vec<String>>,
    save_pending: Cell<bool>,
    home_icon: gtk::Image,
    bridge: Bridge,
    me: RefCell<Weak<App>>,
}

impl App {
    pub fn new(
        application: &gtk::Application,
        settings: Settings,
        bridge: Bridge,
        rx: async_channel::Receiver<UiCmd>,
    ) -> Rc<App> {
        let provider = gtk::CssProvider::new();
        let _ = provider.load_from_data(CSS.as_bytes());
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(&screen, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        if let Some(gs) = gtk::Settings::default() {
            gs.set_gtk_application_prefer_dark_theme(true);
        }

        let window = gtk::ApplicationWindow::new(application);
        window.set_widget_name("figrust-main");
        window.set_title("Figma");
        window.set_icon_name(Some("figrust"));
        window.set_default_size(settings.app.window_width, settings.app.window_height);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        strip.style_context().add_class("figrust-strip");
        strip.set_size_request(-1, STRIP_H);
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::None);
        stack.set_vexpand(true);
        stack.set_hexpand(true);

        let status = gtk::Label::new(None);
        status.style_context().add_class("figrust-status");
        status.set_margin_end(8);

        root.pack_start(&strip, false, false, 0);
        root.pack_start(&stack, true, true, 0);
        window.add(&root);

        let context = web::create_context();
        let web_settings = web::web_settings(&settings);

        let app = Rc::new(App {
            window,
            strip,
            stack,
            status,
            light: gtk::Label::new(Some("●")),
            context,
            web_settings,
            settings: RefCell::new(settings),
            tabs: RefCell::new(Vec::new()),
            active: Cell::new(None),
            next_id: Cell::new(1),
            closed: RefCell::new(Vec::new()),
            save_pending: Cell::new(false),
            home_icon: gtk::Image::new(),
            bridge,
            me: RefCell::new(Weak::new()),
        });
        *app.me.borrow_mut() = Rc::downgrade(&app);
        app.build_strip_controls();
        app.install_shortcuts();
        app.refresh_status();

        {
            let weak = Rc::downgrade(&app);
            app.window.connect_delete_event(move |_, _| {
                if let Some(app) = weak.upgrade() {
                    app.save_session();
                }
                glib::Propagation::Proceed
            });
        }

        // Commands from the MCP server / font helper threads.
        {
            let weak = Rc::downgrade(&app);
            glib::MainContext::default().spawn_local(async move {
                while let Ok(cmd) = rx.recv().await {
                    let Some(app) = weak.upgrade() else { break };
                    app.handle_cmd(cmd);
                }
            });
        }

        app.window.show_all();
        super::icon::install(&app.window);
        app
    }

    fn rc(&self) -> Rc<App> {
        self.me.borrow().upgrade().expect("app alive")
    }

    // ── strip ──────────────────────────────────────────────────────────────

    fn build_strip_controls(&self) {
        self.home_icon.set_from_icon_name(Some("go-home-symbolic"), gtk::IconSize::Menu);
        self.strip.pack_end(&self.menu_button(), false, false, 0);
        self.light.style_context().add_class("figrust-light");
        self.light.set_margin_end(6);
        self.strip.pack_end(&self.light, false, false, 0);
        self.strip.pack_end(&self.status, false, false, 0);
        // The services report from another thread; look every couple of seconds.
        let weak = self.me.borrow().clone();
        glib::timeout_add_seconds_local(2, move || match weak.upgrade() {
            Some(app) => {
                app.refresh_status();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    fn menu_button(&self) -> gtk::MenuButton {
        let button = gtk::MenuButton::new();
        button.set_valign(gtk::Align::Center);
        button.set_margin_end(6);
        button.set_image(Some(&gtk::Image::from_icon_name(Some("open-menu-symbolic"), gtk::IconSize::Button)));
        let menu = gtk::Menu::new();
        let weak = self.me.borrow().clone();

        let item = |label: &str| {
            let i = gtk::MenuItem::with_label(label);
            menu.append(&i);
            i
        };
        let check = |label: &str, on: bool| {
            let i = gtk::CheckMenuItem::with_label(label);
            i.set_active(on);
            menu.append(&i);
            i
        };
        let s = self.settings.borrow().clone();

        let w = weak.clone();
        check("MCP: allow editing tools", s.mcp.enable_write_tools).connect_toggled(move |c| {
            if let Some(app) = w.upgrade() {
                app.update_settings(|s| s.mcp.enable_write_tools = c.is_active());
            }
        });
        let w = weak.clone();
        item("Copy MCP setup command").connect_activate(move |_| {
            if let Some(app) = w.upgrade() {
                app.copy_mcp_command();
            }
        });
        menu.append(&gtk::SeparatorMenuItem::new());
        let w = weak.clone();
        item("Reload tab (F5)").connect_activate(move |_| {
            if let Some(app) = w.upgrade()
                && let Some(v) = app.active_view() {
                    v.reload();
                }
        });
        let w = weak.clone();
        item("Reopen closed tab (Ctrl+Shift+T)").connect_activate(move |_| {
            if let Some(app) = w.upgrade() {
                app.reopen_closed();
            }
        });
        let w = weak.clone();
        item("Open tab in browser").connect_activate(move |_| {
            if let Some(app) = w.upgrade()
                && let Some(uri) = app.active_view().and_then(|v| v.uri()) {
                    web::open_external(&uri);
                }
        });
        menu.append(&gtk::SeparatorMenuItem::new());
        item("Open settings file").connect_activate(|_| {
            let path = crate::settings::config_dir().join("settings.json");
            if !path.exists() {
                Settings::default().save();
            }
            web::open_external(&glib::filename_to_uri(&path, None).map(|s| s.to_string()).unwrap_or_default());
        });
        let w = weak.clone();
        item("Quit").connect_activate(move |_| {
            if let Some(app) = w.upgrade() {
                app.save_session();
                if let Some(a) = app.window.application() {
                    a.quit();
                }
            }
        });
        menu.show_all();
        button.set_popup(Some(&menu));
        button
    }

    fn refresh_status(&self) {
        let s = self.settings.borrow();
        let ctx = self.status.style_context();
        // A quiet "MCP" tag; details in the tooltip.
        self.status.set_text("MCP");
        use crate::health::{self, State};
        let (light, tip) = if !s.mcp.enabled {
            ("", "MCP server off (settings: mcp.enabled)".to_string())
        } else {
            let mode = if s.mcp.enable_write_tools { "read + write" } else { "read only" };
            let fonts = if s.fonts.enabled || s.app.figma_agent_enabled { health::fonts() } else { State::Running };
            match (health::mcp(), fonts) {
                (State::Failed(e), _) => ("bad", format!("MCP server not running: {e}")),
                (_, State::Failed(e)) => ("bad", format!("Local font helper not running: {e}")),
                (State::Running, State::Running) => (
                    "ok",
                    format!("All good — MCP server on http://127.0.0.1:{}/mcp ({mode}), local fonts on", s.mcp.port),
                ),
                _ => ("", "Starting…".to_string()),
            }
        };
        if s.mcp.enabled { ctx.add_class("on") } else { ctx.remove_class("on") }
        let lctx = self.light.style_context();
        for c in ["ok", "bad"] {
            if c == light { lctx.add_class(c) } else { lctx.remove_class(c) }
        }
        self.status.set_tooltip_text(Some(&tip));
        self.light.set_tooltip_text(Some(&tip));
    }

    fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        {
            let mut s = self.settings.borrow_mut();
            f(&mut s);
            s.save();
        }
        self.refresh_status();
        if let Some(tools) = crate::TOOLS.get() {
            tools.configure(crate::tool_config(&self.settings.borrow()));
        }
    }

    fn copy_mcp_command(&self) {
        let s = self.settings.borrow();
        let url = format!("http://127.0.0.1:{}/mcp", s.mcp.port);
        let cmd = if s.mcp.require_auth {
            format!(
                "claude mcp add --transport http figma {url} --header \"Authorization: Bearer {}\"",
                s.mcp.auth_token
            )
        } else {
            format!("claude mcp add --transport http figma {url}")
        };
        if let Some(display) = gdk::Display::default()
            && let Some(cb) = gtk::Clipboard::default(&display) {
                cb.set_text(&cmd);
            }
        web::notify("MCP command copied", &cmd);
    }

    // ── tabs ───────────────────────────────────────────────────────────────

    pub fn open_tab(&self, url: &str, focus: bool) -> u64 {
        let view = self.new_view(None);
        view.load_uri(url);
        self.add_tab(view, focus, false)
    }

    fn home_view(&self) -> Option<WebView> {
        self.tabs.borrow().iter().find(|t| t.home).map(|t| t.view.clone())
    }

    fn home_id(&self) -> Option<u64> {
        self.tabs.borrow().iter().find(|t| t.home).map(|t| t.id)
    }

    /// Show `url` in the Home tab (and bring Home to the front).
    fn show_in_home(&self, url: &str) {
        match self.home_view() {
            Some(v) => {
                if v.uri().as_deref() != Some(url) {
                    v.load_uri(url);
                }
            }
            None => {
                let view = self.new_home_view();
                view.load_uri(url);
                self.add_tab(view, true, true);
            }
        }
        if let Some(id) = self.home_id() {
            self.activate(id);
        }
    }

    fn new_view(&self, related: Option<&WebView>) -> WebView {
        self.build_view(related, false)
    }

    /// Home's view: figma.com's file browser opens files in-page (history
    /// API), so a script there hands file URLs to us instead.
    fn new_home_view(&self) -> WebView {
        self.build_view(None, true)
    }

    fn build_view(&self, related: Option<&WebView>, home: bool) -> WebView {
        use webkit2gtk::{UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript, UserScriptInjectionTime};
        let mut builder = WebView::builder()
            .web_context(&self.context)
            .settings(&self.web_settings);
        // Popups share their opener's content manager; top-level views get
        // their own, with the local-helper bridge (and Home's script).
        let ucm = related.is_none().then(UserContentManager::new);
        if let Some(u) = &ucm {
            let script = |src: &str| UserScript::new(src, UserContentInjectedFrames::TopFrame, UserScriptInjectionTime::Start, &[], &[]);
            u.add_script(&script(web::AGENT_SHIM));
            if home {
                u.add_script(&script(HOME_SCRIPT));
                u.register_script_message_handler("figrustOpen");
                let weak = self.me.borrow().clone();
                u.connect_script_message_received(Some("figrustOpen"), move |_, value| {
                    let url = value.js_value().map(|v| javascriptcore::ValueExt::to_str(&v).to_string()).unwrap_or_default();
                    if let Some(app) = weak.upgrade()
                        && opens_file_tab(&url)
                    {
                        log::debug!("home opens {url}");
                        app.open_url(&url);
                    }
                });
            }
            builder = builder.user_content_manager(u);
        }
        if let Some(r) = related {
            builder = builder.related_view(r);
        }
        let view = builder.build();
        if let Some(u) = &ucm {
            web::attach_agent_bridge(u, &view);
        }
        view.set_background_color(&gdk::RGBA::new(0.12, 0.12, 0.12, 1.0));
        view.connect_permission_request(|_, req| web::handle_permission(req));
        view
    }

    fn add_tab(&self, view: WebView, focus: bool, home: bool) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);

        let label = gtk::Label::new(Some("Loading…"));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(24);
        label.set_width_chars(12);
        label.set_xalign(0.0);
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let widget = gtk::EventBox::new();
        widget.style_context().add_class("figrust-tab");
        if home {
            // Home: just Figma's logo, never closed.
            self.home_icon.set_halign(gtk::Align::Center);
            inner.pack_start(&self.home_icon, true, true, 0);
            widget.set_size_request(HOME_W, -1);
            widget.style_context().add_class("home");
            widget.set_tooltip_text(Some("Home"));
        } else {
            let close = gtk::Button::from_icon_name(Some("window-close-symbolic"), gtk::IconSize::Menu);
            close.style_context().add_class("close");
            close.set_valign(gtk::Align::Center);
            inner.pack_start(&label, true, true, 0);
            inner.pack_end(&close, false, false, 0);
            inner.set_margin_start(12);
            inner.set_margin_end(6);
            widget.set_size_request(TAB_W, -1);
            let weak = self.me.borrow().clone();
            close.connect_clicked(move |_| {
                if let Some(app) = weak.upgrade() {
                    app.close_tab(id);
                }
            });
        }
        widget.add(&inner);
        // Tabs hang from a small gap at the top and touch the page below.
        widget.set_margin_top(6);
        widget.set_margin_start(if home { 6 } else { 0 });
        widget.set_margin_end(2);

        let weak = self.me.borrow().clone();
        widget.connect_button_press_event(move |_, ev| {
            if let Some(app) = weak.upgrade() {
                match ev.button() {
                    1 => app.activate(id),
                    2 => app.close_tab(id),
                    _ => {}
                }
            }
            glib::Propagation::Stop
        });

        // Home first, then file tabs in order, before the trailing controls.
        self.strip.pack_start(&widget, false, false, 0);
        if home {
            self.strip.reorder_child(&widget, 0);
        }
        widget.show_all();
        self.stack.add_named(&view, &format!("tab-{id}"));
        view.show();
        self.wire_view(id, &view);
        if home {
            self.tabs.borrow_mut().insert(0, Tab { id, view, widget, label, home });
        } else {
            self.tabs.borrow_mut().push(Tab { id, view, widget, label, home });
        }
        if focus || self.active.get().is_none() {
            self.activate(id);
        }
        self.publish();
        id
    }

    fn wire_view(&self, id: u64, view: &WebView) {
        let weak = self.me.borrow().clone();
        view.connect_notify_local(Some("title"), move |v, _| {
            if let Some(app) = weak.upgrade() {
                app.on_title(id, v);
            }
        });
        let weak = self.me.borrow().clone();
        view.connect_notify_local(Some("uri"), move |v, _| {
            if let Some(app) = weak.upgrade() {
                app.on_uri(id, v);
                app.publish();
            }
        });
        let weak = self.me.borrow().clone();
        view.connect_load_changed(move |v, ev| {
            if ev == LoadEvent::Finished
                && let Some(app) = weak.upgrade() {
                    app.probe_user(v);
                }
        });
        let weak = self.me.borrow().clone();
        view.connect_create(move |v, action| {
            let app = weak.upgrade()?;
            app.on_new_window(v, action)
        });
        let weak = self.me.borrow().clone();
        view.connect_decide_policy(move |v, decision, kind| {
            if kind != PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(nav) = decision.downcast_ref::<NavigationPolicyDecision>() else { return false };
            use webkit2gtk::NavigationPolicyDecisionExt;
            let Some(action) = nav.navigation_action() else { return false };
            let Some(uri) = web::request_uri(&action) else { return false };
            // "Continue with Google" / SSO on the login page: sign in in the
            // user's browser instead, and come back through figma://.
            // Only on a click: the page also embeds Google's button as an
            // iframe from accounts.google.com, which must load normally.
            if action.is_user_gesture() && is_sign_in_page(v) && leaves_figma_for_sign_in(&uri) {
                decision.ignore();
                if let Some(app) = weak.upgrade() {
                    app.start_browser_login(v);
                }
                return true;
            }
            // Like Figma desktop: files open in their own tab, and the file
            // browser lives only in Home.
            if let Some(app) = weak.upgrade()
                && app.route(id, &uri)
            {
                decision.ignore();
                return true;
            }
            // Non-web schemes (mailto:, slack:, zoommtg:…) go to the desktop.
            if !(uri.starts_with("http") || uri.starts_with("about:") || uri.starts_with("blob:") || uri.starts_with("data:")) {
                web::open_external(&uri);
                decision.ignore();
                return true;
            }
            false
        });
        let weak = self.me.borrow().clone();
        view.connect_web_process_terminated(move |v, reason| {
            log::warn!("tab {id}: web process terminated ({reason:?}); reloading");
            if weak.upgrade().is_some() {
                v.reload();
            }
        });
    }

    fn on_title(&self, id: u64, view: &WebView) {
        let title = view.title().map(|t| t.to_string()).unwrap_or_default();
        let short = title.trim_end_matches(" – Figma").trim_end_matches(" - Figma").to_string();
        if let Some(tab) = self.tabs.borrow().iter().find(|t| t.id == id && !t.home) {
            tab.label.set_text(if short.is_empty() { "Figma" } else { &short });
            tab.widget.set_tooltip_text(Some(&title));
        }
        if self.active.get() == Some(id) {
            self.window.set_title(&self.window_title(id));
        }
        self.publish();
    }

    fn window_title(&self, id: u64) -> String {
        let tabs = self.tabs.borrow();
        let Some(tab) = tabs.iter().find(|t| t.id == id) else { return "Figma".into() };
        if tab.home {
            return "Figma".into();
        }
        tab.view.title().map(|t| t.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Figma".into())
    }

    /// Where a figma.com page belongs: a file in a tab of its own, the file
    /// browser in Home. Returns true when `uri` was sent elsewhere and tab
    /// `from` should not load it.
    fn route(&self, from: u64, uri: &str) -> bool {
        let is_home = self.home_id() == Some(from);
        log::debug!("route from {from} (home={is_home}): {uri}");
        if is_home && opens_file_tab(uri) {
            self.open_url(uri);
            return true;
        }
        if !is_home && is_file_browser_url(uri) {
            self.show_in_home(uri);
            return true;
        }
        false
    }

    /// "Back to files" inside a file tab is in-page (history API) navigation,
    /// which can't be stopped: show the file browser in Home, drop the tab.
    /// (Home's own in-page navigation is handled by HOME_SCRIPT.)
    fn on_uri(&self, id: u64, view: &WebView) {
        let uri = view.uri().map(|u| u.to_string()).unwrap_or_default();
        let is_home = self.home_id() == Some(id);
        log::debug!("uri of {id} (home={is_home}): {uri}");
        if !is_home && is_file_browser_url(&uri) {
            let me = self.rc();
            glib::idle_add_local_once(move || {
                me.show_in_home(&uri);
                me.close_tab(id);
            });
        }
    }

    /// `window.open` / `target=_blank`: Figma links become tabs, sign-in
    /// providers get a real popup (they report back to their opener), and
    /// everything else goes to the desktop browser.
    fn on_new_window(&self, opener: &WebView, action: &webkit2gtk::NavigationAction) -> Option<gtk::Widget> {
        let uri = web::request_uri(action).unwrap_or_default();
        let host = url::Url::parse(&uri).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
        // On the login page the only popups are third-party sign-in (Google's
        // goes through a figma.com URL first), so all of them go to the browser.
        if is_sign_in_page(opener) {
            self.start_browser_login(opener);
            return None;
        }
        if uri.is_empty() || uri == "about:blank" || web::is_auth_host(&host) {
            return Some(self.popup(opener).upcast());
        }
        // The sign-in approval page belongs in the browser, where the user signs in.
        let is_grant = url::Url::parse(&uri).map(|u| u.path().starts_with("/app_auth/")).unwrap_or(false);
        if util::is_figma_url(&uri) && !is_grant {
            self.open_url(&uri);
            return None;
        }
        web::open_external(&uri);
        None
    }

    fn popup(&self, opener: &WebView) -> WebView {
        let view = self.new_view(Some(opener));
        let win = gtk::Window::new(gtk::WindowType::Toplevel);
        win.set_transient_for(Some(&self.window));
        win.set_default_size(520, 680);
        win.set_title("Sign in");
        win.add(&view);
        let w = win.clone();
        view.connect_ready_to_show(move |_| w.show_all());
        let w = win.clone();
        view.connect_close(move |_| unsafe { w.destroy() });
        view.connect_notify_local(Some("title"), {
            let w = win.clone();
            move |v, _| w.set_title(&v.title().map(|t| t.to_string()).unwrap_or_default())
        });
        view
    }

    pub fn activate(&self, id: u64) {
        log::debug!("activate {id}");
        let tabs = self.tabs.borrow();
        let Some(tab) = tabs.iter().find(|t| t.id == id) else { return };
        for t in tabs.iter() {
            let ctx = t.widget.style_context();
            if t.id == id { ctx.add_class("active") } else { ctx.remove_class("active") }
        }
        self.stack.set_visible_child(&tab.view);
        tab.view.grab_focus();
        self.active.set(Some(id));
        drop(tabs);
        self.window.set_title(&self.window_title(id));
        self.publish();
    }

    pub fn close_tab(&self, id: u64) {
        let mut tabs = self.tabs.borrow_mut();
        let Some(pos) = tabs.iter().position(|t| t.id == id && !t.home) else { return };
        let tab = tabs.remove(pos);
        if let Some(uri) = tab.view.uri() {
            self.closed.borrow_mut().push(uri.to_string());
        }
        self.stack.remove(&tab.view);
        self.strip.remove(&tab.widget);
        tab.view.try_close();
        let next = tabs.get(pos.min(tabs.len().saturating_sub(1))).map(|t| t.id);
        drop(tabs);
        if self.active.get() == Some(id) {
            self.active.set(None);
            if let Some(n) = next {
                self.activate(n);
            }
        }
        self.publish();
    }

    fn reopen_closed(&self) {
        let last = self.closed.borrow_mut().pop();
        if let Some(uri) = last {
            self.open_tab(&uri, true);
        }
    }

    fn cycle(&self, delta: i32) {
        let tabs = self.tabs.borrow();
        if tabs.is_empty() {
            return;
        }
        let cur = tabs.iter().position(|t| Some(t.id) == self.active.get()).unwrap_or(0) as i32;
        let n = tabs.len() as i32;
        let id = tabs[((cur + delta).rem_euclid(n)) as usize].id;
        drop(tabs);
        self.activate(id);
    }

    fn active_view(&self) -> Option<WebView> {
        let id = self.active.get()?;
        self.tabs.borrow().iter().find(|t| t.id == id).map(|t| t.view.clone())
    }

    fn focus_home(&self) {
        match self.home_id() {
            Some(id) => self.activate(id),
            None => {
                let home = self.settings.borrow().app.home_url.clone();
                self.show_in_home(&home);
            }
        }
    }

    /// Open a figma.com URL: focus the tab already showing that file, else a new tab.
    pub fn open_url(&self, url: &str) {
        if let Some(secret) = app_auth_secret(url) {
            self.redeem_browser_login(&secret);
            self.window.present();
            return;
        }
        if !opens_file_tab(url) && util::is_figma_url(url) && !is_auth_url(url) {
            self.show_in_home(url);
            self.window.present();
            return;
        }
        let keys = util::file_keys_of_url(url);
        let existing = (!keys.is_empty())
            .then(|| {
                self.tabs.borrow().iter().filter(|t| !t.home).find_map(|t| {
                    let uri = t.view.uri().map(|u| u.to_string()).unwrap_or_default();
                    util::file_keys_of_url(&uri).first().filter(|k| keys.contains(k)).map(|_| t.id)
                })
            })
            .flatten();
        match existing {
            Some(id) => self.activate(id),
            None => {
                self.open_tab(url, true);
            }
        }
        self.window.present();
    }

    fn install_shortcuts(&self) {
        let weak = self.me.borrow().clone();
        self.window.connect_key_press_event(move |_, ev| {
            let Some(app) = weak.upgrade() else { return glib::Propagation::Proceed };
            use gdk::ModifierType as M;
            use gdk::keys::constants as K;
            let state = ev.state() & (M::CONTROL_MASK | M::SHIFT_MASK | M::MOD1_MASK);
            let key = ev.keyval();
            let ctrl = state == M::CONTROL_MASK;
            let ctrl_shift = state == (M::CONTROL_MASK | M::SHIFT_MASK);
            let handled = if ctrl && key == K::t {
                app.focus_home();
                true
            } else if ctrl && key == K::w {
                if let Some(id) = app.active.get() {
                    app.close_tab(id);
                }
                true
            } else if ctrl && (key == K::Tab || key == K::Page_Down) {
                app.cycle(1);
                true
            } else if (ctrl_shift && (key == K::ISO_Left_Tab || key == K::Tab)) || (ctrl && key == K::Page_Up) {
                app.cycle(-1);
                true
            } else if ctrl_shift && (key == K::T || key == K::t) {
                app.reopen_closed();
                true
            } else if state.is_empty() && key == K::F5 {
                if let Some(v) = app.active_view() {
                    v.reload();
                }
                true
            } else if state.is_empty() && key == K::F11 {
                app.toggle_fullscreen();
                true
            } else if state.is_empty() && key == K::F12 && app.settings.borrow().app.developer_tools {
                if let Some(v) = app.active_view()
                    && let Some(inspector) = v.inspector() {
                        use webkit2gtk::WebInspectorExt;
                        inspector.show();
                    }
                true
            } else if state == M::MOD1_MASK {
                // Alt+1..9 → tab n (Ctrl+digits belong to Figma).
                let n = key.to_unicode().and_then(|c| c.to_digit(10)).filter(|d| (1..=9).contains(d));
                match n {
                    Some(n) => {
                        let id = app.tabs.borrow().get(n as usize - 1).map(|t| t.id);
                        if let Some(id) = id {
                            app.activate(id);
                        }
                        true
                    }
                    None => false,
                }
            } else {
                false
            };
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
    }

    fn toggle_fullscreen(&self) {
        let is_full = self
            .window
            .window()
            .map(|w| w.state().contains(gdk::WindowState::FULLSCREEN))
            .unwrap_or(false);
        if is_full { self.window.unfullscreen() } else { self.window.fullscreen() }
    }

    // ── state shared with background threads ───────────────────────────────

    fn publish(&self) {
        let tabs: Vec<TabInfo> = self
            .tabs
            .borrow()
            .iter()
            .map(|t| TabInfo {
                id: t.id,
                url: t.view.uri().map(|u| u.to_string()).unwrap_or_default(),
                title: t.view.title().map(|u| u.to_string()).unwrap_or_default(),
            })
            .collect();
        if let Ok(mut snap) = self.bridge.tabs.write() {
            snap.tabs = tabs;
            snap.active = self.active.get();
        }
        self.schedule_save();
    }

    /// Save the open tabs a moment after they change, so a session survives
    /// the app being killed (logout, crash) and not only a normal close.
    fn schedule_save(&self) {
        if self.save_pending.replace(true) {
            return;
        }
        let weak = self.me.borrow().clone();
        glib::timeout_add_seconds_local_once(2, move || {
            if let Some(app) = weak.upgrade() {
                app.save_pending.set(false);
                app.save_session();
            }
        });
    }

    /// Learn the signed-in Figma user id(s), for the "Open in desktop app" check.
    fn probe_user(&self, view: &WebView) {
        let uri = view.uri().map(|u| u.to_string()).unwrap_or_default();
        if !util::is_figma_url(&uri) {
            return;
        }
        let tabs = self.bridge.tabs.clone();
        web::eval_json(
            view,
            "(function(){try{var o=window.INITIAL_OPTIONS||{};var ids=[];if(o.user_data&&o.user_data.id)ids.push(String(o.user_data.id));(o.user_data&&o.user_data.all_users||[]).forEach(function(u){if(u&&u.id)ids.push(String(u.id))});return ids}catch(e){return []}})()",
            move |res| {
                let Ok(json) = res else { return };
                let ids: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
                if let Ok(mut snap) = tabs.write() {
                    for id in ids {
                        if !snap.user_ids.contains(&id) {
                            snap.user_ids.push(id);
                        }
                    }
                }
            },
        );
    }

    pub fn save_session(&self) {
        let urls: Vec<String> = self
            .tabs
            .borrow()
            .iter()
            .filter(|t| !t.home)
            .filter_map(|t| t.view.uri().map(|u| u.to_string()))
            .filter(|u| !util::file_keys_of_url(u).is_empty())
            .collect();
        let (w, h) = self.window.size();
        let mut s = self.settings.borrow_mut();
        s.app.tabs = urls;
        s.app.window_width = w;
        s.app.window_height = h;
        s.save();
    }

    fn view_for(&self, file_key: Option<&str>) -> Result<WebView, String> {
        let tabs = self.tabs.borrow();
        match file_key {
            Some(key) => tabs
                .iter()
                .filter(|t| !t.home)
                .find(|t| {
                    let uri = t.view.uri().map(|u| u.to_string()).unwrap_or_default();
                    util::file_keys_of_url(&uri).iter().any(|k| k == key)
                })
                .map(|t| t.view.clone())
                .ok_or_else(|| format!("No open tab shows file {key}. Open it in FigRust first.")),
            None => {
                let id = self.active.get().ok_or("No Figma tab is open")?;
                tabs.iter().find(|t| t.id == id).map(|t| t.view.clone()).ok_or_else(|| "No Figma tab is open".into())
            }
        }
    }

    fn handle_cmd(&self, cmd: UiCmd) {
        match cmd {
            UiCmd::Exec { file_key, body, args, reply } => match self.view_for(file_key.as_deref()) {
                Ok(view) => web::call_function(&view, &body, &args, move |r| {
                    let _ = reply.send(r);
                }),
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            },
            UiCmd::Capture { file_key, reply } => match self.view_for(file_key.as_deref()) {
                Ok(view) => web::snapshot_png(&view, move |r| {
                    let _ = reply.send(r);
                }),
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            },
            UiCmd::OpenUrl(url) => self.open_url(&url),
        }
    }


    // ── sign-in through the system browser ─────────────────────────────────
    //
    // figma.com's app sign-in: the app asks for an authorization
    // (POST /api/session/app_auth → id), the user signs in and approves at
    // /app_auth/<id>/grant in their own browser, which then opens
    // figma://app_auth/redeem?g_secret=…; the app trades that secret for a
    // session (POST /api/session/app_auth/redeem) inside its own web view.

    pub fn start_browser_login(&self, view: &WebView) {
        const START: &str = r#"
            const res = await fetch("/api/session/app_auth", {
                method: "POST",
                credentials: "include",
                headers: { "Content-Type": "application/json", "Accept": "application/json", "X-Csrf-Bypass": "yes" },
                body: JSON.stringify({ app_type: "desktop" }),
            });
            const body = await res.json().catch(() => null);
            return body && body.meta && body.meta.id ? { id: body.meta.id } : { error: "HTTP " + res.status };
        "#;
        let v = view.clone();
        web::call_function(view, START, "null", move |res| {
            let id = res
                .ok()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
                .and_then(|j| j.get("id").and_then(|i| i.as_str()).map(str::to_owned))
                .filter(|id| id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
            let Some(id) = id else {
                web::notify("Sign-in failed", "Figma did not start the browser sign-in. Try again, or use email and password.");
                return;
            };
            let grant = format!("https://www.figma.com/app_auth/{id}/grant");
            log::info!("browser sign-in: {grant}");
            web::open_external(&grant);
            web::call_function(&v, WAITING_OVERLAY, &serde_json::json!({ "grant": grant }).to_string(), |_| {});
        });
    }

    fn redeem_browser_login(&self, secret: &str) {
        // Any tab on figma.com will do: the session cookie is shared.
        let view = self.home_view().filter(|v| v.uri().map(|u| util::is_figma_url(&u)).unwrap_or(false));
        let view = match view {
            Some(v) => v,
            None => {
                // No figma.com page loaded: open one and redeem once it is there.
                self.show_in_home("https://www.figma.com/login");
                let Some(v) = self.home_view() else { return };
                let weak = self.me.borrow().clone();
                let secret = secret.to_string();
                let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
                let h = handler.clone();
                let hid = v.connect_load_changed(move |v, ev| {
                    if ev != LoadEvent::Finished {
                        return;
                    }
                    if let Some(hid) = h.borrow_mut().take() {
                        v.disconnect(hid);
                    }
                    if let Some(app) = weak.upgrade() {
                        app.redeem_in(v, &secret);
                    }
                });
                *handler.borrow_mut() = Some(hid);
                return;
            }
        };
        self.redeem_in(&view, secret);
    }

    fn redeem_in(&self, view: &WebView, secret: &str) {
        const REDEEM: &str = r#"
            const { secret } = JSON.parse(args);
            const res = await fetch("/api/session/app_auth/redeem", {
                method: "POST",
                credentials: "include",
                headers: { "Content-Type": "application/json", "Accept": "application/json", "X-Csrf-Bypass": "yes" },
                body: JSON.stringify({ g_secret: secret }),
            });
            return res.status;
        "#;
        let weak = self.me.borrow().clone();
        let v = view.clone();
        let args = serde_json::json!({ "secret": secret }).to_string();
        web::call_function(view, REDEEM, &args, move |res| {
            let Some(app) = weak.upgrade() else { return };
            match res.as_deref().map(str::trim) {
                Ok("200") => {
                    log::info!("browser sign-in complete");
                    let home = app.settings.borrow().app.home_url.clone();
                    v.load_uri(&home);
                    // Other tabs still show the signed-out page.
                    for t in app.tabs.borrow().iter() {
                        if t.view != v && t.view.uri().map(|u| util::is_figma_url(&u)).unwrap_or(false) {
                            t.view.reload();
                        }
                    }
                    app.window.present();
                }
                other => {
                    log::warn!("browser sign-in redeem failed: {other:?}");
                    web::notify("Sign-in failed", "The sign-in link expired or was already used. Start again from the login page.");
                }
            }
        });
    }

    pub fn restore(&self, extra_urls: &[String]) {
        let s = self.settings.borrow().clone();
        // Home always comes first; restored tabs are files only.
        let home = self.new_home_view();
        home.load_uri(&s.app.home_url);
        self.add_tab(home, true, true);
        if s.app.restore_tabs {
            for u in s.app.tabs.iter().filter(|u| !util::file_keys_of_url(u).is_empty()) {
                self.open_tab(u, false);
            }
        }
        for u in extra_urls {
            self.open_url(u);
        }
    }
}

/// Runs in Home's pages: file URLs pushed by figma.com's router go to the
/// app (which opens or focuses the file's tab) and Home stays where it is.
const HOME_SCRIPT: &str = r#"
(() => {
    if (location.hostname !== "www.figma.com") return;
    const kinds = /^(file|design|board|slides|site|make|buzz|deck|jam|proto)$/;
    const fileUrl = (u) => {
        try {
            const url = new URL(u, location.href);
            const p = url.pathname.split("/");
            return url.origin === location.origin && kinds.test(p[1]) && p[2] ? url.href : null;
        } catch (e) { return null; }
    };
    // The router switches to the editor when it pushes a file URL; let the
    // push happen, then step back so it returns to the file list. Its
    // follow-up replaceState calls for the file are dropped.
    const push = history.pushState.bind(history);
    const replace = history.replaceState.bind(history);
    history.pushState = function (state, title, url) {
        const file = url == null ? null : fileUrl(url);
        if (!file) return push(state, title, url);
        window.webkit.messageHandlers.figrustOpen.postMessage(file);
        push(state, title, url);
        setTimeout(() => history.back(), 0);
    };
    history.replaceState = function (state, title, url) {
        if (url != null && fileUrl(url)) return;
        return replace(state, title, url);
    };
})();
"#;

/// Shown over the login page while the user signs in in their browser.
const WAITING_OVERLAY: &str = r#"
    const { grant } = JSON.parse(args);
    document.getElementById("figrust-login")?.remove();
    const box = document.createElement("div");
    box.id = "figrust-login";
    box.style.cssText = "position:fixed;inset:0;z-index:2147483647;display:flex;align-items:center;justify-content:center;background:rgba(255,255,255,.96);font:15px/1.5 system-ui,sans-serif;color:#111";
    box.innerHTML = '<div style="max-width:420px;text-align:center"><div style="font-size:22px;font-weight:600;margin-bottom:8px">Continue in your browser</div>' +
        '<div style="color:#555;margin-bottom:20px">Sign in to Figma in the browser window that just opened. When it asks to open FigRust, allow it and you will be signed in here.</div>' +
        '<button id="figrust-again" style="padding:8px 16px;border-radius:6px;border:1px solid #ccc;background:#fff;cursor:pointer;margin-right:8px">Open browser again</button>' +
        '<button id="figrust-cancel" style="padding:8px 16px;border-radius:6px;border:0;background:#111;color:#fff;cursor:pointer">Back to login</button></div>';
    document.body.appendChild(box);
    document.getElementById("figrust-again").onclick = () => window.open(grant, "_blank");
    document.getElementById("figrust-cancel").onclick = () => box.remove();
    return true;
"#;

/// figma.com pages where signing in happens.
fn is_sign_in_page(view: &WebView) -> bool {
    is_auth_url(&view.uri().map(|u| u.to_string()).unwrap_or_default())
}

fn is_auth_url(uri: &str) -> bool {
    url::Url::parse(uri)
        .ok()
        .filter(|u| util::is_figma_url(u.as_str()))
        .map(|u| {
            let p = u.path();
            p.starts_with("/login") || p.starts_with("/signup") || p.starts_with("/sso") || p.starts_with("/email_only")
        })
        .unwrap_or(false)
}

/// figma.com's file browser (recents, drafts, projects, teams…): Home's pages.
fn is_file_browser_url(uri: &str) -> bool {
    let Ok(u) = url::Url::parse(uri) else { return false };
    util::is_figma_url(uri) && {
        let p = u.path();
        p == "/files" || p.starts_with("/files/")
    }
}

/// A file, or a new file being created (`/design/new` redirects to one).
fn opens_file_tab(uri: &str) -> bool {
    if !util::file_keys_of_url(uri).is_empty() {
        return true;
    }
    let Ok(u) = url::Url::parse(uri) else { return false };
    if !util::is_figma_url(uri) {
        return false;
    }
    let mut seg = u.path_segments().into_iter().flatten();
    matches!(
        (seg.next(), seg.next()),
        (Some("file" | "design" | "board" | "slides" | "site" | "make" | "buzz" | "deck" | "jam" | "proto"), Some("new"))
    )
}

/// A navigation that hands sign-in to a third party (Google, SSO provider).
fn leaves_figma_for_sign_in(uri: &str) -> bool {
    let Ok(u) = url::Url::parse(uri) else { return false };
    let host = u.host_str().unwrap_or("");
    if web::is_auth_host(host) {
        return true;
    }
    let path = u.path().to_ascii_lowercase();
    util::is_figma_url(uri) && (path.contains("google") || path.contains("sso") || path.contains("saml"))
}

/// The secret in figma.com's sign-in callback, `…/app_auth/redeem?g_secret=…`.
pub fn app_auth_secret(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if !u.path().trim_end_matches('/').ends_with("/app_auth/redeem") {
        return None;
    }
    u.query_pairs()
        .find(|(k, _)| k == "g_secret")
        .map(|(_, v)| v.into_owned())
        .filter(|s| !s.is_empty() && s.len() < 512)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_callback() {
        let url = crate::util::normalize_open_url("figma://app_auth/redeem?g_secret=abc123").unwrap();
        assert_eq!(app_auth_secret(&url).as_deref(), Some("abc123"));
        assert_eq!(app_auth_secret("https://www.figma.com/design/abc/x"), None);
    }

    #[test]
    fn third_party_sign_in() {
        assert!(leaves_figma_for_sign_in("https://accounts.google.com/o/oauth2/auth?x=1"));
        assert!(leaves_figma_for_sign_in("https://www.figma.com/start_google_sso?x=1"));
        assert!(!leaves_figma_for_sign_in("https://www.figma.com/files/recents"));
    }

    #[test]
    fn home_and_file_routing() {
        assert!(is_file_browser_url("https://www.figma.com/files/recents"));
        assert!(is_file_browser_url("https://www.figma.com/files/team/123/project/4"));
        assert!(!is_file_browser_url("https://www.figma.com/design/abc/x"));
        assert!(opens_file_tab("https://www.figma.com/design/abc/x?node-id=1-2"));
        assert!(opens_file_tab("https://www.figma.com/design/new"));
        assert!(!opens_file_tab("https://www.figma.com/files/recents"));
        assert!(!opens_file_tab("https://www.figma.com/login"));
    }
}

const STRIP_H: i32 = 40;
const HOME_W: i32 = 40;
const TAB_W: i32 = 180;
