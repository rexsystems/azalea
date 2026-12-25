//! What AppState does with shell integration (see `terminal::shell`): it
//! keeps each terminal's working directory, opens new panes and tabs in the
//! same folder, and hears about finished commands.

use gpui::Context;

use crate::api;
use crate::app::AppState;

/// Single-quotes a path for a POSIX shell (fish accepts it too).
fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// [`quote`] for other modules (cd into a folder from the file manager).
pub fn quote_path(path: &str) -> String {
    quote(path)
}

impl AppState {
    /// The working directory the shell in `tab_id` last reported.
    pub fn tab_cwd(&self, tab_id: &str) -> Option<String> {
        self.shell_cwd.get(tab_id).cloned()
    }

    /// `~/src` instead of `/home/al/src`, for headers and tooltips.
    pub fn short_cwd(&self, tab_id: &str) -> Option<String> {
        let cwd = self.tab_cwd(tab_id)?;
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let homes: Vec<String> = if api::is_local_session(tab_id) {
            std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .ok()
                .into_iter()
                .collect()
        } else if tab.username == "root" {
            vec!["/root".into()]
        } else {
            vec![
                format!("/home/{}", tab.username),
                format!("/Users/{}", tab.username),
            ]
        };
        for home in homes.iter().filter(|h| !h.is_empty()) {
            if cwd == *home {
                return Some("~".into());
            }
            if let Some(rest) = cwd.strip_prefix(&format!("{home}/")) {
                return Some(format!("~/{rest}"));
            }
        }
        Some(cwd)
    }

    pub fn on_shell_event(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(shared) = crate::terminal::shared(tab_id) else {
            return;
        };
        let (cwd, finished) = {
            let mut info = shared.shell.lock();
            (info.cwd.clone(), std::mem::take(&mut info.finished))
        };
        if let Some(cwd) = cwd {
            self.shell_cwd.insert(tab_id.to_string(), cwd);
            // A pane opened "here": its shell is up, take it to the folder.
            if let Some(dir) = self.pending_cd.remove(tab_id) {
                self.send_cd(tab_id, &dir, cx);
            }
        }
        if !finished.is_empty() {
            self.on_commands_finished(tab_id, finished, cx);
        }
        cx.notify();
    }

    fn send_cd(&self, tab_id: &str, dir: &str, cx: &mut Context<Self>) {
        if self.shell_cwd.get(tab_id).map(String::as_str) == Some(dir) {
            return;
        }
        // The leading space keeps it out of bash/zsh history (ignorespace).
        let line = format!(" cd -- {} && clear\r", quote(dir));
        crate::terminal::write_raw(tab_id, line.as_bytes(), cx);
    }

