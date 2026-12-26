//! TerminalView from Terminal.tsx: draws a session's grid the way xterm.js
//! did (palette, 1.15 line height, overlay scrollbar, search box) and turns
//! keys and the mouse into input for the session.

use std::{
    cell::RefCell,
    ops::RangeInclusive,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Boundary, Column, Direction, Line, Point as GridPoint, Side},
    selection::{Selection, SelectionType},
    term::{
        cell::Flags,
        search::{Match, RegexIter, RegexSearch},
        TermMode,
    },
    vte::ansi::{Color as AColor, CursorShape, NamedColor},
};
use gpui::{
    canvas, div, fill, outline, point, prelude::*, px, size, App, BorderStyle, Bounds,
    ClipboardItem, Context, CursorStyle, DispatchPhase, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, Font, FontFeatures, FontStyle, FontWeight, Hitbox, HitboxBehavior,
    Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollDelta, ScrollEvent, SharedString, StrikethroughStyle, Task, TextAlign, TextRun,
    UnderlineStyle, Window,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::native_menu::NativeMenu;

use super::{keys, palette, CommandRecorder, GridSize, TermShared};
use crate::{
    api, bridge,
    clipboard::{self, Pasted},
    theme::{css, mix, parse_css_color, ActiveAz},
    ui::{
        icon::{icon, IconName},
        style::Tw,
    },
};

gpui::actions!(
    terminal,
    [
        /// Copies the selection (the terminal's right-click menu).
        CopySelection,
        /// Pastes the clipboard: text, a picture or copied files.
        PasteClipboard,
        /// Selects the whole buffer.
        SelectAll,
        /// Opens the search box.
        FindInTerminal,
        /// Scrolls up to the previous prompt (shell integration).
        PreviousPrompt,
        /// Scrolls down to the next prompt.
        NextPrompt,
        /// Copies what the last finished command printed.
        CopyLastOutput,
    ]
);

/// The window root (gpui-base) binds Tab and Shift+Tab to "move focus" and
/// Ctrl+C (Cmd+C on macOS) to "copy selected UI text" for the whole window.
/// Those bindings run before the terminal's key handler, so Tab never reached
/// the shell (no completion). `NoAction` in the terminal's own context turns
/// them off only while a terminal pane has focus, so the keys reach
/// `on_key_down` and go to the PTY. Forms and dialogs keep Tab navigation,
/// and the search box keeps its own keys (its Input context is deeper).
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", gpui::NoAction, Some("Terminal")),
        gpui::KeyBinding::new("shift-tab", gpui::NoAction, Some("Terminal")),
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("cmd-c", gpui::NoAction, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        gpui::KeyBinding::new("ctrl-c", gpui::NoAction, Some("Terminal")),
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("cmd-up", PreviousPrompt, Some("Terminal")),
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("cmd-down", NextPrompt, Some("Terminal")),
        #[cfg(target_os = "macos")]
        gpui::KeyBinding::new("cmd-shift-o", CopyLastOutput, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        gpui::KeyBinding::new("ctrl-shift-up", PreviousPrompt, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        gpui::KeyBinding::new("ctrl-shift-down", NextPrompt, Some("Terminal")),
        #[cfg(not(target_os = "macos"))]
        gpui::KeyBinding::new("ctrl-shift-o", CopyLastOutput, Some("Terminal")),
    ]);
}

/// SEARCH_DECORATIONS in Terminal.tsx.
const MATCH_BG: &str = "#5b3a7a";
const ACTIVE_MATCH_BG: &str = "#a16207";
/// The SearchAddon stops highlighting after this many matches.
const MATCH_LIMIT: usize = 1000;

/// TERMINAL_FONT_FAMILY: Nerd and Powerline families first, missing names skipped.
const FONT_FAMILIES: &[&str] = &[
    "JetBrainsMono Nerd Font",
    "JetBrainsMono NF",
    "MesloLGS NF",
    "MesloLGS Nerd Font",
    "Hack Nerd Font",
    "CaskaydiaCove Nerd Font",
    "Cascadia Code NF",
    "FiraCode Nerd Font",
    "Symbols Nerd Font Mono",
    "JetBrains Mono",
    "Cascadia Mono",
    "Fira Code",
];

pub enum TerminalEvent {
    /// A link was clicked.
    Link(String),
    /// onStatusChange from the terminal itself (a local shell that failed to start).
    Status(String, Option<String>),
    /// The pane was pressed (onMouseDownCapture: make it the active tab).
    Activate,
    /// The shell reported something (a new cwd, a finished command); read
    /// it from the terminal's `shell` info.
    Shell,
}

#[derive(Clone)]
struct Metrics {
    font: Font,
    font_size: Pixels,
    cell_w: Pixels,
    cell_h: Pixels,
}

#[derive(Default)]
struct Layout {
    bounds: Option<Bounds<Pixels>>,
    metrics: Option<Metrics>,
}

/// A link under the pointer: the cells it covers and where it goes.
#[derive(Clone, PartialEq)]
struct Link {
    cells: Vec<GridPoint>,
    uri: String,
}

struct Press {
    point: GridPoint,
    position: gpui::Point<Pixels>,
    moved: bool,
}

pub struct TerminalView {
    pub id: String,
    shared: Arc<TermShared>,
    focus: FocusHandle,
    layout: Rc<RefCell<Layout>>,
    size: Option<GridSize>,
    /// Grid and pixel size last sent to the backend.
    backend_size: Option<(GridSize, (u32, u32))>,
    pub active: bool,
    pub bootstrap_local: bool,
    /// Shows a recording: the grid keeps the recording's size and nothing
    /// goes to a backend.
    pub playback: bool,
    /// The host's label color, framing and tinting this terminal.
    pub session_color: Option<Hsla>,
    bootstrapped: bool,
    sized: bool,
    pending_focus: bool,
    was_focused: bool,
    recorder: CommandRecorder,

    press: Option<Press>,
    selecting: bool,
    last_click: Option<(Instant, GridPoint, u8)>,
    last_paste: Option<Instant>,
    mouse_button_down: Option<u8>,
    last_report_cell: Option<GridPoint>,
    wheel_accum: f32,
    hovered_link: Option<Link>,

    scroll_drag: Option<Pixels>,
    scroll_hover: bool,

    blink_on: bool,
    blink_epoch: u64,
    _blink: Option<Task<()>>,

    /// A short note over the terminal: what a paste of a picture or files did.
    notice: Option<(String, bool)>,
    /// Risky input waiting for a yes (`guard`).
    held: Option<super::guard::Held>,
    notice_epoch: u64,
    _notice: Option<Task<()>>,
    /// A picture or files are being uploaded for a paste.
    paste_busy: bool,

    search_open: bool,
    search_input: Option<Entity<InputState>>,
    search_query: String,
    matches: Vec<Match>,
    active_match: Option<Match>,
    _subs: Vec<gpui::Subscription>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

// ---------- colors ----------

/// A clipboard key the terminal handles itself instead of sending.
#[derive(Debug, PartialEq)]
enum Shortcut {
    Copy,
    Paste,
    SelectAll,
}

/// Ctrl+Shift+C/V everywhere (like the Tauri app), Ctrl+Insert, Shift+Insert
/// and (with `ctrl_v`) Ctrl+V on Linux and Windows, and Cmd+C/V/A on macOS,
/// where the webview gave them for free.
fn clipboard_shortcut(key: &str, m: &gpui::Modifiers, ctrl_v: bool) -> Option<Shortcut> {
    if m.control && m.shift && !m.alt && !m.platform {
        return match key {
            "c" => Some(Shortcut::Copy),
            "v" => Some(Shortcut::Paste),
            _ => None,
        };
    }
    let only_ctrl = m.control && !m.shift && !m.alt && !m.platform;
    if !cfg!(target_os = "macos") && ctrl_v && only_ctrl && key == "v" {
        return Some(Shortcut::Paste);
    }
    if cfg!(target_os = "macos") && m.platform && !m.control && !m.alt && !m.shift {
        return match key {
            "c" => Some(Shortcut::Copy),
            "v" => Some(Shortcut::Paste),
            "a" => Some(Shortcut::SelectAll),
            _ => None,
        };
    }
    if !cfg!(target_os = "macos") && key == "insert" && !m.alt && !m.platform {
        return match (m.control, m.shift) {
            (true, false) => Some(Shortcut::Copy),
            (false, true) => Some(Shortcut::Paste),
            _ => None,
        };
    }
    None
}

/// The bytes term.paste() sends: line breaks become CR, and in bracketed
/// paste mode ESC is dropped so the paste cannot end the bracket early.
fn paste_bytes(text: &str, bracketed: bool) -> String {
    let prepared = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", prepared.replace('\x1b', ""))
    } else {
        prepared
    }
}

/// The first line of a backend error, kept short for the notice.
fn short_error(e: &str) -> String {
    let line = e.lines().next().unwrap_or(e).trim();
    if line.chars().count() > 160 {
        format!("{}…", line.chars().take(160).collect::<String>())
    } else {
        line.to_string()
    }
}

/// The terminal background with a little of the host's color in it.
pub(crate) fn tinted(bg: Hsla, color: Hsla) -> Hsla {
    let (a, b) = (gpui::Rgba::from(bg), gpui::Rgba::from(color));
    let k = 0.09;
    Hsla::from(gpui::Rgba {
        r: a.r + (b.r - a.r) * k,
        g: a.g + (b.g - a.g) * k,
        b: a.b + (b.b - a.b) * k,
        a: 1.,
    })
}

fn xterm_256(index: u8) -> Hsla {
    let i = index as u32;
    if (16..232).contains(&i) {
        let v = i - 16;
        let level = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
        crate::theme::rgba8(
            level(v / 36) as u8,
            level((v / 6) % 6) as u8,
            level(v % 6) as u8,
            1.,
        )
    } else {
        let g = (8 + (i - 232) * 10) as u8;
        crate::theme::rgba8(g, g, g, 1.)
    }
}

/// A color of the theme's palette; 256 is the foreground, 257 the background
/// and 258 the cursor.
pub fn palette_color(index: usize, cx: &App) -> Hsla {
    let p = palette::palette(crate::theme::current_theme_id(cx).as_str());
    match index {
        0..=15 => css(p.ansi[index]),
        16..=255 => xterm_256(index as u8),
        256 => css(p.foreground),
        258 => css(p.cursor),
        _ => cx.az().terminal_bg,
    }
}

struct Colors {
    fg: Hsla,
    bg: Hsla,
    cursor: Hsla,
    selection: Hsla,
    ansi: [Hsla; 16],
}

impl Colors {
    fn new(cx: &App) -> Self {
        let p = palette::palette(crate::theme::current_theme_id(cx).as_str());
        let mut ansi = [Hsla::default(); 16];
        for (i, c) in p.ansi.iter().enumerate() {
            ansi[i] = css(c);
        }
        Self {
            fg: css(p.foreground),
            bg: cx.az().terminal_bg,
            cursor: css(p.cursor),
            selection: parse_css_color(p.selection).unwrap_or_default(),
            ansi,
        }
    }

    /// None means the default background (not painted).
    fn resolve(&self, color: AColor, bold: bool, is_fg: bool) -> Option<Hsla> {
        match color {
            AColor::Spec(rgb) => Some(crate::theme::rgba8(rgb.r, rgb.g, rgb.b, 1.)),
            AColor::Indexed(i) => {
                let i = if bold && is_fg && i < 8 { i + 8 } else { i };
                Some(if i < 16 {
                    self.ansi[i as usize]
                } else {
                    xterm_256(i)
                })
            }
            AColor::Named(n) => {
                let idx = n as usize;
                if idx < 16 {
                    let idx = if bold && is_fg && idx < 8 {
                        idx + 8
                    } else {
                        idx
                    };
                    return Some(self.ansi[idx]);
                }
                match n {
                    NamedColor::Foreground
                    | NamedColor::BrightForeground
                    | NamedColor::DimForeground => Some(self.fg),
                    NamedColor::Background => {
                        if is_fg {
                            Some(self.bg)
                        } else {
                            None
                        }
                    }
                    NamedColor::Cursor => Some(self.cursor),
                    NamedColor::DimBlack => Some(self.ansi[0]),
                    NamedColor::DimRed => Some(self.ansi[1]),
                    NamedColor::DimGreen => Some(self.ansi[2]),
                    NamedColor::DimYellow => Some(self.ansi[3]),
                    NamedColor::DimBlue => Some(self.ansi[4]),
                    NamedColor::DimMagenta => Some(self.ansi[5]),
                    NamedColor::DimCyan => Some(self.ansi[6]),
                    NamedColor::DimWhite => Some(self.ansi[7]),
                    _ => Some(self.fg),
                }
            }
        }
    }
}

// ---------- fonts ----------

thread_local! {
    /// The family last picked for a given preference: (preference, family).
    static FAMILY: RefCell<Option<(Option<String>, SharedString)>> = const { RefCell::new(None) };
    /// Installed fixed-width families, found once.
    static MONOSPACE: RefCell<Option<Vec<SharedString>>> = const { RefCell::new(None) };
}

fn font_family(window: &Window) -> SharedString {
    let wanted = crate::prefs::terminal_font_family();
    FAMILY.with(|f| {
        if let Some((pref, name)) = f.borrow().as_ref() {
            if *pref == wanted {
                return name.clone();
            }
        }
        let installed = window.text_system().all_font_names();
        let picked = wanted
            .as_deref()
            .filter(|want| installed.iter().any(|have| have == want))
            .map(|s| SharedString::from(s.to_string()));
        let name: SharedString = picked.unwrap_or_else(|| {
            FONT_FAMILIES
                .iter()
                .find(|want| installed.iter().any(|have| have == *want))
                .map(|s| SharedString::from(*s))
                .unwrap_or_else(|| "JetBrains Mono".into())
        });
        *f.borrow_mut() = Some((wanted, name.clone()));
        name
    })
}

/// Names that are usually fixed-width. Loading every installed font to
/// measure it is slow, so only these are measured.
fn looks_monospace(name: &str) -> bool {
    const HINTS: &[&str] = &[
        "mono",
        "code",
        "consol",
        "courier",
        "menlo",
        "monaco",
        "hack",
        "iosevka",
        "terminal",
        "nerd",
        " nf",
        "fixed",
        "typewriter",
        "inconsolata",
        "input",
        "cousine",
        "anonymous",
        "victor",
        "fantasque",
        "hasklig",
        "monoid",
        "mononoki",
        "lilex",
        "commit",
        "recursive",
        "geist",
        "martian",
        "intel one",
        "comic shanns",
        "sf mono",
        "pt mono",
        "go mono",
    ];
    let lower = name.to_lowercase();
    HINTS.iter().any(|h| lower.contains(h)) || FONT_FAMILIES.contains(&name)
}

/// Installed families whose letters are all one width, for the font picker.
pub fn monospace_families(window: &Window) -> Vec<SharedString> {
    MONOSPACE.with(|m| {
        if let Some(list) = m.borrow().as_ref() {
            return list.clone();
        }
        let ts = window.text_system();
        let size = px(16.);
        let mut names = ts.all_font_names();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let list: Vec<SharedString> = names
            .into_iter()
            .filter(|name| !name.starts_with('.') && looks_monospace(name))
            .filter(|name| {
                let font = terminal_font(SharedString::from(name.clone()), false, false);
                let id = ts.resolve_font(&font);
                let width = |c| ts.advance(id, size, c).map(|s| s.width).ok();
                match (width('i'), width('W'), width('m')) {
                    (Some(i), Some(w), Some(m)) => {
                        i > px(0.) && (i - w).abs() < px(0.5) && (i - m).abs() < px(0.5)
                    }
                    _ => false,
                }
            })
            .map(SharedString::from)
            .collect();
        *m.borrow_mut() = Some(list.clone());
        list
    })
}

fn terminal_font(family: SharedString, bold: bool, italic: bool) -> Font {
    Font {
        family,
        // xterm.css turns ligatures off.
        features: FontFeatures(Arc::new(vec![("calt".into(), 0), ("liga".into(), 0)])),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

fn metrics(window: &Window) -> Metrics {
    let settings = crate::prefs::terminal_settings();
    let font_size = px(settings.font_size);
    let font = terminal_font(font_family(window), false, false);
    let ts = window.text_system();
    let id = ts.resolve_font(&font);
    let cell_w = ts
        .advance(id, font_size, 'W')
        .map(|s| s.width)
        .unwrap_or(font_size * 0.6);
    let char_h = (ts.ascent(id, font_size) + ts.descent(id, font_size).abs()).ceil();
    // DomRenderer: floor(ceil(char height) * lineHeight).
    let cell_h = (char_h * 1.15).floor();
    Metrics {
        font,
        font_size,
        cell_w,
        cell_h,
    }
}

/// isTerminalLinkSafe
pub fn is_link_safe(uri: &str) -> bool {
    let t = uri.trim();
    if t.is_empty() || t.len() > 4096 {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    {
        return rest
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace() && c != '/');
    }
    if let Some(rest) = lower.strip_prefix("mailto:") {
        return rest.chars().next().is_some_and(|c| !c.is_whitespace());
    }
    false
}

/// WebLinksAddon's URL pattern.
fn url_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r#"(https?|HTTPS?)://[^\s"'!*(){}|\\^<>`]*[^\s"':,.!?{}|\\^~\[\]`()<>]"#)
            .unwrap()
    })
}

