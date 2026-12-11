//! Settings the web front end kept in localStorage (lib/settings.ts,
//! lib/layout.ts, lib/terminalInput.ts). Same keys, same defaults.

use gpui::App;
use serde::{Deserialize, Serialize};

use crate::kv;

pub fn init(_cx: &mut App) {}

// ---------- Layout ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutId {
    Command,
    Columns,
    Classic,
}

pub struct LayoutDefinition {
    pub id: LayoutId,
    pub name: &'static str,
    pub description: &'static str,
}

pub const LAYOUTS: &[LayoutDefinition] = &[
    LayoutDefinition {
        id: LayoutId::Command,
        name: "Command",
        description: "One top bar with navigation and session tabs. Home is a launcher.",
    },
    LayoutDefinition {
        id: LayoutId::Columns,
        name: "Columns",
        description: "Icon rail, host list always visible, details on the right.",
    },
    LayoutDefinition {
        id: LayoutId::Classic,
        name: "Classic",
        description: "Sidebar with labels, cards on the pages.",
    },
];

impl LayoutId {
    pub fn as_str(self) -> &'static str {
        match self {
            LayoutId::Command => "command",
            LayoutId::Columns => "columns",
            LayoutId::Classic => "classic",
        }
    }
}

pub fn layout() -> LayoutId {
    match kv::get("azalea-layout").as_deref() {
        Some("columns") => LayoutId::Columns,
        Some("classic") => LayoutId::Classic,
        _ => LayoutId::Command,
    }
}

pub fn set_layout(id: LayoutId, cx: &mut App) {
    kv::set("azalea-layout", id.as_str());
    cx.refresh_windows();
}

// ---------- Terminal ----------

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSettings {
    pub select_to_copy: bool,
    pub right_click_to_paste: bool,
    pub font_size: f32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self { select_to_copy: true, right_click_to_paste: true, font_size: 16.0 }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PartialTerminalSettings {
    select_to_copy: Option<bool>,
    right_click_to_paste: Option<bool>,
    font_size: Option<f32>,
}

pub fn clamp_font_size(size: f32) -> f32 {
    size.round().clamp(12.0, 26.0)
}

const TERMINAL_KEY: &str = "azalea-terminal-settings";

pub fn terminal_settings() -> TerminalSettings {
    let d = TerminalSettings::default();
    match kv::get(TERMINAL_KEY).and_then(|raw| serde_json::from_str::<PartialTerminalSettings>(&raw).ok()) {
        Some(p) => TerminalSettings {
            select_to_copy: p.select_to_copy.unwrap_or(d.select_to_copy),
            right_click_to_paste: p.right_click_to_paste.unwrap_or(d.right_click_to_paste),
            font_size: clamp_font_size(p.font_size.unwrap_or(d.font_size)),
        },
        None => d,
    }
}

pub fn set_terminal_settings(settings: TerminalSettings, cx: &mut App) {
    kv::set_json(TERMINAL_KEY, &settings);
    cx.refresh_windows();
}

// ---------- Connect screen ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectScreenMode {
    Fancy,
    Instant,
}

impl ConnectScreenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnectScreenMode::Fancy => "fancy",
            ConnectScreenMode::Instant => "instant",
        }
    }
}

pub struct ConnectScreenOption {
    pub id: ConnectScreenMode,
    pub label: &'static str,
    pub description: &'static str,
}

pub const CONNECT_SCREEN_OPTIONS: &[ConnectScreenOption] = &[
    ConnectScreenOption {
        id: ConnectScreenMode::Fancy,
        label: "Connect screen",
        description: "Animated loading screen with connection logs",
    },
    ConnectScreenOption {
        id: ConnectScreenMode::Instant,
        label: "Instant terminal",
        description: "Open the terminal while the session connects",
    },
];

pub fn connect_screen() -> ConnectScreenMode {
    match kv::get("azalea-connect-screen").as_deref() {
        Some("instant") => ConnectScreenMode::Instant,
        _ => ConnectScreenMode::Fancy,
    }
}

pub fn set_connect_screen(mode: ConnectScreenMode, cx: &mut App) {
    kv::set("azalea-connect-screen", mode.as_str());
    cx.refresh_windows();
}

// ---------- Flags ----------

pub fn auto_sync() -> bool {
    kv::get_flag("azalea-auto-sync")
}
pub fn set_auto_sync(enabled: bool) {
    kv::set_flag("azalea-auto-sync", enabled);
}

pub fn gravatar_enabled() -> bool {
    kv::get_flag("azalea-gravatar-enabled")
}
pub fn set_gravatar_enabled(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-gravatar-enabled", enabled);
    cx.refresh_windows();
}

/// When on, host cards show username only (no hostname/IP).
pub fn hide_host_addresses() -> bool {
    kv::get_flag("azalea-hide-host-addresses")
}
pub fn set_hide_host_addresses(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-hide-host-addresses", enabled);
    cx.refresh_windows();
}

/// On by default. When off, the app opens on Hosts and Home leaves the navigation.
pub fn show_home() -> bool {
    kv::get("azalea-show-home").as_deref() != Some("0")
}
pub fn set_show_home(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-show-home", enabled);
    cx.refresh_windows();
}

/// Typed command log (lib/terminalInput.ts). On unless turned off.
pub fn log_typed() -> bool {
    kv::get("azalea-log-typed-commands").as_deref() != Some("0")
}
pub fn set_log_typed(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-log-typed-commands", enabled);
    cx.refresh_windows();
}
