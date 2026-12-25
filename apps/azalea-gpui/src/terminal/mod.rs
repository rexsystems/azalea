//! The terminal (Terminal.tsx and lib/terminalInput.ts) on alacritty_terminal.
//!
//! Output from the backend is parsed on the backend thread, straight into the
//! session's [`Term`]; the UI thread only hears that a terminal has something
//! new to paint. Each tab owns a [`TerminalView`] that draws the grid and turns
//! keys and mouse input into bytes for the session.

pub mod agent;
pub mod guard;
pub mod images;
pub mod keep;
mod keys;
mod palette;
pub mod share_tap;
pub mod shell;
pub mod suggest;
mod view;

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
};

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Line},
    term::{cell::Flags, Config, Term, TermMode},
    vte::ansi::{Processor, Rgb, StdSyncHandler},
};
use futures::{channel::mpsc, StreamExt};
use gpui::{App, AppContext, ClipboardItem, Context, Entity};
use parking_lot::Mutex;

pub use view::{bind_keys, monospace_families, TerminalView};

use crate::{api, app::AppState, bridge, kv};

/// xterm's `scrollback: 8000`.
const SCROLLBACK: usize = 8000;

// ---------- sizes ----------

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

// ---------- the shared terminal ----------

/// Forwards what the terminal asks for (replies to the host, clipboard copies)
/// to the UI thread.
#[derive(Clone)]
pub struct Listener {
    id: String,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(_) | Event::ClipboardStore(..) | Event::ColorRequest(..) => {
                bridge::send_shell(bridge::ShellMsg::TermEvent(self.id.clone(), event));
            }
            // An agent rings when it is done or has a question.
            Event::Bell if agent::is_agent(&self.id) => {
                bridge::send_shell(bridge::ShellMsg::TermEvent(self.id.clone(), event));
            }
            _ => {}
        }
    }
}

pub struct TermShared {
    pub term: Mutex<Term<Listener>>,
    parser: Mutex<Processor<StdSyncHandler>>,
    /// Picks OSC 7 / OSC 133 out of the output (see [`shell`]).
    tap: Mutex<shell::Tap>,
    pub shell: Mutex<shell::ShellInfo>,
    /// Set when the shell reported something new (cwd, a finished command).
    pub shell_dirty: AtomicBool,
    dirty: AtomicBool,
    /// The xterm palette is read once, when the terminal is created.
    pub theme: String,
}

static TERMS: OnceLock<Mutex<HashMap<String, Arc<TermShared>>>> = OnceLock::new();

fn terms() -> &'static Mutex<HashMap<String, Arc<TermShared>>> {
    TERMS.get_or_init(Default::default)
}

pub fn shared(id: &str) -> Option<Arc<TermShared>> {
    terms().lock().get(id).cloned()
}

/// What stands before the cursor when that looks like a shell's prompt,
/// rather than a question ("Password:") or nothing.
pub fn prompt_at_cursor(id: &str) -> Option<String> {
    let shared = shared(id)?;
    let term = shared.term.lock();
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let cursor = term.grid().cursor.point;
    let line = row_text(&term, cursor.line, false);
    let prompt: String = line.chars().take(cursor.column.0).collect();
    let end = prompt.trim_end();
    (!end.is_empty() && !end.ends_with([':', '?', ']'])).then(|| prompt.clone())
}

fn create(id: &str, theme: &str) -> Arc<TermShared> {
    let config = Config {
        scrolling_history: SCROLLBACK,
        ..Default::default()
    };
    let term = Term::new(
        config,
        &GridSize { cols: 80, rows: 24 },
        Listener { id: id.to_string() },
    );
    let shared = Arc::new(TermShared {
        term: Mutex::new(term),
        parser: Mutex::new(Processor::new()),
        tap: Mutex::new(shell::Tap::default()),
        shell: Mutex::new(shell::ShellInfo::default()),
        shell_dirty: AtomicBool::new(false),
        dirty: AtomicBool::new(false),
        theme: theme.to_string(),
    });
    terms().lock().insert(id.to_string(), shared.clone());
    shared
}

fn remove(id: &str) {
    terms().lock().remove(id);
}

// ---------- AI context ----------

