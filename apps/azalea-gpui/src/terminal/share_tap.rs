//! The terminal side of live sharing: every chunk of output also goes,
//! sealed, to the share's stream; a viewer joining (or the terminal
//! resizing, or the stream falling behind) sends the whole screen.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use azalea_core::share::{Outgoing, ShareKey, KIND_META, KIND_OUTPUT, KIND_RESIZE, KIND_SNAPSHOT};
use parking_lot::Mutex;
use tokio::sync::mpsc;

struct Tap {
    key: ShareKey,
    tx: mpsc::Sender<Outgoing>,
    title: String,
    control: AtomicBool,
    /// The stream fell behind (or a viewer joined): send the whole screen.
    resync: AtomicBool,
    size: Mutex<(usize, usize)>,
}

static TAPS: OnceLock<Mutex<HashMap<String, Arc<Tap>>>> = OnceLock::new();

fn taps() -> &'static Mutex<HashMap<String, Arc<Tap>>> {
    TAPS.get_or_init(Default::default)
}

pub fn start(id: &str, key: ShareKey, tx: mpsc::Sender<Outgoing>, title: String, control: bool) {
    taps().lock().insert(
        id.to_string(),
        Arc::new(Tap {
            key,
            tx,
            title,
            control: AtomicBool::new(control),
            resync: AtomicBool::new(true),
            size: Mutex::new((0, 0)),
        }),
    );
}

pub fn stop(id: &str) {
    if let Some(tap) = taps().lock().remove(id) {
        let _ = tap.tx.try_send(Outgoing::Stop);
    }
}

pub fn set_control(id: &str, control: bool) {
    let tap = taps().lock().get(id).cloned();
    if let Some(tap) = tap {
        tap.control.store(control, Ordering::SeqCst);
        send_full(id);
    }
}

pub fn allows_input(id: &str) -> bool {
    taps()
        .lock()
        .get(id)
        .is_some_and(|t| t.control.load(Ordering::SeqCst))
}

/// Meta, size and the whole screen, now.
pub fn send_full(id: &str) {
    let Some(tap) = taps().lock().get(id).cloned() else {
        return;
    };
    tap.resync.store(false, Ordering::SeqCst);
    let Some((screen, cols, rows)) = snapshot(id) else {
        return;
    };
    *tap.size.lock() = (cols, rows);
    let meta = serde_json::json!({
        "title": tap.title,
        "control": tap.control.load(Ordering::SeqCst),
    })
    .to_string();
    let size = serde_json::json!({ "cols": cols, "rows": rows }).to_string();
    for (kind, body) in [
        (KIND_META, meta.as_bytes()),
        (KIND_RESIZE, size.as_bytes()),
        (KIND_SNAPSHOT, screen.as_slice()),
    ] {
        if tap
            .tx
            .try_send(Outgoing::Frame(tap.key.seal(kind, body)))
            .is_err()
        {
            tap.resync.store(true, Ordering::SeqCst);
            return;
        }
    }
}

/// Output from the backend, after the terminal took it.
pub fn on_output(id: &str, bytes: &[u8]) {
    let Some(tap) = taps().lock().get(id).cloned() else {
        return;
    };
    let size = super::shared(id).map(|s| {
        let term = s.term.lock();
        (term.columns(), term.screen_lines())
    });
    if tap.resync.load(Ordering::SeqCst) || size.is_some_and(|s| s != *tap.size.lock()) {
        // The screen already has this output in it.
        send_full(id);
        return;
    }
    if tap
        .tx
        .try_send(Outgoing::Frame(tap.key.seal(KIND_OUTPUT, bytes)))
        .is_err()
    {
        tap.resync.store(true, Ordering::SeqCst);
    }
}

fn sgr_color(c: Color, fg: bool, out: &mut String) {
    let base = if fg { 30 } else { 40 };
    match c {
        Color::Spec(rgb) => {
            let _ = write!(out, ";{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b);
        }
        Color::Indexed(i) => {
            let _ = write!(out, ";{};5;{}", base + 8, i);
        }
        Color::Named(n) => {
            let n = n as usize;
            let idx = match n {
                0..=15 => Some(n),
                // Dim colors: their normal ones.
                259..=266 => Some(n - 259),
                _ => None,
            };
            match idx {
                Some(i) if i < 8 => {
                    let _ = write!(out, ";{}", base + i);
                }
                Some(i) => {
                    let _ = write!(out, ";{}", base + 60 + i - 8);
                }
                None => {
                    let _ = write!(out, ";{}", base + 9);
                }
            }
        }
    }
}

/// One row with its colors and attributes. `last` is the style in effect.
pub(super) fn write_row(row: &Row<Cell>, cols: usize, out: &mut String, last: &mut String) {
    // Trailing blank cells with the default background are left out.
    let mut end = cols;
    while end > 0 {
        let cell = &row[Column(end - 1)];
        let blank = (cell.c == ' ' || cell.c == '\0')
            && cell.bg == Color::Named(NamedColor::Background)
            && !cell.flags.contains(Flags::INVERSE);
        if !blank {
            break;
        }
        end -= 1;
    }
    for c in 0..end {
        let cell = &row[Column(c)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let mut sgr = String::from("\x1b[0");
        let f = cell.flags;
        if f.contains(Flags::BOLD) {
            sgr.push_str(";1");
        }
        if f.contains(Flags::DIM) {
            sgr.push_str(";2");
        }
        if f.contains(Flags::ITALIC) {
            sgr.push_str(";3");
        }
        if f.intersects(Flags::ALL_UNDERLINES) {
            sgr.push_str(";4");
        }
        if f.contains(Flags::INVERSE) {
            sgr.push_str(";7");
        }
        if f.contains(Flags::STRIKEOUT) {
            sgr.push_str(";9");
        }
        sgr_color(cell.fg, true, &mut sgr);
        sgr_color(cell.bg, false, &mut sgr);
        sgr.push('m');
        if sgr != *last {
            out.push_str(&sgr);
            *last = sgr;
        }
        out.push(if cell.c == '\0' || f.contains(Flags::HIDDEN) {
            ' '
        } else {
            cell.c
        });
        if let Some(extra) = cell.zerowidth() {
            out.extend(extra);
        }
    }
}

/// The visible screen as escape sequences a fresh terminal can replay:
/// colors, attributes, the cursor and the input modes that change keys.
pub fn snapshot(id: &str) -> Option<(Vec<u8>, usize, usize)> {
    let shared = super::shared(id)?;
    let term = shared.term.lock();
    let (cols, rows) = (term.columns(), term.screen_lines());
    let grid = term.grid();
    let mut out = String::from("\x1b[0m\x1b[H\x1b[2J");
    let mut last = String::new();
    for r in 0..rows {
        let _ = write!(out, "\x1b[{};1H", r + 1);
        write_row(&grid[Line(r as i32)], cols, &mut out, &mut last);
    }
    out.push_str("\x1b[0m");
    let cursor = grid.cursor.point;
    let _ = write!(
        out,
        "\x1b[{};{}H",
        (cursor.line.0.max(0) as usize).min(rows - 1) + 1,
        cursor.column.0.min(cols - 1) + 1
    );
    let mode = *term.mode();
    if !mode.contains(TermMode::SHOW_CURSOR) {
        out.push_str("\x1b[?25l");
    }
    if mode.contains(TermMode::APP_CURSOR) {
        out.push_str("\x1b[?1h");
    }
    if mode.contains(TermMode::BRACKETED_PASTE) {
        out.push_str("\x1b[?2004h");
    }
    Some((out.into_bytes(), cols, rows))
}
