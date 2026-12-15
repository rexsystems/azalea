//! tmux on the server: sessions that outlive the connection. A host can
//! attach to a named session on every connect (so a dropped Wi-Fi or a
//! closed laptop picks up exactly where it was), and the terminal toolbar
//! lists, attaches, renames and kills sessions over a side channel.

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{exec, sh_quote};

/// What the host's "Keep a tmux session" uses when no name is given.
pub const DEFAULT_SESSION: &str = "azalea";

/// A session name tmux accepts: no dots or colons (they address windows
/// and panes), trimmed, never empty.
pub fn clean_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if c == '.' || c == ':' || c.is_whitespace() {
                '-'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        DEFAULT_SESSION.to_string()
    } else {
        cleaned
    }
}

/// The line typed into a fresh shell to attach (or create) the session.
/// The leading space keeps it out of shell history; without tmux the shell
/// says so and stays usable.
pub fn attach_line(name: &str) -> String {
    let name = sh_quote(&clean_name(name));
    format!(
        " if command -v tmux >/dev/null 2>&1; then tmux new-session -A -s {name}; else echo 'Azalea: tmux is not installed on this server, staying in the plain shell.'; fi"
    )
}

/// The line that moves a terminal to another session: switch when already
/// inside tmux, attach otherwise.
pub fn switch_line(name: &str) -> String {
    let name = sh_quote(name);
    format!(
        " if [ -n \"$TMUX\" ]; then tmux switch-client -t {name}; else tmux attach-session -t {name}; fi"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxSession {
    pub name: String,
    pub windows: u32,
    /// Clients attached right now.
    pub attached: u32,
    /// Unix seconds.
    pub activity: i64,
    pub created: i64,
}

const LIST_FORMAT: &str =
    "#{session_name}\t#{session_windows}\t#{session_attached}\t#{session_activity}\t#{session_created}";

pub fn parse_list(out: &str) -> Vec<TmuxSession> {
    let mut list: Vec<TmuxSession> = out
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\t');
            let name = f.next()?.to_string();
            if name.is_empty() {
                return None;
            }
            let num = |s: Option<&str>| s.and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0);
            let windows = num(f.next()) as u32;
            let attached = num(f.next()) as u32;
            let activity = num(f.next());
            let created = num(f.next());
            Some(TmuxSession {
                name,
                windows,
                attached,
                activity,
                created,
            })
        })
        .collect();
    list.sort_by(|a, b| b.activity.cmp(&a.activity).then(a.name.cmp(&b.name)));
    list
}

/// What the server has: tmux missing, no server running yet, or sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    NotInstalled,
    Sessions(Vec<TmuxSession>),
}

pub async fn list(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<Listing> {
    let cmd = format!(
        "command -v tmux >/dev/null 2>&1 || {{ echo __AZ_NO_TMUX__; exit 0; }}; tmux list-sessions -F {} 2>/dev/null; true",
        sh_quote(LIST_FORMAT)
    );
    let (_, out, _) = exec(manager, sid, &cmd).await?;
    if out.contains("__AZ_NO_TMUX__") {
        return Ok(Listing::NotInstalled);
    }
    Ok(Listing::Sessions(parse_list(&out)))
}

async fn run(manager: &SharedSshSessionManager, sid: &str, cmd: String) -> anyhow::Result<()> {
    let (status, _, err) = exec(manager, sid, &cmd).await?;
    if status != 0 {
        let msg = err.lines().last().unwrap_or("").trim().to_string();
        anyhow::bail!(if msg.is_empty() {
            format!("tmux exited with {status}")
        } else {
            msg
        });
    }
    Ok(())
}

/// A new detached session, ready to attach.
pub async fn create(
    manager: &SharedSshSessionManager,
    sid: &str,
    name: &str,
) -> anyhow::Result<String> {
    let name = clean_name(name);
    run(
        manager,
        sid,
        format!("tmux new-session -d -s {}", sh_quote(&name)),
    )
    .await?;
    Ok(name)
}

pub async fn kill(manager: &SharedSshSessionManager, sid: &str, name: &str) -> anyhow::Result<()> {
    run(
        manager,
        sid,
        format!("tmux kill-session -t {}", sh_quote(&format!("={name}"))),
    )
    .await
}

pub async fn rename(
    manager: &SharedSshSessionManager,
    sid: &str,
    from: &str,
    to: &str,
) -> anyhow::Result<String> {
    let to = clean_name(to);
    run(
        manager,
        sid,
        format!(
            "tmux rename-session -t {} {}",
            sh_quote(&format!("={from}")),
            sh_quote(&to)
        ),
    )
    .await?;
    Ok(to)
}

/// Detaches every client of the session (it keeps running).
pub async fn detach(
    manager: &SharedSshSessionManager,
    sid: &str,
    name: &str,
) -> anyhow::Result<()> {
    run(
        manager,
        sid,
        format!("tmux detach-client -s {}", sh_quote(&format!("={name}"))),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("  "), "azalea");
        assert_eq!(clean_name("web.prod:1"), "web-prod-1");
        assert_eq!(clean_name("my work"), "my-work");
    }

    #[test]
    fn parses_list_newest_first() {
        let out = "main\t3\t1\t1700000100\t1690000000\nold\t1\t0\t1600000000\t1590000000\n\n";
        let l = parse_list(out);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].name, "main");
        assert_eq!((l[0].windows, l[0].attached), (3, 1));
        assert_eq!(l[1].name, "old");
    }

    #[test]
    fn attach_line_runs_in_sh() {
        // The line must be valid shell: run it where tmux is surely absent.
        let line = attach_line("x'y");
        assert!(line.starts_with(' '));
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&line)
            .env("PATH", "/nonexistent")
            .output();
        if let Ok(out) = out {
            assert!(String::from_utf8_lossy(&out.stdout).contains("not installed"));
        }
    }
}
