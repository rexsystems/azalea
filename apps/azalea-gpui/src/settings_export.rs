//! lib/backup.ts collectAppSettings and App.tsx applyImportedSettings: the
//! settings that go into backups and the synced vault.

use gpui::App;
use serde_json::{json, Value};

use crate::{custom_css, prefs, theme};

/// collectAppSettings
pub fn collect_app_settings(cx: &App) -> Value {
    let terminal = prefs::terminal_settings();
    let css = custom_css::stored();
    json!({
        "theme": theme::stored_theme().as_str(),
        "iconPack": crate::ui::icon::icon_pack(cx).as_str(),
        "connectScreen": prefs::connect_screen().as_str(),
        "terminalSettings": terminal,
        // A font name only means something on a computer that has it; the
        // terminal falls back to the automatic pick when it is missing.
        "terminalFont": prefs::terminal_font_family().unwrap_or_default(),
        "autoSync": prefs::auto_sync(),
        "customCss": { "enabled": css.enabled, "css": css.css },
        "ai": crate::ai::collect_settings(),
    })
}

/// applyImportedSettings
pub fn apply_imported_settings(settings: Option<&Value>, cx: &mut App) {
    let Some(settings) = settings.and_then(Value::as_object) else {
        return;
    };
    if let Some(id) = settings
        .get("theme")
        .and_then(Value::as_str)
        .and_then(theme::ThemeId::parse)
    {
        theme::set_theme(id, cx);
    }
    match settings.get("connectScreen").and_then(Value::as_str) {
        Some("fancy") => prefs::set_connect_screen(prefs::ConnectScreenMode::Fancy, cx),
        Some("instant") => prefs::set_connect_screen(prefs::ConnectScreenMode::Instant, cx),
        _ => {}
    }
    if let Some(patch) = settings.get("terminalSettings").and_then(Value::as_object) {
        let mut next = prefs::terminal_settings();
        if let Some(v) = patch.get("selectToCopy").and_then(Value::as_bool) {
            next.select_to_copy = v;
        }
        if let Some(v) = patch.get("rightClickToPaste").and_then(Value::as_bool) {
            next.right_click_to_paste = v;
        }
        if let Some(v) = patch.get("ctrlVToPaste").and_then(Value::as_bool) {
            next.ctrl_v_to_paste = v;
        }
        if let Some(v) = patch.get("suggestCommands").and_then(Value::as_bool) {
            next.autosuggest = v;
        }
        if let Some(v) = patch.get("highlightKeywords").and_then(Value::as_bool) {
            next.highlight_keywords = v;
        }
        if let Some(v) = patch.get("keepText").and_then(Value::as_bool) {
            next.keep_text = v;
        }
        if let Some(v) = patch.get("fontSize").and_then(Value::as_f64) {
            next.font_size = prefs::clamp_font_size(v as f32);
        }
        prefs::set_terminal_settings(next, cx);
    }
    if let Some(font) = settings.get("terminalFont").and_then(Value::as_str) {
        let font = font.trim();
        prefs::set_terminal_font_family((!font.is_empty()).then(|| font.to_string()), cx);
    }
    if let Some(v) = settings.get("autoSync").and_then(Value::as_bool) {
        prefs::set_auto_sync(v);
    }
    if let Some(custom) = settings.get("customCss").and_then(Value::as_object) {
        let enabled = custom.get("enabled").is_some_and(truthy);
        let css = custom
            .get("css")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        custom_css::set_stored(custom_css::CustomCssSettings { enabled, css }, cx);
    }
    if let Some(ai) = settings.get("ai").filter(|v| v.is_object()) {
        crate::ai::apply_settings(Some(ai), cx);
    }
    cx.refresh_windows();
}

/// JavaScript's `Boolean(value)`.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}
