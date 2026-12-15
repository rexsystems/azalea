//! Window-wide shortcuts from App.tsx's keydown handler.

use gpui::{actions, App, KeyBinding};

actions!(
    azalea,
    [
        ToggleCommandPalette,
        NextTab,
        PreviousTab,
        CloseActiveTab,
        DuplicateActiveTab,
        SplitPane,
        ZoomPane,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneUp,
        FocusPaneDown,
        CycleSplitLayout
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
        // Split view, Windows Terminal style.
        KeyBinding::new("alt-shift-d", SplitPane, None),
        KeyBinding::new("alt-shift-z", ZoomPane, None),
        KeyBinding::new("alt-shift-l", CycleSplitLayout, None),
        KeyBinding::new("alt-shift-left", FocusPaneLeft, None),
        KeyBinding::new("alt-shift-right", FocusPaneRight, None),
        KeyBinding::new("alt-shift-up", FocusPaneUp, None),
        KeyBinding::new("alt-shift-down", FocusPaneDown, None),
    ]);
    crate::components::file_browser::bind_keys(cx);
    crate::pages::files::bind_keys(cx);
    crate::terminal::bind_keys(cx);
}
