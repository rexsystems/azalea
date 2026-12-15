//! Inline suggestions while typing at a prompt, like fish: the rest of a
//! command you ran before on this server shows dimmed after the cursor, and
//! → (or End) takes it, Alt+→ one word of it.
//!
//! What's typed is read back from the screen (the shell's own echo after
//! the prompt), so editing keys, history recall and completion all just
//! work. Sources, best first: commands run here through Azalea, the
//! server's own shell history (read once per connection), then a short list
//! of everyday commands.

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::{Term, TermMode};
use parking_lot::Mutex;

use crate::kv;

/// Commands kept per host.
const OWN_MAX: usize = 500;
/// Lines taken from the server's history.
const REMOTE_MAX: usize = 3000;

#[derive(Default)]
struct History {
    /// Oldest first.
    own: VecDeque<String>,
    /// Oldest first.
    remote: Vec<String>,
    loaded: bool,
    remote_loaded: bool,
}

#[derive(Default)]
struct Store {
    /// Session id → history key (a host id, or "local").
    bound: HashMap<String, String>,
    by_host: HashMap<String, History>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store() -> &'static Mutex<Store> {
    STORE.get_or_init(Default::default)
}

/// One small file per host in the app data folder (not in the settings
/// file, which is rewritten on every change).
fn file_for(host: &str) -> std::path::PathBuf {
    let safe: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    kv::data_dir().join("history").join(format!("{safe}.json"))
}

fn load_own(host: &str) -> VecDeque<String> {
    std::fs::read(file_for(host))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .into()
}

fn save_own(host: &str, list: &VecDeque<String>) {
    let path = file_for(host);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(raw) = serde_json::to_vec(list) {
        let _ = std::fs::write(path, raw);
    }
}

/// Ties a terminal to the history of its host.
pub fn bind(session_id: &str, host_key: &str) {
    let mut s = store().lock();
    s.bound.insert(session_id.to_string(), host_key.to_string());
    let h = s.by_host.entry(host_key.to_string()).or_default();
    if !h.loaded {
        h.loaded = true;
        h.own = load_own(host_key);
    }
}

pub fn unbind(session_id: &str) {
    store().lock().bound.remove(session_id);
}

/// Whether the server's history still needs reading for this host.
pub fn wants_remote(host_key: &str) -> bool {
    let mut s = store().lock();
    let h = s.by_host.entry(host_key.to_string()).or_default();
    if h.remote_loaded {
        return false;
    }
    h.remote_loaded = true;
    true
}

pub fn set_remote(host_key: &str, lines: Vec<String>) {
    let mut s = store().lock();
    let h = s.by_host.entry(host_key.to_string()).or_default();
    let skip = lines.len().saturating_sub(REMOTE_MAX);
    h.remote = lines.into_iter().skip(skip).collect();
}

/// A command run at a prompt in this terminal.
pub fn record(session_id: &str, command: &str) {
    // A leading space means "keep out of history" to bash and zsh.
    if command.starts_with(' ') || command.trim().is_empty() || command.len() > 1000 {
        return;
    }
    let command = command.trim().to_string();
    let mut s = store().lock();
    let Some(host) = s.bound.get(session_id).cloned() else {
        return;
    };
    let h = s.by_host.entry(host.clone()).or_default();
    h.own.retain(|c| c != &command);
    h.own.push_back(command);
    while h.own.len() > OWN_MAX {
        h.own.pop_front();
    }
    save_own(&host, &h.own);
}

/// Forgets every command Azalea kept (the servers' own history stays).
pub fn clear_all() {
    let mut s = store().lock();
    for h in s.by_host.values_mut() {
        h.own.clear();
    }
    let _ = std::fs::remove_dir_all(kv::data_dir().join("history"));
}

/// Everyday commands, for a fresh server.
const COMMON: &[&str] = &[
    "sudo apt update && sudo apt upgrade",
    "sudo systemctl status ",
    "sudo systemctl restart ",
    "sudo journalctl -u  -f",
    "journalctl -xe",
    "systemctl list-units --failed",
    "docker ps -a",
    "docker compose up -d",
    "docker compose logs -f",
    "docker compose down",
    "docker logs -f ",
    "docker exec -it  sh",
    "docker system prune",
    "git status",
    "git pull",
    "git log --oneline --graph",
    "git diff",
    "git checkout ",
    "git commit -m \"\"",
    "kubectl get pods -A",
    "kubectl logs -f ",
    "kubectl describe pod ",
    "df -h",
    "du -sh * | sort -h",
    "free -h",
    "htop",
    "top",
    "ls -la",
    "tail -f /var/log/syslog",
    "ps aux | grep ",
    "ss -tulpn",
    "ip a",
    "uname -a",
    "uptime",
    "nginx -t",
    "sudo nginx -s reload",
    "tmux new -A -s main",
    "tmux attach",
    "exit",
];

