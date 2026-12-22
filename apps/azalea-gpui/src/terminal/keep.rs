//! Terminal text of saved workspaces: what was on screen comes back when the
//! workspace opens again. Sealed on disk with a key from the OS keychain.

use std::path::PathBuf;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};

use super::{share_tap::write_row, Listener};

/// Lines kept per terminal.
const LINES: usize = 2000;

/// The end of a terminal's history and its screen, with colors. None while a
/// full-screen program shows (its screen is not history) or when empty.
fn history(term: &Term<Listener>) -> Option<String> {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        return None;
    }
    let grid = term.grid();
    let cols = term.columns();
    let bottom = grid.cursor.point.line.0;
    let top = (-(grid.history_size() as i32)).max(bottom - LINES as i32 + 1);
    let mut out = String::new();
    let mut last = String::new();
    for l in top..=bottom {
        let row = &grid[Line(l)];
        write_row(row, cols, &mut out, &mut last);
        // Wrapped rows stay one line, to fit any width later.
        if l < bottom && !row[Column(cols - 1)].flags.contains(Flags::WRAPLINE) {
            out.push_str("\x1b[0m\r\n");
            last.clear();
        }
    }
    let plain = super::row_text(term, Line(bottom), true);
    (!(out.is_empty() || (top == bottom && plain.trim().is_empty()))).then_some(out)
}

fn path(workspace: &str, index: usize) -> Option<PathBuf> {
    let ok = !workspace.is_empty()
        && workspace
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then(|| {
        crate::kv::data_dir()
            .join("workspaces")
            .join(format!("{workspace}-{index}.sealed"))
    })
}

/// The text of a terminal now, ready for [`write`].
pub fn text_of(id: &str) -> Option<String> {
    history(&super::shared(id)?.term.lock())
}

/// Blocking: call off the UI thread.
pub fn write(workspace: &str, index: usize, text: &str) {
    let Some(path) = path(workspace, index) else {
        return;
    };
    let Ok(sealed) = azalea_core::keys::seal_local_text(text) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Through a second file, so a crash can't leave half of it.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, sealed).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Blocking: call off the UI thread.
pub fn read(workspace: &str, index: usize) -> Option<String> {
    let sealed = std::fs::read_to_string(path(workspace, index)?).ok()?;
    azalea_core::keys::open_local_text(&sealed).ok()
}

pub fn forget(workspace: &str) {
    let dir = crate::kv::data_dir().join("workspaces");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .strip_prefix(workspace)
            .is_some_and(|rest| rest.starts_with('-'))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn forget_all() {
    let _ = std::fs::remove_dir_all(crate::kv::data_dir().join("workspaces"));
}

/// Puts earlier text into a fresh terminal, above whatever comes next.
pub fn restore(id: &str, text: &str) {
    let Some(shared) = super::shared(id) else {
        return;
    };
    let mut parser = shared.parser.lock();
    let mut term = shared.term.lock();
    parser.advance(&mut *term, text.as_bytes());
    parser.advance(
        &mut *term,
        "\x1b[0m\r\n\x1b[2m─── from last time ───\x1b[0m\r\n".as_bytes(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::GridSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    fn term(cols: usize, text: &str) -> Term<Listener> {
        let mut t = Term::new(
            Config::default(),
            &GridSize { cols, rows: 4 },
            Listener { id: "t".into() },
        );
        Processor::<StdSyncHandler>::new().advance(&mut t, text.as_bytes());
        t
    }

    fn lines(t: &Term<Listener>) -> Vec<String> {
        (-(t.grid().history_size() as i32)..=t.grid().cursor.point.line.0)
            .map(|l| crate::terminal::row_text(t, Line(l), true))
            .collect()
    }

    #[test]
    fn comes_back_with_history_and_colors() {
        let text = "one\r\n\x1b[31mtwo\x1b[0m\r\nthree\r\nfour\r\nfive\r\n$ ";
        let t = term(20, text);
        let kept = history(&t).unwrap();
        assert!(kept.contains("\x1b[0;31;49mtwo"));
        assert_eq!(lines(&term(20, &kept)), lines(&t));
    }

    #[test]
    fn wrapped_lines_fit_another_width() {
        let kept = history(&term(5, "abcdefgh\r\nx")).unwrap();
        assert_eq!(lines(&term(20, &kept)), ["abcdefgh", "x"]);
    }

    #[test]
    fn nothing_from_full_screen_programs_or_empty_ones() {
        assert!(history(&term(10, "a\r\n\x1b[?1049h vim")).is_none());
        assert!(history(&term(10, "")).is_none());
    }

    #[test]
    fn odd_ids_never_become_paths() {
        assert!(path("../x", 0).is_none());
        assert!(path("", 0).is_none());
    }
}
