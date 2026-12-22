//! Commands worth a second look on a server that matters: what "Ask before
//! risky commands" stops, in the terminal, snippets, batch runs, Terminal AI
//! and the MCP server.
//!
//! This reads what a command says, not what it does. It catches slips; it is
//! not a sandbox, and a script or an alias goes past it.

/// Why a command line is risky, in a few words that finish the sentence
/// "This command …". None: nothing stands out.
pub fn risky(line: &str) -> Option<&'static str> {
    risky_depth(line, 0)
}

fn risky_depth(line: &str, depth: u8) -> Option<&'static str> {
    if depth > 3 {
        return None;
    }
    if line.contains(":(){") || line.contains(":() {") {
        return Some("floods the server with processes");
    }
    split_commands(line)
        .into_iter()
        .find_map(|words| simple(&words, depth))
        .or_else(|| sql(line))
}

/// Splits at `;`, `&`, `|`, newlines and `$(…)`, outside quotes, into words
/// with the quotes taken off.
fn split_commands(line: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![Vec::new()];
    let mut word = String::new();
    let mut has_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    fn flush(out: &mut [Vec<String>], word: &mut String, has: &mut bool) {
        if *has {
            if let Some(last) = out.last_mut() {
                last.push(std::mem::take(word));
            }
        }
        *has = false;
    }
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => word.extend(chars.next()),
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                has_word = true;
            }
            (None, '\\') => {
                word.extend(chars.next().filter(|c| *c != '\n'));
                has_word = true;
            }
            (None, '#') if !has_word => {
                // A comment, up to the end of the line.
                while chars.peek().is_some_and(|c| *c != '\n') {
                    chars.next();
                }
            }
            (None, ';' | '&' | '|' | '\n' | '\r' | '(' | ')' | '`') => {
                flush(&mut out, &mut word, &mut has_word);
                out.push(Vec::new());
            }
            (None, '>') => {
                // Redirections are words of their own: ">" then the target.
                flush(&mut out, &mut word, &mut has_word);
                if chars.peek() == Some(&'>') {
                    chars.next();
                    word.push('>');
                }
                word.push('>');
                has_word = true;
                flush(&mut out, &mut word, &mut has_word);
            }
            (None, c) if c.is_whitespace() => flush(&mut out, &mut word, &mut has_word),
            (None, c) => {
                word.push(c);
                has_word = true;
            }
        }
    }
    flush(&mut out, &mut word, &mut has_word);
    out.retain(|w| !w.is_empty());
    out
}

fn is_assignment(w: &str) -> bool {
    w.split_once('=')
        .is_some_and(|(name, _)| crate::models::is_env_name(name))
}

/// Drops what only wraps the real command: sudo and its options, VAR=x, env,
/// nohup, time, xargs.
fn unwrap(words: &[String]) -> &[String] {
    let mut w = words;
    loop {
        let Some(first) = w.first() else { return w };
        let name = first.rsplit('/').next().unwrap_or(first);
        // Options of these that take a value as the next word.
        let valued: &[&str] = match name {
            "sudo" => &["-u", "-g", "-h", "-p", "-C", "-T", "--user", "--group"],
            "doas" => &["-u", "-C"],
            "env" => &["-u", "-C"],
            "nice" => &["-n"],
            "ionice" => &["-c", "-n"],
            "timeout" => &["-s", "-k"],
            "xargs" => &["-n", "-I", "-P", "-d", "-L", "-s", "-a"],
            "nohup" | "time" | "exec" | "command" | "builtin" | "then" | "do" | "else" | "{"
            | "!" | "setsid" | "stdbuf" => &[],
            _ if is_assignment(first) => &[],
            _ => return w,
        };
        let is_timeout = name == "timeout";
        w = &w[1..];
        while let Some(opt) = w.first().filter(|o| o.starts_with('-') && o.len() > 1) {
            let skip = if valued.contains(&opt.as_str()) { 2 } else { 1 };
            w = w.get(skip..).unwrap_or(&[]);
        }
        if is_timeout {
            w = w.get(1..).unwrap_or(&[]);
        }
    }
}

