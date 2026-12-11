//! PopoutTerminal.tsx: a terminal in its own window.

use gpui::{App, Context};

use crate::app::AppState;

pub fn close_popout(_id: &str, _cx: &mut App) {}

impl AppState {
    pub fn pop_out_active_tab(&mut self, _cx: &mut Context<Self>) {}
}
