//! A live look at a server: processor, memory, disks, network and what runs.
//! It all comes out of /proc with one command, so nothing gets installed.
//! Other systems than Linux say less.

use std::collections::{HashMap, HashSet};

use super::manager::SharedSshSessionManager;
use super::sftp_ops::exec;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    /// Seconds since the server started.
    pub uptime: Option<f64>,
    /// How many programs wanted the processor in the last 1, 5 and 15 minutes.
    pub load: Option<[f32; 3]>,
    pub cores: usize,
    /// Percent of all cores. None with the first look: it takes two.
    pub cpu: Option<f32>,
    /// Percent of the time the machine under a virtual server gave to others.
    pub stolen: f32,
    pub memory: Option<Memory>,
    pub disks: Vec<Disk>,
    /// Bytes per second.
    pub down: Option<f64>,
    pub up: Option<f64>,
    pub read: Option<f64>,
    pub written: Option<f64>,
    /// Celsius, of the hottest part.
    pub heat: Option<f32>,
    pub apps: Vec<App>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub free: u64,
}

impl Disk {
    /// Percent used, of what programs may use at all.
    pub fn percent(&self) -> f32 {
        let usable = (self.used + self.free).max(1);
        self.used as f32 * 100. / usable as f32
    }
}

/// All processes of one program.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    pub title: String,
    /// Percent of all cores.
    pub cpu: f32,
    pub memory: u64,
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: u32,
    /// When it started, in the kernel's own count. With the pid it names a
    /// process for good: pids are used again.
    pub start: u64,
    pub user: String,
    pub command: String,
    pub cpu: f32,
    pub memory: u64,
    /// Seconds since it started.
    pub age: Option<f64>,
}

/// What is remembered from one look to the next.
#[derive(Debug, Default)]
pub struct Monitor {
    before: Option<Counters>,
    /// User and command line by pid and start.
    names: HashMap<(u32, u64), (String, String)>,
    disks: Vec<Disk>,
    looks: u32,
    /// Someone new runs, whose name isn't known yet.
    strangers: bool,
}

/// Numbers that only grow; the difference between two looks says how fast.
#[derive(Debug, Default)]
struct Counters {
    at: f64,
    busy: u64,
    stolen: u64,
    total: u64,
    down: u64,
    up: u64,
    read: u64,
    written: u64,
    processes: HashMap<(u32, u64), u64>,
}

/// Names and disks change slowly: one look in this many asks for them.
const SLOW: u32 = 8;

const NAMES: &str =
    "s ps; (ps -wweo pid=,user:32=,args= || ps -o pid,user,args) 2>/dev/null | cut -c1-600";
const DISKS: &str = "s disks; if command -v timeout >/dev/null 2>&1; then timeout 5 df -Pk; else df -Pk; fi 2>/dev/null";

impl Monitor {
    fn command(&self) -> String {
        let slow = self.looks.is_multiple_of(SLOW);
        let names = if slow || self.strangers { NAMES } else { ":" };
        let disks = if slow { DISKS } else { ":" };
        format!(
            r#"export LC_ALL=C
s() {{ printf '\n@@%s\n' "$1"; }}
s system; (getconf CLK_TCK || echo 100) 2>/dev/null; (getconf PAGESIZE || echo 4096) 2>/dev/null
if [ -r /proc/stat ]; then
s uptime; cat /proc/uptime
s load; cat /proc/loadavg
s cpu; grep '^cpu' /proc/stat
s memory; cat /proc/meminfo
s network; cat /proc/net/dev
s io; cat /proc/diskstats 2>/dev/null
s heat; cat /sys/class/thermal/thermal_zone*/temp 2>/dev/null
s stat; cat /proc/[0-9]*/stat 2>/dev/null
s statm; grep -s '' /proc/[0-9]*/statm /dev/null
{names}
else
s load; uptime
s cores; sysctl -n hw.ncpu
s size; sysctl -n hw.memsize 2>/dev/null || sysctl -n hw.physmem
s other; ps -Awwo pid=,user=,pcpu=,rss=,args= | cut -c1-600
fi
{disks}
exit 0"#
        )
    }