/// terminalContextRef in App.tsx: the last 8000 characters each session printed.
static CONTEXT: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn context_map() -> &'static Mutex<HashMap<String, String>> {
    CONTEXT.get_or_init(Default::default)
}

pub fn terminal_context(id: &str) -> String {
    context_map().lock().get(id).cloned().unwrap_or_default()
}

fn push_context(id: &str, bytes: &[u8]) {
    let chunk = String::from_utf8_lossy(bytes);
    let mut map = context_map().lock();
    let entry = map.entry(id.to_string()).or_default();
    entry.push_str(&chunk);
    let count = entry.chars().count();
    if count > 8000 {
        let cut = entry
            .char_indices()
            .nth(count - 8000)
            .map(|(i, _)| i)
            .unwrap_or(0);
        entry.drain(..cut);
    }
}

// ---------- output ----------

/// Feeds backend output into the session's terminal. Runs on the backend
/// thread. Returns true when the UI should be told to repaint.
pub fn feed(id: &str, bytes: &[u8]) -> bool {
    push_context(id, bytes);
    crate::ai_command::tap_output(id, bytes);
    let shown = crate::ai_command::through_veil(id, bytes);
    let bytes = shown.as_ref();
    let Some(shared) = shared(id) else {
        return false;
    };
    let replies = advance_shared(&shared, bytes);
    share_tap::on_output(id, bytes);
    if !replies.is_empty() {
        // Answers to the program (kitty graphics), like any terminal reply.
        let text = String::from_utf8_lossy(&replies).into_owned();
        bridge::send_shell(bridge::ShellMsg::TermEvent(
            id.to_string(),
            Event::PtyWrite(text),
        ));
    }
    !shared.dirty.swap(true, Ordering::AcqRel)
}

/// Parses output into the terminal, with the shell-integration sequences
/// handled at their exact place in the stream.
fn advance_shared(shared: &TermShared, bytes: &[u8]) -> Vec<u8> {
    let mut parser = shared.parser.lock();
    let mut tap = shared.tap.lock();
    let mut info = shared.shell.lock();
    let mut term = shared.term.lock();
    let changed = shell::feed(&mut tap, &mut info, &mut term, bytes, |term, chunk| {
        parser.advance(term, chunk)
    });
    if changed {
        shared.shell_dirty.store(true, Ordering::Release);
    }
    std::mem::take(&mut info.replies)
}

thread_local! {
    static VIEWS: std::cell::RefCell<HashMap<String, gpui::WeakEntity<TerminalView>>> =
        std::cell::RefCell::new(HashMap::new());
}

pub fn on_dirty(id: &str, cx: &mut App) {
    if let Some(shared) = shared(id) {
        shared.dirty.store(false, Ordering::Release);
    }
    let view = VIEWS.with(|v| v.borrow().get(id).cloned());
    if let Some(view) = view.and_then(|v| v.upgrade()) {
        view.update(cx, |view, cx| view.on_output(cx));
    }
}

pub fn on_event(id: &str, event: Event, cx: &mut App) {
    match event {
        Event::PtyWrite(text) => write_raw(id, text.as_bytes(), cx),
        Event::ClipboardStore(_, text) => {
            // parseOsc52: an empty copy is ignored.
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
        Event::ColorRequest(index, format) => {
            let Some(shared) = shared(id) else { return };
            let rgb = rgb_of(view::palette_color(&shared.theme, index, cx));
            let reply = format(rgb);
            write_raw(id, reply.as_bytes(), cx);
        }
        Event::Bell => bridge::dispatch("agent-bell", &serde_json::json!(id), cx),
        _ => {}
    }
}

pub(crate) fn rgb_of(c: gpui::Hsla) -> Rgb {
    let r = c.to_rgb();
    Rgb {
        r: (r.r * 255.).round() as u8,
        g: (r.g * 255.).round() as u8,
        b: (r.b * 255.).round() as u8,
    }
}

// ---------- input ----------

/// Writes go out one after another, in the order they were typed.
static WRITER: OnceLock<mpsc::UnboundedSender<(String, String)>> = OnceLock::new();

fn writer(cx: &App) -> &'static mpsc::UnboundedSender<(String, String)> {
    WRITER.get_or_init(|| {
        let (tx, mut rx) = mpsc::unbounded::<(String, String)>();
        let core = bridge::core(cx);
        azalea_core::host::async_runtime::spawn(async move {
            while let Some((id, data)) = rx.next().await {
                let _ = api::write_terminal(&core, id, data).await;
            }
        });
        tx
    })
}

