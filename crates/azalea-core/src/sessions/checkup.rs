//! "What is wrong with this server?" One look at the things that go wrong
//! most: full disks, no memory, dead services, old certificates, databases
//! open to everybody. The answer is in words anybody understands, with what
//! can be done about it.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};

use super::containers::Engine;
use super::logs::{plain, Source};
use super::manager::SharedSshSessionManager;
use super::monitor::{disks, Disk};
use super::services;
use super::sftp_ops::{exec, sh_quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Something doesn't work, or won't for long.
    Bad,
    /// It works, but somebody should look.
    Warn,
    Note,
    Good,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub level: Level,
    pub title: String,
    /// What it means, and what to do.
    pub detail: String,
    pub help: Vec<Help>,
}

/// What a click can do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Help {
    Logs(Source),
    /// Start or restart this service.
    Restart(String),
    /// Show what fills the disk mounted here.
    Space(String),
    /// Open this file.
    Edit(String),
    /// A command to type into a terminal. The user presses Enter.
    Type {
        label: String,
        line: String,
    },
    /// Look again as root, who sees more.
    AsRoot,
}

fn finding(level: Level, title: impl Into<String>, detail: impl Into<String>) -> Finding {
    Finding {
        level,
        title: title.into(),
        detail: detail.into(),
        help: Vec::new(),
    }
}

impl Finding {
    fn with(mut self, help: Help) -> Self {
        self.help.push(help);
        self
    }

    fn typing(self, label: &str, line: &str) -> Self {
        self.with(Help::Type {
            label: label.into(),
            line: line.into(),
        })
    }
}

// ---------- asking ----------

/// Scripts that run side by side. Each prints `@@name` before a part.
const SCRIPTS: [&str; 5] = [
    // How full and how busy.
    r#"s id; id -u; id -nG
s disks; if command -v timeout >/dev/null; then timeout 5 df -Pk; else df -Pk; fi
s inodes; if command -v timeout >/dev/null; then timeout 5 df -Pi; else df -Pi; fi
s read_only; awk '$4 ~ /(^|,)ro(,|$)/ { print $2 }' /proc/mounts
s meant_to_write; awk '$1 !~ /^#/ && $4 !~ /(^|,)ro(,|$)/ { print $2 }' /etc/fstab
s memory; cat /proc/meminfo
s load; cat /proc/loadavg; grep -c '^processor' /proc/cpuinfo
s biggest; ps -eo rss=,comm= --sort=-rss | head -1
s busiest; ps -eo pcpu=,comm= --sort=-pcpu | head -1
s names; getent hosts github.com >/dev/null || getent hosts cloudflare.com >/dev/null; echo $?
s clock; timedatectl show -p NTP -p NTPSynchronized
s reboot; [ -e /var/run/reboot-required ] && { echo yes; cat /var/run/reboot-required.pkgs; }; [ -d /lib/modules ] && [ ! -d "/lib/modules/$(uname -r)" ] && echo gone"#,
    // What the journal remembers.
    r#"if command -v journalctl >/dev/null; then
if [ "$(id -u)" = 0 ] || id -nG | grep -qwE 'adm|systemd-journal|wheel'; then
s journal; echo yes
s killed; journalctl -k --since '-3 days' -q --no-pager -o cat | grep -E 'Out of memory: Killed|oom-kill:' | tail -20
s disk_errors; journalctl -k --since '-3 days' -q --no-pager -o cat | grep -E 'I/O error|EXT4-fs error|XFS.*corrupt|Medium Error|UncorrectableError' | tail -5
s guesses; journalctl _COMM=sshd + _COMM=sshd-session --since '-1 day' -q --no-pager -o cat | grep -cE 'Failed password|Invalid user'
s errors; journalctl -p 3 --since '-1 day' -q --no-pager -o json --output-fields=MESSAGE,SYSLOG_IDENTIFIER,_SYSTEMD_UNIT -n 4000
else s journal; echo no; fi; fi"#,
    // Updates that wait.
    r#"s updates
if [ -x /usr/lib/update-notifier/apt-check ]; then echo "apt $(/usr/lib/update-notifier/apt-check 2>&1 | tr ';' ' ')"
elif command -v apt >/dev/null; then l=$(apt list --upgradable 2>/dev/null | grep /); echo "apt $(printf %s "$l" | grep -c .) $(printf %s "$l" | grep -c -- -security)"
elif command -v dnf >/dev/null; then echo "dnf $(timeout 20 dnf -C -q check-update 2>/dev/null | grep -cE '^[a-zA-Z0-9]') $(timeout 20 dnf -C -q updateinfo list --updates --security 2>/dev/null | grep -c .)"
fi"#,
    // What is open, and certificates behind it.
    r#"s listening; if command -v ss >/dev/null; then ss -ltnH | awk '{print $4}'; else netstat -ltn | awk 'NR>2{print $4}'; fi
s certificates
if command -v openssl >/dev/null; then
t() { if command -v timeout >/dev/null; then timeout 6 "$@"; else "$@"; fi; }
open=$(ss -ltnH 2>/dev/null | awk '{print $4}')
c() { d=$(t openssl s_client -connect "127.0.0.1:$2" -servername "$1" </dev/null 2>/dev/null | openssl x509 -noout -enddate 2>/dev/null); [ -n "$d" ] && echo "$1 $2 ${d#notAfter=}"; }
if printf '%s\n' "$open" | grep -q ':443$'; then
n=$( { grep -rhoE '^[[:space:]]*(server_name|ServerName|ServerAlias)[[:space:]]+[^;#]+' /etc/nginx/nginx.conf /etc/nginx/sites-enabled /etc/nginx/conf.d /etc/apache2/sites-enabled /etc/httpd/conf.d; grep -hoE '^[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}' /etc/caddy/Caddyfile; } 2>/dev/null | sed -E 's/^[[:space:]]*(server_name|ServerName|ServerAlias)//' | tr -s ' \t' '\n' | grep -E '^[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$' | sort -u | head -12)
for x in ${n:-$(hostname -f 2>/dev/null || hostname)}; do c "$x" 443; done
fi
for p in 8443 465 993; do printf '%s\n' "$open" | grep -q ":$p\$" && c "$(hostname -f 2>/dev/null || hostname)" $p; done
fi"#,
    // Containers that keep failing.
    r#"s containers; PATH="$PATH:/usr/local/bin:/snap/bin"
for e in docker podman; do command -v $e >/dev/null && $e ps -a --format "$e {{.Names}}	{{.Status}}" 2>/dev/null; done"#,
];

