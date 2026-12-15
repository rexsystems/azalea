//! Shell integration: what the shell tells the terminal about itself.
//!
//! alacritty's parser drops the OSC sequences it doesn't know, so a small
//! scanner runs over the output first and picks out:
//!
//! - OSC 7 (`file://host/path`) and OSC 1337 `CurrentDir=`: the working
//!   directory, for new splits/tabs and the file browser.
//! - OSC 133 (FinalTerm / VS Code / iTerm marks): `A` prompt start, `B`
//!   command start, `C` output start, `D;exit` command done.
//!
//! The output is fed to the parser up to each sequence, so a mark lands at
//! the exact cursor position it was sent at. Marks are tied to cells, not to
//! line numbers: the first character printed after `A` (and after `C`)
//! carries a hidden hyperlink (`azalea-mark:A:7`). Cells move with the
//! scrollback, survive resizes and fall off the top with their lines, so the
//! marks are always where the text is.

use std::{collections::HashMap, time::Instant};

use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{cell::Hyperlink, Term},
};

/// URI prefix of the hidden hyperlinks that mark prompts and output.
pub const MARK_URI: &str = "azalea-mark:";
/// Every hidden mark (prompts, pictures) starts with this; never a link.
pub const HIDDEN_URI: &str = "azalea-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    /// Start of a prompt.
    Prompt,
    /// Start of a command's output.
    Output,
}

/// Reads a mark off a cell's hyperlink uri.
pub fn parse_mark(uri: &str) -> Option<(MarkKind, u64)> {
    let rest = uri.strip_prefix(MARK_URI)?;
    let (kind, id) = rest.split_once(':')?;
    let kind = match kind {
        "A" => MarkKind::Prompt,
        "C" => MarkKind::Output,
        _ => return None,
    };
    Some((kind, id.parse().ok()?))
}

#[derive(Clone, Debug, Default)]
pub struct CommandInfo {
    pub started: Option<Instant>,
    pub exit: Option<i32>,
    pub finished: bool,
}

/// A command that ran (C) and finished (D).
#[derive(Clone, Debug)]
pub struct Finished {
    pub secs: f32,
    pub exit: Option<i32>,
}

pub struct ShellInfo {
    pub cwd: Option<String>,
    /// The shell sends OSC 133 marks.
    pub integrated: bool,
    next_id: u64,
    current: Option<u64>,
    pub commands: HashMap<u64, CommandInfo>,
    /// Finished commands not yet picked up by the UI.
    pub finished: Vec<Finished>,
    /// Pictures shown in this terminal.
    pub images: super::images::ImageStore,
    /// Cell size in pixels (kept up to date by the view), for sizing pictures.
    pub cell: (f32, f32),
    /// Answers for the program (kitty graphics replies).
    pub replies: Vec<u8>,
}

impl Default for ShellInfo {
    fn default() -> Self {
        Self {
            cwd: None,
            integrated: false,
            next_id: 0,
            current: None,
            commands: HashMap::new(),
            finished: Vec::new(),
            images: Default::default(),
            cell: (8., 16.),
            replies: Vec::new(),
        }
    }
}

impl ShellInfo {
    pub fn exit_of(&self, id: u64) -> Option<&CommandInfo> {
        self.commands.get(&id)
    }
}