    fn read(&mut self, out: &str) -> anyhow::Result<Reading> {
        let mut parts: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut part = "";
        for line in out.lines() {
            match line.strip_prefix("@@") {
                Some(name) => part = name,
                None if line.is_empty() => {}
                None => parts.entry(part).or_default().push(line),
            }
        }
        if !parts.contains_key("system") {
            anyhow::bail!("The server didn't say how it is doing");
        }
        let part = |name: &str| parts.get(name).map(Vec::as_slice).unwrap_or_default();
        let number = |i: usize, or: u64| {
            let line = part("system").get(i);
            line.and_then(|l| l.trim().parse().ok()).unwrap_or(or)
        };
        let (tick, page) = (number(0, 100).max(1) as f64, number(1, 4096));

        if parts.contains_key("disks") {
            self.disks = disks(part("disks"));
        }
        self.looks += 1;
        let mut reading = Reading {
            load: load(part("load")),
            disks: self.disks.clone(),
            ..Reading::default()
        };
        if !parts.contains_key("stat") {
            other_system(&mut reading, &part);
            return Ok(reading);
        }

        reading.uptime = part("uptime")
            .first()
            .and_then(|l| l.split_whitespace().next()?.parse().ok());
        reading.memory = memory(part("memory"));
        reading.heat = part("heat")
            .iter()
            .filter_map(|l| l.trim().parse::<f32>().ok())
            .map(|t| if t > 1000. { t / 1000. } else { t })
            .filter(|t| (1. ..150.).contains(t))
            .reduce(f32::max);
        let cpu = part("cpu");
        reading.cores = cpu.len().saturating_sub(1).max(1);

        let mut now = Counters {
            at: reading.uptime.unwrap_or_default(),
            ..Counters::default()
        };
        if let Some(all) = cpu.first() {
            let t: Vec<u64> = all
                .split_whitespace()
                .skip(1)
                .take(8)
                .filter_map(|n| n.parse().ok())
                .collect();
            let of = |i: usize| t.get(i).copied().unwrap_or(0);
            now.total = t.iter().sum();
            now.busy = now.total - of(3) - of(4) - of(7);
            now.stolen = of(7);
        }
        (now.down, now.up) = network(part("network"));
        (now.read, now.written) = io(part("io"));

        for line in part("ps") {
            let mut fields = line.trim_start().splitn(2, char::is_whitespace);
            let Some(pid) = fields.next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            let rest = fields.next().unwrap_or_default().trim_start();
            let (user, command) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            // The start is filled in below: ps has no word for it that all of
            // them know.
            let known = (user.to_string(), command.trim().to_string());
            self.names.insert((pid, 0), known);
        }

        let shared = shared(part("statm"), page);
        let mut processes = Vec::new();
        for line in part("stat") {
            let Some(p) = Stat::parse(line) else { continue };
            let key = (p.pid, p.start);
            now.processes.insert(key, p.ticks);
            if let Some(name) = self.names.remove(&(p.pid, 0)) {
                self.names.insert(key, name);
            }
            processes.push(p);
        }
        self.names.retain(|key, _| now.processes.contains_key(key));
        self.strangers = processes
            .iter()
            .any(|p| !self.names.contains_key(&(p.pid, p.start)));

        let before = self.before.take().filter(|b| now.at > b.at);
        let seconds = before.as_ref().map(|b| now.at - b.at);
        if let (Some(before), Some(seconds)) = (&before, seconds) {
            let total = now.total.saturating_sub(before.total).max(1) as f32;
            let share = |now: u64, before: u64| now.saturating_sub(before) as f32 * 100. / total;
            reading.cpu = Some(share(now.busy, before.busy).min(100.));
            reading.stolen = share(now.stolen, before.stolen);
            let speed = |now: u64, before: u64| Some(now.saturating_sub(before) as f64 / seconds);
            reading.down = speed(now.down, before.down);
            reading.up = speed(now.up, before.up);
            reading.read = speed(now.read, before.read);
            reading.written = speed(now.written, before.written);
        }

        let mut apps: Vec<(App, u64)> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        for p in processes {
            let key = (p.pid, p.start);
            let ticks = match &before {
                Some(b) => match b.processes.get(&key) {
                    Some(then) => p.ticks.saturating_sub(*then),
                    // Started since.
                    None if p.start as f64 / tick >= b.at - 1. => p.ticks,
                    None => 0,
                },
                None => 0,
            };
            let spent = ticks as f64 / tick / seconds.unwrap_or(1.);
            let cpu = (spent * 100. / reading.cores as f64) as f32;
            let (user, command) = self.names.get(&key).cloned().unwrap_or_default();
            let kernel = p.pages == 0;
            if kernel && cpu < 1. {
                continue;
            }
            let memory = p.pages * page;
            let shared = shared.get(&p.pid).copied().unwrap_or(0).min(memory);
            let title = title(p.name, &command);
            let place = *places.entry(title.clone()).or_insert_with(|| {
                apps.push((
                    App {
                        title,
                        cpu: 0.,
                        memory: 0,
                        processes: Vec::new(),
                    },
                    0,
                ));
                apps.len() - 1
            });
            let (app, common) = &mut apps[place];
            app.cpu += cpu;
            // What they share counts once.
            app.memory += memory - shared;
            *common = shared.max(*common);
            app.processes.push(Process {
                pid: p.pid,
                start: p.start,
                user,
                command: if command.is_empty() {
                    p.name.to_string()
                } else {
                    command
                },
                cpu,
                memory,
                age: reading
                    .uptime
                    .map(|up| (up - p.start as f64 / tick).max(0.)),
            });
        }
        reading.apps = apps
            .into_iter()
            .map(|(mut app, common)| {
                app.memory += common;
                app.processes
                    .sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));
                app
            })
            .collect();
        self.before = Some(now);
        Ok(reading)
    }
}