/// Looks at everything. `reach` says whether a port of the server can be
/// reached from this computer, when that means something.
pub async fn check<F, Fut>(
    manager: &SharedSshSessionManager,
    sid: &str,
    reach: F,
) -> anyhow::Result<Vec<Finding>>
where
    F: Fn(u16) -> Fut,
    Fut: std::future::Future<Output = Option<bool>>,
{
    let run = |i: usize| async move {
        let script = SCRIPTS[i];
        let script = format!(
            "export LC_ALL=C; s() {{ printf '\\n@@%s\\n' \"$1\"; }}\n({script}\n) 2>/dev/null; exit 0"
        );
        let first = exec(manager, sid, &script).await;
        match first {
            Ok((_, out, _)) => Ok(out),
            // Some servers allow few commands at a time.
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
                exec(manager, sid, &script).await.map(|(_, out, _)| out)
            }
        }
    };
    let answers: Vec<anyhow::Result<String>> = stream::iter(0..SCRIPTS.len())
        .map(run)
        .buffered(3)
        .collect()
        .await;
    let mut out = String::new();
    for (i, answer) in answers.into_iter().enumerate() {
        match answer {
            Ok(text) => out.push_str(&text),
            Err(err) if i == 0 => return Err(err),
            Err(_) => {}
        }
    }
    let mut facts = Facts::read(&out);
    if let Ok(services::Listing::Services(list)) = services::list(manager, sid).await {
        facts.services = Some(list.iter().filter(|s| s.active == "active").count());
        for service in list.iter().filter(|s| s.failed()).take(6) {
            facts.failed.push(failed(manager, sid, service).await);
        }
    }
    for (port, name) in facts.exposed() {
        let reached = reach(port).await;
        facts.reached.push((port, name, reached));
    }
    Ok(judge(&facts, chrono::Utc::now()))
}

/// How long an open port may take to answer.
const REACH: Duration = Duration::from_secs(3);

/// Whether a port of a public address answers. None for addresses that only
/// mean something in a home or office network.
pub async fn reachable(address: &str, port: u16) -> Option<bool> {
    let mut at = tokio::net::lookup_host((address, port)).await.ok()?;
    let at = at.next()?;
    let inside = match at.ip() {
        std::net::IpAddr::V4(ip) => {
            // 100.64.0.0/10: Tailscale and the like.
            let shared = ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]);
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || shared
        }
        std::net::IpAddr::V6(ip) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
    };
    if inside {
        return None;
    }
    let connected = tokio::time::timeout(REACH, tokio::net::TcpStream::connect(at)).await;
    Some(matches!(connected, Ok(Ok(_))))
}

struct Failed {
    name: String,
    /// It is started again and again.
    looping: bool,
    /// `3 hours ago`-ready: when it stopped.
    since: Option<chrono::DateTime<chrono::Utc>>,
    last_words: Option<String>,
}

