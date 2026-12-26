//! Settings the web front end kept in localStorage (lib/settings.ts,
//! lib/layout.ts, lib/terminalInput.ts). Same keys, same defaults.

use gpui::App;
use serde::{Deserialize, Serialize};

use crate::kv;

pub fn init(cx: &mut App) {
    cx.set_reduce_motion(!animations());
}

// ---------- Accessibility ----------

/// On by default.
pub fn animations() -> bool {
    kv::get("azalea-animations").as_deref() != Some("0")
}
pub fn set_animations(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-animations", enabled);
    cx.set_reduce_motion(!enabled);
    cx.refresh_windows();
}

pub const INTERFACE_SIZES: [u32; 5] = [90, 100, 110, 125, 150];

/// How big the interface is, in percent. The terminal has its own font size.
pub fn interface_size() -> u32 {
    let size = kv::get("azalea-interface-size").and_then(|v| v.parse().ok());
    size.filter(|v| INTERFACE_SIZES.contains(v)).unwrap_or(100)
}
pub fn set_interface_size(percent: u32, cx: &mut App) {
    kv::set("azalea-interface-size", percent.to_string());
    crate::theme::reload(cx);
}

/// Stronger text and lines, in whatever theme is on.
pub fn high_contrast() -> bool {
    kv::get_flag("azalea-high-contrast")
}
pub fn set_high_contrast(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-high-contrast", enabled);
    crate::theme::reload(cx);
}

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
    /// Off sends Ctrl+V to the program (vim's visual block, nano's next page).
    pub ctrl_v_to_paste: bool,
    pub font_size: f32,
    /// Dimmed suggestions from earlier commands while typing. Off unless
    /// turned on. Stored under a new name so a value saved while it was on
    /// by default doesn't carry over.
    #[serde(rename = "suggestCommands")]
    pub autosuggest: bool,
    /// ERROR in red and WARN in yellow where a program printed them in the
    /// default color.
    pub highlight_keywords: bool,
    /// Saved workspaces keep the text of their terminals (sealed on disk).
    pub keep_text: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            select_to_copy: true,
            right_click_to_paste: true,
            ctrl_v_to_paste: true,
            font_size: 16.0,
            autosuggest: false,
            highlight_keywords: true,
            keep_text: true,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PartialTerminalSettings {
    select_to_copy: Option<bool>,
    right_click_to_paste: Option<bool>,
    ctrl_v_to_paste: Option<bool>,
    font_size: Option<f32>,
    #[serde(rename = "suggestCommands")]
    autosuggest: Option<bool>,
    highlight_keywords: Option<bool>,
    keep_text: Option<bool>,
}

pub fn clamp_font_size(size: f32) -> f32 {
    size.round().clamp(12.0, 26.0)
}

const TERMINAL_KEY: &str = "azalea-terminal-settings";

pub fn terminal_settings() -> TerminalSettings {
    let d = TerminalSettings::default();
    match kv::get(TERMINAL_KEY)
        .and_then(|raw| serde_json::from_str::<PartialTerminalSettings>(&raw).ok())
    {
        Some(p) => TerminalSettings {
            select_to_copy: p.select_to_copy.unwrap_or(d.select_to_copy),
            right_click_to_paste: p.right_click_to_paste.unwrap_or(d.right_click_to_paste),
            ctrl_v_to_paste: p.ctrl_v_to_paste.unwrap_or(d.ctrl_v_to_paste),
            font_size: clamp_font_size(p.font_size.unwrap_or(d.font_size)),
            autosuggest: p.autosuggest.unwrap_or(d.autosuggest),
            highlight_keywords: p.highlight_keywords.unwrap_or(d.highlight_keywords),
            keep_text: p.keep_text.unwrap_or(d.keep_text),
        },
        None => d,
    }
}

pub fn set_terminal_settings(settings: TerminalSettings, cx: &mut App) {
    kv::set_json(TERMINAL_KEY, &settings);
    cx.refresh_windows();
}

/// The terminal font the user picked, or `None` for the automatic choice
/// (the first installed Nerd Font, then JetBrains Mono).
pub fn terminal_font_family() -> Option<String> {
    kv::get(TERMINAL_FONT_KEY)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_terminal_font_family(family: Option<String>, cx: &mut App) {
    kv::set(TERMINAL_FONT_KEY, family.as_deref().unwrap_or(""));
    cx.refresh_windows();
}

const TERMINAL_FONT_KEY: &str = "azalea-terminal-font";

/// The shell new local terminals start (an id from `list_local_shells`), or
/// `None` for the default.
pub fn local_shell() -> Option<String> {
    kv::get(LOCAL_SHELL_KEY)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_local_shell(id: Option<String>, cx: &mut App) {
    kv::set(LOCAL_SHELL_KEY, id.as_deref().unwrap_or(""));
    cx.refresh_windows();
}

const LOCAL_SHELL_KEY: &str = "azalea-local-shell";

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

/// The Minecraft tab beside a terminal. On unless turned off; when off,
/// servers aren't searched for games either.
pub fn show_minecraft() -> bool {
    kv::get("azalea-show-minecraft").as_deref() != Some("0")
}
pub fn set_show_minecraft(enabled: bool, cx: &mut App) {
    kv::set_flag("azalea-show-minecraft", enabled);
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

// ---------- Batch commands (lib/batchSettings.ts) ----------

pub const MAX_BATCH_TIMEOUT_MINUTES: u32 = 10080;
const BATCH_KEY: &str = "azalea-batch-settings";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSettings {
    pub timeout_enabled: bool,
    pub timeout_minutes: u32,
}

impl Default for BatchSettings {
    fn default() -> Self {
        Self {
            timeout_enabled: true,
            timeout_minutes: 60,
        }
    }
}

pub fn valid_batch_timeout_minutes(value: f64) -> bool {
    value.fract() == 0.0 && value >= 1.0 && value <= MAX_BATCH_TIMEOUT_MINUTES as f64
}

/// getStoredBatchSettings
pub fn batch_settings() -> BatchSettings {
    let parsed =
        kv::get(BATCH_KEY).and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let Some(serde_json::Value::Object(obj)) = parsed else {
        return BatchSettings::default();
    };
    BatchSettings {
        timeout_enabled: obj
            .get("timeoutEnabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        timeout_minutes: obj
            .get("timeoutMinutes")
            .and_then(|v| v.as_f64())
            .filter(|m| valid_batch_timeout_minutes(*m))
            .map(|m| m as u32)
            .unwrap_or(60),
    }
}

/// setStoredBatchSettings
pub fn set_batch_settings(settings: BatchSettings, cx: &mut App) -> Result<(), String> {
    if !valid_batch_timeout_minutes(settings.timeout_minutes as f64) {
        return Err("Invalid batch timeout settings.".into());
    }
    kv::set_json(BATCH_KEY, &settings);
    cx.refresh_windows();
    Ok(())
}

/// batchTimeoutSeconds
pub fn batch_timeout_seconds(settings: BatchSettings) -> Option<u64> {
    settings
        .timeout_enabled
        .then(|| settings.timeout_minutes as u64 * 60)
}

/// batchTimeoutLabel
pub fn batch_timeout_label(seconds: Option<u64>) -> String {
    let Some(seconds) = seconds else {
        return "No timeout".into();
    };
    let minutes = seconds / 60;
    if minutes % 60 == 0 {
        format!(
            "{} hour{} per host",
            minutes / 60,
            if minutes == 60 { "" } else { "s" }
        )
    } else {
        format!(
            "{} minute{} per host",
            minutes,
            if minutes == 1 { "" } else { "s" }
        )
    }
}
