//! Config files whose own program can say whether they are right: `nginx -t`
//! and its like. Known by where the file is.

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{exec, sh_quote, DENIED};

/// Where the programs are, also for users who don't have them in their PATH.
pub(super) const PATHS: &str = "PATH=$PATH:/usr/local/sbin:/usr/sbin:/sbin; export PATH;";

/// The program behind a config file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checker {
    /// What people call it.
    pub name: &'static str,
    /// Looks at the new text, in the file `$t`, before it replaces the old
    /// one: for files where a mistake would lock everybody out.
    pub(super) first: Option<&'static str>,
    /// Looks at the config as it is on the server.
    now: Option<String>,
    /// Makes a change count.
    pub apply: Option<Apply>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Apply {
    /// For a button.
    pub label: String,
    /// What to say once it is done.
    pub done: String,
    command: String,
}

/// What a program says about its config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub by: &'static str,
    pub ok: bool,
    pub said: String,
}

pub fn checker(path: &str) -> Option<Checker> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let under = |dir: &str| path.starts_with(dir);
    let quoted = sh_quote(path);
    let reload = |unit: &str| {
        Some(Apply {
            label: format!("Reload {unit}"),
            done: format!("{unit} was reloaded"),
            command: format!("systemctl reload-or-restart {unit}"),
        })
    };
    let simple = |name: &'static str, check: &str, unit: &str| {
        Some(Checker {
            name,
            first: None,
            now: Some(check.to_string()),
            apply: reload(unit),
        })
    };
    if under("/etc/nginx/") || under("/usr/local/etc/nginx/") {
        return simple("nginx", "nginx -t", "nginx");
    }
    if under("/etc/apache2/") {
        return simple("Apache", "apache2ctl configtest", "apache2");
    }
    if under("/etc/httpd/") {
        return simple("Apache", "apachectl configtest", "httpd");
    }
    if under("/etc/haproxy/") {
        return simple(
            "HAProxy",
            "haproxy -c -f /etc/haproxy/haproxy.cfg",
            "haproxy",
        );
    }
    if under("/etc/postfix/") {
        return simple("Postfix", "postfix check", "postfix");
    }
    if under("/etc/caddy/") {
        return simple(
            "Caddy",
            "caddy validate --adapter caddyfile --config /etc/caddy/Caddyfile",
            "caddy",
        );
    }
    if let Some(rest) = path.strip_prefix("/etc/php/") {
        let (version, rest) = rest.split_once('/')?;
        let plain = version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        return (plain && rest.starts_with("fpm/"))
            .then(|| {
                let unit = format!("php{version}-fpm");
                simple("PHP", &format!("php-fpm{version} -t"), &unit)
            })
            .flatten();
    }
    if path == "/etc/ssh/sshd_config" || under("/etc/ssh/sshd_config.d/") {
        return Some(Checker {
            name: "the SSH server",
            first: (path == "/etc/ssh/sshd_config").then_some("sshd -t -f \"$t\""),
            now: Some("sshd -t".into()),
            apply: Some(Apply {
                label: "Reload the SSH server".into(),
                done: "The SSH server was reloaded".into(),
                command: "systemctl reload ssh || systemctl reload sshd".into(),
            }),
        });
    }
    if path == "/etc/sudoers" || under("/etc/sudoers.d/") {
        return Some(Checker {
            name: "sudo",
            first: Some("visudo -c -f \"$t\""),
            now: Some("visudo -c".into()),
            apply: None,
        });
    }
    if path == "/etc/fstab" {
        return Some(Checker {
            name: "findmnt",
            first: Some("findmnt --verify --tab-file \"$t\""),
            now: Some("findmnt --verify".into()),
            apply: None,
        });
    }
    if path.contains("/systemd/") && !name.ends_with(".conf") {
        let kinds = [
            ".service", ".timer", ".socket", ".path", ".mount", ".target",
        ];
        if kinds.iter().any(|kind| name.ends_with(kind)) {
            let unit = sh_quote(name);
            return Some(Checker {
                name: "systemd",
                first: None,
                now: Some(format!("systemd-analyze verify {quoted}")),
                apply: Some(Apply {
                    label: format!("Restart {name}"),
                    done: format!("{name} was restarted"),
                    command: format!("systemctl daemon-reload && systemctl restart {unit}"),
                }),
            });
        }
    }
    let compose = [
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ];
    if compose.contains(&name) {
        let docker = |rest: &str| {
            format!("docker compose -f {quoted} {rest} || docker-compose -f {quoted} {rest}")
        };
        return Some(Checker {
            name: "Docker",
            first: None,
            now: Some(docker("config -q")),
            apply: Some(Apply {
                label: "Apply with Docker".into(),
                done: "Docker runs the new version".into(),
                command: docker("up -d"),
            }),
        });
    }
    None
}