async fn failed(
    manager: &SharedSshSessionManager,
    sid: &str,
    service: &services::Service,
) -> Failed {
    let unit = sh_quote(&format!("{}.service", service.name));
    let script = format!(
        "date -d \"$(systemctl show -P InactiveEnterTimestamp {unit})\" +%s 2>/dev/null; echo; journalctl -u {unit} -n 12 -q -o cat --no-pager 2>/dev/null; exit 0"
    );
    let out = exec(manager, sid, &script).await;
    let out = out.map(|(_, out, _)| out).unwrap_or_default();
    let (since, log) = out.split_once('\n').unwrap_or((&out, ""));
    // systemd's own lines only say that it failed.
    let own = |line: &&str| {
        let known = [
            "systemd[",
            "Failed with result",
            "Scheduled restart",
            "Start request",
        ];
        let about = [
            ".service: ",
            "Started ",
            "Starting ",
            "Stopped ",
            "Failed to start ",
        ];
        !line.trim().is_empty()
            && !known.iter().any(|k| line.contains(k))
            && !about.iter().any(|a| line.contains(a))
    };
    let lines: Vec<&str> = log.lines().filter(own).collect();
    let worst = |line: &&&str| super::logs::level_of(line) == super::logs::Level::Error;
    let words = lines.iter().rev().find(worst).or(lines.last());
    Failed {
        name: service.name.clone(),
        looping: service.sub == "auto-restart",
        since: since
            .trim()
            .parse()
            .ok()
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0)),
        last_words: words.map(|w| short(&plain(w))),
    }
}

fn short(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(220) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

// ---------- what was found ----------

#[derive(Default)]
struct Facts {
    root: bool,
    /// Whether the journal can be read; None without one.
    journal: Option<bool>,
    disks: Vec<Disk>,
    /// Percent of the files a disk can hold, by mount.
    inodes: Vec<(String, f32)>,
    /// Disks meant to be written to that the system only reads from.
    stuck: Vec<String>,
    memory: Option<(u64, u64)>,
    swap: u64,
    load: Option<f32>,
    cores: f32,
    biggest: Option<(u64, String)>,
    busiest: Option<String>,
    names_work: Option<bool>,
    /// Kept right by the network, and right at the moment.
    clock: Option<(bool, bool)>,
    reboot: bool,
    killed: Vec<String>,
    disk_errors: Vec<String>,
    guesses: u32,
    /// By program: how many, the last one, and its service.
    errors: Vec<(String, usize, String, Option<String>)>,
    /// Package manager, how many wait, and how many of them for safety.
    updates: Option<(String, u32, u32)>,
    listening: Vec<(String, u16)>,
    certificates: Vec<(String, u16, chrono::DateTime<chrono::Utc>)>,
    containers: Vec<(Engine, String, String)>,
    services: Option<usize>,
    failed: Vec<Failed>,
    /// Ports that shouldn't be open to everybody, and whether they are.
    reached: Vec<(u16, &'static str, Option<bool>)>,
}

/// Programs that trust whoever can talk to them, or nearly.
const PRIVATE: [(u16, &str); 9] = [
    (6379, "Redis"),
    (27017, "MongoDB"),
    (3306, "MySQL"),
    (5432, "PostgreSQL"),
    (9200, "Elasticsearch"),
    (11211, "Memcached"),
    (2375, "Docker's control port"),
    (25575, "Minecraft's remote console"),
    (5984, "CouchDB"),
];

impl Facts {
    fn read(out: &str) -> Self {
        let mut parts: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut part = "";
        for line in out.lines() {
            match line.strip_prefix("@@") {
                Some(name) => part = name,
                None if line.trim().is_empty() => {}
                None => parts.entry(part).or_default().push(line),
            }
        }
        let part = |name: &str| parts.get(name).map(Vec::as_slice).unwrap_or_default();
        let first = |name: &str| part(name).first().map(|l| l.trim());
        let kb = |name: &str| {
            let line = part("memory").iter().find_map(|l| l.strip_prefix(name))?;
            let kb = line.trim_start_matches(':').split_whitespace().next()?;
            Some(kb.parse::<u64>().ok()? * 1024)
        };
        let mounts = |name: &str| -> Vec<String> {
            let plain = |mount: &&str| mount.trim().replace("\\040", " ");
            part(name).iter().map(plain).collect()
        };
        let read_only = mounts("read_only");
        let number_and_name = |name: &str| {
            let (n, what) = first(name)?.split_once(char::is_whitespace)?;
            Some((n.parse::<f64>().ok()?, what.trim().to_string()))
        };
        Self {
            root: first("id") == Some("0"),
            journal: first("journal").map(|j| j == "yes"),
            // One that is only for reading doesn't get any fuller.
            disks: disks(part("disks"))
                .into_iter()
                .filter(|d| !read_only.contains(&d.mount))
                .collect(),
            inodes: inodes(part("inodes"))
                .into_iter()
                .filter(|(mount, _)| !read_only.contains(mount))
                .collect(),
            stuck: mounts("meant_to_write")
                .into_iter()
                .filter(|mount| read_only.contains(mount))
                .collect(),
            memory: kb("MemTotal").zip(kb("MemAvailable")),
            swap: kb("SwapTotal").unwrap_or(0),
            load: first("load").and_then(|l| l.split_whitespace().nth(1)?.parse().ok()),
            cores: part("load")
                .get(1)
                .and_then(|n| n.trim().parse().ok())
                .unwrap_or(1.),
            biggest: number_and_name("biggest").map(|(kb, name)| (kb as u64 * 1024, name)),
            busiest: number_and_name("busiest").map(|(_, name)| name),
            names_work: first("names").map(|code| code == "0"),
            clock: first("clock").map(|_| {
                let yes = |what: &str| part("clock").iter().any(|l| l.trim() == what);
                (yes("NTP=yes"), yes("NTPSynchronized=yes"))
            }),
            reboot: !part("reboot").is_empty(),
            killed: part("killed").iter().map(|l| l.to_string()).collect(),
            disk_errors: part("disk_errors").iter().map(|l| l.to_string()).collect(),
            guesses: first("guesses").and_then(|n| n.parse().ok()).unwrap_or(0),
            errors: errors(part("errors")),
            updates: first("updates").and_then(|line| {
                let mut words = line.split_whitespace();
                let tool = words.next()?.to_string();
                Some((
                    tool,
                    words.next()?.parse().ok()?,
                    words.next()?.parse().ok()?,
                ))
            }),
            listening: part("listening")
                .iter()
                .filter_map(|l| {
                    let (address, port) = l.trim().rsplit_once(':')?;
                    Some((address.to_string(), port.parse().ok()?))
                })
                .collect(),
            certificates: part("certificates")
                .iter()
                .filter_map(|l| {
                    let mut words = l.splitn(3, ' ');
                    let (name, port, until) = (words.next()?, words.next()?, words.next()?);
                    let until = until.trim().trim_end_matches(" GMT");
                    let until =
                        chrono::NaiveDateTime::parse_from_str(until, "%b %e %H:%M:%S %Y").ok()?;
                    Some((name.to_string(), port.parse().ok()?, until.and_utc()))
                })
                .collect(),
            containers: part("containers")
                .iter()
                .filter_map(|l| {
                    let (engine, rest) = l.split_once(' ')?;
                    let (name, status) = rest.split_once('\t')?;
                    let engine = match engine {
                        "podman" => Engine::Podman,
                        _ => Engine::Docker,
                    };
                    Some((engine, name.to_string(), status.to_string()))
                })
                .collect(),
            ..Self::default()
        }
    }

    /// Ports of programs meant for this server alone that listen to all.
    fn exposed(&self) -> Vec<(u16, &'static str)> {
        let all = |address: &str| matches!(address, "0.0.0.0" | "*" | "[::]" | "::" | "");
        PRIVATE
            .into_iter()
            .filter(|(port, _)| self.listening.iter().any(|(a, p)| p == port && all(a)))
            .collect()
    }
}

/// `df -Pi`: how much of the files a disk can hold are there.
fn inodes(lines: &[&str]) -> Vec<(String, f32)> {
    lines
        .iter()
        .filter(|l| l.starts_with("/dev/") && !l.starts_with("/dev/loop"))
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let (used, free) = (words.get(2)?, words.get(3)?);
            let (used, free): (f32, f32) = (used.parse().ok()?, free.parse().ok()?);
            Some((
                words.get(5..)?.join(" "),
                used * 100. / (used + free).max(1.),
            ))
        })
        .collect()
}