/// One look at the server. The monitor comes back for the next one.
pub async fn look(
    manager: &SharedSshSessionManager,
    sid: &str,
    mut monitor: Monitor,
) -> (Monitor, anyhow::Result<Reading>) {
    let reading = async {
        let (_, out, _) = exec(manager, sid, &monitor.command()).await?;
        monitor.read(&out)
    }
    .await;
    (monitor, reading)
}

struct Stat<'a> {
    pid: u32,
    name: &'a str,
    ticks: u64,
    start: u64,
    pages: u64,
}

impl<'a> Stat<'a> {
    /// `pid (name) S ppid …`. The name may hold anything, brackets included.
    fn parse(line: &'a str) -> Option<Self> {
        let (pid, rest) = line.split_once(" (")?;
        let (name, rest) = rest.rsplit_once(") ")?;
        let fields: Vec<&str> = rest.split(' ').collect();
        // Z: it ended, and only its entry is left.
        if matches!(fields[0], "Z" | "X" | "x") {
            return None;
        }
        // The manual counts from 1 and the state is the third.
        let field = |n: usize| fields.get(n - 3)?.parse::<u64>().ok();
        Some(Self {
            pid: pid.parse().ok()?,
            name,
            ticks: field(14)? + field(15)?,
            start: field(22)?,
            pages: field(24)?,
        })
    }
}

/// Bytes each process shares with others, by pid.
fn shared(lines: &[&str], page: u64) -> HashMap<u32, u64> {
    let parse = |line: &&str| {
        let (path, fields) = line.split_once(':')?;
        let pid = path.strip_prefix("/proc/")?.split('/').next()?;
        let shared: u64 = fields.split(' ').nth(2)?.parse().ok()?;
        Some((pid.parse().ok()?, shared * page))
    };
    lines.iter().filter_map(parse).collect()
}

fn memory(lines: &[&str]) -> Option<Memory> {
    let of = |name: &str| {
        let line = lines.iter().find_map(|l| l.strip_prefix(name))?;
        let kb = line.trim_start_matches(':').split_whitespace().next()?;
        Some(kb.parse::<u64>().ok()? * 1024)
    };
    let total = of("MemTotal")?;
    let available = of("MemAvailable").or_else(|| {
        let cached = of("Buffers").unwrap_or(0) + of("Cached").unwrap_or(0);
        Some(of("MemFree")? + cached)
    })?;
    let swap_total = of("SwapTotal").unwrap_or(0);
    Some(Memory {
        total,
        used: total.saturating_sub(available),
        swap_total,
        swap_used: swap_total.saturating_sub(of("SwapFree").unwrap_or(0)),
    })
}

