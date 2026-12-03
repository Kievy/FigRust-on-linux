//! The app icon. The repository ships an original icon (the Figma logo is a
//! trademark and is not redistributed here). On first run the app downloads
//! the icon figma.com itself serves and installs it for the current user
//! (~/.local/share/icons), which takes precedence over the packaged one, so
//! launchers and the window show the real Figma logo.

use gtk::prelude::*;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const ICON_URL: &str = "https://static.figma.com/app/icon/2/favicon.svg";
/// Look for a newer icon once a month.
const REFRESH: Duration = Duration::from_secs(30 * 24 * 3600);

fn hicolor() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("icons/hicolor"))
}

fn user_icon() -> Option<PathBuf> {
    hicolor().map(|h| h.join("scalable/apps/figrust.svg"))
}

/// Install (or refresh) the user icon, then apply it to `window`.
pub fn install(window: &gtk::ApplicationWindow) {
    let Some(path) = user_icon() else { return };
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() < REFRESH)
        .unwrap_or(false);
    if fresh && is_figma_icon(&std::fs::read_to_string(&path).unwrap_or_default()) {
        apply(window, &path);
        return;
    }
    let Ok(msg) = soup::Message::new("GET", ICON_URL) else { return };
    let session = soup::Session::new();
    let window = window.clone();
    use soup::prelude::*;
    session.clone().send_and_read_async(&msg.clone(), glib::Priority::LOW, None::<&gio::Cancellable>, move |res| {
        let _keep = &session;
        let Ok(bytes) = res else { return };
        if msg.status() != soup::Status::Ok {
            return;
        }
        let svg = String::from_utf8_lossy(&bytes).to_string();
        if !is_figma_icon(&svg) {
            log::warn!("unexpected icon from {ICON_URL}; keeping the packaged one");
            return;
        }
        let Some(dir) = path.parent() else { return };
        if std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, svg.as_bytes())).is_err() {
            return;
        }
        refresh_theme_cache();
        apply(&window, &path);
        log::info!("installed Figma's icon at {}", path.display());
    });
}

/// A small, plain SVG: nothing scriptable or remote.
fn is_figma_icon(svg: &str) -> bool {
    let s = svg.trim_start();
    s.len() < 64 * 1024
        && s.starts_with("<svg")
        && !s.contains("<script")
        && !s.contains("href=\"http")
        && !s.contains("foreignObject")
}

fn apply(window: &gtk::ApplicationWindow, path: &std::path::Path) {
    if let Ok(pixbuf) = gdk::gdk_pixbuf::Pixbuf::from_file_at_size(path, 256, 256) {
        window.set_icon(Some(&pixbuf));
    }
}

/// Launchers read the icon theme; bump it so they notice the new file.
fn refresh_theme_cache() {
    let Some(h) = hicolor() else { return };
    if h.join("icon-theme.cache").exists() {
        let _ = std::process::Command::new("gtk-update-icon-cache").args(["-f", "-t"]).arg(&h).status();
    } else {
        // No cache: touching the theme dir is enough for GTK to rescan it.
        let _ = std::fs::File::open(&h).and_then(|f| f.set_modified(SystemTime::now()));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_only_plain_svg() {
        assert!(super::is_figma_icon("<svg viewBox=\"0 0 64 64\"><path d=\"M0 0\"/></svg>"));
        assert!(!super::is_figma_icon("<html>blocked</html>"));
        assert!(!super::is_figma_icon("<svg><script>alert(1)</script></svg>"));
    }
}