/// Errors in the journal, put together by who wrote them.
fn errors(lines: &[&str]) -> Vec<(String, usize, String, Option<String>)> {
    let mut by: BTreeMap<String, (usize, String, Option<String>)> = BTreeMap::new();
    for line in lines {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let field = |name: &str| entry.get(name).and_then(|v| v.as_str());
        let Some(message) = field("MESSAGE") else {
            continue;
        };
        let service = field("_SYSTEMD_UNIT").and_then(|u| u.strip_suffix(".service"));
        let who = field("SYSLOG_IDENTIFIER")
            .or(service)
            .unwrap_or("something");
        // Guessed passwords and boot noise have their own lines, or none.
        if matches!(who, "sshd" | "sshd-session" | "kernel" | "systemd" | "sudo") {
            continue;
        }
        let known = by.entry(who.to_string()).or_default();
        known.0 += 1;
        known.1 = short(&plain(message));
        known.2 = service
            .filter(|s| !s.starts_with("user@"))
            .map(str::to_string);
    }
    let mut all: Vec<_> = by
        .into_iter()
        .map(|(who, (n, last, service))| (who, n, last, service))
        .collect();
    all.sort_by_key(|e| std::cmp::Reverse(e.1));
    all
}

fn size(bytes: u64) -> String {
    let gb = bytes as f64 / f64::from(1 << 30);
    if gb >= 10. {
        format!("{gb:.0} GB")
    } else if gb >= 1. {
        format!("{gb:.1} GB")
    } else {
        format!("{} MB", bytes >> 20)
    }
}

fn ago(then: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
    let some = |n: i64, one: &str| match n {
        1 => format!("1 {one} ago"),
        n => format!("{n} {one}s ago"),
    };
    match (now - then).num_minutes() {
        ..=1 => "just now".into(),
        m @ 2..=59 => some(m, "minute"),
        m @ 60..=2879 => some(m / 60, "hour"),
        m => some(m / 1440, "day"),
    }
}

