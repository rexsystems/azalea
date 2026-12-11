//! The terminal view (Terminal.tsx) on alacritty_terminal.

use gpui::Context;
use parking_lot::Mutex;

use crate::app::AppState;

static BROADCAST: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn set_broadcast_targets(ids: Vec<String>) {
    *BROADCAST.lock() = ids;
}

pub fn broadcast_targets() -> Vec<String> {
    BROADCAST.lock().clone()
}

impl AppState {
    pub fn ensure_terminal(&mut self, _id: &str, _local: bool, _cx: &mut Context<Self>) {}
    pub fn drop_terminal(&mut self, _id: &str, _cx: &mut Context<Self>) {}
    pub fn focus_active_terminal(&mut self, _cx: &mut Context<Self>) {}
}
