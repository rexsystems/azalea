//! The system tray icon (voice assistant / close-to-tray). Menu: Show Azalea,
//! Pause voice, Quit — the same ids the backend's `handle_tray_action` takes.

use gpui::App;

pub fn init(_cx: &mut App) {}

pub fn set(_visible: bool, _tooltip: &str, _cx: &mut App) {}