/// Turns facts into words, the worst first.
fn judge(f: &Facts, now: chrono::DateTime<chrono::Utc>) -> Vec<Finding> {
    use Level::*;
    let mut all = Vec::new();

    for service in &f.failed {
        let when = service
            .since
            .map(|at| format!(" {}", ago(at, now)))
            .unwrap_or_default();
        let mut detail = if service.looping {
            "It starts, fails and is started again.".to_string()
        } else {
            format!("It ended with an error{when}.")
        };
        if let Some(words) = &service.last_words {
            detail.push_str(&format!(" The last thing it said: “{words}”"));
        }
        let title = if service.looping {
            format!("{} keeps crashing", service.name)
        } else {
            format!("{} isn't running", service.name)
        };
        all.push(
            finding(Bad, title, detail)
                .with(Help::Logs(Source::Service(service.name.clone())))
                .with(Help::Restart(service.name.clone())),
        );
    }

    for (engine, name, status) in &f.containers {
        let (title, detail) = if status.starts_with("Restarting") {
            (
                format!("The container {name} keeps crashing"),
                "It starts, fails and is started again. Its log says why.",
            )
        } else if status.contains("(unhealthy)") {
            (
                format!("The container {name} doesn't feel well"),
                "It runs, but its own health check fails.",
            )
        } else {
            continue;
        };
        let logs = Source::Container(*engine, name.clone());
        all.push(finding(Bad, title, detail).with(Help::Logs(logs)));
    }

    if let Some(last) = f.disk_errors.last() {
        all.push(
            finding(
                Bad,
                "A disk reports errors",
                format!(
                    "Files on it may get damaged. Make a backup now, then have the disk looked at or replaced. The system says: “{}”",
                    short(last)
                ),
            )
            .with(Help::Logs(Source::Journal)),
        );
    }

    for mount in &f.stuck {
        let which = match mount.as_str() {
            "/" => "the disk".to_string(),
            mount => format!("the disk at {mount}"),
        };
        all.push(
            finding(
                Bad,
                format!("Nothing can be saved on {which}"),
                "The system only reads from it now, which it does after errors on a disk, to protect what is there. Make a backup first, then have the disk looked at.",
            )
            .with(Help::Logs(Source::Journal)),
        );
    }

    let mut fine = f.disks.first().is_some_and(|d| d.percent() < 88.);
    for disk in &f.disks {
        let percent = disk.percent();
        let tight = disk.total > 10 << 30 && disk.free < 1 << 30;
        let level = match percent {
            p if p >= 95. || tight => Bad,
            p if p >= 88. => Warn,
            _ => continue,
        };
        fine &= disk.mount != "/";
        let name = match disk.mount.as_str() {
            "/" => "The disk".to_string(),
            mount => format!("The disk at {mount}"),
        };
        let mut detail = format!("{} left of {}.", size(disk.free), size(disk.total));
        if disk.mount == "/" || level == Bad {
            detail.push_str(" When it is full, databases and websites stop working.");
        }
        let title = match level {
            Bad => format!("{name} is almost full"),
            _ => format!("{name} is getting full"),
        };
        all.push(finding(level, title, detail).with(Help::Space(disk.mount.clone())));
    }
    for (mount, percent) in &f.inodes {
        if *percent < 90. {
            continue;
        }
        fine = false;
        all.push(finding(
            if *percent >= 98. { Bad } else { Warn },
            format!("{mount} holds too many files"),
            format!(
                "{percent:.0}% of the files it can hold are there. After that no new ones can be made, even with space left. Usually it is a folder with millions of small files: a cache, sessions or mail."
            ),
        ));
    }
    if let (true, Some(main)) = (fine, f.disks.first()) {
        all.push(finding(Good, format!("Disk: {} free", size(main.free)), ""));
    }

    if let Some((total, free)) = f.memory {
        let share = free as f32 * 100. / total.max(1) as f32;
        let most = f.biggest.as_ref();
        let most = most
            .map(|(used, name)| format!(" {name} uses the most, {}.", size(*used)))
            .unwrap_or_default();
        if share < 12. {
            let level = if share < 6. { Bad } else { Warn };
            let title = if level == Bad {
                "Memory is used up"
            } else {
                "Memory is getting tight"
            };
            let left = format!("{} left of {}.", size(free), size(total));
            all.push(finding(level, title, format!("{left}{most}")));
        } else {
            all.push(finding(Good, format!("Memory: {} free", size(free)), ""));
        }
    }
    if let Some(last) = f.killed.last() {
        // "Out of memory: Killed process 1234 (java) total-vm…"
        let who = last
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .map_or("a program", |(name, _)| name);
        let times = match f.killed.len() {
            1 => "once".to_string(),
            n => format!("{n} times"),
        };
        let swap = if f.swap == 0 {
            " There is no swap either, which would give it some air."
        } else {
            ""
        };
        all.push(
            finding(
                Bad,
                format!("Memory ran out and {who} was ended"),
                format!("It happened {times} in the last 3 days. The system ends programs to save itself.{swap}"),
            )
            .with(Help::Logs(Source::Journal)),
        );
    }

    if let Some(load) = f.load {
        let each = load / f.cores.max(1.);
        if each >= 1.5 {
            let most = f.busiest.as_ref();
            let most = most
                .map(|name| format!(" {name} works the most."))
                .unwrap_or_default();
            all.push(finding(
                if each >= 4. { Bad } else { Warn },
                "The processor has too much to do",
                format!("For every core, {each:.1} programs wait their turn, so everything is slow.{most}"),
            ));
        } else {
            all.push(finding(Good, "The processor keeps up", ""));
        }
    }

    for (port, name, reached) in &f.reached {
        let (level, detail) = match reached {
            Some(true) => (
                Bad,
                format!("Port {port} answers from outside. Whoever finds it can try to read or change your data. Let it listen on 127.0.0.1 only, or close the port in the firewall."),
            ),
            // The firewall does its work.
            Some(false) => continue,
            None => (
                Warn,
                format!("It listens on port {port} for everybody who can reach this server. If only programs here use it, let it listen on 127.0.0.1 only."),
            ),
        };
        let title = match level {
            Bad => format!("{name} is open to the internet"),
            _ => format!("{name} listens to everybody"),
        };
        all.push(finding(level, title, detail));
    }

    let mut soonest: Option<i64> = None;
    for (name, port, until) in &f.certificates {
        let days = (*until - now).num_days();
        let name = match port {
            443 => name.clone(),
            port => format!("{name}, port {port}"),
        };
        if *until <= now {
            all.push(
                finding(
                    Bad,
                    format!("The certificate of {name} has expired"),
                    format!("Since {}. Browsers refuse to open it.", ago(*until, now)),
                )
                .typing("Renew it", "sudo certbot renew"),
            );
        } else if days < 15 {
            all.push(
                finding(
                    if days < 4 { Bad } else { Warn },
                    match days {
                        0 => format!("The certificate of {name} expires today"),
                        1 => format!("The certificate of {name} expires tomorrow"),
                        n => format!("The certificate of {name} expires in {n} days"),
                    },
                    "After that browsers refuse to open it. Let's Encrypt renews a month ahead by itself, so that may be broken.",
                )
                .typing("Renew it", "sudo certbot renew"),
            );
        } else {
            soonest = Some(soonest.map_or(days, |s| s.min(days)));
        }
    }
    if let Some(days) = soonest {
        all.push(finding(
            Good,
            format!("Certificates: good for {days} more days"),
            "",
        ));
    }

    if f.names_work == Some(false) {
        all.push(
            finding(
                Bad,
                "The server can't look up names",
                "It doesn't find other servers by name, so updates, mail and anything that calls the internet fail. Look at its DNS settings.",
            )
            .with(Help::Edit("/etc/resolv.conf".into())),
        );
    }

    if f.reboot {
        all.push(
            finding(
                Warn,
                "A restart is due",
                "Updates were installed that only work after one, usually of the system's core.",
            )
            .typing("Restart the server", "sudo reboot"),
        );
    }
    if let Some((tool, count, safety)) = &f.updates {
        let line = match tool.as_str() {
            "dnf" => "sudo dnf upgrade",
            _ => "sudo apt update && sudo apt upgrade",
        };
        if *safety > 0 {
            all.push(
                finding(
                    Warn,
                    match safety {
                        1 => "1 security update waits".to_string(),
                        n => format!("{n} security updates wait"),
                    },
                    format!("{count} updates in all."),
                )
                .typing("Install them", line),
            );
        } else if *count > 0 {
            let title = match count {
                1 => "1 update waits".to_string(),
                n => format!("{n} updates wait"),
            };
            all.push(finding(Note, title, "None of them is urgent.").typing("Install them", line));
        } else {
            all.push(finding(Good, "Up to date", ""));
        }
    }

    for (who, count, last, service) in f.errors.iter().filter(|e| e.1 >= 5).take(3) {
        if f.failed.iter().any(|s| s.name == *who) {
            continue;
        }
        let source = service.clone().map_or(Source::Journal, Source::Service);
        all.push(
            finding(
                if *count >= 100 { Warn } else { Note },
                format!("{who} wrote {count} errors in the last day"),
                format!("The last one: “{last}”"),
            )
            .with(Help::Logs(source)),
        );
    }

    if f.clock == Some((false, false)) {
        all.push(
            finding(
                Note,
                "Nothing keeps the clock right",
                "It drifts with time. Then sign-ins with codes and certificates stop working.",
            )
            .typing("Turn that on", "sudo timedatectl set-ntp true"),
        );
    }
    if f.guesses >= 500 {
        all.push(
            finding(
                Note,
                format!("{} tries to guess a password in the last day", f.guesses),
                "Bots do that to every server. If you sign in with a key, turn passwords off (PasswordAuthentication no) and they get nowhere.",
            )
            .with(Help::Edit("/etc/ssh/sshd_config".into())),
        );
    }

    if let Some(running) = f.services.filter(|_| f.failed.is_empty()) {
        all.push(finding(Good, format!("All {running} services run"), ""));
    }
    if f.journal == Some(false) && !f.root {
        all.push(
            finding(
                Note,
                "Some of it only root can see",
                "The system's log, for one: programs that ran out of memory, and errors.",
            )
            .with(Help::AsRoot),
        );
    }
    // Stable: what came first above stays first among equals.
    all.sort_by_key(|f| f.level);
    all
}