/// `api.writeTerminal` for one session.
pub fn write_raw(id: &str, bytes: &[u8], cx: &App) {
    if is_replay(id) {
        return;
    }
    if bytes == b"\x03" {
        crate::ai_command::interrupted(id, cx);
    }
    let _ = writer(cx).unbounded_send((id.to_string(), crate::util::b64(bytes)));
}

static BROADCAST: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// setBroadcastTargets
pub fn set_broadcast_targets(ids: Vec<String>) {
    *BROADCAST.lock() = ids;
}

pub fn broadcast_targets() -> Vec<String> {
    BROADCAST.lock().clone()
}

/// sendTerminalInput: writes typed input to the session, and to the others
/// when broadcasting.
pub fn send_input(id: &str, data: &[u8], cx: &App) {
    write_raw(id, data, cx);
    let targets = broadcast_targets();
    if !targets.iter().any(|t| t == id) {
        return;
    }
    for target in targets.iter().filter(|t| t.as_str() != id) {
        write_raw(target, data, cx);
    }
}

/// getStoredLogTyped
pub fn log_typed() -> bool {
    kv::get("azalea-log-typed-commands").as_deref() != Some("0")
}

/// sendCommandToTerminal in App.tsx: runs a command and logs it.
pub fn send_command(id: &str, command: &str, source: &str, cx: &App) {
    write_raw(id, format!("{command}\n").as_bytes(), cx);
    if log_typed() {
        log_command(id, command, source, cx);
    }
}

/// insertTextToTerminal in App.tsx.
pub fn insert_text(id: &str, text: &str, cx: &App) {
    write_raw(id, text.as_bytes(), cx);
}

pub fn log_command(id: &str, command: &str, source: &str, cx: &App) {
    // What is typed to an agent is a message, not a command.
    if is_replay(id) || agent::is_agent(id) {
        return;
    }
    let core = bridge::core(cx);
    let (id, command, source) = (id.to_string(), command.to_string(), source.to_string());
    azalea_core::host::async_runtime::spawn(async move {
        let _ = api::log_session_command(&core, id, command, source).await;
    });
}

// ---------- typed command log ----------

pub(crate) fn row_text(term: &Term<Listener>, line: Line, trim: bool) -> String {
    let grid = term.grid();
    let row = &grid[line];
    let mut s = String::new();
    for col in 0..term.columns() {
        let cell = &row[Column(col)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        s.push(cell.c);
        if let Some(extra) = cell.zerowidth() {
            s.extend(extra);
        }
    }
    if trim {
        s.truncate(s.trim_end().len());
    }
    s
}

/// The logical line under the cursor, joining soft-wrapped rows.
pub(crate) fn cursor_line(term: &Term<Listener>) -> String {
    let mut line = term.grid().cursor.point.line;
    let top = Line(-(term.grid().history_size() as i32));
    let mut parts = vec![row_text(term, line, true)];
    while line > top {
        let prev = Line(line.0 - 1);
        let grid = term.grid();
        let last = &grid[prev][Column(term.columns() - 1)];
        if !last.flags.contains(Flags::WRAPLINE) {
            break;
        }
        parts.insert(0, row_text(term, prev, true));
        line = prev;
    }
    parts.concat()
}

/// createCommandRecorder: the prompt is captured at the first keystroke; at
/// Enter, whatever the shell echoed after it is the command.
#[derive(Default)]
pub struct CommandRecorder {
    prompt: Option<String>,
}

impl CommandRecorder {
    /// The prompt captured at the first keystroke of the line being typed.
    pub fn prompt(&self) -> Option<&str> {
        self.prompt.as_deref()
    }

    pub fn record(&mut self, term: &Term<Listener>, data: &str) -> Option<String> {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            self.prompt = None;
            return None;
        }
        if data == "\x03" || data == "\x04" {
            self.prompt = None;
            return None;
        }
        let enter = data.contains('\r');
        let Some(captured) = self.prompt.take() else {
            if enter {
                return None;
            }
            let cursor = term.grid().cursor.point;
            let line = row_text(term, cursor.line, false);
            let prompt: String = line.chars().take(cursor.column.0).collect();
            self.prompt = Some(prompt);
            return None;
        };
        if !enter {
            self.prompt = Some(captured);
            return None;
        }
        let line = cursor_line(term);
        let rest = line.strip_prefix(captured.as_str())?;
        // Leading spaces stay: they mean "not in history" to the shell.
        let command = rest.trim_end();
        (!command.trim().is_empty()).then(|| command.to_string())
    }
}

