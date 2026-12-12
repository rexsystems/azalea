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
    ClipboardItem, Context, CursorStyle, DispatchPhase, Entity, EventEmitter, FocusHandle,
    Focusable, Font, FontFeatures, FontStyle, FontWeight, Hitbox, HitboxBehavior, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollDelta,
    ScrollEvent, SharedString, StrikethroughStyle, Task, TextAlign, TextRun, UnderlineStyle,
    Window,
};
use gpui_component::input::{InputEvent, InputState};

use super::{keys, palette, CommandRecorder, GridSize, TermShared};
use crate::{
    api, bridge,
    theme::{css, mix, parse_css_color, ActiveAz},
    ui::{
        icon::{icon, IconName},
        style::Tw,
    },
};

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
    /// onStatusChange from the terminal itself (a local shell that failed to start).
    Status(String, Option<String>),
    /// The pane was pressed (onMouseDownCapture: make it the active tab).
    Activate,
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
    /// Size last sent to the backend.
    backend_size: Option<GridSize>,
    pub active: bool,
    pub bootstrap_local: bool,
    /// Shows a recording: the grid keeps the recording's size and nothing
    /// goes to a backend.
    pub playback: bool,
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

/// A color from the palette the terminal was created with; 256 is the
/// foreground, 257 the background and 258 the cursor.
pub fn palette_color(theme: &str, index: usize, cx: &App) -> Hsla {
    let p = palette::palette(theme);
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
    fn new(theme: &str, cx: &App) -> Self {
        let p = palette::palette(theme);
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
    static FAMILY: RefCell<Option<SharedString>> = const { RefCell::new(None) };
}

fn font_family(window: &Window) -> SharedString {
    FAMILY.with(|f| {
        if let Some(name) = f.borrow().clone() {
            return name;
        }
        let installed = window.text_system().all_font_names();
        let name: SharedString = FONT_FAMILIES
            .iter()
            .find(|want| installed.iter().any(|have| have == *want))
            .map(|s| SharedString::from(*s))
            .unwrap_or_else(|| "JetBrains Mono".into());
        *f.borrow_mut() = Some(name.clone());
        name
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
    pub fn set_active(&mut self, active: bool) {
        if active && !self.active {
            self.pending_focus = true;
            self.backend_size = None;
        }
        self.active = active;
    }

    pub fn on_output(&mut self, cx: &mut Context<Self>) {
        if self.search_open && !self.search_query.is_empty() {
            self.refresh_matches();
        }
        cx.notify();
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
    fn send_data(&mut self, data: &[u8], cx: &mut Context<Self>) {
        let text = String::from_utf8_lossy(data).into_owned();
        let command = {
            let mut term = self.shared.term.lock();
            // scrollOnUserInput
            term.scroll_display(Scroll::Bottom);
            self.recorder.record(&term, &text)
        };
        if let Some(command) = command {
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

    fn copy_if_select_to_copy(&self, cx: &mut Context<Self>) {
        if crate::prefs::terminal_settings().select_to_copy {
            self.copy_selection(cx);
        }
    }

    /// pasteFromClipboard: term.paste(), which honors bracketed paste.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let prepared = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self
            .shared
            .term
            .lock()
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
        let data = if bracketed {
            // xterm strips ESC from bracketed pastes so a paste cannot end the bracket early.
            format!("\x1b[200~{}\x1b[201~", prepared.replace('\x1b', ""))
        } else {
            prepared
        };
        self.send_data(data.as_bytes(), cx);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed in the search box bubble through here; they belong to it.
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &ev.keystroke;
        let m = &k.modifiers;
        let key = k.key.to_ascii_lowercase();
        if m.control && m.shift && !m.alt && (key == "c" || key == "v") {
            cx.stop_propagation();
            if key == "v" {
                self.paste(window, cx);
            } else {
                self.copy_selection(cx);
            }
            return;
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
            // rightClickSelectsWord
            if let Some((p, side)) = self.cell_at(ev.position, false) {
                let mut term = self.shared.term.lock();
                term.selection = Some(Selection::new(SelectionType::Semantic, p, side));
                drop(term);
                self.copy_if_select_to_copy(cx);
                cx.notify();
            }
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
                        cx.open_url(link.uri.trim());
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
        if let Some(h) = grid[p.line][p.column].hyperlink() {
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
        if self.size != Some(size) {
            self.size = Some(size);
            self.shared.term.lock().resize(size);
        }
        if !self.active {
            return;
        }
        if self.bootstrap_local && !self.bootstrapped {
            self.bootstrapped = true;
            self.sized = true;
            self.backend_size = Some(size);
            let core = bridge::core(cx);
            let id = self.id.clone();
            match api::start_local_terminal(&core, id.clone(), cols as u16, rows as u16) {
                Ok(()) => {
                    bridge::detach(async move {
                        let _ = api::resize_terminal(&core, id, cols as u32, rows as u32).await;
                    });
                }
                Err(err) => cx.emit(TerminalEvent::Status("error".into(), Some(err))),
            }
            return;
        }
        if self.backend_size != Some(size) {
            self.backend_size = Some(size);
            self.sized = true;
            let core = bridge::core(cx);
            let id = self.id.clone();
            bridge::detach(async move {
                api::resize_terminal(&core, id, cols as u32, rows as u32).await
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
    let colors = Colors::new(&this.shared.theme, cx);
    let focused = this.focus.is_focused(window);
    let blink_on = this.blink_on;
    let hovered_link = this.hovered_link.clone();
    let matches = this.matches.clone();
    let active_match = this.active_match.clone();
    let shared = this.shared.clone();
    let term = shared.term.lock();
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
    for (r, row) in grid.iter().enumerate() {
        let y = origin.y + ch * r as f32;
        let mut text = String::new();
        let mut runs: Vec<TextRun> = Vec::new();
        let mut wide: Vec<(usize, String, TextRun)> = Vec::new();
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
                            .bg(t.terminal_bg)
                            .child(grid),
                    )
                    .children(search),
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
