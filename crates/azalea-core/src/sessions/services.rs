//! systemd services on the server: what runs, what failed, and start, stop
//! and restart over a side channel. Logs open in a terminal.

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{exec, sh_quote};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    /// Without ".service".
    pub name: String,
    pub description: String,
    /// active, inactive, failed, activating…
    pub active: String,
    /// running, exited, dead, auto-restart…
    pub sub: String,
    /// enabled, disabled, static… Empty when systemd doesn't say.
    pub at_boot: String,
}

impl Service {
    /// Also a service that keeps crashing and being started again.
    pub fn failed(&self) -> bool {
        self.active == "failed" || self.sub == "auto-restart"
    }

    pub fn running(&self) -> bool {
        self.active == "active" && self.sub != "exited"
    }

    pub fn can_stop(&self) -> bool {
        self.active == "active" || self.active == "activating" || self.active == "reloading"
    }

    fn order(&self) -> u8 {
        if self.failed() {
            0
        } else if self.running() {
            1
        } else if self.active == "active" {
            2
        } else {
            3
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

impl Action {
    pub fn command(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    NotSystemd,
    /// Failed first, then running.
    Services(Vec<Service>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acted {
    Done,
    /// sudo wants a password: the line to run in a terminal instead.
    NeedsPassword(String),
}

const UNITS: &str = "__AZ_UNITS__";
const FILES: &str = "__AZ_FILES__";
const NONE: &str = "__AZ_NO_SYSTEMD__";
const NEEDS_PASSWORD: &str = "__AZ_SUDO__";
const DONE: &str = "__AZ_DONE__";
/// `exec` reports status 0 when the channel closes without one.
const DROPPED: &str = "The connection closed before the server answered. Try again.";

/// Wrapped in `sh -c` because the login shell may be fish.
pub fn list_command() -> String {
    let script = format!(
        "export LC_ALL=C SYSTEMD_COLORS=0; if ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then echo {NONE}; exit 0; fi; echo {FILES}; systemctl list-unit-files --type=service --no-legend --no-pager; echo {UNITS}; exec systemctl list-units --type=service --all --plain --no-legend --no-pager --full"
    );
    format!("sh -c {}", sh_quote(&script))
}

fn service_name(unit: &str) -> Option<&str> {
    // Templates ("getty@.service") are not services themselves.
    unit.strip_suffix(".service")
        .filter(|n| !n.is_empty() && !n.ends_with('@'))
}

pub fn parse_list(out: &str) -> Option<Listing> {
    let mut section = "";
    let mut at_boot = std::collections::HashMap::new();
    let mut list: Vec<Service> = Vec::new();
    for line in out.lines() {
        match line.trim() {
            NONE => return Some(Listing::NotSystemd),
            FILES => section = FILES,
            UNITS => section = UNITS,
            t if section == FILES => {
                let mut f = t.split_whitespace();
                if let (Some(name), Some(state)) = (f.next().and_then(service_name), f.next()) {
                    at_boot.insert(name.to_string(), state.to_string());
                }
            }
            t if section == UNITS => {
                let t = t.trim_start_matches(['●', '○', '×', '*']).trim_start();
                let mut rest = t;
                let mut field = || {
                    let s = rest.trim_start();
                    let end = s.find(char::is_whitespace).unwrap_or(s.len());
                    let (word, tail) = s.split_at(end);
                    rest = tail;
                    word
                };
                let (unit, load, active, sub) = (field(), field(), field(), field());
                let Some(name) = service_name(unit) else {
                    continue;
                };
                // Units only mentioned by others ("not-found").
                if load == "not-found" || sub.is_empty() {
                    continue;
                }
                list.push(Service {
                    name: name.to_string(),
                    description: rest.trim().to_string(),
                    active: active.to_string(),
                    sub: sub.to_string(),
                    at_boot: at_boot.remove(name).unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
    if section != UNITS {
        return None;
    }
    // Installed but not loaded: turned off, and startable from here.
    list.extend(
        at_boot
            .into_iter()
            .filter(|(_, state)| matches!(state.as_str(), "enabled" | "disabled"))
            .map(|(name, state)| Service {
                name,
                description: String::new(),
                active: "inactive".into(),
                sub: "dead".into(),
                at_boot: state,
            }),
    );
    list.sort_by(|a, b| a.order().cmp(&b.order()).then(a.name.cmp(&b.name)));
    Some(Listing::Services(list))
}

pub async fn list(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<Listing> {
    let (status, out, err) = exec(manager, sid, &list_command()).await?;
    match parse_list(&out) {
        Some(l) if status == 0 => Ok(l),
        _ if status != 0 && !err.trim().is_empty() => anyhow::bail!(err.trim().to_string()),
        _ => anyhow::bail!(DROPPED),
    }
}

fn unit(name: &str) -> String {
    sh_quote(&format!("{name}.service"))
}

pub fn action_command(name: &str, action: Action) -> String {
    let run = format!("systemctl {} {}", action.command(), unit(name));
    let script = format!(
        "export LC_ALL=C; if [ \"$(id -u)\" = 0 ]; then {run} && echo {DONE}; elif sudo -n true 2>/dev/null; then sudo -n {run} && echo {DONE}; else echo {NEEDS_PASSWORD}; fi"
    );
    format!("sh -c {}", sh_quote(&script))
}

/// For a terminal, where sudo can ask. The leading space keeps it out of
/// shell history.
pub fn action_line(name: &str, action: Action) -> String {
    format!(
        " sudo systemctl {} {} && systemctl --no-pager status {}",
        action.command(),
        unit(name),
        unit(name)
    )
}

pub async fn act(
    manager: &SharedSshSessionManager,
    sid: &str,
    name: &str,
    action: Action,
) -> anyhow::Result<Acted> {
    let (status, out, err) = exec(manager, sid, &action_command(name, action)).await?;
    if out.contains(NEEDS_PASSWORD) {
        return Ok(Acted::NeedsPassword(action_line(name, action)));
    }
    if out.contains(DONE) {
        return Ok(Acted::Done);
    }
    let why = err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string);
    match why {
        Some(why) => anyhow::bail!(why),
        None if status != 0 => {
            anyhow::bail!("systemctl {} failed ({status}).", action.command())
        }
        None => anyhow::bail!(DROPPED),
    }
}

/// Follows the service's log. Users outside the log groups go through sudo:
/// journalctl would show them nothing.
pub fn logs_line(name: &str) -> String {
    let run = format!("journalctl -u {} -n 200 -f", unit(name));
    let script = format!(
        "if [ \"$(id -u)\" = 0 ] || id -nG | grep -qwE \"adm|systemd-journal|wheel\"; then exec {run}; else exec sudo {run}; fi"
    );
    format!(" sh -c {}", sh_quote(&script))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "__AZ_FILES__\n\
        cron.service enabled enabled\n\
        getty@.service enabled enabled\n\
        nginx.service enabled enabled\n\
        rsync.service disabled enabled\n\
        systemd-udevd.service static -\n\
        __AZ_UNITS__\n\
        cron.service loaded active running Regular background program processing daemon\n\
        ghost.service not-found inactive dead ghost.service\n\
        getty@tty1.service loaded active running Getty on tty1\n\
        nginx.service loaded failed failed A high performance web server\n\
        ufw.service loaded active exited Uncomplicated firewall\n\
        worker.service loaded activating auto-restart Queue worker\n";

    #[test]
    fn failed_first_and_the_rest_in_order() {
        let Some(Listing::Services(l)) = parse_list(OUT) else {
            panic!("no services");
        };
        let names: Vec<_> = l.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            ["nginx", "worker", "cron", "getty@tty1", "ufw", "rsync"]
        );
        assert_eq!(l[0].description, "A high performance web server");
        assert_eq!(l[0].at_boot, "enabled");
        assert!(l[1].failed() && l[1].can_stop());
        assert!(l[2].running() && !l[4].running() && l[4].can_stop());
        assert_eq!(
            (l[5].active.as_str(), l[5].at_boot.as_str()),
            ("inactive", "disabled")
        );
    }

    #[test]
    fn no_systemd_and_a_cut_answer_are_different() {
        assert_eq!(parse_list("__AZ_NO_SYSTEMD__\n"), Some(Listing::NotSystemd));
        assert_eq!(parse_list(""), None);
        assert_eq!(parse_list("__AZ_FILES__\nnginx.service enabled\n"), None);
    }

    #[test]
    fn names_are_quoted() {
        assert!(action_line("a b", Action::Stop).contains("'a b.service'"));
        assert!(action_command("x", Action::Start).starts_with("sh -c "));
    }

    #[test]
    #[cfg(unix)]
    fn scripts_are_valid_sh() {
        for line in [
            list_command(),
            action_command("it's", Action::Restart),
            logs_line("it's"),
            action_line("it's", Action::Stop),
        ] {
            let ok = std::process::Command::new("sh")
                .args(["-n", "-c", &line])
                .status()
                .unwrap()
                .success();
            assert!(ok, "{line}");
        }
        // Here: whatever this machine has, the answer parses.
        let out = std::process::Command::new("sh")
            .args(["-c", &list_command()])
            .output()
            .unwrap();
        assert!(parse_list(&String::from_utf8_lossy(&out.stdout)).is_some());
    }
}