// ---------- the scanner ----------

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
    /// DCS / SOS / PM / APC: until ST. DCS and APC bodies are kept
    /// (sixel, kitty graphics).
    Str,
    StrEsc,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum StrKind {
    #[default]
    Skip,
    Dcs,
    Apc,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Pending {
    #[default]
    None,
    /// A mark is set on the cursor; drop it after the next character.
    Printable,
    /// Inside a UTF-8 character: this many continuation bytes to go.
    InChar(u8),
}

#[derive(Default)]
pub struct Tap {
    state: State,
    buf: Vec<u8>,
    pending: Pending,
    str_kind: StrKind,
}

enum Action {
    Osc(Vec<u8>),
    Dcs(Vec<u8>),
    Apc(Vec<u8>),
    /// The marked character is written: stop marking.
    Unmark,
}

/// Big enough for an inline picture (OSC 1337 File=, sixel, kitty).
const OSC_MAX: usize = super::images::MAX_PAYLOAD;

impl Tap {
    /// Scans a chunk and returns where to stop the parser, and what to do
    /// there.
    fn scan(&mut self, bytes: &[u8]) -> Vec<(usize, Action)> {
        let mut out = Vec::new();
        for (i, &b) in bytes.iter().enumerate() {
            // The mark sits on the first character printed after it.
            match self.pending {
                Pending::InChar(n) => {
                    if (0x80..0xc0).contains(&b) {
                        if n <= 1 {
                            self.pending = Pending::None;
                            out.push((i + 1, Action::Unmark));
                        } else {
                            self.pending = Pending::InChar(n - 1);
                        }
                        continue;
                    }
                    // A broken character: give up on it.
                    self.pending = Pending::None;
                    out.push((i, Action::Unmark));
                }
                Pending::Printable if self.state == State::Ground => {
                    if (0x20..0x7f).contains(&b) {
                        self.pending = Pending::None;
                        out.push((i + 1, Action::Unmark));
                        continue;
                    }
                    let more = match b {
                        0xc0..=0xdf => 1,
                        0xe0..=0xef => 2,
                        0xf0..=0xf7 => 3,
                        _ => 0,
                    };
                    if more > 0 {
                        self.pending = Pending::InChar(more);
                        continue;
                    }
                }
                _ => {}
            }
            self.state = match (self.state, b) {
                (_, 0x18 | 0x1a) if !matches!(self.state, State::Osc | State::Str) => State::Ground,
                (State::Ground, 0x1b) => State::Esc,
                (State::Ground, _) => State::Ground,
                (State::Esc, b'[') => State::Csi,
                (State::Esc, b']') => {
                    self.buf.clear();
                    State::Osc
                }
                (State::Esc, b'P' | b'X' | b'^' | b'_') => {
                    self.buf.clear();
                    self.str_kind = match b {
                        b'P' => StrKind::Dcs,
                        b'_' => StrKind::Apc,
                        _ => StrKind::Skip,
                    };
                    State::Str
                }
                (State::Esc, 0x20..=0x2f) => State::Esc,
                (State::Esc, 0x1b) => State::Esc,
                (State::Esc, _) => State::Ground,
                (State::Csi, 0x40..=0x7e) => State::Ground,
                (State::Csi, 0x1b) => State::Esc,
                (State::Csi, _) => State::Csi,
                (State::Osc, 0x07) => {
                    out.push((i + 1, Action::Osc(std::mem::take(&mut self.buf))));
                    State::Ground
                }
                (State::Osc, 0x1b) => State::OscEsc,
                (State::Osc, _) => {
                    if self.buf.len() < OSC_MAX {
                        self.buf.push(b);
                    }
                    State::Osc
                }
                (State::OscEsc, b'\\') => {
                    out.push((i + 1, Action::Osc(std::mem::take(&mut self.buf))));
                    State::Ground
                }
                (State::OscEsc, b'[') => State::Csi,
                (State::OscEsc, b']') => {
                    self.buf.clear();
                    State::Osc
                }
                (State::OscEsc, _) => State::Ground,
                (State::Str, 0x1b) => State::StrEsc,
                (State::Str, _) => {
                    if self.str_kind != StrKind::Skip && self.buf.len() < OSC_MAX {
                        self.buf.push(b);
                    }
                    State::Str
                }
                (State::StrEsc, b'\\') => {
                    let body = std::mem::take(&mut self.buf);
                    match self.str_kind {
                        StrKind::Dcs => out.push((i + 1, Action::Dcs(body))),
                        StrKind::Apc => out.push((i + 1, Action::Apc(body))),
                        StrKind::Skip => {}
                    }
                    State::Ground
                }
                (State::StrEsc, _) => State::Str,
            };
        }
        out
    }
}

/// Feeds `bytes` to `advance` in pieces, handling the shell's sequences in
/// between. Returns true when something the UI shows changed (cwd, a
/// finished command).
pub fn feed<L, F>(
    tap: &mut Tap,
    info: &mut ShellInfo,
    term: &mut Term<L>,
    bytes: &[u8],
    mut advance: F,
) -> bool
where
    L: alacritty_terminal::event::EventListener,
    F: FnMut(&mut Term<L>, &[u8]),
{
    let actions = tap.scan(bytes);
    if actions.is_empty() {
        advance(term, bytes);
        return false;
    }
    let mut changed = false;
    let mut last = 0;
    for (at, action) in actions {
        if at > last {
            advance(term, &bytes[last..at]);
            last = at;
        }
        match action {
            Action::Unmark => unmark(term),
            Action::Osc(payload) => {
                if let Some(rest) = payload.strip_prefix(b"1337;File=") {
                    let rest = format!("File={}", String::from_utf8_lossy(rest));
                    let outcome = super::images::iterm(&rest, info.cell);
                    changed |= apply_image(info, term, outcome, &mut advance);
                } else {
                    changed |= handle_osc(tap, info, term, &payload);
                }
            }
            Action::Apc(body) => {
                if let Some(rest) = body.strip_prefix(b"G") {
                    let (outcome, reply) = super::images::kitty(&mut info.images, rest);
                    if let Some(reply) = reply {
                        info.replies.extend(reply.as_bytes());
                    }
                    changed |= apply_image(info, term, outcome, &mut advance);
                }
            }
            Action::Dcs(body) => {
                if let Some(pic) = super::images::sixel(&body) {
                    changed |=
                        apply_image(info, term, super::images::Outcome::Place(pic), &mut advance);
                }
            }
        }
    }
    if last < bytes.len() {
        advance(term, &bytes[last..]);
    }
    changed
}

/// Puts a picture at the cursor: marks the first cell of every row it
/// covers and moves the cursor below it, like a sixel terminal does.
fn apply_image<L, F>(
    info: &mut ShellInfo,
    term: &mut Term<L>,
    outcome: super::images::Outcome,
    advance: &mut F,
) -> bool
where
    L: alacritty_terminal::event::EventListener,
    F: FnMut(&mut Term<L>, &[u8]),
{
    use super::images::{Outcome, IMAGE_URI};
    let pic = match outcome {
        Outcome::Nothing => return false,
        Outcome::ClearAll => {
            info.images.clear();
            return true;
        }
        Outcome::Place(pic) => pic,
    };
    let (mut cols, mut rows) = pic.cells(info.cell);
    let col = term.grid().cursor.point.column;
    // Wider than what's left of the screen: shrink, keeping the shape.
    let room = term.columns().saturating_sub(col.0).max(1);
    if cols > room {
        rows = ((rows * room) as f32 / cols as f32).ceil().max(1.) as usize;
        cols = room;
    }
    let rows = rows.min(term.screen_lines().max(1) * 4);
    let id = info.images.insert(&pic, cols, rows);
    for r in 0..rows {
        let line = term.grid().cursor.point.line;
        let link = Hyperlink::new(
            Some(format!("azalea-img-{id}-{r}")),
            format!("{IMAGE_URI}{id}:{r}"),
        );
        term.grid_mut()[line][col].set_hyperlink(Some(link));
        advance(term, b"\n");
    }
    advance(term, b"\r");
    true
}

fn set_mark<L>(tap: &mut Tap, term: &mut Term<L>, kind: &str, id: u64) {
    let link = Hyperlink::new(
        Some(format!("azalea-{kind}-{id}")),
        format!("{MARK_URI}{kind}:{id}"),
    );
    term.grid_mut().cursor.template.set_hyperlink(Some(link));
    tap.pending = Pending::Printable;
}

fn unmark<L>(term: &mut Term<L>) {
    let template = &mut term.grid_mut().cursor.template;
    if template
        .hyperlink()
        .is_some_and(|h| h.uri().starts_with(MARK_URI))
    {
        template.set_hyperlink(None);
    }
}

fn handle_osc<L>(tap: &mut Tap, info: &mut ShellInfo, term: &mut Term<L>, payload: &[u8]) -> bool {
    let text = String::from_utf8_lossy(payload);
    let (code, rest) = text.split_once(';').unwrap_or((&text, ""));
    match code {
        "7" => {
            let cwd = parse_osc7(rest);
            if cwd.is_some() && cwd != info.cwd {
                info.cwd = cwd;
                return true;
            }
            false
        }
        "1337" => {
            if let Some(dir) = rest.strip_prefix("CurrentDir=") {
                if !dir.is_empty() && info.cwd.as_deref() != Some(dir) {
                    info.cwd = Some(dir.to_string());
                    return true;
                }
            }
            false
        }
        "133" | "633" => {
            info.integrated = true;
            // A mark that never got its character (an empty prompt) ends here.
            if tap.pending != Pending::None {
                tap.pending = Pending::None;
                unmark(term);
            }
            let mut parts = rest.split(';');
            match parts.next().unwrap_or("") {
                "A" => {
                    info.next_id += 1;
                    let id = info.next_id;
                    info.current = Some(id);
                    info.commands.insert(id, CommandInfo::default());
                    // Keep the table from growing forever: only the last
                    // few thousand prompts can still be on screen anyway.
                    if info.commands.len() > 4096 {
                        let cut = id.saturating_sub(4096);
                        info.commands.retain(|k, _| *k > cut);
                    }
                    set_mark(tap, term, "A", id);
                    false
                }
                "C" => {
                    if let Some(id) = info.current {
                        if let Some(c) = info.commands.get_mut(&id) {
                            c.started = Some(Instant::now());
                        }
                        set_mark(tap, term, "C", id);
                    }
                    false
                }
                "D" => {
                    let exit = parts.next().and_then(|e| e.trim().parse().ok());
                    let Some(id) = info.current else {
                        return false;
                    };
                    let Some(c) = info.commands.get_mut(&id) else {
                        return false;
                    };
                    if c.finished {
                        return false;
                    }
                    c.finished = true;
                    c.exit = exit;
                    if let Some(started) = c.started {
                        info.finished.push(Finished {
                            secs: started.elapsed().as_secs_f32(),
                            exit,
                        });
                        return true;
                    }
                    // Enter on an empty line: no command, no status mark.
                    info.commands.remove(&id);
                    false
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// `file://host/some%20path` → `/some path`.
fn parse_osc7(rest: &str) -> Option<String> {
    let url = rest.trim();
    let path = if let Some(after) = url.strip_prefix("file://") {
        // Skip the host part.
        &after[after.find('/')?..]
    } else if url.starts_with('/') {
        url
    } else {
        return None;
    };
    let decoded = percent_decode(path);
    (!decoded.is_empty()).then_some(decoded)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------- reading marks back ----------

/// Every mark in the buffer, top to bottom: (line, kind, id).
pub fn marks<L>(term: &Term<L>) -> Vec<(Line, MarkKind, u64)> {
    let grid = term.grid();
    let top = -(grid.history_size() as i32);
    let bottom = term.screen_lines() as i32;
    let cols = term.columns();
    let mut out = Vec::new();
    for l in top..bottom {
        let line = Line(l);
        let row = &grid[line];
        let mut last: Option<(MarkKind, u64)> = None;
        for c in 0..cols {
            let Some(h) = row[Column(c)].hyperlink() else {
                continue;
            };
            if let Some(m) = parse_mark(h.uri()) {
                if last != Some(m) {
                    out.push((line, m.0, m.1));
                    last = Some(m);
                }
            }
        }
    }
    out
}

/// The mark on one line, if any.
pub fn mark_on_line<L>(term: &Term<L>, line: Line) -> Option<(MarkKind, u64)> {
    let grid = term.grid();
    let row = &grid[line];
    (0..term.columns()).find_map(|c| row[Column(c)].hyperlink().and_then(|h| parse_mark(h.uri())))
}

/// The text a finished command printed: from its output mark to the line
/// before the next prompt. None when it printed nothing we can find.
pub fn last_output<L>(term: &Term<L>, info: &ShellInfo) -> Option<String> {
    let all = marks(term);
    // The newest finished command that still has its output mark on screen.
    let (pos, &(line, _, id)) = all.iter().enumerate().rev().find(|(_, (_, kind, id))| {
        *kind == MarkKind::Output && info.exit_of(*id).is_some_and(|c| c.finished)
    })?;
    let end = all[pos + 1..]
        .iter()
        .find(|(_, kind, other)| *kind == MarkKind::Prompt && *other > id)
        .map(|(l, _, _)| Line(l.0 - 1))
        .unwrap_or(Line(term.screen_lines() as i32 - 1));
    if end < line {
        return None;
    }
    let text = term.bounds_to_string(
        Point::new(line, Column(0)),
        Point::new(end, Column(term.columns() - 1)),
    );
    let text = text.trim_end().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc7_paths() {
        assert_eq!(
            parse_osc7("file://box/home/al/my%20dir"),
            Some("/home/al/my dir".into())
        );
        assert_eq!(parse_osc7("file:///tmp"), Some("/tmp".into()));
        assert_eq!(parse_osc7("/var/log"), Some("/var/log".into()));
        assert_eq!(parse_osc7("http://x/y"), None);
    }

    #[test]
    fn scanner_finds_osc_with_both_terminators() {
        let mut tap = Tap::default();
        let acts = tap.scan(b"hi\x1b]7;file:///a\x07x\x1b]133;A\x1b\\$ ");
        let oscs: Vec<String> = acts
            .iter()
            .filter_map(|(_, a)| match a {
                Action::Osc(p) => Some(String::from_utf8_lossy(p).into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(oscs, vec!["7;file:///a", "133;A"]);
    }

    #[test]
    fn scanner_survives_split_chunks() {
        let mut tap = Tap::default();
        assert!(tap.scan(b"\x1b]7;file:///sp").is_empty());
        let acts = tap.scan(b"lit\x07");
        assert!(matches!(&acts[0].1, Action::Osc(p) if p == b"7;file:///split"));
    }

    #[test]
    fn mark_unsets_after_one_char() {
        let mut tap = Tap {
            pending: Pending::Printable,
            ..Default::default()
        };
        let acts = tap.scan("\x1b[32mé$".as_bytes());
        // ESC[32m is skipped, é is two bytes, so the mark ends after byte 7.
        assert!(matches!(acts.as_slice(), [(7, Action::Unmark)]));
    }

    #[test]
    fn marks_land_on_prompt_and_output() {
        use alacritty_terminal::{
            event::VoidListener,
            term::Config,
            vte::ansi::{Processor, StdSyncHandler},
        };
        let mut term = Term::new(
            Config::default(),
            &crate::terminal::GridSize { cols: 40, rows: 10 },
            VoidListener,
        );
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut tap = Tap::default();
        let mut info = ShellInfo::default();
        let stream = b"\x1b]7;file://box/srv/app\x07\x1b]133;A\x07\x1b[32m$\x1b[0m \x1b]133;B\x07ls\r\n\x1b]133;C\x07a.txt\r\nb.txt\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ ";
        // Byte by byte too, so every sequence gets split.
        for chunk in stream.chunks(3) {
            feed(&mut tap, &mut info, &mut term, chunk, |t, c| {
                parser.advance(t, c)
            });
        }
        assert_eq!(info.cwd.as_deref(), Some("/srv/app"));
        let m = marks(&term);
        let kinds: Vec<MarkKind> = m.iter().map(|(_, k, _)| *k).collect();
        assert_eq!(
            kinds,
            vec![MarkKind::Prompt, MarkKind::Output, MarkKind::Prompt]
        );
        assert_eq!(m[0].0, Line(0));
        assert_eq!(m[1].0, Line(1));
        assert_eq!(m[2].0, Line(3));
        assert_eq!(info.exit_of(m[0].2).and_then(|c| c.exit), Some(2));
        assert_eq!(last_output(&term, &info).as_deref(), Some("a.txt\nb.txt"));
        // Only the first character carries the mark.
        assert!(term.grid()[Line(0)][Column(1)].hyperlink().is_none());
    }

    #[test]
    fn pictures_are_anchored_and_answered() {
        use alacritty_terminal::{
            event::VoidListener,
            term::Config,
            vte::ansi::{Processor, StdSyncHandler},
        };
        let mut term = Term::new(
            Config::default(),
            &crate::terminal::GridSize { cols: 40, rows: 10 },
            VoidListener,
        );
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut tap = Tap::default();
        let mut info = ShellInfo {
            cell: (10., 20.),
            ..Default::default()
        };
        // A 20×40 px red sixel (2 cols × 2 rows of 10×20 cells) after "ab",
        // then a kitty query, in odd-sized chunks.
        let mut stream = b"ab\x1bP0;1;0q\"1;1;20;40#1;2;100;0;0".to_vec();
        for band in 0..7 {
            if band > 0 {
                stream.push(b'-');
            }
            stream.extend(b"#1!20~");
        }
        stream.extend(b"\x1b\\x\x1b_Ga=q,i=5,s=1,v=1,f=24;AAAA\x1b\\");
        for chunk in stream.chunks(7) {
            feed(&mut tap, &mut info, &mut term, chunk, |t, c| {
                parser.advance(t, c)
            });
        }
        assert_eq!(info.images.images.len(), 1);
        let marks: Vec<(i32, usize, (u64, usize))> = (0..10)
            .flat_map(|l| (0..40).map(move |c| (l, c)))
            .filter_map(|(l, c)| {
                let h = term.grid()[Line(l)][Column(c)].hyperlink()?;
                super::super::images::parse_image_uri(h.uri()).map(|m| (l, c, m))
            })
            .collect();
        // 42 px tall (7 bands) at 20 px rows: 3 rows, anchored at column 2.
        assert_eq!(
            marks.iter().map(|m| (m.0, m.1, m.2 .1)).collect::<Vec<_>>(),
            vec![(0, 2, 0), (1, 2, 1), (2, 2, 2)]
        );
        // The text after the picture starts below it, at column 0.
        assert_eq!(term.grid()[Line(3)][Column(0)].c, 'x');
        assert_eq!(String::from_utf8_lossy(&info.replies), "\x1b_Gi=5;OK\x1b\\");
    }

    #[test]
    fn mark_uris_round_trip() {
        assert_eq!(parse_mark("azalea-mark:A:12"), Some((MarkKind::Prompt, 12)));
        assert_eq!(parse_mark("azalea-mark:C:3"), Some((MarkKind::Output, 3)));
        assert_eq!(parse_mark("https://x"), None);
    }
}
