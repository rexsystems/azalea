//! "Ask before risky commands": Enter on a risky command, or a paste of
//! several lines, waits for a second yes on hosts that turned it on.

use std::collections::HashMap;

use azalea_core::risky::{risky, risky_after_prompt};
use parking_lot::Mutex;

/// Terminals of protected hosts: tab id to host name.
static PROTECTED: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub fn set_protected(map: HashMap<String, String>) {
    *PROTECTED.lock() = Some(map);
}

/// The protected hosts input to this terminal reaches, broadcast included.
pub fn protected_hosts(id: &str) -> Vec<String> {
    let lock = PROTECTED.lock();
    let Some(map) = lock.as_ref() else {
        return Vec::new();
    };
    let targets = super::broadcast_targets();
    let mut out: Vec<String> = if targets.iter().any(|t| t == id) {
        targets.iter().filter_map(|t| map.get(t).cloned()).collect()
    } else {
        map.get(id).cloned().into_iter().collect()
    };
    out.sort();
    out.dedup();
    out
}

/// Input that waits for a yes.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    /// What goes to the shell on a yes.
    pub data: String,
    /// The command, or the first lines of the paste.
    pub shown: String,
    pub why: String,
}

/// Enter: the command on the line, when it is risky. `typed` is the command
/// when the prompt is known, `row` the text of the row up to the cursor.
pub fn check_enter(typed: Option<&str>, row: &str) -> Option<(String, String)> {
    let (command, why) = match typed {
        Some(t) => (t.trim().to_string(), risky(t)?),
        None => risky_after_prompt(row)?,
    };
    Some((command, format!("This command {why}.")))
}

/// A paste: several lines, or one that would run by itself and is risky.
pub fn check_paste(text: &str, bracketed: bool) -> Option<(String, String)> {
    let runs_at_once = !bracketed && text.ends_with(['\n', '\r']);
    let body = text.trim_end_matches(['\n', '\r']);
    let lines: Vec<&str> = body.lines().collect();
    if lines.len() > 1 {
        let mut shown = lines.iter().take(6).copied().collect::<Vec<_>>().join("\n");
        if lines.len() > 6 {
            shown.push_str("\n…");
        }
        let mut why = format!("You are pasting {} lines.", lines.len());
        if let Some(r) = risky(body) {
            why.push_str(&format!(" One of them {r}."));
        }
        return Some((shown, why));
    }
    if runs_at_once {
        let why = risky(body)?;
        return Some((
            body.trim().to_string(),
            format!("It runs as soon as it is pasted, and {why}."),
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_uses_the_typed_command_when_known() {
        assert!(check_enter(Some("rm -rf /srv"), "").is_some());
        assert!(check_enter(Some("ls"), "root# rm -rf /srv").is_none());
        assert!(check_enter(None, "root@prod:~# rm -rf /srv").is_some());
    }

    #[test]
    fn pastes_of_several_lines_ask() {
        assert!(check_paste("ls\npwd\n", true).is_some());
        assert!(check_paste("ls\n", true).is_none());
        assert!(check_paste("ls\n", false).is_none());
        assert!(check_paste("reboot\n", false).is_some());
        // Waits at the prompt; Enter asks then.
        assert!(check_paste("reboot\n", true).is_none());
        let (shown, why) = check_paste("a\nb\nc\nd\ne\nf\nreboot", true).unwrap();
        assert!(shown.ends_with('…'));
        assert!(why.contains("7 lines") && why.contains("takes the server down"));
    }
}
