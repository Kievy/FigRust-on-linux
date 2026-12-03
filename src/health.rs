//! Health of the background services, shown as the light next to "MCP".

use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Not started yet (or turned off in settings).
    Idle,
    Running,
    Failed(String),
}

static MCP: Mutex<State> = Mutex::new(State::Idle);
static FONTS: Mutex<State> = Mutex::new(State::Idle);

pub fn set_mcp(s: State) {
    if let Ok(mut m) = MCP.lock() {
        *m = s;
    }
}

pub fn set_fonts(s: State) {
    if let Ok(mut m) = FONTS.lock() {
        *m = s;
    }
}

pub fn mcp() -> State {
    MCP.lock().map(|m| m.clone()).unwrap_or(State::Idle)
}

pub fn fonts() -> State {
    FONTS.lock().map(|m| m.clone()).unwrap_or(State::Idle)
}
