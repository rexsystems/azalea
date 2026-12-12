//! Window-wide shortcuts from App.tsx's keydown handler.

use gpui::{actions, App, KeyBinding};

actions!(
    azalea,
    [
        ToggleCommandPalette,
        NextTab,
        PreviousTab,
        CloseActiveTab,
        DuplicateActiveTab
    ]
);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-/", ToggleCommandPalette, None),
        KeyBinding::new("cmd-/", ToggleCommandPalette, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("ctrl-shift-w", CloseActiveTab, None),
        KeyBinding::new("ctrl-shift-t", DuplicateActiveTab, None),
    ]);
    crate::components::file_browser::bind_keys(cx);
    crate::terminal::bind_keys(cx);
}