// ---------- playback ----------

/// Terminals that show a recording have ids with this prefix. They have no
/// backend: input and replies to the host go nowhere.
pub const REPLAY_PREFIX: &str = "replay:";

pub fn is_replay(id: &str) -> bool {
    id.starts_with(REPLAY_PREFIX)
}

fn replay_term(id: &str, cols: usize, rows: usize) -> Term<Listener> {
    let config = Config {
        scrolling_history: SCROLLBACK,
        ..Default::default()
    };
    Term::new(
        config,
        &GridSize {
            cols: cols.max(2),
            rows: rows.max(1),
        },
        Listener { id: id.to_string() },
    )
}

/// A read-only terminal of a fixed size for playing a recording.
pub fn mount_replay(id: &str, cols: usize, rows: usize, cx: &mut App) -> Entity<TerminalView> {
    let theme = crate::theme::current_theme_id(cx).as_str().to_string();
    let shared = create(id, &theme);
    *shared.term.lock() = replay_term(id, cols, rows);
    let id_owned = id.to_string();
    let view = cx.new(|cx| {
        let mut view = TerminalView::new(id_owned, shared, false, cx);
        view.playback = true;
        view
    });
    VIEWS.with(|v| v.borrow_mut().insert(id.to_string(), view.downgrade()));
    view
}

pub fn unmount_replay(id: &str) {
    VIEWS.with(|v| v.borrow_mut().remove(id));
    remove(id);
}

/// Clears a replay terminal back to an empty screen of the given size.
pub fn reset_replay(id: &str, cols: usize, rows: usize) {
    if let Some(shared) = shared(id) {
        *shared.parser.lock() = Processor::new();
        *shared.term.lock() = replay_term(id, cols, rows);
    }
}

pub fn resize_replay(id: &str, cols: usize, rows: usize) {
    if let Some(shared) = shared(id) {
        shared.term.lock().resize(GridSize {
            cols: cols.max(2),
            rows: rows.max(1),
        });
    }
}

/// Feeds recorded output into a replay terminal (no AI context, no taps).
pub fn feed_replay(id: &str, bytes: &[u8]) {
    if let Some(shared) = shared(id) {
        let mut parser = shared.parser.lock();
        let mut term = shared.term.lock();
        parser.advance(&mut *term, bytes);
    }
}

// ---------- AppState hooks ----------