/// Lets the file's program look at it. None when there is no such program
/// here, or it can't tell.
pub async fn check(manager: &SharedSshSessionManager, sid: &str, path: &str) -> Option<Verdict> {
    let checker = checker(path)?;
    let command = format!("{PATHS} {{ {}; }} 2>&1", checker.now?);
    let (status, said, _) = exec(manager, sid, &command).await.ok()?;
    verdict(checker.name, status, &said)
}

pub(super) fn verdict(by: &'static str, status: u32, said: &str) -> Option<Verdict> {
    let missing = matches!(status, 126 | 127) || said.contains("command not found");
    // Not allowed to look at its own files (nginx's log, sshd's keys): that
    // says nothing about the text.
    let blind = status != 0 && (said.contains(DENIED) || said.contains("no hostkeys available"));
    if missing || blind {
        return None;
    }
    Some(Verdict {
        by,
        ok: status == 0,
        said: said.trim().to_string(),
    })
}

/// Makes the file's program use it.
pub async fn apply(manager: &SharedSshSessionManager, sid: &str, path: &str) -> anyhow::Result<()> {
    let apply = checker(path)
        .and_then(|c| c.apply)
        .ok_or_else(|| anyhow::anyhow!("There is nothing to reload for this file"))?;
    let command = format!("{PATHS} {{ {}; }} 2>&1", apply.command);
    let (status, said, _) = exec(manager, sid, &command).await?;
    if status != 0 {
        let said = said.trim();
        anyhow::bail!(if said.is_empty() {
            format!("{} failed (exit status {status})", apply.label)
        } else {
            said.to_string()
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_their_programs() {
        let name = |path: &str| checker(path).map(|c| c.name);
        assert_eq!(name("/etc/nginx/sites-enabled/blog"), Some("nginx"));
        assert_eq!(name("/etc/php/8.3/fpm/pool.d/www.conf"), Some("PHP"));
        assert_eq!(name("/etc/php/8.3/cli/php.ini"), None);
        assert_eq!(name("/etc/php/$(reboot)/fpm/x"), None);
        assert_eq!(name("/etc/systemd/system/bot.service"), Some("systemd"));
        assert_eq!(name("/etc/systemd/journald.conf"), None);
        assert_eq!(name("/srv/app/compose.yaml"), Some("Docker"));
        assert_eq!(name("/home/me/nginx.conf"), None);
        assert!(checker("/etc/sudoers.d/me").unwrap().first.is_some());
        assert!(checker("/etc/nginx/nginx.conf").unwrap().first.is_none());
    }

    #[test]
    fn what_a_program_says() {
        let v = |status, said| verdict("nginx", status, said).map(|v| v.ok);
        assert_eq!(v(0, "syntax is ok"), Some(true));
        assert_eq!(v(1, "[emerg] unknown directive"), Some(false));
        assert_eq!(v(127, "sh: 1: nginx: not found"), None);
        assert_eq!(v(1, "open() failed (13: Permission denied)"), None);
    }
}