/// Bytes received and sent, of the cards that lead outside. What goes through
/// containers and tunnels passes one of those as well.
fn network(lines: &[&str]) -> (u64, u64) {
    const INNER: [&str; 13] = [
        "lo",
        "docker",
        "veth",
        "br-",
        "virbr",
        "cni",
        "flannel",
        "cali",
        "tun",
        "tap",
        "wg",
        "tailscale",
        "podman",
    ];
    let mut outside = (0, 0);
    let mut inside = (0, 0);
    for line in lines {
        let Some((name, numbers)) = line.split_once(':') else {
            continue;
        };
        let n: Vec<u64> = numbers
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        let (Some(down), Some(up)) = (n.first(), n.get(8)) else {
            continue;
        };
        let name = name.trim();
        let sum = if name == "lo" {
            continue;
        } else if INNER.iter().any(|i| name.starts_with(i)) {
            &mut inside
        } else {
            &mut outside
        };
        sum.0 += down;
        sum.1 += up;
    }
    if outside == (0, 0) {
        inside
    } else {
        outside
    }
}

/// Bytes read from and written to whole disks: their partitions are listed
/// again on their own.
fn io(lines: &[&str]) -> (u64, u64) {
    let whole = |name: &str| {
        let letters = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase());
        ["sd", "vd", "xvd", "hd"]
            .iter()
            .any(|kind| name.strip_prefix(kind).is_some_and(letters))
            || (name.starts_with("nvme") || name.starts_with("mmcblk")) && !name.contains('p')
    };
    let mut sum = (0, 0);
    for line in lines {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.get(2).is_some_and(|name| whole(name)) {
            let sectors = |i: usize| f.get(i).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            sum.0 += sectors(5) * 512;
            sum.1 += sectors(9) * 512;
        }
    }
    sum
}

/// Real disks out of `df -Pk`, the one everything is on first.
pub(super) fn disks(lines: &[&str]) -> Vec<Disk> {
    let mut seen = HashSet::new();
    let mut disks: Vec<Disk> = Vec::new();
    for line in lines {
        let mut rest = *line;
        let mut field = || {
            let s = rest.trim_start();
            let end = s.find(char::is_whitespace).unwrap_or(s.len());
            let (word, tail) = s.split_at(end);
            rest = tail;
            word
        };
        let (device, size, used, free, _) = (field(), field(), field(), field(), field());
        let mount = rest.trim();
        let kb = |s: &str| s.parse::<u64>().ok().map(|k| k * 1024);
        let (Some(total), Some(used), Some(free)) = (kb(size), kb(used), kb(free)) else {
            continue;
        };
        let real = device.starts_with("/dev/") && !device.starts_with("/dev/loop")
            || device.contains(":/")
            || device.starts_with("//");
        let hidden = ["/boot/efi", "/efi", "/snap", "/etc/", "/run/"]
            .iter()
            .any(|p| mount.starts_with(p));
        let shown = mount == "/" || real && !hidden;
        // The same disk can hang in several places.
        if !shown || total == 0 || !seen.insert(device.to_string()) && mount != "/" {
            continue;
        }
        disks.push(Disk {
            mount: mount.to_string(),
            total,
            used,
            free,
        });
    }
    disks.sort_by_key(|d| (d.mount != "/", d.mount.clone()));
    disks
}

/// `0.10 0.05 0.01 1/200 4242`, or the end of `uptime`.
fn load(lines: &[&str]) -> Option<[f32; 3]> {
    let line = lines.first()?;
    let numbers = line.rsplit("average").next()?;
    let mut n = numbers
        .split(|c: char| c.is_whitespace() || c == ':' || c == 's')
        .map(|w| w.trim_matches(',').replace(',', "."))
        .filter_map(|w| w.parse::<f32>().ok());
    Some([n.next()?, n.next()?, n.next()?])
}

