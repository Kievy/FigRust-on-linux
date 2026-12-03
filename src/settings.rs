//! Persistent settings: `~/.config/figrust/settings.json`.
//!
//! Unknown keys are ignored and missing ones take their defaults, so a file
//! written by an older or newer build still loads.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[derive(Default)]
pub struct Settings {
    pub app: AppSettings,
    pub mcp: McpSettings,
    pub fonts: FontSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    /// Page loaded in the first tab.
    pub home_url: String,
    /// Where relative `savePath`s of MCP screenshots/assets are resolved.
    pub export_dir: Option<PathBuf>,
    /// Reopen the tabs that were open at the last exit.
    pub restore_tabs: bool,
    pub tabs: Vec<String>,
    /// WebKit developer tools (right click → Inspect).
    pub developer_tools: bool,
    /// Override of the WebKit user agent. Empty = Safari-like default.
    pub user_agent: String,
    pub window_width: i32,
    pub window_height: i32,
    /// Answer figma.com's "Open in desktop app" probe on 127.0.0.1:44950.
    pub figma_agent_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpSettings {
    pub enabled: bool,
    pub port: u16,
    /// use_figma, set_text (they change files).
    pub enable_write_tools: bool,
    /// Require `Authorization: Bearer <authToken>` on every request.
    pub require_auth: bool,
    pub auth_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FontSettings {
    /// Serve local fonts to the Figma page (the figma-agent protocol on 44950).
    pub enabled: bool,
    /// Extra directories scanned besides the system font dirs.
    pub extra_dirs: Vec<PathBuf>,
}


impl Default for AppSettings {
    fn default() -> Self {
        Self {
            home_url: "https://www.figma.com/files/recents".into(),
            export_dir: None,
            restore_tabs: true,
            tabs: Vec::new(),
            developer_tools: false,
            user_agent: String::new(),
            window_width: 1400,
            window_height: 900,
            figma_agent_enabled: true,
        }
    }
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 3845,
            enable_write_tools: false,
            require_auth: false,
            auth_token: String::new(),
        }
    }
}

impl Default for FontSettings {
    fn default() -> Self {
        Self { enabled: true, extra_dirs: Vec::new() }
    }
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("figrust")
}

pub fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("figrust")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".")).join("figrust")
}

fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        let mut s: Settings = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log::warn!("{}: {e}; using defaults", path.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        if s.mcp.require_auth && s.mcp.auth_token.is_empty() {
            s.mcp.auth_token = crate::util::random_token();
            s.save();
        }
        s
    }

    pub fn save(&self) {
        let path = settings_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        match serde_json::to_vec_pretty(self) {
            Ok(bytes) => {
                if std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
                    log::warn!("could not write {}", path.display());
                }
            }
            Err(e) => log::warn!("serialize settings: {e}"),
        }
    }

    pub fn export_dir(&self) -> PathBuf {
        self.app.export_dir.clone().unwrap_or_else(|| {
            dirs::picture_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("/tmp"))
        })
    }
}