impl TerminalView {
    pub fn new(
        id: String,
        shared: Arc<TermShared>,
        bootstrap_local: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            id,
            shared,
            focus: cx.focus_handle(),
            layout: Rc::new(RefCell::new(Layout::default())),
            size: None,
            backend_size: None,
            active: false,
            bootstrap_local,
            playback: false,
            session_color: None,
            bootstrapped: false,
            sized: false,
            pending_focus: false,
            was_focused: false,
            recorder: CommandRecorder::default(),
            press: None,
            selecting: false,
            last_click: None,
            last_paste: None,
            mouse_button_down: None,
            last_report_cell: None,
            wheel_accum: 0.,
            hovered_link: None,
            scroll_drag: None,
            scroll_hover: false,
            blink_on: true,
            blink_epoch: 0,
            _blink: None,
            notice: None,
            held: None,
            notice_epoch: 0,
            _notice: None,
            paste_busy: false,
            search_open: false,
            search_input: None,
            search_query: String::new(),
            matches: Vec::new(),
            active_match: None,
            _subs: Vec::new(),
        }
    }

    pub fn request_focus(&mut self, cx: &mut Context<Self>) {
        self.pending_focus = true;
        cx.notify();
    }

    /// Sets whether the pane is shown and sized (the `active` prop). Turning
    /// it on sizes the backend and focuses the terminal, like the effect on
    /// `[active, sessionId]`.
    /// `take_focus` is false for the split pane beside the active tab, so
    /// showing a pair focuses the tab that was picked, not whichever pane
    /// paints last.
    pub fn set_active(&mut self, active: bool, take_focus: bool) {
        if active && !self.active {
            self.pending_focus |= take_focus;
            self.backend_size = None;
        }
        self.active = active;
    }

    /// The pane isn't drawn this frame. It can't hold the keyboard while
    /// hidden, so the next time it is shown with focus counts as focus
    /// moving in (and makes its tab the active one again).
    pub fn set_hidden(&mut self) {
        self.was_focused = false;
    }

    pub fn on_output(&mut self, cx: &mut Context<Self>) {
        if self.search_open && !self.search_query.is_empty() {
            self.refresh_matches();
        }
        if self
            .shared
            .shell_dirty
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            cx.emit(TerminalEvent::Shell);
        }
        cx.notify();
    }

    // ---------- shell integration ----------

    /// Scrolls so the previous (or next) prompt is the top line.
    fn jump_prompt(&mut self, up: bool, cx: &mut Context<Self>) {
        let mut term = self.shared.term.lock();
        let offset = term.grid().display_offset() as i32;
        let top = Line(-offset);
        let prompts: Vec<Line> = super::shell::marks(&term)
            .into_iter()
            .filter(|(_, kind, _)| *kind == super::shell::MarkKind::Prompt)
            .map(|(line, _, _)| line)
            .collect();
        let target = if up {
            prompts.iter().rev().find(|l| **l < top).copied()
        } else {
            prompts.iter().find(|l| **l > top).copied()
        };
        match target {
            Some(line) => {
                let history = term.grid().history_size() as i32;
                let want = (-line.0).clamp(0, history);
                term.scroll_display(Scroll::Delta(want - offset));
            }
            None if !up => term.scroll_display(Scroll::Bottom),
            None => {}
        }
        drop(term);
        cx.notify();
    }

    fn copy_last_output(&mut self, cx: &mut Context<Self>) {
        // Same lock order as the parser: shell info, then the terminal.
        let info = self.shared.shell.lock();
        let term = self.shared.term.lock();
        let text = super::shell::last_output(&term, &info);
        drop(term);
        drop(info);
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_on = true;
        self.blink_epoch += 1;
        let epoch = self.blink_epoch;
        self._blink = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.blink_epoch != epoch {
                        return false;
                    }
                    this.blink_on = !this.blink_on;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }));
    }

    // ---------- input ----------

    /// term.onData: the recorder sees it, then it goes to the session.
    /// The dimmed rest of an earlier command, when typing at a prompt.
    fn suggestion(&self) -> Option<String> {
        if self.playback || !crate::prefs::terminal_settings().autosuggest {
            return None;
        }
        let prompt = self.recorder.prompt()?;
        let term = self.shared.term.lock();
        let line = super::cursor_line(&term);
        let typed = super::suggest::typed_after_prompt(&term, prompt, &line)?;
        drop(term);
        super::suggest::complete(&self.id, &typed)
    }

    /// Typed input, unless it is Enter on a risky command on a host that
    /// asks first.
    fn send_data(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if data == b"\r" && !super::guard::protected_hosts(&self.id).is_empty() {
            let asks = {
                let term = self.shared.term.lock();
                let alt = term.mode().contains(TermMode::ALT_SCREEN);
                let line = super::cursor_line(&term);
                let typed = self
                    .recorder
                    .prompt()
                    .filter(|_| !alt)
                    .and_then(|p| line.strip_prefix(p));
                let cursor = term.grid().cursor.point;
                // Inside tmux another pane can share the row: up to the cursor.
                let row: String = if alt {
                    super::row_text(&term, cursor.line, false)
                        .chars()
                        .take(cursor.column.0)
                        .collect()
                } else {
                    line.clone()
                };
                super::guard::check_enter(typed, &row)
            };
            if let Some((shown, why)) = asks {
                self.hold("\r".into(), shown, why, cx);
                return;
            }
        }
        self.send_data_now(data, cx);
    }

    fn hold(&mut self, data: String, shown: String, why: String, cx: &mut Context<Self>) {
        self.held = Some(super::guard::Held { data, shown, why });
        cx.notify();
    }

    /// The answer to the question over the terminal.
    fn answer_held(&mut self, run: bool, cx: &mut Context<Self>) {
        if let Some(held) = self.held.take().filter(|_| run) {
            self.send_data_now(held.data.as_bytes(), cx);
        }
        cx.notify();
    }

    /// Keys from a viewer of a shared session: they pass the same check, and
    /// the answer is the host's to give.
    pub fn type_from_viewer(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if self.held.is_some() {
            return;
        }
        if data.contains(&b'\r') && !super::guard::protected_hosts(&self.id).is_empty() {
            let row = super::cursor_line(&self.shared.term.lock());
            let before = String::from_utf8_lossy(data).replace('\r', "\n");
            let asks = super::guard::check_enter(None, &row)
                .or_else(|| super::guard::check_paste(&before, false));
            if let Some((shown, why)) = asks {
                let why = format!("Typed by someone watching. {why}");
                self.hold(String::from_utf8_lossy(data).into_owned(), shown, why, cx);
                return;
            }
        }
        super::write_raw(&self.id, data, cx);
    }

    fn render_held(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let held = self.held.as_ref()?;
        let t = cx.az().clone();
        let hosts = super::guard::protected_hosts(&self.id).join(", ");
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .p_3()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("terminal-held")
                        .occlude()
                        .w_full()
                        .max_w(crate::ui::r(40.))
                        .rounded_xl_tw()
                        .border_1()
                        .border_color(t.danger)
                        .bg(t.bg_panel)
                        .shadow_lg()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_sm_tw().semibold().text_color(t.text).child(
                            if hosts.is_empty() {
                                "Run this?".to_string()
                            } else {
                                format!("Run this on {hosts}?")
                            },
                        ))
                        .child(
                            div()
                                .text_sm_tw()
                                .text_color(t.text_secondary)
                                .child(held.why.clone()),
                        )
                        .child(
                            div()
                                .rounded_lg_tw()
                                .bg(t.bg_base)
                                .px_3()
                                .py_2()
                                .text_xs_tw()
                                .mono()
                                .text_color(t.text)
                                .children(
                                    held.shown
                                        .lines()
                                        .map(|l| div().child(l.to_string()))
                                        .collect::<Vec<_>>(),
                                ),
                        )
                        .child(
                            div()
                                .mt_1()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child("Esc goes back, Ctrl+Enter runs it"),
                                )
                                .child(
                                    crate::ui::controls::button("terminal-held-no")
                                        .secondary()
                                        .sm()
                                        .label("Go back")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            window.focus(&this.focus, cx);
                                            this.answer_held(false, cx)
                                        })),
                                )
                                .child(
                                    crate::ui::controls::button("terminal-held-yes")
                                        .danger()
                                        .sm()
                                        .label("Run it")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            window.focus(&this.focus, cx);
                                            this.answer_held(true, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn send_data_now(&mut self, data: &[u8], cx: &mut Context<Self>) {
        let text = String::from_utf8_lossy(data).into_owned();
        let command = {
            let mut term = self.shared.term.lock();
            // scrollOnUserInput
            term.scroll_display(Scroll::Bottom);
            self.recorder.record(&term, &text)
        };
        if let Some(command) = command {
            super::suggest::record(&self.id, &command);
            let command = command.trim().to_string();
            if super::log_typed() {
                let broadcasting = super::broadcast_targets().iter().any(|t| t == &self.id);
                super::log_command(
                    &self.id,
                    &command,
                    if broadcasting { "broadcast" } else { "typed" },
                    cx,
                );
            }
        }
        super::send_input(&self.id, data, cx);
        self.restart_blink(cx);
        cx.notify();
    }

    fn copy_selection(&self, cx: &mut Context<Self>) {
        let text = self.shared.term.lock().selection_to_string();
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// A finished selection: on Linux it becomes the primary selection (what
    /// a middle click pastes, like every X terminal and xterm.js did), and
    /// with select-to-copy it goes to the clipboard too.
    fn copy_if_select_to_copy(&self, cx: &mut Context<Self>) {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let text = self.shared.term.lock().selection_to_string();
            if let Some(text) = text.filter(|t| !t.is_empty()) {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
        }
        if crate::prefs::terminal_settings().select_to_copy {
            self.copy_selection(cx);
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let mut term = self.shared.term.lock();
        let top = term.grid().topmost_line();
        let bottom = term.grid().bottommost_line();
        let last = term.grid().last_column();
        let mut sel = Selection::new(
            SelectionType::Simple,
            GridPoint::new(top, Column(0)),
            Side::Left,
        );
        sel.update(GridPoint::new(bottom, last), Side::Right);
        term.selection = Some(sel);
        drop(term);
        self.copy_if_select_to_copy(cx);
        cx.notify();
    }

    /// pasteFromClipboard: text goes in with term.paste() (bracketed paste
    /// when the app asks for it); a picture or copied files are saved where
    /// the shell can open them and their paths typed in.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.playback {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        match clipboard::classify(&item) {
            Some(Pasted::Text(text)) => self.paste_text(&text, cx),
            Some(Pasted::Image(image)) => self.paste_image(image, cx),
            Some(Pasted::Files(paths)) => self.paste_files(paths, cx),
            None => {}
        }
    }

    /// Middle click on Linux: pastes the primary selection.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn paste_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.playback {
            return;
        }
        if let Some(text) = cx.read_from_primary().and_then(|c| c.text()) {
            self.paste_text(&text, cx);
        }
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let bracketed = self
            .shared
            .term
            .lock()
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
        if self.held.is_some() {
            return;
        }
        let data = paste_bytes(text, bracketed);
        if !super::guard::protected_hosts(&self.id).is_empty() {
            // Full-screen programs (an editor) take pastes as text.
            let alt = self
                .shared
                .term
                .lock()
                .mode()
                .contains(TermMode::ALT_SCREEN);
            if let Some((shown, why)) =
                super::guard::check_paste(text, bracketed).filter(|_| !alt || !bracketed)
            {
                self.hold(data, shown, why, cx);
                return;
            }
        }
        self.send_data_now(data.as_bytes(), cx);
    }

    /// Shows a note over the terminal for a few seconds (errors stay longer).
    fn show_notice(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.notice = Some((text.into(), error));
        self.notice_epoch += 1;
        let epoch = self.notice_epoch;
        let wait = if error { 8 } else { 4 };
        self._notice = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(wait))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_epoch == epoch {
                    this.notice = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Types paths at the prompt, separated by spaces and followed by one,
    /// without pressing Enter.
    fn type_paths(&mut self, words: &[String], cx: &mut Context<Self>) {
        if words.is_empty() {
            return;
        }
        let text = format!("{} ", words.join(" "));
        self.paste_text(&text, cx);
    }

    /// A pasted picture: saved as a file the shell can reach and its path
    /// typed in. Over SSH it is uploaded to ~/.cache/azalea/pastes on the
    /// server; a local shell gets a file in the temp folder.
    fn paste_image(&mut self, image: gpui::Image, cx: &mut Context<Self>) {
        let prepared = match clipboard::prepare_image(&image) {
            Ok(p) => p,
            Err(e) => {
                self.show_notice(e, true, cx);
                return;
            }
        };
        let name = clipboard::paste_file_name(prepared.ext);
        if api::is_local_session(&self.id) {
            let dir = clipboard::local_paste_dir();
            match clipboard::save_local_paste(&dir, &name, &prepared.bytes) {
                Ok(path) => {
                    let shown = path.to_string_lossy().into_owned();
                    self.type_paths(&[clipboard::local_shell_quote(&shown)], cx);
                    self.show_notice(format!("Saved the picture as {shown}"), false, cx);
                }
                Err(e) => self.show_notice(format!("Couldn't save the picture: {e}"), true, cx),
            }
            return;
        }
        if self.paste_busy {
            return;
        }
        self.paste_busy = true;
        self.show_notice("Uploading the picture…", false, cx);
        let core = bridge::core(cx);
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let dir = api::sftp_paste_folder(&core, session.clone()).await?;
                let dir = dir.trim_end_matches('/');
                // Two pastes in one second get the same name; the server
                // refuses to replace a file, so count up.
                let mut last_error = String::new();
                for n in 1..=5 {
                    let file = clipboard::numbered_name(&name, n);
                    let remote = format!("{dir}/{file}");
                    match api::sftp_save_bytes(
                        &core,
                        session.clone(),
                        remote.clone(),
                        prepared.bytes.clone(),
                        true,
                    )
                    .await
                    {
                        Ok(_) => return Ok(remote),
                        Err(e) => last_error = e,
                    }
                }
                Err(last_error)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.paste_busy = false;
                match result {
                    Ok(remote) => {
                        this.type_paths(&[clipboard::shell_quote(&remote)], cx);
                        this.show_notice(format!("Uploaded the picture to {remote}"), false, cx);
                    }
                    Err(e) => this.show_notice(
                        format!("Couldn't upload the picture: {}", short_error(&e)),
                        true,
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Copied or dropped files: a local shell gets their paths; over SSH
    /// they are uploaded to ~/.cache/azalea/pastes and the remote paths typed.
    fn paste_files(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.playback {
            return;
        }
        if api::is_local_session(&self.id) {
            let words: Vec<String> = paths
                .iter()
                .map(|p| clipboard::local_shell_quote(&p.to_string_lossy()))
                .collect();
            self.type_paths(&words, cx);
            return;
        }
        if self.paste_busy {
            return;
        }
        self.paste_busy = true;
        let count = paths.len();
        self.show_notice(
            if count == 1 {
                "Uploading the file…".to_string()
            } else {
                format!("Uploading {count} files…")
            },
            false,
            cx,
        );
        let core = bridge::core(cx);
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let dir = api::sftp_paste_folder(&core, session.clone()).await?;
                let mut remotes = Vec::new();
                for path in paths {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let remote = format!("{}/{name}", dir.trim_end_matches('/'));
                    let id = format!("paste-{}", uuid::Uuid::new_v4());
                    api::sftp_upload(
                        &core,
                        session.clone(),
                        path.to_string_lossy().into_owned(),
                        remote.clone(),
                        id,
                    )
                    .await?;
                    remotes.push(remote);
                }
                Ok::<Vec<String>, String>(remotes)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.paste_busy = false;
                match result {
                    Ok(remotes) => {
                        let words: Vec<String> =
                            remotes.iter().map(|r| clipboard::shell_quote(r)).collect();
                        this.type_paths(&words, cx);
                        let note = if remotes.len() == 1 {
                            format!("Uploaded to {}", remotes[0])
                        } else {
                            format!(
                                "Uploaded {} files to ~/{}",
                                remotes.len(),
                                azalea_core::sessions::manager::PASTE_DIR
                            )
                        };
                        this.show_notice(note, false, cx);
                    }
                    Err(e) => {
                        this.show_notice(format!("Couldn't upload: {}", short_error(&e)), true, cx)
                    }
                }
            });
        })
        .detach();
    }

    /// The right-click menu when right-click-to-paste is off (the webview's
    /// own menu did this in the Tauri app).
    fn show_context_menu(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_selection = self
            .shared
            .term
            .lock()
            .selection_to_string()
            .is_some_and(|t| !t.is_empty());
        let can_paste = !self.playback;
        NativeMenu::new()
            .menu_with_disabled("Copy", !has_selection, Box::new(CopySelection))
            .menu_with_disabled("Paste", !can_paste, Box::new(PasteClipboard))
            .separator()
            .menu("Select All", Box::new(SelectAll))
            .menu("Find…", Box::new(FindInTerminal))
            .show(position, window, cx);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed in the search box bubble through here; they belong to it.
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &ev.keystroke;
        let m = &k.modifiers;
        let key = k.key.to_ascii_lowercase();
        // A question is open: nothing reaches the shell until it's answered.
        if self.held.is_some() {
            cx.stop_propagation();
            match key.as_str() {
                "escape" => self.answer_held(false, cx),
                "enter" if m.control || m.platform => self.answer_held(true, cx),
                _ => {}
            }
            return;
        }
        let ctrl_v = crate::prefs::terminal_settings().ctrl_v_to_paste;
        match clipboard_shortcut(&key, m, ctrl_v) {
            Some(Shortcut::Copy) => {
                cx.stop_propagation();
                self.copy_selection(cx);
                return;
            }
            Some(Shortcut::Paste) => {
                cx.stop_propagation();
                self.paste(window, cx);
                return;
            }
            Some(Shortcut::SelectAll) => {
                cx.stop_propagation();
                self.select_all(cx);
                return;
            }
            None => {}
        }
        if m.control && !m.shift && key == "f" {
            cx.stop_propagation();
            self.open_search(window, cx);
            return;
        }
        // App-level shortcuts bubble instead of going to the shell.
        if m.control && key == "tab" {
            return;
        }
        if m.control && m.shift && (key == "w" || key == "t") {
            return;
        }
        // xterm scrolls the viewport with Shift+PageUp/PageDown/Home/End.
        if m.shift && !m.control && !m.alt {
            let mut term = self.shared.term.lock();
            if !term.mode().contains(TermMode::ALT_SCREEN) {
                let scroll = match key.as_str() {
                    "pageup" => Some(Scroll::PageUp),
                    "pagedown" => Some(Scroll::PageDown),
                    "home" => Some(Scroll::Top),
                    "end" => Some(Scroll::Bottom),
                    _ => None,
                };
                if let Some(scroll) = scroll {
                    term.scroll_display(scroll);
                    drop(term);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
        }
        // → or End at the end of the line takes the suggestion; Alt+→ (or
        // Ctrl+→) one word of it.
        if !m.shift && !m.platform && (key == "right" || (key == "end" && !m.alt && !m.control)) {
            if let Some(rest) = self.suggestion() {
                let take = if m.alt || m.control {
                    super::suggest::first_word(&rest).to_string()
                } else if !m.alt && !m.control {
                    rest
                } else {
                    String::new()
                };
                if !take.is_empty() {
                    cx.stop_propagation();
                    self.send_data(take.as_bytes(), cx);
                    return;
                }
            }
        }
        let mode = *self.shared.term.lock().mode();
        if let Some(bytes) = keys::to_esc(k, mode) {
            cx.stop_propagation();
            self.send_data(&bytes, cx);
        }
    }

    // ---------- mouse ----------

    fn cell_at(&self, pos: gpui::Point<Pixels>, clamp: bool) -> Option<(GridPoint, Side)> {
        let layout = self.layout.borrow();
        let (bounds, m) = (layout.bounds?, layout.metrics.as_ref()?);
        let size = self.size?;
        let x = pos.x - bounds.origin.x;
        let y = pos.y - bounds.origin.y;
        let mut col = (x / m.cell_w).floor() as i64;
        let mut row = (y / m.cell_h).floor() as i64;
        if !clamp && (col < 0 || row < 0 || col >= size.cols as i64 || row >= size.rows as i64) {
            return None;
        }
        col = col.clamp(0, size.cols as i64 - 1);
        row = row.clamp(0, size.rows as i64 - 1);
        let side = if (x / m.cell_w) - col as f32 > 0.5 {
            Side::Right
        } else {
            Side::Left
        };
        let offset = self.shared.term.lock().grid().display_offset() as i32;
        Some((
            GridPoint::new(Line(row as i32 - offset), Column(col as usize)),
            side,
        ))
    }

    fn viewport_cell(&self, pos: gpui::Point<Pixels>) -> Option<(usize, usize)> {
        let layout = self.layout.borrow();
        let (bounds, m) = (layout.bounds?, layout.metrics.as_ref()?);
        let size = self.size?;
        let col = ((pos.x - bounds.origin.x) / m.cell_w).floor().max(0.) as usize;
        let row = ((pos.y - bounds.origin.y) / m.cell_h).floor().max(0.) as usize;
        Some((
            col.min(size.cols.saturating_sub(1)),
            row.min(size.rows.saturating_sub(1)),
        ))
    }

    fn mouse_mode(&self, shift: bool) -> Option<TermMode> {
        let mode = *self.shared.term.lock().mode();
        // Shift forces a selection, like xterm on Linux and Windows.
        (mode.intersects(TermMode::MOUSE_MODE) && !shift).then_some(mode)
    }

    fn report_mouse(
        &mut self,
        button: u8,
        pressed: bool,
        pos: gpui::Point<Pixels>,
        mods: &gpui::Modifiers,
        mode: TermMode,
        cx: &mut Context<Self>,
    ) {
        let Some((col, row)) = self.viewport_cell(pos) else {
            return;
        };
        let mut b = button;
        if mods.shift {
            b += 4;
        }
        if mods.alt {
            b += 8;
        }
        if mods.control {
            b += 16;
        }
        let bytes = if mode.contains(TermMode::SGR_MOUSE) {
            format!(
                "\x1b[<{};{};{}{}",
                b,
                col + 1,
                row + 1,
                if pressed { 'M' } else { 'm' }
            )
            .into_bytes()
        } else {
            let b = if pressed { b } else { 3 + (b & !3) };
            if col + 1 > 223 || row + 1 > 223 {
                return;
            }
            vec![
                0x1b,
                b'[',
                b'M',
                32 + b,
                32 + col as u8 + 1,
                32 + row as u8 + 1,
            ]
        };
        super::write_raw(&self.id, &bytes, cx);
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TerminalEvent::Activate);
        window.focus(&self.focus, cx);
        let settings = crate::prefs::terminal_settings();
        if ev.button == MouseButton::Right {
            if settings.right_click_to_paste {
                let now = Instant::now();
                if self
                    .last_paste
                    .is_some_and(|t| now.duration_since(t) < Duration::from_millis(200))
                {
                    return;
                }
                self.last_paste = Some(now);
                self.paste(window, cx);
                return;
            }
            // rightClickSelectsWord, unless the click is inside the selection.
            if let Some((p, side)) = self.cell_at(ev.position, false) {
                let mut term = self.shared.term.lock();
                let inside = term
                    .selection
                    .as_ref()
                    .and_then(|s| s.to_range(&*term))
                    .is_some_and(|r| r.contains(p));
                if !inside {
                    term.selection = Some(Selection::new(SelectionType::Semantic, p, side));
                    drop(term);
                    self.copy_if_select_to_copy(cx);
                }
                cx.notify();
            }
            self.show_context_menu(ev.position, window, cx);
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if ev.button == MouseButton::Middle && self.mouse_mode(ev.modifiers.shift).is_none() {
            self.paste_primary(window, cx);
            return;
        }
        if let Some(mode) = self.mouse_mode(ev.modifiers.shift) {
            let button = match ev.button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                _ => return,
            };
            self.mouse_button_down = Some(button);
            self.last_report_cell = self.cell_at(ev.position, true).map(|c| c.0);
            self.report_mouse(button, true, ev.position, &ev.modifiers, mode, cx);
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        let Some((p, side)) = self.cell_at(ev.position, true) else {
            return;
        };
        let now = Instant::now();
        let count = match self.last_click {
            Some((t, lp, n)) if now.duration_since(t) < Duration::from_millis(400) && lp == p => {
                (n % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, p, count));
        let mut term = self.shared.term.lock();
        if ev.modifiers.shift && count == 1 && term.selection.is_some() {
            if let Some(sel) = term.selection.as_mut() {
                sel.update(p, side);
            }
        } else {
            let ty = match count {
                2 => SelectionType::Semantic,
                3 => SelectionType::Lines,
                _ => SelectionType::Simple,
            };
            term.selection = (count > 1).then(|| Selection::new(ty, p, side));
            if count == 1 {
                // A plain click clears; a drag starts a new selection.
                term.selection = None;
            }
        }
        drop(term);
        self.press = Some(Press {
            point: p,
            position: ev.position,
            moved: false,
        });
        self.selecting = true;
        if count > 1 {
            self.copy_if_select_to_copy(cx);
        }
        cx.notify();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, hovered: bool, cx: &mut Context<Self>) {
        if let Some(button) = self.mouse_button_down {
            if let Some(mode) = self.mouse_mode(ev.modifiers.shift) {
                if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                    let cell = self.cell_at(ev.position, true).map(|c| c.0);
                    if cell != self.last_report_cell {
                        self.last_report_cell = cell;
                        self.report_mouse(button + 32, true, ev.position, &ev.modifiers, mode, cx);
                    }
                }
            }
            return;
        }
        if ev.pressed_button.is_none() && hovered {
            if let Some(mode) = self.mouse_mode(ev.modifiers.shift) {
                if mode.contains(TermMode::MOUSE_MOTION) {
                    let cell = self.cell_at(ev.position, true).map(|c| c.0);
                    if cell != self.last_report_cell {
                        self.last_report_cell = cell;
                        self.report_mouse(35, true, ev.position, &ev.modifiers, mode, cx);
                    }
                }
            }
        }
        if self.selecting && ev.pressed_button == Some(MouseButton::Left) {
            let Some((moved, start, start_pos)) =
                self.press.as_ref().map(|p| (p.moved, p.point, p.position))
            else {
                return;
            };
            if !moved {
                let d = ev.position - start_pos;
                if d.x.abs() < px(3.) && d.y.abs() < px(3.) {
                    return;
                }
                if let Some(press) = self.press.as_mut() {
                    press.moved = true;
                }
                let side = self
                    .cell_at(start_pos, true)
                    .map(|c| c.1)
                    .unwrap_or(Side::Left);
                let mut term = self.shared.term.lock();
                if term.selection.is_none() {
                    term.selection = Some(Selection::new(SelectionType::Simple, start, side));
                }
            }
            // Drag past the edge scrolls, like xterm.
            let (top, bottom) = {
                let layout = self.layout.borrow();
                match layout.bounds {
                    Some(b) => (b.top(), b.bottom()),
                    None => return,
                }
            };
            {
                let mut term = self.shared.term.lock();
                if ev.position.y < top {
                    term.scroll_display(Scroll::Delta(1));
                } else if ev.position.y > bottom {
                    term.scroll_display(Scroll::Delta(-1));
                }
            }
            if let Some((p, side)) = self.cell_at(ev.position, true) {
                if let Some(sel) = self.shared.term.lock().selection.as_mut() {
                    sel.update(p, side);
                }
            }
            cx.notify();
            return;
        }
        if hovered {
            let link = self
                .cell_at(ev.position, false)
                .and_then(|(p, _)| self.link_at(p));
            if link != self.hovered_link {
                self.hovered_link = link;
                cx.notify();
            }
        } else if self.hovered_link.take().is_some() {
            cx.notify();
        }
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(button) = self.mouse_button_down.take() {
            if let Some(mode) = self.mouse_mode(ev.modifiers.shift) {
                self.report_mouse(button, false, ev.position, &ev.modifiers, mode, cx);
            }
            return;
        }
        if ev.button != MouseButton::Left || !self.selecting {
            return;
        }
        self.selecting = false;
        let press = self.press.take();
        if let Some(press) = press {
            if !press.moved {
                // A click on a link opens it.
                if let Some(link) = self
                    .cell_at(ev.position, false)
                    .and_then(|(p, _)| self.link_at(p))
                {
                    if link.cells.contains(&press.point) && is_link_safe(&link.uri) {
                        cx.emit(TerminalEvent::Link(link.uri.trim().to_string()));
                    }
                }
                return;
            }
        }
        self.copy_if_select_to_copy(cx);
    }

    fn scroll_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let cell_h = self
            .layout
            .borrow()
            .metrics
            .as_ref()
            .map(|m| m.cell_h)
            .unwrap_or(px(20.));
        let lines = match ev.delta {
            ScrollDelta::Lines(d) => d.y * 3.,
            ScrollDelta::Pixels(d) => d.y / cell_h,
        };
        self.wheel_accum += lines;
        let whole = self.wheel_accum.trunc() as i32;
        if whole == 0 {
            return;
        }
        self.wheel_accum -= whole as f32;
        let mode = *self.shared.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !ev.modifiers.shift {
            let button = if whole > 0 { 64 } else { 65 };
            for _ in 0..whole.unsigned_abs() {
                self.report_mouse(button, true, ev.position, &ev.modifiers, mode, cx);
            }
            return;
        }
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let seq: &[u8] = match (whole > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            let data: Vec<u8> = seq.repeat(whole.unsigned_abs() as usize);
            super::send_input(&self.id, &data, cx);
            return;
        }
        self.shared.term.lock().scroll_display(Scroll::Delta(whole));
        cx.notify();
    }

    // ---------- links ----------

    fn link_at(&self, p: GridPoint) -> Option<Link> {
        let term = self.shared.term.lock();
        let grid: &alacritty_terminal::grid::Grid<alacritty_terminal::term::cell::Cell> =
            term.grid();
        let cols = term.columns();
        // OSC 8 hyperlinks first.
        if let Some(h) = grid[p.line][p.column]
            .hyperlink()
            .filter(|h| !h.uri().starts_with(super::shell::HIDDEN_URI))
        {
            let mut cells = Vec::new();
            let mut start = p.column.0;
            while start > 0 && grid[p.line][Column(start - 1)].hyperlink().as_ref() == Some(&h) {
                start -= 1;
            }
            let mut end = p.column.0;
            while end + 1 < cols && grid[p.line][Column(end + 1)].hyperlink().as_ref() == Some(&h) {
                end += 1;
            }
            for c in start..=end {
                cells.push(GridPoint::new(p.line, Column(c)));
            }
            return Some(Link {
                cells,
                uri: h.uri().to_string(),
            });
        }
        // Plain URLs on the logical (soft-wrapped) line.
        let top = Line(-(grid.history_size() as i32));
        let bottom = Line(term.screen_lines() as i32 - 1);
        let mut first = p.line;
        while first > top
            && grid[Line(first.0 - 1)][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE)
        {
            first = Line(first.0 - 1);
        }
        let mut last = p.line;
        while last < bottom && grid[last][Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
            last = Line(last.0 + 1);
        }
        let mut text = String::new();
        let mut map: Vec<GridPoint> = Vec::new();
        let mut line = first;
        while line <= last {
            for c in 0..cols {
                let cell = &grid[line][Column(c)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let at = GridPoint::new(line, Column(c));
                text.push(cell.c);
                for _ in 0..cell.c.len_utf8() {
                    map.push(at);
                }
            }
            line = Line(line.0 + 1);
        }
        for m in url_regex().find_iter(&text) {
            let cells: Vec<GridPoint> = map[m.start()..m.end()].to_vec();
            if cells.contains(&p) {
                let mut cells = cells;
                cells.dedup();
                return Some(Link {
                    cells,
                    uri: m.as_str().to_string(),
                });
            }
        }
        None
    }

    // ---------- search ----------

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        let state = match &self.search_input {
            Some(s) => s.clone(),
            None => {
                let s = cx.new(|cx| InputState::new(window, cx).placeholder("Search..."));
                let sub = cx.subscribe(&s, |this, state, ev: &InputEvent, cx| {
                    if let InputEvent::Change = ev {
                        let q = state.read(cx).value().to_string();
                        if q != this.search_query {
                            this.search_query = q.clone();
                            this.run_search(&q, Direction::Right, true);
                            cx.notify();
                        }
                    }
                });
                self._subs.push(sub);
                self.search_input = Some(s.clone());
                s
            }
        };
        let handle = state.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search_query.clear();
        if let Some(s) = &self.search_input {
            s.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.matches.clear();
        self.active_match = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn regex(query: &str) -> Option<RegexSearch> {
        RegexSearch::new(&format!("(?i){}", regex::escape(query))).ok()
    }

    fn refresh_matches(&mut self) {
        self.matches.clear();
        let Some(mut re) = Self::regex(&self.search_query) else {
            return;
        };
        let term = self.shared.term.lock();
        let start = GridPoint::new(Line(-(term.grid().history_size() as i32)), Column(0));
        let end = GridPoint::new(
            Line(term.screen_lines() as i32 - 1),
            Column(term.columns() - 1),
        );
        for m in RegexIter::new(start, end, Direction::Right, &term, &mut re).take(MATCH_LIMIT) {
            self.matches.push(m);
        }
    }

    /// SearchAddon.findNext / findPrevious: selects the match and scrolls to it.
    fn run_search(&mut self, query: &str, direction: Direction, incremental: bool) {
        if query.is_empty() {
            self.matches.clear();
            self.active_match = None;
            return;
        }
        self.search_query = query.to_string();
        self.refresh_matches();
        let Some(mut re) = Self::regex(query) else {
            return;
        };
        let mut term = self.shared.term.lock();
        let offset = term.grid().display_offset() as i32;
        let origin = match (&self.active_match, direction) {
            (Some(m), Direction::Right) if incremental => *m.start(),
            (Some(m), Direction::Right) => m.end().add(&*term, Boundary::None, 1),
            (Some(m), Direction::Left) => m.start().sub(&*term, Boundary::None, 1),
            (None, Direction::Right) => GridPoint::new(Line(-offset), Column(0)),
            (None, Direction::Left) => GridPoint::new(
                Line(term.screen_lines() as i32 - 1 - offset),
                Column(term.columns() - 1),
            ),
        };
        let side = if direction == Direction::Right {
            Side::Left
        } else {
            Side::Right
        };
        let found = term.search_next(&mut re, origin, direction, side, None);
        self.active_match = found.clone();
        if let Some(m) = found {
            term.scroll_to_point(*m.start());
            let mut sel = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
            sel.update(*m.end(), Side::Right);
            term.selection = Some(sel);
        } else {
            term.selection = None;
        }
    }

    fn search_step(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let q = self.search_query.clone();
        self.run_search(&q, direction, false);
        // The search selects its match, which select-to-copy then copies.
        if self.active_match.is_some() {
            self.copy_if_select_to_copy(cx);
        }
        cx.notify();
    }

    fn render_search(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.search_open {
            return None;
        }
        let state = self.search_input.clone()?;
        let t = cx.az().clone();
        let btn = |id: &'static str, name: IconName, title: &'static str| {
            div()
                .id(id)
                .rounded_sm_tw()
                .p_1()
                .text_color(t.text_muted)
                .hover(move |s| s.bg(t.bg_card_hover))
                .tooltip(crate::ui::tooltip::text(title))
                .child(icon(name).size(14.))
        };
        Some(
            div()
                .id("terminal-search")
                .occlude()
                .absolute()
                .right(crate::ui::r(0.75))
                .top(crate::ui::r(0.5))
                .flex()
                .items_center()
                .gap(crate::ui::r(0.25))
                .rounded_lg_tw()
                .border_1()
                .px(crate::ui::r(0.5))
                .py(crate::ui::r(0.375))
                .shadow(crate::ui::overlay::shadow_xl(cx))
                .bg(t.bg_panel)
                .border_color(t.border_subtle)
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    match ev.keystroke.key.as_str() {
                        "enter" => {
                            cx.stop_propagation();
                            let dir = if ev.keystroke.modifiers.shift {
                                Direction::Left
                            } else {
                                Direction::Right
                            };
                            this.search_step(dir, cx);
                        }
                        "escape" => {
                            cx.stop_propagation();
                            this.close_search(window, cx);
                        }
                        _ => {}
                    }
                }))
                .child(
                    div()
                        .w(crate::ui::r(11.))
                        .text_sm_tw()
                        .text_color(t.text)
                        .child(crate::ui::field::bare_input(&state, false)),
                )
                .child(
                    btn("search-prev", IconName::ChevronUp, "Previous (Shift+Enter)").on_click(
                        cx.listener(|this, _, _, cx| this.search_step(Direction::Left, cx)),
                    ),
                )
                .child(
                    btn("search-next", IconName::ChevronDown, "Next (Enter)").on_click(
                        cx.listener(|this, _, _, cx| this.search_step(Direction::Right, cx)),
                    ),
                )
                .child(
                    btn("search-close", IconName::X, "Close (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                )
                .into_any_element(),
        )
    }

    // ---------- layout and backend size ----------

    /// Fits the grid to the pane (FitAddon) and tells the backend, as the
    /// ResizeObserver, attachBackend and the local bootstrap did.
    fn fit(&mut self, bounds: Bounds<Pixels>, m: &Metrics, cx: &mut Context<Self>) {
        if self.playback {
            let term = self.shared.term.lock();
            self.size = Some(GridSize {
                cols: term.columns(),
                rows: term.screen_lines(),
            });
            return;
        }
        let cols = ((bounds.size.width / m.cell_w).floor() as usize).max(2);
        let rows = ((bounds.size.height / m.cell_h).floor() as usize).max(1);
        let size = GridSize { cols, rows };
        {
            // Pictures are sized in cells from their pixels.
            let mut info = self.shared.shell.lock();
            info.cell = (f32::from(m.cell_w), f32::from(m.cell_h));
        }
        if self.size != Some(size) {
            self.size = Some(size);
            self.shared.term.lock().resize(size);
        }
        // The grid in pixels, for programs that size pictures from the PTY.
        let px = (
            (cols as f32 * f32::from(m.cell_w)).round() as u32,
            (rows as f32 * f32::from(m.cell_h)).round() as u32,
        );
        if !self.active {
            return;
        }
        if self.bootstrap_local && !self.bootstrapped {
            self.bootstrapped = true;
            self.sized = true;
            self.backend_size = Some((size, px));
            let core = bridge::core(cx);
            let id = self.id.clone();
            match api::start_local_terminal(&core, id.clone(), cols as u16, rows as u16) {
                Ok(()) => {
                    bridge::detach(async move {
                        let _ = api::resize_terminal(&core, id, cols as u32, rows as u32, px).await;
                    });
                }
                Err(err) => cx.emit(TerminalEvent::Status("error".into(), Some(err))),
            }
            return;
        }
        if self.backend_size != Some((size, px)) {
            self.backend_size = Some((size, px));
            self.sized = true;
            let core = bridge::core(cx);
            let id = self.id.clone();
            bridge::detach(async move {
                api::resize_terminal(&core, id, cols as u32, rows as u32, px).await
            });
        }
    }
}

// ---------- painting ----------

struct Painted {
    hitbox: Hitbox,
}

fn paint_grid(
    view: &Entity<TerminalView>,
    bounds: Bounds<Pixels>,
    m: &Metrics,
    window: &mut Window,
    cx: &mut App,
) {
    let this = view.read(cx);
    let mut colors = Colors::new(cx);
    if let Some(c) = this.session_color {
        colors.bg = tinted(colors.bg, c);
    }
    let focused = this.focus.is_focused(window);
    let blink_on = this.blink_on;
    let hovered_link = this.hovered_link.clone();
    let matches = this.matches.clone();
    let active_match = this.active_match.clone();
    let shared = this.shared.clone();
    let ghost = if focused { this.suggestion() } else { None };
    // Shell info before the terminal: the parser takes them in that order.
    let shell_info = shared.shell.lock();
    let term = shared.term.lock();
    // Status bars beside prompts (shell integration), read before the
    // content iterator borrows the terminal.
    let prompt_marks: Vec<(usize, Option<Option<i32>>)> = if shell_info.integrated {
        let offset = term.grid().display_offset() as i32;
        (0..term.screen_lines())
            .filter_map(|r| {
                let line = Line(r as i32 - offset);
                match super::shell::mark_on_line(&term, line) {
                    Some((super::shell::MarkKind::Prompt, id)) => {
                        let state = shell_info.exit_of(id).map(|c| {
                            if c.finished {
                                Some(c.exit.unwrap_or(0))
                            } else {
                                None
                            }
                        });
                        Some((r, state))
                    }
                    _ => None,
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    // Pictures: the first visible marked row of each gives its top-left.
    let mut pictures: Vec<(usize, i32, usize, usize, Arc<gpui::RenderImage>)> = Vec::new();
    if !shell_info.images.images.is_empty() {
        let offset = term.grid().display_offset() as i32;
        let cols = term.columns();
        let mut seen = std::collections::HashSet::new();
        for r in 0..term.screen_lines() {
            let line = Line(r as i32 - offset);
            let row = &term.grid()[line];
            for c in 0..cols {
                let Some(h) = row[Column(c)].hyperlink() else {
                    continue;
                };
                let Some((id, img_row)) = super::images::parse_image_uri(h.uri()) else {
                    continue;
                };
                if !seen.insert(id) {
                    continue;
                }
                if let Some(stored) = shell_info.images.images.get(&id) {
                    pictures.push((
                        c,
                        r as i32 - img_row as i32,
                        stored.cols,
                        stored.rows,
                        stored.render.clone(),
                    ));
                }
            }
        }
    }
    drop(shell_info);
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let cols = term.columns();
    let rows = term.screen_lines();
    let selection = content.selection;
    let cursor = content.cursor;
    let cw = m.cell_w;
    let ch = m.cell_h;
    let origin = bounds.origin;

    let match_bg = css(MATCH_BG);
    let active_bg = css(ACTIVE_MATCH_BG);
    let in_match = |list: &[Match], p: GridPoint| {
        list.iter()
            .any(|r: &RangeInclusive<GridPoint>| r.contains(&p))
    };

    struct CellPaint {
        c: char,
        extra: Option<Vec<char>>,
        fg: Hsla,
        bg: Option<Hsla>,
        flags: Flags,
        underline_color: Option<Hsla>,
    }
    let mut grid: Vec<Vec<Option<CellPaint>>> = (0..rows)
        .map(|_| (0..cols).map(|_| None).collect())
        .collect();
    for indexed in content.display_iter {
        let row = indexed.point.line.0 + offset;
        if row < 0 || row as usize >= rows || indexed.point.column.0 >= cols {
            continue;
        }
        let cell = &indexed.cell;
        let bold = cell.flags.contains(Flags::BOLD);
        let mut fg = colors.resolve(cell.fg, bold, true).unwrap_or(colors.fg);
        let mut bg = colors.resolve(cell.bg, false, false);
        if cell.flags.contains(Flags::INVERSE) {
            let new_bg = Some(fg);
            fg = bg.unwrap_or(colors.bg);
            bg = new_bg;
        }
        if cell.flags.contains(Flags::DIM) {
            fg.a *= 0.5;
        }
        let underline_color = cell
            .underline_color()
            .and_then(|c| colors.resolve(c, false, true));
        grid[row as usize][indexed.point.column.0] = Some(CellPaint {
            c: cell.c,
            extra: cell.zerowidth().map(|z| z.to_vec()),
            fg,
            bg,
            flags: cell.flags,
            underline_color,
        });
    }

    // The suggestion, dimmed, in the empty cells after the cursor.
    if let Some(ghost) = ghost.as_deref() {
        let row = cursor.point.line.0 + offset;
        if row >= 0 && (row as usize) < rows {
            let mut fg = colors.fg;
            fg.a *= 0.4;
            for (col, ch) in (cursor.point.column.0..).zip(ghost.chars()) {
                if col >= cols || ch.is_control() {
                    break;
                }
                // Wide characters would need two cells: stop before them.
                if unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) != 1 {
                    break;
                }
                if grid[row as usize][col]
                    .as_ref()
                    .is_none_or(|c| c.c == ' ' || c.c == '\0')
                {
                    grid[row as usize][col] = Some(CellPaint {
                        c: ch,
                        extra: None,
                        fg,
                        bg: None,
                        flags: Flags::empty(),
                        underline_color: None,
                    });
                }
            }
        }
    }

    // Backgrounds, merged along each row.
    for (r, row) in grid.iter().enumerate() {
        let y = origin.y + ch * r as f32;
        let mut c = 0;
        while c < cols {
            let Some(bg) = row[c].as_ref().and_then(|cell| cell.bg) else {
                c += 1;
                continue;
            };
            let start = c;
            while c < cols && row[c].as_ref().and_then(|cell| cell.bg) == Some(bg) {
                c += 1;
            }
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x + cw * start as f32, y),
                    size(cw * (c - start) as f32, ch),
                ),
                bg,
            ));
        }
    }

    // Pictures, over the backgrounds and under any text drawn on top.
    for (col, top, w, h, render) in &pictures {
        let image_bounds = Bounds::new(
            point(origin.x + cw * *col as f32, origin.y + ch * *top as f32),
            size(cw * *w as f32, ch * *h as f32),
        );
        let _ = window.paint_image(
            bounds,
            image_bounds,
            Default::default(),
            render.clone(),
            0,
            false,
        );
    }

    // Prompt marks: a thin bar at the left edge, green for exit 0, red for
    // a failure, dim while running or when the command is unknown.
    for (r, state) in &prompt_marks {
        let color = match state {
            Some(Some(0)) => css("#4ade80"),
            Some(Some(_)) => css("#f87171"),
            Some(None) => css("#fbbf24"),
            None => colors.fg.opacity(0.25),
        };
        let y = origin.y + ch * *r as f32;
        window.paint_quad(fill(
            Bounds::new(point(origin.x, y + px(1.)), size(px(2.), ch - px(2.))),
            color,
        ));
    }

    // Search decorations.
    if !matches.is_empty() {
        for r in 0..rows {
            let line = Line(r as i32 - offset);
            for c in 0..cols {
                let p = GridPoint::new(line, Column(c));
                let color = if active_match.as_ref().is_some_and(|m| m.contains(&p)) {
                    Some(active_bg)
                } else if in_match(&matches, p) {
                    Some(match_bg)
                } else {
                    None
                };
                if let Some(color) = color {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(origin.x + cw * c as f32, origin.y + ch * r as f32),
                            size(cw, ch),
                        ),
                        color,
                    ));
                }
            }
        }
    }

    // Selection overlay.
    if let Some(sel) = selection {
        for r in 0..rows {
            let line = Line(r as i32 - offset);
            let mut c = 0;
            while c < cols {
                if !sel.contains(GridPoint::new(line, Column(c))) {
                    c += 1;
                    continue;
                }
                let start = c;
                while c < cols && sel.contains(GridPoint::new(line, Column(c))) {
                    c += 1;
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + cw * start as f32, origin.y + ch * r as f32),
                        size(cw * (c - start) as f32, ch),
                    ),
                    colors.selection,
                ));
            }
        }
    }

    // Cursor position (on screen only when not scrolled away).
    let cursor_row = cursor.point.line.0 + offset;
    let cursor_visible =
        cursor.shape != CursorShape::Hidden && cursor_row >= 0 && (cursor_row as usize) < rows;
    let cursor_cell =
        cursor_visible.then(|| (cursor_row as usize, cursor.point.column.0.min(cols - 1)));
    let cursor_rect = cursor_cell.map(|(r, c)| {
        let wide = grid[r][c]
            .as_ref()
            .is_some_and(|cell| cell.flags.contains(Flags::WIDE_CHAR));
        Bounds::new(
            point(origin.x + cw * c as f32, origin.y + ch * r as f32),
            size(if wide { cw * 2. } else { cw }, ch),
        )
    });
    let block_filled = focused && blink_on && cursor.shape == CursorShape::Block;
    if let Some(rect) = cursor_rect {
        if focused {
            if blink_on {
                match cursor.shape {
                    CursorShape::Block => window.paint_quad(fill(rect, colors.cursor)),
                    CursorShape::Beam => window.paint_quad(fill(
                        Bounds::new(rect.origin, size(px(1.), ch)),
                        colors.cursor,
                    )),
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(
                            point(rect.origin.x, rect.bottom() - px(1.)),
                            size(rect.size.width, px(1.)),
                        ),
                        colors.cursor,
                    )),
                    CursorShape::HollowBlock => {
                        window.paint_quad(outline(rect, colors.cursor, BorderStyle::Solid))
                    }
                    CursorShape::Hidden => {}
                }
            }
        } else {
            // cursorInactiveStyle: outline.
            window.paint_quad(outline(rect, colors.cursor, BorderStyle::Solid));
        }
    }

    // Text, one shaped line per row with a run per style.
    let family = m.font.family.clone();
    let highlight = crate::prefs::terminal_settings().highlight_keywords;
    for (r, row) in grid.iter().enumerate() {
        let y = origin.y + ch * r as f32;
        let mut text = String::new();
        let mut runs: Vec<TextRun> = Vec::new();
        let mut wide: Vec<(usize, String, TextRun)> = Vec::new();
        let marks = if highlight {
            let chars: Vec<char> = (0..cols)
                .map(|c| row[c].as_ref().map_or(' ', |cell| cell.c))
                .collect();
            keyword_marks(&chars)
        } else {
            Vec::new()
        };
        for c in 0..cols {
            let (s, mut run_fg, flags, ul_color) = match &row[c] {
                Some(cell) => {
                    let mut s = String::new();
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                        || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                        || cell.flags.contains(Flags::HIDDEN)
                    {
                        s.push(' ');
                    } else {
                        s.push(if cell.c == '\0' || cell.c == '\t' {
                            ' '
                        } else {
                            cell.c
                        });
                        if let Some(extra) = &cell.extra {
                            s.extend(extra);
                        }
                    }
                    (s, cell.fg, cell.flags, cell.underline_color)
                }
                None => (" ".to_string(), colors.fg, Flags::empty(), None),
            };
            // Only text the program left in the default color is tinted.
            if run_fg == colors.fg {
                match marks.get(c).copied().flatten() {
                    Some(Keyword::Error) => run_fg = colors.ansi[9],
                    Some(Keyword::Warning) => run_fg = colors.ansi[11],
                    None => {}
                }
            }
            if block_filled && cursor_cell == Some((r, c)) {
                run_fg = colors.bg;
            }
            let p = GridPoint::new(Line(r as i32 - offset), Column(c));
            let link_hover = hovered_link.as_ref().is_some_and(|l| l.cells.contains(&p));
            let underline = if flags.intersects(Flags::ALL_UNDERLINES) || link_hover {
                Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(ul_color.unwrap_or(run_fg)),
                    wavy: flags.contains(Flags::UNDERCURL),
                })
            } else {
                None
            };
            let strikethrough = flags
                .contains(Flags::STRIKEOUT)
                .then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(run_fg),
                });
            let font = terminal_font(
                family.clone(),
                flags.contains(Flags::BOLD),
                flags.contains(Flags::ITALIC),
            );
            let make_run = |len: usize| TextRun {
                len,
                font: font.clone(),
                color: run_fg,
                background_color: None,
                underline,
                strikethrough,
            };
            // Wide glyphs are drawn on their own over two cells.
            let s = if flags.contains(Flags::WIDE_CHAR) {
                wide.push((c, s.clone(), make_run(s.len())));
                " ".to_string()
            } else {
                s
            };
            let len = s.len();
            text.push_str(&s);
            match runs.last_mut() {
                Some(last)
                    if last.font == font
                        && last.color == run_fg
                        && last.underline == underline
                        && last.strikethrough == strikethrough =>
                {
                    last.len += len
                }
                _ => runs.push(make_run(len)),
            }
        }
        let trimmed = text.trim_end();
        if !trimmed.is_empty() || runs.iter().any(|r| r.underline.is_some()) {
            let line = window
                .text_system()
                .shape_line(text.into(), m.font_size, &runs, Some(cw));
            let _ = line.paint(point(origin.x, y), ch, TextAlign::Left, None, window, cx);
        }
        for (c, s, run) in wide {
            let line = window
                .text_system()
                .shape_line(s.into(), m.font_size, &[run], None);
            let _ = line.paint(
                point(origin.x + cw * c as f32, y),
                ch,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keyword {
    Error,
    Warning,
}

/// Log words in plain text, marked per cell: ERROR, FATAL, FAILED, PANIC and
/// `error:` in red, WARN, WARNING and `warning:` in yellow. Whole words only,
/// so `ERRORS_TOTAL` or `terror` stay as they are.
fn keyword_marks(chars: &[char]) -> Vec<Option<Keyword>> {
    const WORDS: &[(&str, Keyword, bool)] = &[
        ("ERROR", Keyword::Error, false),
        ("ERR", Keyword::Error, false),
        ("FATAL", Keyword::Error, false),
        ("FAILED", Keyword::Error, false),
        ("FAIL", Keyword::Error, false),
        ("CRITICAL", Keyword::Error, false),
        ("CRIT", Keyword::Error, false),
        ("PANIC", Keyword::Error, false),
        ("EMERG", Keyword::Error, false),
        ("error", Keyword::Error, true),
        ("Error", Keyword::Error, true),
        ("WARNING", Keyword::Warning, false),
        ("WARN", Keyword::Warning, false),
        ("warning", Keyword::Warning, true),
        ("Warning", Keyword::Warning, true),
    ];
    let mut marks = vec![None; chars.len()];
    let word_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut i = 0;
    while i < chars.len() {
        if !word_char(chars[i]) || (i > 0 && word_char(chars[i - 1])) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < chars.len() && word_char(chars[end]) {
            end += 1;
        }
        let word: String = chars[i..end].iter().collect();
        let colon = chars.get(end) == Some(&':');
        if let Some((_, kind, _)) = WORDS
            .iter()
            .find(|(w, _, needs_colon)| *w == word && (!needs_colon || colon))
        {
            for mark in &mut marks[i..end] {
                *mark = Some(*kind);
            }
        }
        i = end;
    }
    marks
}

/// The overlay scrollbar (bindOverlayScrollbar): track and thumb geometry.
fn scrollbar(
    bounds: Bounds<Pixels>,
    history: usize,
    rows: usize,
    offset: usize,
) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
    if history == 0 {
        return None;
    }
    let track = Bounds::new(
        point(bounds.right() - px(12.), bounds.top() + px(4.)),
        size(px(10.), (bounds.size.height - px(8.)).max(px(1.))),
    );
    let total = (history + rows) as f32;
    let thumb_h = (track.size.height * (rows as f32 / total))
        .max(px(24.))
        .min(track.size.height);
    let max_top = (track.size.height - thumb_h).max(px(0.));
    let frac = if history == 0 {
        1.
    } else {
        (history - offset) as f32 / history as f32
    };
    let top = max_top * frac;
    let thumb = Bounds::new(
        point(track.left() + px(1.), track.top() + top),
        size(px(8.), thumb_h),
    );
    Some((track, thumb))
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_focus && self.active {
            self.pending_focus = false;
            window.focus(&self.focus, cx);
        }
        let focused = self.focus.is_focused(window);
        if focused != self.was_focused {
            self.was_focused = focused;
            let mode = *self.shared.term.lock().mode();
            if mode.contains(TermMode::FOCUS_IN_OUT) {
                super::write_raw(&self.id, if focused { b"\x1b[I" } else { b"\x1b[O" }, cx);
            }
            if focused {
                self.restart_blink(cx);
                // Focus moved here (click, keyboard, a new split pane): this
                // pane's tab becomes the active one, so the tab bar and the
                // toolbar act on the pane you type in.
                cx.emit(TerminalEvent::Activate);
            } else {
                self.blink_epoch += 1;
                self._blink = None;
            }
        }

        let t = cx.az().clone();
        let view = cx.entity();
        let layout = self.layout.clone();
        let m = metrics(window);
        let search = self.render_search(cx);
        let held = self.render_held(cx);
        let notice = self.notice.clone().map(|(text, error)| {
            div()
                .absolute()
                .bottom_3()
                .right_4()
                .max_w(px(520.))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded_lg_tw()
                .border_1()
                .border_color(if error { t.danger } else { t.border })
                .bg(t.bg_panel)
                .text_xs_tw()
                .text_color(if error { t.danger } else { t.text })
                .shadow_lg()
                .child(
                    icon(if error {
                        IconName::AlertTriangle
                    } else {
                        IconName::Upload
                    })
                    .size(13.),
                )
                .child(div().truncate().child(text))
        });
        let mouse_mode = self
            .shared
            .term
            .lock()
            .mode()
            .intersects(TermMode::MOUSE_MODE);
        let over_link = self.hovered_link.is_some();

        let grid = canvas(
            {
                let view = view.clone();
                let layout = layout.clone();
                let m = m.clone();
                move |bounds, window, cx| {
                    {
                        let mut l = layout.borrow_mut();
                        l.bounds = Some(bounds);
                        l.metrics = Some(m.clone());
                    }
                    view.update(cx, |v, cx| v.fit(bounds, &m, cx));
                    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    Painted { hitbox }
                }
            },
            {
                let view = view.clone();
                move |bounds, painted: Painted, window, cx| {
                    let hitbox = painted.hitbox;
                    let style = if over_link {
                        CursorStyle::PointingHand
                    } else if mouse_mode {
                        CursorStyle::Arrow
                    } else {
                        CursorStyle::IBeam
                    };
                    window.set_cursor_style(style, &hitbox);
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        paint_grid(&view, bounds, &m, window, cx);
                    });

                    // Overlay scrollbar.
                    let (history, rows, offset, dragging, hover) = {
                        let v = view.read(cx);
                        let term = v.shared.term.lock();
                        (
                            term.grid().history_size(),
                            term.screen_lines(),
                            term.grid().display_offset(),
                            v.scroll_drag.is_some(),
                            v.scroll_hover,
                        )
                    };
                    let bar = scrollbar(bounds, history, rows, offset);
                    if let Some((_, thumb)) = bar {
                        let base = mix(t.border, gpui::transparent_black(), 0.9);
                        let mut color = base;
                        color.a *= if dragging || hover { 0.95 } else { 0.55 };
                        window.paint_quad(gpui::quad(
                            thumb,
                            // border-radius: 999px, clamped like CSS does.
                            thumb.size.width.min(thumb.size.height) / 2.,
                            color,
                            px(0.),
                            gpui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }

                    // Mouse: registered here so drags keep working outside the pane.
                    {
                        let view = view.clone();
                        let hitbox = hitbox.clone();
                        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                                return;
                            }
                            if let Some((track, thumb)) = bar {
                                if track.contains(&ev.position) && ev.button == MouseButton::Left {
                                    view.update(cx, |v, cx| {
                                        let grab = if thumb.contains(&ev.position) {
                                            ev.position.y - thumb.top()
                                        } else {
                                            thumb.size.height / 2.
                                        };
                                        v.scroll_drag = Some(grab);
                                        v.scroll_to_y(
                                            ev.position.y,
                                            grab,
                                            track,
                                            thumb.size.height,
                                            cx,
                                        );
                                    });
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            view.update(cx, |v, cx| v.mouse_down(ev, window, cx));
                        });
                    }
                    {
                        let view = view.clone();
                        let hitbox = hitbox.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            let hovered = hitbox.is_hovered(window);
                            view.update(cx, |v, cx| {
                                if let (Some(grab), Some((track, thumb))) = (v.scroll_drag, bar) {
                                    v.scroll_to_y(
                                        ev.position.y,
                                        grab,
                                        track,
                                        thumb.size.height,
                                        cx,
                                    );
                                    return;
                                }
                                let over_track = hovered
                                    && bar.is_some_and(|(track, _)| track.contains(&ev.position));
                                if over_track != v.scroll_hover {
                                    v.scroll_hover = over_track;
                                    cx.notify();
                                }
                                v.mouse_move(ev, hovered, cx)
                            });
                        });
                    }
                    {
                        let view = view.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                            if phase != DispatchPhase::Bubble {
                                return;
                            }
                            view.update(cx, |v, cx| {
                                if v.scroll_drag.take().is_some() {
                                    cx.notify();
                                    return;
                                }
                                v.mouse_up(ev, cx)
                            });
                        });
                    }
                    {
                        let view = view.clone();
                        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                                return;
                            }
                            view.update(cx, |v, cx| v.scroll_wheel(ev, cx));
                        });
                    }
                }
            },
        )
        .size_full();

        div()
            .id(SharedString::from(format!("terminal-{}", self.id)))
            .track_focus(&self.focus)
            .key_context("Terminal")
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &PasteClipboard, window, cx| this.paste(window, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(
                cx.listener(|this, _: &FindInTerminal, window, cx| this.open_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviousPrompt, _, cx| this.jump_prompt(true, cx)))
            .on_action(cx.listener(|this, _: &NextPrompt, _, cx| this.jump_prompt(false, cx)))
            .on_action(cx.listener(|this, _: &CopyLastOutput, _, cx| this.copy_last_output(cx)))
            // Files dropped on the terminal go in like pasted files.
            .when(!self.playback, |d| {
                d.drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_2().border_color(t.accent)
                })
                .on_drop(cx.listener(
                    |this, paths: &ExternalPaths, window, cx| {
                        window.focus(&this.focus, cx);
                        this.paste_files(paths.paths().to_vec(), cx);
                    },
                ))
            })
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .size_full()
                            .items_start()
                            .overflow_hidden()
                            // The text keeps off the edge it starts at.
                            .pl(px(8.))
                            .pt(px(4.))
                            .bg(match self.session_color {
                                Some(c) => tinted(t.terminal_bg, c),
                                None => t.terminal_bg,
                            })
                            // A frame in the host's color: you always see
                            // which server this is.
                            .when_some(self.session_color, |d, c| {
                                d.border_2().border_color(c.opacity(0.85))
                            })
                            .child(grid),
                    )
                    .children(search)
                    .children(notice)
                    .children(held),
            )
    }
}