/// The best earlier command that starts with what's typed (and is longer).
pub fn complete(session_id: &str, typed: &str) -> Option<String> {
    if typed.trim().is_empty() || typed.len() > 400 {
        return None;
    }
    let s = store().lock();
    let host = s.bound.get(session_id)?;
    let h = s.by_host.get(host);
    let fits = |c: &&String| c.len() > typed.len() && c.starts_with(typed);
    if let Some(h) = h {
        let found = h
            .own
            .iter()
            .rev()
            .find(fits)
            .or_else(|| h.remote.iter().rev().find(fits));
        if let Some(c) = found {
            return Some(c[typed.len()..].to_string());
        }
    }
    // Everyday commands only once a few letters say what's meant.
    if typed.len() >= 2 {
        return COMMON
            .iter()
            .find(|c| c.len() > typed.len() && c.starts_with(typed))
            .map(|c| c[typed.len()..].to_string());
    }
    None
}

/// The first word of a suggestion (with the spaces before it), for Alt+→.
pub fn first_word(rest: &str) -> &str {
    let lead = rest.len() - rest.trim_start().len();
    let end = rest[lead..]
        .find(|c: char| c.is_whitespace() || c == '/')
        .map(|i| {
            // Take a slash along, like path completion.
            let i = lead + i;
            if rest[i..].starts_with('/') {
                i + 1
            } else {
                i
            }
        })
        .unwrap_or(rest.len());
    &rest[..end.max(lead + 1).min(rest.len())]
}

/// Reads bash, zsh (plain and extended) and fish history files, oldest
/// first, without duplicates (the last use wins).
pub fn parse_history(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut fish = false;
    for raw in text.lines() {
        let line = raw.trim_end();
        let cmd = if let Some(rest) = line.strip_prefix("- cmd: ") {
            fish = true;
            rest.replace("\\n", " ")
        } else if fish
            && (line.starts_with("  when:")
                || line.starts_with("  paths:")
                || line.starts_with("    - "))
        {
            continue;
        } else if line.starts_with(": ") && line.contains(';') {
            // zsh extended: ": 1700000000:0;command"
            line.split_once(';').map(|x| x.1).unwrap_or("").to_string()
        } else if line.starts_with('#') && line[1..].chars().all(|c| c.is_ascii_digit()) {
            // bash HISTTIMEFORMAT stamps.
            continue;
        } else {
            line.to_string()
        };
        let cmd = cmd.trim();
        if cmd.is_empty() || cmd.len() > 1000 || cmd.ends_with('\\') {
            continue;
        }
        out.push(cmd.to_string());
    }
    // Keep the last occurrence of each.
    let mut seen = std::collections::HashSet::new();
    let mut dedup: Vec<String> = out
        .into_iter()
        .rev()
        .filter(|c| seen.insert(c.clone()))
        .collect();
    dedup.reverse();
    dedup
}

/// The command that reads the server's history (tail of each file).
pub const REMOTE_HISTORY_COMMAND: &str = "for f in \"$HISTFILE\" ~/.bash_history ~/.zsh_history ~/.local/share/fish/fish_history; do [ -r \"$f\" ] && tail -n 3000 \"$f\"; done 2>/dev/null; true";

/// What's typed after the prompt, when the cursor sits at the end of it.
pub fn typed_after_prompt<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    prompt: &str,
    line: &str,
) -> Option<String> {
    if term.mode().contains(TermMode::ALT_SCREEN) || term.grid().display_offset() != 0 {
        return None;
    }
    // Nothing after the cursor on its row: we're appending.
    let cursor = term.grid().cursor.point;
    let row = &term.grid()[cursor.line];
    let cols = term.columns();
    if (cursor.column.0..cols).any(|c| {
        let ch = row[Column(c)].c;
        ch != ' ' && ch != '\0'
    }) {
        return None;
    }
    let typed = line.strip_prefix(prompt)?;
    (!typed.is_empty()).then(|| typed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_history_files() {
        let bash = "ls\n#1700000000\ngit status\nls\n";
        assert_eq!(parse_history(bash), vec!["git status", "ls"]);
        let zsh = ": 1700000000:0;docker ps\n: 1700000001:0;cd /srv\n";
        assert_eq!(parse_history(zsh), vec!["docker ps", "cd /srv"]);
        let fish = "- cmd: make test\n  when: 1700000000\n- cmd: ls\n  when: 1700000001\n  paths:\n    - /tmp\n";
        assert_eq!(parse_history(fish), vec!["make test", "ls"]);
    }

    #[test]
    fn suggests_newest_first() {
        bind("t1", "test-host");
        set_remote(
            "test-host",
            vec!["git push".into(), "git pull --rebase".into()],
        );
        assert_eq!(complete("t1", "git p").as_deref(), Some("ull --rebase"));
        record("t1", "git push origin main");
        assert_eq!(complete("t1", "git p").as_deref(), Some("ush origin main"));
        assert_eq!(complete("t1", "git push origin main"), None);
        assert_eq!(complete("t1", "dock").as_deref(), Some("er ps -a"));
        assert_eq!(complete("t1", "d"), None);
        record("t1", " secret --password x");
        assert!(wants_remote("test-host"));
        assert!(!wants_remote("test-host"));
        assert_eq!(complete("t1", " secret"), None);
        clear_all();
        assert_eq!(complete("t1", "git p").as_deref(), Some("ull --rebase"));
        unbind("t1");
    }

    #[test]
    fn words() {
        assert_eq!(first_word("ull --rebase"), "ull");
        assert_eq!(first_word(" --rebase"), " --rebase");
        assert_eq!(first_word("var/log/syslog"), "var/");
    }
}
