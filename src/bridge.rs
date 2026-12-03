//! What the background threads (MCP server, font/desktop helper)
//! ask of the GTK thread, and the tab snapshot they read without asking.

use std::sync::{Arc, RwLock};
use tokio::sync::oneshot;

pub type Reply<T> = oneshot::Sender<Result<T, String>>;

pub enum UiCmd {
    /// Run `body` as an async function of one argument, `args` (a JSON
    /// string), in a tab; reply with the JSON of its awaited return value.
    Exec { file_key: Option<String>, body: String, args: String, reply: Reply<String> },
    /// PNG snapshot (base64) of a tab's visible area.
    Capture { file_key: Option<String>, reply: Reply<String> },
    /// Open a figma.com URL in a tab (second instance, "Open in desktop app").
    OpenUrl(String),
}

#[derive(Debug, Clone, Default)]
pub struct TabInfo {
    pub id: u64,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct TabsSnapshot {
    pub tabs: Vec<TabInfo>,
    pub active: Option<u64>,
    /// Figma user ids seen in signed-in pages (for the agent's open-url check).
    pub user_ids: Vec<String>,
}

impl TabsSnapshot {
    pub fn find(&self, file_key: Option<&str>) -> Option<&TabInfo> {
        match file_key {
            Some(key) => self
                .tabs
                .iter()
                .find(|t| crate::util::file_keys_of_url(&t.url).iter().any(|k| k == key)),
            None => self.active.and_then(|id| self.tabs.iter().find(|t| t.id == id)),
        }
    }

    pub fn is_visible(&self, file_key: Option<&str>) -> bool {
        self.find(file_key).is_some_and(|t| Some(t.id) == self.active)
    }
}

#[derive(Clone)]
pub struct Bridge {
    pub ui: async_channel::Sender<UiCmd>,
    pub tabs: Arc<RwLock<TabsSnapshot>>,
}

impl Bridge {
    pub async fn exec(&self, file_key: Option<String>, body: String, args: String) -> Result<String, String> {
        let (tx, rx) = oneshot::channel();
        self.ui
            .send(UiCmd::Exec { file_key, body, args, reply: tx })
            .await
            .map_err(|_| "app is shutting down".to_string())?;
        rx.await.map_err(|_| "tab closed".to_string())?
    }

    pub async fn capture(&self, file_key: Option<String>) -> Result<String, String> {
        let (tx, rx) = oneshot::channel();
        self.ui
            .send(UiCmd::Capture { file_key, reply: tx })
            .await
            .map_err(|_| "app is shutting down".to_string())?;
        rx.await.map_err(|_| "tab closed".to_string())?
    }

}