/// macOS and the BSDs: what `ps` and `sysctl` say.
fn other_system<'a>(reading: &mut Reading, part: &impl Fn(&str) -> &'a [&'a str]) {
    let number = |name: &str| part(name).first()?.trim().parse::<u64>().ok();
    reading.cores = number("cores").unwrap_or(1).max(1) as usize;
    let mut apps: HashMap<String, App> = HashMap::new();
    for line in part("other") {
        let mut rest = *line;
        let mut field = || {
            let s = rest.trim_start();
            let end = s.find(char::is_whitespace).unwrap_or(s.len());
            let (word, tail) = s.split_at(end);
            rest = tail;
            word
        };
        let (pid, user, cpu, kb) = (field(), field(), field(), field());
        let command = rest.trim();
        let (Ok(pid), Ok(cpu), Ok(kb)) = (
            pid.parse(),
            cpu.replace(',', ".").parse::<f32>(),
            kb.parse::<u64>(),
        ) else {
            continue;
        };
        let cpu = cpu / reading.cores as f32;
        let title = title(command, command);
        let app = apps.entry(title.clone()).or_insert_with(|| App {
            title,
            cpu: 0.,
            memory: 0,
            processes: Vec::new(),
        });
        app.cpu += cpu;
        app.memory += kb * 1024;
        app.processes.push(Process {
            pid,
            start: 0,
            user: user.to_string(),
            command: command.to_string(),
            cpu,
            memory: kb * 1024,
            age: None,
        });
    }
    reading.apps = apps.into_values().collect();
    reading.cpu = Some(reading.apps.iter().map(|a| a.cpu).sum::<f32>().min(100.));
    if let Some(total) = number("size") {
        let used: u64 = reading.apps.iter().map(|a| a.memory).sum();
        reading.memory = Some(Memory {
            total,
            used: used.min(total),
            ..Memory::default()
        });
    }
}

/// What people call a program: `nginx` for "nginx: worker process",
/// `node api/server.js` for "/usr/bin/node /srv/api/server.js".
pub(super) fn title(name: &str, command: &str) -> String {
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = words.first().filter(|w| !w.starts_with('[')) else {
        return name.trim_matches(['[', ']']).to_string();
    };
    let base = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    // "nginx: master process", "postgres: writer", "sshd: ana@pts/0".
    if let Some(own) = first.strip_suffix(':') {
        return base(own);
    }
    let program = base(first.trim_start_matches('-'));
    let bare = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    match bare {
        "java" => {
            if let Some(i) = words.iter().position(|w| *w == "-jar") {
                if let Some(jar) = words.get(i + 1) {
                    return format!("java {}", base(jar));
                }
            }
            // Options that take the next word.
            let mut rest = words.iter().skip(1);
            while let Some(word) = rest.next() {
                if matches!(*word, "-cp" | "-classpath" | "-p" | "--module-path") {
                    rest.next();
                } else if !word.starts_with('-') {
                    return format!("java {}", word.rsplit('.').next().unwrap_or(word));
                }
            }
            program
        }
        "node" | "nodejs" | "python" | "ruby" | "perl" | "php" | "bash" | "sh" | "dash" | "zsh"
        | "deno" | "bun" | "dotnet" => {
            let mut rest = words.iter().skip(1);
            while let Some(word) = rest.next() {
                if *word == "-m" {
                    if let Some(module) = rest.next() {
                        return format!("{program} {module}");
                    }
                } else if *word == "-c" || *word == "-e" {
                    break;
                } else if !word.starts_with('-') && *word != "run" {
                    return format!("{program} {}", script(word));
                }
            }
            program
        }
        _ => program,
    }
}

/// A script's name, with its folder when many are called that.
fn script(path: &str) -> String {
    const COMMON: [&str; 12] = [
        "index.js",
        "main.js",
        "server.js",
        "app.js",
        "index.ts",
        "server.mjs",
        "main.py",
        "app.py",
        "manage.py",
        "__main__.py",
        "www",
        "cli.js",
    ];
    let mut parts = path.rsplit('/').filter(|p| !p.is_empty() && *p != ".");
    let file = parts.next().unwrap_or(path);
    let folder = parts.find(|p| !["dist", "build", "src", "bin", "lib", "server"].contains(p));
    match folder {
        Some(folder) if COMMON.contains(&file) => format!("{folder}/{file}"),
        _ => file.to_string(),
    }
}