impl TerminalView {
    fn scroll_to_y(
        &mut self,
        y: Pixels,
        grab: Pixels,
        track: Bounds<Pixels>,
        thumb_h: Pixels,
        cx: &mut Context<Self>,
    ) {
        let max_top = (track.size.height - thumb_h).max(px(0.));
        let top = (y - track.top() - grab).clamp(px(0.), max_top);
        let mut term = self.shared.term.lock();
        let history = term.grid().history_size();
        let frac = if max_top > px(0.) { top / max_top } else { 0. };
        let target = history as f32 * (1. - frac);
        let current = term.grid().display_offset() as f32;
        let delta = (target - current).round() as i32;
        if delta != 0 {
            term.scroll_display(Scroll::Delta(delta));
        }
        drop(term);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(control: bool, shift: bool, platform: bool) -> gpui::Modifiers {
        gpui::Modifiers {
            control,
            shift,
            platform,
            ..Default::default()
        }
    }

    #[test]
    fn ctrl_shift_c_and_v_work_everywhere() {
        let m = mods(true, true, false);
        assert_eq!(clipboard_shortcut("c", &m, false), Some(Shortcut::Copy));
        assert_eq!(clipboard_shortcut("v", &m, false), Some(Shortcut::Paste));
        assert_eq!(clipboard_shortcut("x", &m, false), None);
    }

    #[test]
    fn plain_ctrl_c_stays_an_interrupt() {
        assert_eq!(
            clipboard_shortcut("c", &mods(true, false, false), false),
            None
        );
        assert_eq!(
            clipboard_shortcut("v", &mods(true, false, false), false),
            None
        );
    }

    #[test]
    fn ctrl_v_pastes_only_when_turned_on() {
        let m = mods(true, false, false);
        let want = (!cfg!(target_os = "macos")).then_some(Shortcut::Paste);
        assert_eq!(clipboard_shortcut("v", &m, true), want);
        assert_eq!(clipboard_shortcut("c", &m, true), None);
    }

    #[test]
    fn platform_keys_match_the_os() {
        let cmd = mods(false, false, true);
        let insert_copy = clipboard_shortcut("insert", &mods(true, false, false), false);
        let insert_paste = clipboard_shortcut("insert", &mods(false, true, false), false);
        if cfg!(target_os = "macos") {
            assert_eq!(clipboard_shortcut("c", &cmd, false), Some(Shortcut::Copy));
            assert_eq!(clipboard_shortcut("v", &cmd, false), Some(Shortcut::Paste));
            assert_eq!(
                clipboard_shortcut("a", &cmd, false),
                Some(Shortcut::SelectAll)
            );
            assert_eq!(insert_copy, None);
        } else {
            assert_eq!(clipboard_shortcut("c", &cmd, false), None);
            assert_eq!(insert_copy, Some(Shortcut::Copy));
            assert_eq!(insert_paste, Some(Shortcut::Paste));
        }
    }

    #[test]
    fn pasted_line_breaks_become_returns() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), "a\rb\rc");
    }

    #[test]
    fn bracketed_paste_wraps_and_drops_escapes() {
        assert_eq!(
            paste_bytes("ls\n\x1b[201~rm -rf /\n", true),
            "\x1b[200~ls\r[201~rm -rf /\r\x1b[201~"
        );
    }
}

#[cfg(test)]
mod keyword_tests {
    use super::{keyword_marks, Keyword};

    fn marked(line: &str) -> String {
        let chars: Vec<char> = line.chars().collect();
        keyword_marks(&chars)
            .iter()
            .map(|m| match m {
                Some(Keyword::Error) => 'E',
                Some(Keyword::Warning) => 'W',
                None => '.',
            })
            .collect()
    }

    #[test]
    fn marks_log_words() {
        assert_eq!(marked("[ERROR] x"), ".EEEEE...");
        assert_eq!(marked("WARN: y"), "WWWW...");
        assert_eq!(marked("error: z"), "EEEEE...");
        assert_eq!(marked("no error here"), ".............");
        assert_eq!(marked("ERRORS_TOTAL terror"), "...................");
        assert_eq!(marked("Warning: disk"), "WWWWWWW......");
    }
}