fn simple(words: &[String], depth: u8) -> Option<&'static str> {
    // Redirecting over a disk.
    for pair in words.windows(2) {
        if pair[0].starts_with('>') && is_disk(&pair[1]) {
            return Some("writes straight to a disk");
        }
    }
    let w = unwrap(words);
    let cmd = w.first()?.rsplit('/').next()?;
    let args: Vec<&str> = w[1..].iter().map(String::as_str).collect();
    let has = |names: &[&str]| args.iter().any(|a| names.contains(a));
    // "-rf" holds both r and f.
    let short = |c: char| {
        args.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].contains(c))
    };
    // The first words that are not options: `docker compose down`.
    let plain: Vec<&str> = args
        .iter()
        .copied()
        .filter(|a| !a.starts_with('-'))
        .collect();
    let sub = |i: usize| plain.get(i).copied().unwrap_or("");

    match cmd {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "su" => {
            let at = args
                .iter()
                .position(|a| a.starts_with('-') && !a.starts_with("--") && a.ends_with('c'))?;
            risky_depth(args.get(at + 1)?, depth + 1)
        }
        "eval" | "watch" => risky_depth(&args.join(" "), depth + 1),
        "rm" | "unlink" => {
            if short('r') || short('R') || has(&["--recursive"]) {
                Some("deletes folders with everything in them")
            } else if plain.iter().any(|a| a.contains(['*', '?'])) {
                Some("deletes every file that matches")
            } else {
                None
            }
        }
        "find" => (has(&["-delete"])
            || args
                .windows(2)
                .any(|p| p[0].starts_with("-exec") && p[1].rsplit('/').next() == Some("rm")))
        .then_some("deletes every file that matches"),
        "shred" | "wipefs" | "blkdiscard" => Some("erases data for good"),
        "dd" => args
            .iter()
            .any(|a| a.strip_prefix("of=").is_some_and(is_disk))
            .then_some("writes straight to a disk"),
        "fdisk" | "sfdisk" | "parted" | "gdisk" | "cfdisk" => {
            (!has(&["-l", "--list", "print"])).then_some("changes the disk's partitions")
        }
        _ if cmd.starts_with("mkfs") || cmd == "mkswap" => Some("formats a disk"),
        "reboot" | "poweroff" | "halt" => Some("takes the server down"),
        "shutdown" => (!has(&["-c"])).then_some("takes the server down"),
        "init" | "telinit" => matches!(sub(0), "0" | "6").then_some("takes the server down"),
        "systemctl" | "service" => {
            let actions = [sub(0), sub(1)];
            if cmd == "systemctl"
                && matches!(
                    actions[0],
                    "reboot" | "poweroff" | "halt" | "kexec" | "rescue" | "emergency"
                )
            {
                Some("takes the server down")
            } else if actions
                .iter()
                .any(|a| matches!(*a, "stop" | "disable" | "mask"))
            {
                Some("stops a service")
            } else {
                None
            }
        }
        "killall" | "pkill" => Some("stops every program with that name"),
        "kill" => has(&["-1"])
            .then(|| args.last() == Some(&"-1") && args.len() > 1)
            .filter(|b| *b)
            .map(|_| "stops every program"),
        "chmod" | "chown" | "chgrp" => {
            (short('R') || has(&["--recursive"])).then_some("changes permissions on a whole folder")
        }
        "truncate" => Some("empties or cuts files"),
        "docker" | "podman" | "nerdctl" | "docker-compose" | "podman-compose" => {
            let compose = cmd.ends_with("-compose") || sub(0) == "compose";
            if compose {
                return if plain.contains(&"down") {
                    Some(if short('v') || has(&["--volumes"]) {
                        "stops the containers and deletes their volumes"
                    } else {
                        "stops and removes the containers"
                    })
                } else {
                    (plain.contains(&"rm")).then_some("removes containers")
                };
            }
            match (sub(0), sub(1)) {
                (_, "prune") => Some("deletes everything Docker thinks is unused"),
                ("volume", "rm" | "remove") => Some("deletes volumes with their data"),
                ("rm", _) | ("container", "rm" | "remove") => Some("removes containers"),
                ("stop" | "kill", _) => Some("stops containers"),
                ("swarm", "leave") => Some("takes the server out of the swarm"),
                ("stack" | "service", "rm" | "remove") => Some("removes services"),
                _ => None,
            }
        }
        "kubectl" | "oc" | "k" => plain
            .iter()
            .any(|a| matches!(*a, "delete" | "drain"))
            .then_some("deletes or drains cluster resources"),
        "helm" => matches!(sub(0), "uninstall" | "delete").then_some("removes a release"),
        "terraform" | "tofu" => (sub(0) == "destroy"
            || (sub(0) == "apply" && has(&["-destroy", "--destroy"])))
        .then_some("destroys infrastructure"),
        "git" => match sub(0) {
            "push" if short('f') || has(&["--force", "--force-with-lease", "--mirror"]) => {
                Some("rewrites the remote branch")
            }
            "reset" if has(&["--hard"]) => Some("throws away uncommitted changes"),
            "clean" if short('f') || has(&["--force"]) => Some("deletes untracked files"),
            _ => None,
        },
        "iptables" | "ip6tables" => {
            (short('F') || has(&["--flush"])).then_some("clears the firewall rules")
        }
        "nft" => (sub(0) == "flush").then_some("clears the firewall rules"),
        "ufw" => (matches!(sub(0), "reset" | "enable")).then_some("can lock you out"),
        "userdel" | "deluser" | "groupdel" => Some("removes an account"),
        "crontab" => short('r').then_some("deletes all of the user's cron jobs"),
        "apt" | "apt-get" | "aptitude" | "dnf" | "yum" | "zypper" | "apk" | "snap" | "brew" => {
            matches!(
                sub(0),
                "remove" | "purge" | "autoremove" | "erase" | "rm" | "del" | "uninstall"
            )
            .then_some("removes packages")
        }
        "pacman" => args
            .iter()
            .any(|a| a.starts_with("-R"))
            .then_some("removes packages"),
        "redis-cli" | "valkey-cli" => args
            .iter()
            .any(|a| a.eq_ignore_ascii_case("flushall") || a.eq_ignore_ascii_case("flushdb"))
            .then_some("empties the database"),
        "dropdb" => Some("deletes a database"),
        "lvremove" | "vgremove" | "pvremove" => Some("deletes a volume"),
        "zfs" | "zpool" => (sub(0) == "destroy").then_some("deletes a volume"),
        "ip" => (sub(0) == "link" && plain.contains(&"down")).then_some("can cut your connection"),
        "ifdown" => Some("can cut your connection"),
        _ => None,
    }
}

