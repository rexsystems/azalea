//! Split view handlers from App.tsx.

use gpui::Context;

use crate::app::AppState;

impl AppState {
    /// splitActiveTab: unsplit, or pick what goes beside the active tab.
    pub fn split_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        if let Some(mate) = tab.split_with_id.clone() {
            for t in self.tabs.iter_mut() {
                if t.id == tab.id || t.id == mate {
                    t.split_with_id = None;
                }
            }
            self.split_ratio = 0.5;
            cx.notify();
            return;
        }
        self.split_picker_open = true;
        cx.notify();
    }
}