// ---------- what fills a disk ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heap {
    pub path: String,
    pub size: u64,
    /// What it is and how to make it smaller, when that is known.
    pub about: Option<&'static str>,
    pub clean: Option<&'static str>,
}

/// The folders that take the most space on the disk mounted at `mount`.
pub async fn space(
    manager: &SharedSshSessionManager,
    sid: &str,
    mount: &str,
) -> anyhow::Result<Vec<Heap>> {
    let script = format!(
        "du -xk -d 4 {} 2>/dev/null | sort -rn | head -400",
        sh_quote(mount)
    );
    let (_, out, _) = exec(manager, sid, &script).await?;
    Ok(heaps(&out))
}

fn heaps(out: &str) -> Vec<Heap> {
    let all: Vec<(u64, &str)> = out
        .lines()
        .filter_map(|l| {
            let (kb, path) = l.split_once('\t')?;
            Some((kb.trim().parse::<u64>().ok()? * 1024, path))
        })
        .collect();
    let Some((total, _)) = all.first() else {
        return Vec::new();
    };
    let inside = |path: &str, of: &str| {
        path != of
            && path
                .strip_prefix(of)
                .is_some_and(|rest| of.ends_with('/') || rest.starts_with('/'))
    };
    let mut heaps: Vec<Heap> = Vec::new();
    for (size, path) in &all {
        if *size < total / 100 || heaps.len() >= 12 {
            break;
        }
        // A folder is worth naming when what is in it isn't: one big folder
        // inside says more, and several say it better.
        let below: u64 = all
            .iter()
            .filter(|(s, p)| {
                inside(p, path) && !p[path.len() + 1..].contains('/') && *s >= size / 5
            })
            .map(|(s, _)| s)
            .sum();
        let known = known(path);
        let covered = heaps
            .iter()
            .any(|h| h.about.is_some() && inside(path, &h.path));
        if covered || known.is_none() && below * 2 > *size {
            continue;
        }
        heaps.push(Heap {
            path: path.to_string(),
            size: *size,
            about: known.map(|k| k.0),
            clean: known.and_then(|k| k.1),
        });
    }
    heaps
}