impl AppState {
    /// The label color a tab's terminal wears, if its host has one and
    /// didn't turn it off.
    pub fn session_color_for(&self, tab_id: &str, cx: &App) -> Option<gpui::Hsla> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let host = self.hosts.iter().find(|h| h.id == tab.host_id)?;
        if host.options.color_session == Some(false) {
            return None;
        }
        crate::components::host_status::host_color(host, cx)
    }

    /// The name of a tab's host, when it asks before risky commands.
    pub fn protected_host(&self, tab_id: &str) -> Option<String> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        self.hosts
            .iter()
            .find(|h| h.id == tab.host_id && h.options.protect)
            .map(|h| h.name.clone())
    }

    fn sync_protected(&self) {
        guard::set_protected(
            self.tabs
                .iter()
                .filter_map(|t| Some((t.id.clone(), self.protected_host(&t.id)?)))
                .collect(),
        );
    }

    /// Runs `then` now, or after a yes when `command` is risky and would run
    /// on protected hosts (their names).
    pub fn ask_if_risky(
        &mut self,
        command: &str,
        hosts: Vec<String>,
        then: impl Fn(&mut Self, &mut gpui::Window, &mut Context<Self>) + 'static,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let why = if hosts.is_empty() {
            None
        } else {
            azalea_core::risky::risky(command)
        };
        let Some(why) = why else {
            then(self, window, cx);
            return;
        };
        let shown: String = command.chars().take(300).collect();
        self.confirm(
            crate::ui::overlay::Confirm::new(
                format!("Run this on {}?", hosts.join(", ")),
                format!("This command {why}:\n\n{shown}"),
            )
            .confirm_label("Run it")
            .danger(),
            then,
            cx,
        );
    }

    /// After hosts change (a color picked, turned off): every open terminal.
    pub fn sync_session_colors(&mut self, cx: &mut Context<Self>) {
        self.sync_protected();
        let views: Vec<(String, Entity<TerminalView>)> = self
            .terminal_views
            .iter()
            .map(|(id, v)| (id.clone(), v.clone()))
            .collect();
        for (id, view) in views {
            let color = self.session_color_for(&id, cx);
            view.update(cx, |v, cx| {
                if v.session_color != color {
                    v.session_color = color;
                    cx.notify();
                }
            });
        }
    }

    /// Mounts a terminal for a tab (TerminalView's mount effect).
    pub fn ensure_terminal(&mut self, id: &str, local: bool, cx: &mut Context<Self>) {
        if self.terminal_views.contains_key(id) {
            return;
        }
        let theme = crate::theme::current_theme_id(cx).as_str().to_string();
        let shared = shared(id).unwrap_or_else(|| create(id, &theme));
        // Suggestions come from this host's history ("local" for this computer).
        let host_key = if local {
            "local".to_string()
        } else {
            self.tabs
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.host_id.clone())
                .unwrap_or_else(|| id.to_string())
        };
        if !agent::is_agent(id) {
            suggest::bind(id, &host_key);
        }
        if local && suggest::wants_remote("local") {
            std::thread::spawn(|| {
                let Some(home) = dirs::home_dir() else {
                    return;
                };
                let mut text = String::new();
                for f in [
                    ".bash_history",
                    ".zsh_history",
                    ".local/share/fish/fish_history",
                ] {
                    if let Ok(bytes) = std::fs::read(home.join(f)) {
                        text.push_str(&String::from_utf8_lossy(&bytes));
                        text.push('\n');
                    }
                }
                suggest::set_remote("local", suggest::parse_history(&text));
            });
        }
        self.sync_protected();
        let id_owned = id.to_string();
        let session_color = self.session_color_for(id, cx);
        let view = cx.new(|cx| {
            let mut v = TerminalView::new(id_owned, shared, local, cx);
            v.session_color = session_color;
            v
        });
        VIEWS.with(|v| v.borrow_mut().insert(id.to_string(), view.downgrade()));
        let id_owned = id.to_string();
        cx.subscribe(
            &view,
            move |this, _, event: &view::TerminalEvent, cx| match event {
                view::TerminalEvent::Status(status, error) => {
                    this.on_terminal_view_status(&id_owned, status, error.clone(), cx)
                }
                view::TerminalEvent::Shell => this.on_shell_event(&id_owned, cx),
                view::TerminalEvent::Link(url) => this.open_terminal_link(&id_owned, url, cx),
                view::TerminalEvent::Activate => {
                    if agent::is_agent(&id_owned) {
                        return;
                    }
                    if this.active_tab_id.as_deref() != Some(id_owned.as_str()) {
                        this.active_tab_id = Some(id_owned.clone());
                        this.after_view_change(cx);
                        cx.notify();
                    }
                }
            },
        )
        .detach();
        self.terminal_views.insert(id.to_string(), view);
    }

    /// The terminal's unmount: dispose of it.
    pub fn drop_terminal(&mut self, id: &str, _cx: &mut Context<Self>) {
        self.terminal_views.remove(id);
        suggest::unbind(id);
        VIEWS.with(|v| v.borrow_mut().remove(id));
        remove(id);
    }

    /// `term.focus()` on the active terminal, on its next frame.
    pub fn focus_active_terminal(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab_id.clone() else {
            return;
        };
        if let Some(view) = self.terminal_views.get(&id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
    }
}