// ---------- stopping one ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// It was told to. It may take a moment, or not listen.
    Asked,
    /// It wasn't there anymore.
    Gone,
    /// It is somebody else's: that takes root.
    NotAllowed,
}

/// Tells processes to end, or ends them without asking when `force`.
pub async fn stop(
    manager: &SharedSshSessionManager,
    sid: &str,
    processes: &[(u32, u64)],
    force: bool,
) -> anyhow::Result<Stopped> {
    let signal = if force { "KILL" } else { "TERM" };
    let list: Vec<String> = processes
        .iter()
        .map(|(pid, start)| format!("{pid}:{start}"))
        .collect();
    // Only the very same process: after "pid (name) " its start is the 20th.
    let script = format!(
        r#"export LC_ALL=C; asked=0; no=0
for p in {}; do
  pid=${{p%%:*}}; start=${{p#*:}}
  if [ "$start" != 0 ]; then
    set -- $(sed 's/^.*) //' "/proc/$pid/stat" 2>/dev/null)
    [ "${{20}}" = "$start" ] || continue
  fi
  if said=$(kill -{signal} "$pid" 2>&1); then asked=1
  else case "$said" in *ermitted*|*ermission*) no=1;; esac; fi
done
if [ $no = 1 ]; then echo no; elif [ $asked = 1 ]; then echo asked; else echo gone; fi"#,
        list.join(" ")
    );
    let (_, out, err) = exec(manager, sid, &script).await?;
    match out.trim() {
        "asked" => Ok(Stopped::Asked),
        "gone" => Ok(Stopped::Gone),
        "no" => Ok(Stopped::NotAllowed),
        _ => anyhow::bail!(
            "{}",
            err.lines().last().unwrap_or("The server didn't answer")
        ),
    }
}

/// Where a process comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// The systemd service that started it, without ".service". Ending the
    /// process isn't enough then: systemd starts it again.
    pub service: Option<String>,
    pub in_container: bool,
    pub folder: Option<String>,
}

pub async fn origin(
    manager: &SharedSshSessionManager,
    sid: &str,
    pid: u32,
) -> anyhow::Result<Origin> {
    let script = format!("cat /proc/{pid}/cgroup; echo; readlink /proc/{pid}/cwd; exit 0");
    let (_, out, _) = exec(manager, sid, &script).await?;
    let (groups, folder) = out.split_once("\n\n").unwrap_or((&out, ""));
    let mut origin = Origin {
        folder: Some(folder.trim().to_string()).filter(|f| !f.is_empty()),
        ..service_of(groups)
    };
    if origin.folder.as_deref() == Some("/") {
        origin.folder = None;
    }
    Ok(origin)
}

pub(super) fn service_of(groups: &str) -> Origin {
    let mut origin = Origin::default();
    for path in groups.lines().filter_map(|l| l.splitn(3, ':').nth(2)) {
        if ["docker", "libpod", "containerd", "kubepods", "lxc"]
            .iter()
            .any(|c| path.contains(c))
        {
            origin.in_container = true;
        }
        let unit = path
            .split('/')
            .rev()
            .find_map(|part| part.strip_suffix(".service"));
        // user@1000.service is a whole login, not a program.
        if let Some(unit) = unit.filter(|u| !u.starts_with("user@")) {
            origin.service.get_or_insert_with(|| unescape(unit));
        }
    }
    if origin.in_container {
        origin.service = None;
    }
    origin
}