fn known(path: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match path {
        "/var/log/journal" => (
            "The system's log",
            Some("sudo journalctl --vacuum-size=200M"),
        ),
        "/var/cache/apt" => ("Installers that were used already", Some("sudo apt clean")),
        "/var/cache/dnf" | "/var/cache/libdnf5" => (
            "Installers that were used already",
            Some("sudo dnf clean all"),
        ),
        "/var/lib/docker" => (
            "Docker: images, containers and their data",
            Some("docker system prune"),
        ),
        "/var/lib/containers" => ("Podman: images and containers", Some("podman system prune")),
        "/var/lib/mysql" => ("The MySQL databases", None),
        "/var/lib/postgresql" | "/var/lib/pgsql" => ("The PostgreSQL databases", None),
        "/var/lib/mongodb" => ("The MongoDB databases", None),
        "/var/lib/snapd" => ("Snap packages", None),
        "/tmp" | "/var/tmp" => ("Temporary files", None),
        "/usr" => ("Installed programs", None),
        path if path.ends_with("/.cache") => ("Caches, safe to delete", None),
        path if path.ends_with("/node_modules") => ("JavaScript packages of a project", None),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(date: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(date).unwrap().to_utc()
    }

    fn titles(facts: &Facts) -> Vec<(Level, String)> {
        let all = judge(facts, at("2026-12-26T00:00:00Z"));
        all.into_iter().map(|f| (f.level, f.title)).collect()
    }

    const HEALTHY: &str = "@@id\n1000\nana adm\n\n@@disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 41943040 10485760 31457280 25% /\n\n@@inodes\nFilesystem Inodes IUsed IFree IUse% Mounted on\n/dev/sda1 1000 100 900 10% /\n\n@@memory\nMemTotal: 4000000 kB\nMemAvailable: 3000000 kB\nSwapTotal: 0 kB\n\n@@load\n0.1 0.2 0.3 1/2 3\n2\n\n@@names\n0\n\n@@clock\nNTP=yes\nNTPSynchronized=yes\n\n@@journal\nyes\n\n@@guesses\n12\n\n@@updates\napt 0 0\n\n@@listening\n0.0.0.0:22\n127.0.0.1:6379\n[::]:443\n\n@@certificates\nexample.com 443 Feb 25 10:00:00 2027 GMT\n";

    #[test]
    fn a_healthy_server_gets_only_good_news() {
        let mut facts = Facts::read(HEALTHY);
        facts.services = Some(31);
        assert!(facts.exposed().is_empty(), "Redis only listens here");
        let wanted = [
            "Disk: 30 GB free",
            "Memory: 2.9 GB free",
            "The processor keeps up",
            "Certificates: good for 61 more days",
            "Up to date",
            "All 31 services run",
        ];
        let got = titles(&facts);
        assert_eq!(got, wanted.map(|w| (Level::Good, w.to_string())), "{got:?}");
    }

    #[test]
    fn trouble_comes_first_and_in_plain_words() {
        let out = HEALTHY
            .replace("10485760 31457280 25%", "40943040 500000 99%")
            .replace("MemAvailable: 3000000", "MemAvailable: 100000")
            .replace("0.1 0.2 0.3", "9 8.5 3")
            .replace("127.0.0.1:6379", "*:6379\n0.0.0.0:3306")
            .replace("Feb 25 10:00:00 2027", "Dec 31 10:00:00 2026")
            .replace("apt 0 0", "apt 12 3")
            .replace("@@guesses\n12", "@@guesses\n2345\n\n@@killed\nOut of memory: Killed process 77 (java) total-vm:1\n\n@@reboot\nyes\nlinux-base\n\n@@containers\ndocker web\tRestarting (1) 5 seconds ago\ndocker db\tUp 3 days");
        let mut facts = Facts::read(&out);
        assert_eq!(facts.exposed(), [(6379, "Redis"), (3306, "MySQL")]);
        facts.reached = vec![(6379, "Redis", Some(true)), (3306, "MySQL", Some(false))];
        facts.failed.push(Failed {
            name: "nginx".into(),
            looping: false,
            since: Some(at("2026-12-25T21:00:00Z")),
            last_words: Some("bind() to 0.0.0.0:80 failed".into()),
        });
        let got = titles(&facts);
        let of = |level: Level| {
            let mut list: Vec<&str> = Vec::new();
            list.extend(got.iter().filter(|g| g.0 == level).map(|g| g.1.as_str()));
            list
        };
        assert_eq!(
            of(Level::Bad),
            [
                "nginx isn't running",
                "The container web keeps crashing",
                "The disk is almost full",
                "Memory is used up",
                "Memory ran out and java was ended",
                "The processor has too much to do",
                "Redis is open to the internet",
            ]
        );
        assert_eq!(
            of(Level::Warn),
            [
                "The certificate of example.com expires in 5 days",
                "A restart is due",
                "3 security updates wait",
            ]
        );
        assert_eq!(
            of(Level::Note),
            ["2345 tries to guess a password in the last day"]
        );
        let all = judge(&facts, at("2026-12-26T00:00:00Z"));
        assert_eq!(
            all[0].detail,
            "It ended with an error 3 hours ago. The last thing it said: “bind() to 0.0.0.0:80 failed”"
        );
        assert_eq!(
            all[0].help,
            [
                Help::Logs(Source::Service("nginx".into())),
                Help::Restart("nginx".into())
            ]
        );
    }

    #[test]
    fn a_disk_that_only_reads() {
        let out = HEALTHY.replace(
            "@@inodes",
            "/dev/sdb1 1000000 990000 10000 99% /mnt/old disc\n/dev/sdc1 1000000 500000 500000 50% /data\n\n@@read_only\n/mnt/old\\040disc\n/data\n\n@@meant_to_write\n/\n/data\nnone\n\n@@inodes",
        );
        let facts = Facts::read(&out);
        let of = |level: Level| {
            let all = titles(&facts).into_iter();
            all.filter(|t| t.0 == level)
                .map(|t| t.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(Level::Bad),
            ["Nothing can be saved on the disk at /data"]
        );
        // A disc nobody can write to is full, and always was.
        assert!(of(Level::Warn).is_empty());
        assert_eq!(of(Level::Good)[0], "Disk: 30 GB free");
    }

    #[test]
    fn errors_are_put_together() {
        let line = |who: &str, what: &str| {
            format!(
                r#"{{"SYSLOG_IDENTIFIER":"{who}","MESSAGE":"{what}","_SYSTEMD_UNIT":"{who}.service"}}"#
            )
        };
        let mut lines = vec![line("sshd", "x"), line("api", "first")];
        lines.extend((0..6).map(|i| line("api", &format!("no {i}"))));
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let got = errors(&lines);
        assert_eq!(got, [("api".into(), 7, "no 5".into(), Some("api".into()))]);
    }

    #[test]
    fn says_what_fills_a_disk() {
        let out = "1000\t/\n700\t/var\n600\t/var/lib\n500\t/var/lib/docker\n450\t/var/lib/docker/overlay2\n200\t/home\n190\t/home/ana\n90\t/home/ana/a\n80\t/home/ana/b\n60\t/usr\n5\t/etc\n";
        let got = heaps(out);
        let names: Vec<(&str, bool)> = got
            .iter()
            .map(|h| (h.path.as_str(), h.clean.is_some()))
            .collect();
        assert_eq!(
            names,
            [
                ("/var/lib/docker", true),
                ("/home/ana/a", false),
                ("/home/ana/b", false),
                ("/usr", false),
            ]
        );
        assert!(heaps("").is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn scripts_are_valid_sh() {
        for script in SCRIPTS {
            let ok = std::process::Command::new("sh")
                .args(["-n", "-c", &format!("({script}\n)")])
                .status()
                .unwrap()
                .success();
            assert!(ok, "{script}");
        }
    }
}