    /// Opens `dir` in `new_tab` as soon as its shell reports in (or now,
    /// when it already has).
    pub fn cd_when_ready(&mut self, new_tab: &str, dir: String, cx: &mut Context<Self>) {
        if self.shell_cwd.contains_key(new_tab) {
            self.send_cd(new_tab, &dir, cx);
            return;
        }
        self.pending_cd.insert(new_tab.to_string(), dir);
        let id = new_tab.to_string();
        // A shell without the integration never reports: a prompt that stays
        // on screen says it is up, too.
        cx.spawn(async move |this, cx| {
            let mut before = None;
            for _ in 0..200 {
                let pause = std::time::Duration::from_millis(300);
                cx.background_executor().timer(pause).await;
                let now = crate::terminal::prompt_at_cursor(&id);
                let settled = now.is_some() && now == before;
                before = now;
                let done = this.update(cx, |this, cx| {
                    let there = this.tabs.iter().any(|t| t.id == id);
                    if !there || !this.pending_cd.contains_key(&id) {
                        return true;
                    }
                    if settled {
                        if let Some(dir) = this.pending_cd.remove(&id) {
                            this.send_cd(&id, &dir, cx);
                        }
                    }
                    settled
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The pane header's "+": another terminal on the same host, in the same
    /// folder, added to the grid.
    pub fn split_here(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id).cloned() else {
            return;
        };
        if self.split_members_of(tab_id).len() >= crate::app::split::MAX_SPLIT_PANES {
            self.set_status(
                format!(
                    "Split view shows up to {} terminals",
                    crate::app::split::MAX_SPLIT_PANES
                ),
                cx,
            );
            return;
        }
        self.active_tab_id = Some(tab_id.to_string());
        let cwd = self.tab_cwd(tab_id);
        if api::is_local_session(tab_id) {
            let anchor = tab_id.to_string();
            let sid = self.open_local_terminal(cx);
            self.join_split(&anchor, &sid, cx);
            if let Some(dir) = cwd {
                self.cd_when_ready(&sid, dir, cx);
            }
            return;
        }
        let Some(host) = self.hosts.iter().find(|h| h.id == tab.host_id).cloned() else {
            return;
        };
        if let Some(dir) = cwd {
            self.split_cd_for_host = Some((host.id.clone(), dir));
        }
        self.open_split_session(host, cx);
    }
}

/// Commands shorter than this don't notify. `azalea-notify-after` in kv
/// (seconds); 0 turns notifications off.
fn notify_after_secs() -> f32 {
    crate::kv::get("azalea-notify-after")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10.)
}

fn format_secs(secs: f32) -> String {
    let s = secs.round() as u64;
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

impl AppState {
    pub fn on_commands_finished(
        &mut self,
        tab_id: &str,
        finished: Vec<crate::terminal::shell::Finished>,
        cx: &mut Context<Self>,
    ) {
        let threshold = notify_after_secs();
        if threshold <= 0. {
            return;
        }
        let Some(done) = finished.iter().rev().find(|f| f.secs >= threshold) else {
            return;
        };
        let on_screen = self.viewing_terminal
            && (self.active_tab_id.as_deref() == Some(tab_id)
                || self.active_split_members().iter().any(|m| m == tab_id));
        if on_screen && self.window_active {
            return;
        }
        let ok = done.exit.unwrap_or(0) == 0;
        if !on_screen {
            self.tab_attention.insert(tab_id.to_string(), ok);
        }
        let title = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let headline = match done.exit {
            Some(code) if code != 0 => format!("Command failed (exit {code})"),
            _ => "Command finished".to_string(),
        };
        let body = format!("{title} · took {}", format_secs(done.secs));
        if !self.window_active {
            system_note(headline, body);
        } else {
            self.set_status(format!("{headline}: {body}"), cx);
        }
        cx.notify();
    }
}

/// A notification of the desktop, for when the user looks elsewhere.
pub fn system_note(title: impl Into<String>, body: impl Into<String>) {
    let (title, body) = (title.into(), body.into());
    // Off the UI thread: some platforms block while they deliver it.
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Azalea")
            .summary(&title)
            .body(&body)
            .show();
    });
}

/// Hooks that make bash, zsh and fish report their folder (OSC 7) and mark
/// prompts and commands (OSC 133).
const INTEGRATION_BASH: &str = r#"# Azalea shell integration (bash)
if [ -z "$__AZALEA_SI" ] && [ -n "$PS1" ]; then
  __AZALEA_SI=1
  __azalea_prompt() {
    local s=$?
    printf '\033]133;D;%s\007\033]7;file://%s%s\007' "$s" "${HOSTNAME:-}" "$PWD"
  }
  PROMPT_COMMAND="__azalea_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
  PS1='\[\033]133;A\007\]'"$PS1"'\[\033]133;B\007\]'
  PS0='\033]133;C\007'"${PS0:-}"
fi
"#;

const INTEGRATION_ZSH: &str = r#"# Azalea shell integration (zsh)
if [[ -z "$__AZALEA_SI" && -o interactive ]]; then
  __AZALEA_SI=1
  autoload -Uz add-zsh-hook
  __azalea_precmd() {
    local s=$?
    print -n "\e]133;D;$s\a\e]7;file://${HOST}${PWD}\a\e]133;A\a"
  }
  __azalea_preexec() { print -n "\e]133;C\a" }
  add-zsh-hook precmd __azalea_precmd
  add-zsh-hook preexec __azalea_preexec
fi
"#;

const INTEGRATION_FISH: &str = r#"# Azalea shell integration (fish)
if status is-interactive; and not set -q __AZALEA_SI
  set -g __AZALEA_SI 1
  function __azalea_prompt --on-event fish_prompt
    printf '\e]133;D;%s\a\e]7;file://%s%s\a\e]133;A\a' $status (hostname) $PWD
  end
  function __azalea_preexec --on-event fish_preexec
    printf '\e]133;C\a'
  end
end
"#;

/// A POSIX sh script that writes the hooks to ~/.config/azalea and sources
/// them from the user's shell config (once).
fn installer_script() -> String {
    format!(
        r#"set -e
d="$HOME/.config/azalea"; mkdir -p "$d"
cat > "$d/shell-integration.bash" <<'AZEOF'
{bash}AZEOF
cat > "$d/shell-integration.zsh" <<'AZEOF'
{zsh}AZEOF
mkdir -p "$HOME/.config/fish/conf.d"
cat > "$HOME/.config/fish/conf.d/azalea.fish" <<'AZEOF'
{fish}AZEOF
add() {{ grep -qs 'azalea/shell-integration' "$1" || printf '\n[ -f "$HOME/.config/azalea/shell-integration.%s" ] && . "$HOME/.config/azalea/shell-integration.%s"\n' "$2" "$2" >> "$1"; }}
add "$HOME/.bashrc" bash
[ -f "$HOME/.zshrc" ] || [ "$(basename "${{SHELL:-}}")" = zsh ] && add "$HOME/.zshrc" zsh
echo "Azalea shell integration installed. Open a new shell (or run: exec \$SHELL)."
"#,
        bash = INTEGRATION_BASH,
        zsh = INTEGRATION_ZSH,
        fish = INTEGRATION_FISH,
    )
}

impl AppState {
    /// Types the installer into the active terminal, without Enter, so you
    /// see what it runs before it runs.
    pub fn type_shell_integration_installer(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab_id.clone() else {
            return;
        };
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(installer_script());
        let line = format!(" echo {b64} | base64 -d | sh");
        crate::terminal::write_raw(&id, line.as_bytes(), cx);
        self.focus_active_terminal(cx);
        self.set_status(
            "Press Enter in the terminal to install shell integration on this machine",
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_secs(12.4), "12s");
        assert_eq!(format_secs(75.), "1m 15s");
        assert_eq!(format_secs(3725.), "1h 02m");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("/a b/it's"), "'/a b/it'\\''s'");
    }
}