fn is_disk(path: &str) -> bool {
    path.strip_prefix("/dev/").is_some_and(|d| {
        [
            "sd", "nvme", "vd", "xvd", "hd", "mmcblk", "mapper/", "md", "dm-", "disk",
        ]
        .iter()
        .any(|p| d.starts_with(p))
    })
}

/// SQL typed at a database prompt or passed to its client.
fn sql(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let has_where = words.contains(&"where");
    for (i, w) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or("");
        match *w {
            "drop"
                if matches!(
                    next,
                    "table" | "database" | "schema" | "view" | "index" | "user" | "role"
                ) =>
            {
                return Some("drops part of the database")
            }
            "truncate" if next == "table" => return Some("empties a table"),
            "delete" if next == "from" && !has_where => {
                return Some("deletes every row, there is no WHERE")
            }
            "update" if words.get(i + 2) == Some(&"set") && !has_where => {
                return Some("changes every row, there is no WHERE")
            }
            "flushall" | "flushdb" if words.len() <= 2 => return Some("empties the database"),
            _ => {}
        }
    }
    None
}

/// The risky part of a screen row whose prompt isn't known (inside tmux, or
/// typed by someone else): whatever follows any prompt sign on it.
pub fn risky_after_prompt(row: &str) -> Option<(String, &'static str)> {
    ["$ ", "# ", "% ", "> ", "❯ ", "➜ ", "λ "]
        .iter()
        .flat_map(|m| row.match_indices(m).map(|(i, s)| &row[i + s.len()..]))
        .filter(|c| !c.trim().is_empty())
        .find_map(|c| risky(c).map(|why| (c.trim().to_string(), why)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_the_usual_slips() {
        for line in [
            "rm -rf /var/www",
            "sudo rm -fr build",
            "sudo -u www rm --recursive x",
            "/bin/rm -r x",
            "rm *.log",
            "cd /srv && rm -rf cache",
            "ls; reboot",
            "sudo shutdown -r now",
            "systemctl stop nginx",
            "service nginx stop",
            "systemctl reboot",
            "dd if=x.iso of=/dev/sda bs=4M",
            "echo x > /dev/sda",
            "mkfs.ext4 /dev/sdb1",
            "find . -name '*.tmp' -delete",
            "find . -type f -exec rm {} +",
            "ls | xargs rm -rf",
            "chmod -R 777 /",
            "docker system prune -af",
            "docker compose down -v",
            "docker volume rm db",
            "kubectl -n prod delete pod web",
            "terraform destroy",
            "git push --force",
            "git reset --hard HEAD~1",
            "DROP TABLE users;",
            "mysql -e 'drop database shop'",
            "DELETE FROM users;",
            "update users set admin = 1",
            "bash -c 'rm -rf /tmp/x'",
            "sudo sh -c \"rm -rf x\"",
            "FOO=1 rm -rf x",
            "echo $(rm -rf x)",
            "crontab -r",
            "iptables -F",
            "apt purge nginx",
            "timeout 5 rm -rf x",
            ":(){ :|:& };:",
        ] {
            assert!(risky(line).is_some(), "{line}");
        }
    }

    #[test]
    fn leaves_everyday_work_alone() {
        for line in [
            "ls -la",
            "rm old.txt",
            "rm -f lock",
            "cat /etc/rm -h",
            "echo 'rm -rf /'",
            "grep -rf patterns .",
            "git push",
            "git log --format=%h",
            "systemctl restart nginx",
            "systemctl status nginx",
            "journalctl -u nginx -f",
            "docker ps -a",
            "docker compose up -d",
            "docker logs -f web",
            "kill 1234",
            "kill -1 1234",
            "kill -9 4321",
            "shutdown -c",
            "fdisk -l",
            "chmod 644 x",
            "echo x > out.txt",
            "dd if=/dev/sda of=backup.img",
            "ls # rm -rf /",
            "SELECT * FROM users WHERE deleted = 1",
            "DELETE FROM users WHERE id = 3;",
            "update users set x = 1 where id = 2",
            "apt update && apt upgrade",
            "man reboot",
            "vim drop.sql",
            "",
        ] {
            assert_eq!(risky(line), None, "{line}");
        }
    }

    #[test]
    fn reads_rows_with_unknown_prompts() {
        let (cmd, _) = risky_after_prompt("root@prod:~# rm -rf /srv/app").unwrap();
        assert_eq!(cmd, "rm -rf /srv/app");
        assert!(risky_after_prompt("me@box:~$ rm -rf x # old").is_some());
        assert!(risky_after_prompt("me@box:~$ ls").is_none());
    }
}
