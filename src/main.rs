//! FigRust — Figma for Linux, natively: GTK + WebKitGTK instead of Electron,
//! with an MCP server and a local-font helper built in.

mod agent;
mod bridge;
mod health;
mod mcp;
mod settings;
mod ui;
mod util;

use bridge::{Bridge, TabsSnapshot};
use gtk::prelude::*;
use mcp::tools::{ToolConfig, Tools};
use settings::Settings;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock};

const APP_ID: &str = "io.github.figrust.FigRust";

pub static TOOLS: OnceLock<Tools> = OnceLock::new();

pub fn tool_config(s: &Settings) -> ToolConfig {
    ToolConfig { write_tools: s.mcp.enable_write_tools, export_dir: s.export_dir() }
}

/// Background services: MCP server and the font/desktop helper, on a tokio
/// runtime of their own.
fn start_services(settings: &Settings, bridge: Bridge) {
    let tools = Tools::new(bridge.clone(), tool_config(settings));
    let _ = TOOLS.set(tools.clone());
    let s = settings.clone();
    std::thread::Builder::new()
        .name("services".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(async move {
                let mut tasks = Vec::new();
                if s.mcp.enabled {
                    let token = s.mcp.require_auth.then(|| s.mcp.auth_token.clone());
                    let port = s.mcp.port;
                    tasks.push(tokio::spawn(async move {
                        if let Err(e) = mcp::server::serve(tools, port, token).await {
                            log::error!("MCP server: {e} (is another Figma app using port {port}?)");
                            health::set_mcp(health::State::Failed(format!(
                                "{e} — is another Figma app using port {port}?"
                            )));
                        }
                    }));
                }
                if s.fonts.enabled || s.app.figma_agent_enabled {
                    let b = bridge.clone();
                    let (fonts, desktop, dirs) = (s.fonts.enabled, s.app.figma_agent_enabled, s.fonts.extra_dirs.clone());
                    tasks.push(tokio::spawn(async move {
                        if let Err(e) = agent::serve(b, fonts, desktop, dirs).await {
                            log::error!("font helper: {e}");
                            health::set_fonts(health::State::Failed(e.to_string()));
                        }
                    }));
                }
                for t in tasks {
                    let _ = t.await;
                }
            });
        })
        .expect("spawn services thread");
}

/// Make `figma://` links (the browser sign-in callback, "Open in app") reach
/// this binary. Only when no other app owns the scheme, or it is already ours:
/// never take it over from another installed Figma client.
/// A desktop entry installed system-wide (XDG_DATA_DIRS), not in ~/.local.
fn system_desktop_entry(id: &str) -> bool {
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let dirs = if dirs.is_empty() { "/usr/local/share:/usr/share".to_string() } else { dirs };
    dirs.split(':').filter(|d| !d.is_empty()).any(|d| std::path::Path::new(d).join("applications").join(id).is_file())
}

fn ensure_url_handler() {
    const DESKTOP_ID: &str = "io.github.figrust.FigRust.desktop";
    let current = std::process::Command::new("xdg-mime")
        .args(["query", "default", "x-scheme-handler/figma"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if !current.is_empty() && current != DESKTOP_ID {
        log::warn!("figma:// links open {current}, not FigRust; browser sign-in will land there");
        return;
    }
    // Installed from a package (.deb/.rpm/Arch): the system entry is the
    // handler. A copy in ~/.local would shadow it, so only set the default.
    if system_desktop_entry(DESKTOP_ID) {
        if current.is_empty() {
            let _ = std::process::Command::new("xdg-mime").args(["default", DESKTOP_ID, "x-scheme-handler/figma"]).status();
        }
        return;
    }
    let Some(apps) = dirs::data_dir().map(|d| d.join("applications")) else { return };
    let path = apps.join(DESKTOP_ID);
    // Inside an AppImage the binary lives in a mount that changes every run;
    // $APPIMAGE is the stable path to the image itself.
    let exe = match std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).filter(|p| p.is_file()) {
        Some(p) => p,
        None => match std::env::current_exe() {
            Ok(p) => p,
            Err(_) => return,
        },
    };
    let exec = exe.display().to_string();
    // xdg-open's generic mode does not unquote Exec, so quote only when needed.
    let exec_field = if exec.contains(' ') { format!("\"{exec}\"") } else { exec.clone() };
    // An installed entry (install.sh) runs `figrust` from PATH: leave it.
    if let Ok(existing) = std::fs::read_to_string(&path)
        && existing.lines().any(|l| l.starts_with("Exec=") && (*l == format!("Exec={exec_field} %U") || l.starts_with("Exec=figrust")))
    {
        return;
    }
    let entry = format!(
        "[Desktop Entry]\nName=Figma (FigRust)\nComment=Figma for Linux\nExec={exec_field} %U\nIcon=figrust\nTerminal=false\nType=Application\nCategories=Graphics;2DGraphics;VectorGraphics;\nMimeType=x-scheme-handler/figma;\nStartupWMClass=io.github.figrust.FigRust\n"
    );
    if std::fs::create_dir_all(&apps).and_then(|_| std::fs::write(&path, entry)).is_err() {
        return;
    }
    let _ = std::process::Command::new("update-desktop-database").arg(&apps).status();
    let _ = std::process::Command::new("xdg-mime").args(["default", DESKTOP_ID, "x-scheme-handler/figma"]).status();
    log::info!("registered {} as the figma:// handler", exe.display());
}

fn urls_from_args(args: &[String]) -> Vec<String> {
    args.iter().skip(1).filter_map(|a| util::normalize_open_url(a)).collect()
}

fn main() -> glib::ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,figrust=info")).init();

    // WebKitGTK picks DMA-BUF on Wayland; some NVIDIA stacks render black
    // with it. FIGRUST_NO_DMABUF=1 is the escape hatch.
    if std::env::var_os("FIGRUST_NO_DMABUF").is_some() {
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }

    let application = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    let state: Rc<RefCell<Option<Rc<ui::app::App>>>> = Rc::default();

    let st = state.clone();
    application.connect_command_line(move |gapp, cmd| {
        let args: Vec<String> = cmd.arguments().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        if args.iter().any(|a| a == "--help" || a == "-h") {
            print!("Usage: figrust [figma://… | https://www.figma.com/…]\n\n\
                 Settings: ~/.config/figrust/settings.json\n\
                 MCP: http://127.0.0.1:3845/mcp  (claude mcp add --transport http figma http://127.0.0.1:3845/mcp)\n",
            );
            return glib::ExitCode::SUCCESS;
        }
        let urls = urls_from_args(&args);
        let existing = st.borrow().clone();
        match existing {
            // Second launch (e.g. a figma:// link): hand the URL to this window.
            Some(app) => {
                for u in &urls {
                    app.open_url(u);
                }
                app.window.present();
            }
            None => {
                let settings = Settings::load();
                let (ui_tx, ui_rx) = async_channel::unbounded();
                let bridge = Bridge { ui: ui_tx, tabs: Arc::new(RwLock::new(TabsSnapshot::default())) };
                start_services(&settings, bridge.clone());
                std::thread::spawn(ensure_url_handler);
                let app = ui::app::App::new(gapp, settings, bridge, ui_rx);
                app.restore(&urls);
                *st.borrow_mut() = Some(app);
            }
        }
        glib::ExitCode::SUCCESS
    });

    application.run()
}