/// systemd writes odd characters of unit names as `\x2d`.
fn unescape(unit: &str) -> String {
    unit.replace("\\x2d", "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look_at(up: f64, busy: u64, idle: u64, ticks: u64, net: u64) -> String {
        format!(
            "\n@@system\n100\n4096\n\n@@uptime\n{up} 100.0\n\n@@load\n0.50 0.25 0.10 1/200 4242\n\n@@cpu\ncpu  {busy} 0 0 {idle} 0 0 0 0 0 0\ncpu0 1 0 0 1 0 0 0 0 0 0\ncpu1 1 0 0 1 0 0 0 0 0 0\n\n@@memory\nMemTotal:       2000 kB\nMemFree:         100 kB\nMemAvailable:    500 kB\nSwapTotal:      1000 kB\nSwapFree:        400 kB\n\n@@network\nInter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 999999 1 0 0 0 0 0 0 999999 1 0 0 0 0 0 0\n  eth0: {net} 1 0 0 0 0 0 0 {net} 1 0 0 0 0 0 0\ndocker0: 777777 1 0 0 0 0 0 0 777777 1 0 0 0 0 0 0\n\n@@io\n 8 0 sda 10 0 100 0 10 0 200 0 0 0 0\n 8 1 sda1 10 0 100 0 10 0 200 0 0 0 0\n 259 0 nvme0n1 10 0 1 0 10 0 2 0 0 0 0\n 259 1 nvme0n1p1 10 0 1 0 10 0 2 0 0 0 0\n\n@@heat\n45000\n52500\n\n@@stat\n1 (systemd) S 0 1 1 0 -1 4194560 1 1 1 1 5 5 1 1 20 0 1 0 1 1 25 1\n10 (nginx) S 1 1 1 0 -1 4194560 1 1 1 1 {ticks} 0 1 1 20 0 1 0 500 1 50 1\n11 (nginx) S 1 1 1 0 -1 4194560 1 1 1 1 0 0 1 1 20 0 1 0 501 1 50 1\n20 (we (ird) x) S 1 1 1 0 -1 4194560 1 1 1 1 0 0 1 1 20 0 1 0 900 1 10 1\n30 (kworker/0:1) S 2 0 0 0 -1 69238880 0 0 0 0 0 0 0 0 20 0 1 0 90 0 0 1\n\n@@statm\n/proc/1/statm:9 25 5 1 0 1 0\n/proc/10/statm:9 50 20 1 0 1 0\n/proc/11/statm:9 50 30 1 0 1 0\n\n@@ps\n    1 root     /sbin/init\n   10 www-data nginx: worker process\n   11 www-data nginx: worker process\n   20 ana      /opt/we (ird) x --flag\n   30 root     [kworker/0:1]\n\n@@disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000 800 100 89% /\ntmpfs 100 0 100 0% /run\n/dev/loop3 100 100 0 100% /snap/core/1\n/dev/sdb1 500 50 450 10% /mnt/my data\n/dev/sda1 1000 800 100 89% /var/lib/docker/btrfs\n"
        )
    }

    #[test]
    fn two_looks_say_how_fast_things_go() {
        let mut monitor = Monitor::default();
        let first = monitor.read(&look_at(100., 1000, 5000, 0, 1000)).unwrap();
        assert_eq!((first.cpu, first.down, first.cores), (None, None, 2));
        assert_eq!(first.load, Some([0.5, 0.25, 0.1]));
        assert_eq!(first.heat, Some(52.5));
        let memory = first.memory.unwrap();
        assert_eq!(
            (memory.used, memory.swap_used),
            (1500 * 1024, 600 * 1024),
            "what programs can still get isn't used"
        );
        let mounts: Vec<&str> = first.disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/mnt/my data"]);
        assert_eq!(first.disks[0].percent().round(), 89.);

        // Two seconds later: 100 ticks busy out of 400.
        let next = monitor.read(&look_at(102., 1100, 5300, 200, 5000)).unwrap();
        assert_eq!(next.cpu, Some(25.));
        assert_eq!(next.down, Some(2000.));
        let nginx = next.apps.iter().find(|a| a.title == "nginx").unwrap();
        assert_eq!(nginx.processes.len(), 2);
        assert_eq!(nginx.cpu, 50., "one of two cores");
        // 30 and 20 pages of their own, 30 at most in common.
        assert_eq!(nginx.memory, (30 + 20 + 30) * 4096);
        assert_eq!(nginx.processes[0].user, "www-data");
        assert_eq!(nginx.processes[0].age, Some(97.));
        let odd = next.apps.iter().find(|a| a.title == "we").unwrap();
        assert_eq!(odd.processes[0].command, "/opt/we (ird) x --flag");
        assert!(!next.apps.iter().any(|a| a.title.contains("kworker")));
    }

    #[test]
    fn asks_for_names_only_when_it_has_to() {
        let mut monitor = Monitor::default();
        assert!(monitor.command().contains("s ps;"));
        monitor.read(&look_at(100., 1, 1, 0, 1)).unwrap();
        assert!(!monitor.command().contains("s ps;"));
        assert!(!monitor.command().contains("s disks;"));
        let stranger = look_at(102., 1, 1, 0, 1).replace("501 1 50 1", "777 1 50 1");
        let stranger = stranger.split("@@ps").next().unwrap();
        let reading = monitor.read(stranger).unwrap();
        assert!(monitor.command().contains("s ps;"));
        assert!(!reading.disks.is_empty(), "the disks are remembered");
        assert!(monitor.read("Permission denied").is_err());
    }

    #[test]
    fn names_people_know() {
        for (command, wanted) in [
            ("nginx: master process /usr/sbin/nginx", "nginx"),
            ("php-fpm: pool www", "php-fpm"),
            ("postgres: 16/main: checkpointer", "postgres"),
            ("sshd: ana@pts/0", "sshd"),
            ("-bash", "bash"),
            ("/usr/bin/node /srv/api/server.js", "node api/server.js"),
            (
                "node /srv/shop/dist/index.js --port 3000",
                "node shop/index.js",
            ),
            ("node worker.js", "node worker.js"),
            ("python3 -m uvicorn main:app", "python3 uvicorn"),
            ("/usr/bin/python3.12 /opt/bot/bot.py", "python3.12 bot.py"),
            (
                "java -Xmx4G -jar /srv/mc/paper-1.21.jar nogui",
                "java paper-1.21.jar",
            ),
            (
                "java -cp a:b -Xmx1G org.elastic.Bootstrap",
                "java Bootstrap",
            ),
            (
                "/usr/lib/postgresql/16/bin/postgres -D /var/lib",
                "postgres",
            ),
            ("bash -c 'sleep 1'", "bash"),
        ] {
            assert_eq!(title("x", command), wanted, "{command}");
        }
        assert_eq!(title("kworker/0:1", "[kworker/0:1]"), "kworker/0:1");
        assert_eq!(title("defunct", ""), "defunct");
    }

    #[test]
    fn other_systems_say_something_too() {
        let out = "\n@@system\n100\n4096\n\n@@load\n10:01  up 3 days, 2 users, load averages: 1.50 1.25 1.00\n\n@@cores\n4\n\n@@size\n8589934592\n\n@@other\n  1 root 0.0 1024 /sbin/launchd\n 50 ana 80.0 2048 /usr/local/bin/node /srv/a/x.js\n\n@@disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk1s1 1000 800 100 89% /\n";
        let reading = Monitor::default().read(out).unwrap();
        assert_eq!(reading.load, Some([1.5, 1.25, 1.]));
        assert_eq!((reading.cores, reading.cpu), (4, Some(20.)));
        assert_eq!(reading.memory.unwrap().used, 3 * 1024 * 1024);
        assert_eq!(reading.disks.len(), 1);
    }

    #[test]
    fn knows_the_service_behind_a_process() {
        let of = |groups| service_of(groups).service;
        assert_eq!(of("0::/system.slice/nginx.service"), Some("nginx".into()));
        let old = "2:cpu:/system.slice/ssh.service\n1:name=systemd:/system.slice/ssh.service";
        assert_eq!(of(old), Some("ssh".into()));
        let own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/bot.service";
        assert_eq!(of(own), Some("bot".into()));
        let login = "0::/user.slice/user-1000.slice/session-3.scope";
        assert_eq!(of(login), None);
        let boxed = service_of("0::/system.slice/docker-0123.scope");
        assert!(boxed.in_container && boxed.service.is_none());
    }
}
