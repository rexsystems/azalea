//! Minecraft servers on a server: finding them, who plays, how fast they
//! tick, their console, starting and stopping, and backups of the world.
//!
//! Commands go through the game's own remote console (RCON) when it is on,
//! over the SSH connection, so its port can stay closed. Otherwise they are
//! typed into the tmux or screen the game runs in.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context as _};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

use super::containers::Engine;
use super::manager::SharedSshSessionManager;
use super::services;
use super::sftp_ops::{connection, exec, follow, sh_quote};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Server {
    pub folder: String,
    pub settings: Settings,
    pub running: Option<Running>,
    /// What starts and stops it, when something does.
    pub keeper: Option<Keeper>,
    /// Start scripts and jars in its folder.
    pub scripts: Vec<String>,
    pub jars: Vec<String>,
    /// Mojang's terms were accepted. It doesn't start otherwise.
    pub eula: bool,
    /// Where the server itself can reach it.
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    /// When it started, as the kernel counts: with the pid it is one process.
    pub start: u64,
    pub user: String,
    pub command: String,
    /// A terminal it runs in, where commands can be typed.
    pub terminal: Option<Terminal>,
    /// Scripts it was started from, which may start it again when it ends:
    /// the pid and the start of each.
    pub scripts: Vec<(u32, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminal {
    /// Its pane.
    Tmux(String),
    /// The screen's pid, and the window.
    Screen(u32, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keeper {
    Service(String),
    Container(Engine, String),
}

/// What `server.properties` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub port: u16,
    pub motd: String,
    pub world: String,
    pub rcon: Option<(u16, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            port: 25565,
            motd: String::new(),
            world: "world".into(),
            rcon: None,
        }
    }
}

impl Running {
    /// The most memory Java may use for the game, from `-Xmx4G`.
    pub fn most_memory(&self) -> Option<u64> {
        let mut words = self.command.split_whitespace().rev();
        let most = words.find_map(|w| w.strip_prefix("-Xmx"))?;
        let letter = most.trim_start_matches(|c: char| c.is_ascii_digit());
        let number: u64 = most[..most.len() - letter.len()].parse().ok()?;
        let shift = match letter.to_ascii_lowercase().as_str() {
            "" => 0,
            "k" => 10,
            "m" => 20,
            "g" => 30,
            _ => return None,
        };
        number.checked_mul(1 << shift)
    }
}

impl Server {
    /// What to call it: its container or the end of its folder's path, unless
    /// that says nothing and the welcome text does.
    pub fn name(&self) -> String {
        let name = match &self.keeper {
            Some(Keeper::Container(_, name)) => name,
            _ => self.folder.rsplit('/').next().unwrap_or(&self.folder),
        };
        // Panels like Pterodactyl call everything by its uuid.
        let empty = matches!(name, "data" | "server") || uuid::Uuid::parse_str(name).is_ok();
        let motd = plain(&self.settings.motd);
        let motd = motd.lines().next().unwrap_or_default().trim();
        if empty && !motd.is_empty() && motd != "A Minecraft Server" {
            motd.to_string()
        } else {
            name.to_string()
        }
    }

    /// Whether commands can be sent to it.
    pub fn listens(&self) -> bool {
        self.running.is_some() && (self.settings.rcon.is_some() || self.has_terminal())
    }

    fn has_terminal(&self) -> bool {
        let running = self.running.as_ref();
        running.is_some_and(|r| r.terminal.is_some())
    }

    pub fn log(&self) -> String {
        format!("{}/logs/latest.log", self.folder)
    }
}

/// Without the game's color codes.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

// ---------- finding them ----------

const FIND: &str = r#"export LC_ALL=C; PATH="$PATH:/usr/local/bin:/snap/bin"
start() { sed 's/^.*) //' "/proc/$1/stat" 2>/dev/null | cut -d' ' -f20; }
line() { tr '\0' ' ' <"/proc/$1/cmdline" 2>/dev/null; echo; }
about() {
  echo "@@server"; echo "folder $1"
  echo "@@properties"; cat "$1/server.properties"; echo
  echo "@@files"; ls -p "$1" 2>/dev/null | grep -E '\.(sh|jar)$'; grep -s '^eula=' "$1/eula.txt"; echo
  for u in /etc/systemd/system/*.service; do [ -r "$u" ] && awk -v d="$1" '
    /^WorkingDirectory=/ { w = substr($0, 18); sub("/$", "", w); if (w == d) here = 1 }
    /^ExecStart=/ { if (index($0, d "/")) here = 1; if (tolower(substr($0, 11)) ~ /java|start|run|jar|minecraft/) game = 1 }
    /^Type=oneshot/ { once = 1 }
    END { exit !(here && game && !once) }' "$u" && { echo "@@unit ${u##*/}"; break; }; done
}
known=" "; owners=" "
for c in /proc/[0-9]*/comm; do
  p=${c%/comm}; p=${p#/proc/}
  [ "$(cat "$c" 2>/dev/null)" = java ] || continue
  d=$(readlink "/proc/$p/cwd" 2>/dev/null); o=$(stat -c %U "/proc/$p" 2>/dev/null)
  if [ -z "$d" ]; then line "$p" | grep -qiE 'paper|spigot|purpur|minecraft|fabric|forge|folia|nogui' && echo "@@hidden $o"; continue; fi
  [ -f "$d/server.properties" ] || continue
  grep -qE '/(docker|libpod|kubepods|lxc)' "/proc/$p/cgroup" 2>/dev/null && continue
  case "$known" in *" $d "*) continue;; esac; known="$known$d "
  case "$owners" in *" $o "*) ;; *) owners="$owners$o ";; esac
  about "$d"
  echo "@@process $p $(start "$p") $o $(tr '\0' '\n' <"/proc/$p/environ" 2>/dev/null | sed -n 's/^WINDOW=//p')"; line "$p"
  echo "@@groups"; cat "/proc/$p/cgroup"
  echo "@@parents"; q=$p; for i in 1 2 3 4 5 6; do
    q=$(sed -n 's/^PPid:[^0-9]*//p' "/proc/$q/status" 2>/dev/null); [ "${q:-1}" -gt 1 ] || break
    echo "$q $(start "$q") $(cat "/proc/$q/comm")"; line "$q"; done
done
echo "@@panes"; f='#{pane_pid} #{session_name}:#{window_index}.#{pane_index}'
command -v tmux >/dev/null 2>&1 && for o in $owners; do
  if [ "$(id -u)" = 0 ] && [ "$o" != root ]; then su -s /bin/sh "$o" -c "tmux list-panes -a -F '$f'" 2>/dev/null
  elif [ "$o" = "$(id -un)" ]; then tmux list-panes -a -F "$f" 2>/dev/null; fi; done
for e in docker podman; do command -v $e >/dev/null 2>&1 || continue
  for n in $($e ps -a --format '{{.Names}}' 2>/dev/null); do
    $e inspect -f '{{range .Mounts}}{{.Source}}{{"\n"}}{{end}}' "$n" 2>/dev/null | while read -r d; do
      [ -n "$d" ] && [ -f "$d/server.properties" ] || continue
      about "$d"; set -- $($e inspect -f '{{.State.Running}} {{.State.Pid}} {{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' "$n")
      p=$($e top "$n" -eo pid,comm 2>/dev/null | awk '$2 == "java" { print $1; exit }'); p=${p:-$2}
      echo "@@container $e $n $1 $p $(start "$p") $3"; line "$p"
      break
    done
  done
done
case "$HOME" in /home/*|/root|/|"") h=;; *) h=$HOME;; esac
find ${h:+"$h"} /home /root /opt /srv /minecraft /var/games /var/lib/pterodactyl/volumes -xdev -maxdepth 5 \( -name '.?*' -o -name node_modules -o -name backups -o -name region -o -name plugins -o -name libraries \) -prune -o -name server.properties -print 2>/dev/null | sort -u | head -40 | while read -r f; do
  d=${f%/server.properties}; case "$known" in *" $d "*) continue;; esac; about "$d"; done
exit 0"#;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    /// The ones that run come first.
    pub servers: Vec<Server>,
    /// One runs as this user, and only root sees where.
    pub hidden: Option<String>,
}

pub async fn find(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<Search> {
    let (_, out, _) = exec(manager, sid, FIND).await?;
    Ok(read_search(&out))
}

/// What stands above the game's process, and around it.
#[derive(Default)]
struct Around {
    parents: Vec<Parent>,
    groups: String,
    window: String,
}

struct Parent {
    pid: u32,
    start: u64,
    name: String,
    /// None until its line comes.
    command: Option<String>,
}

fn two_numbers<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<(u32, u64)> {
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

fn running((pid, start): (u32, u64)) -> Running {
    Running {
        pid,
        start,
        user: String::new(),
        command: String::new(),
        terminal: None,
        scripts: Vec::new(),
    }
}

fn read_search(out: &str) -> Search {
    let mut search = Search::default();
    let mut around: Vec<Around> = Vec::new();
    let mut panes: Vec<(u32, String)> = Vec::new();
    let mut properties = String::new();
    let mut part = "";
    for line in out.lines() {
        if let Some(mark) = line.strip_prefix("@@") {
            let (name, rest) = mark.split_once(' ').unwrap_or((mark, ""));
            let mut words = rest.split_whitespace();
            part = name;
            if name == "server" {
                properties.clear();
                search.servers.push(Server {
                    address: "127.0.0.1".into(),
                    ..Server::default()
                });
                around.push(Around::default());
            }
            if name == "hidden" {
                search.hidden = Some(rest.trim().to_string());
            }
            let (Some(server), Some(around)) = (search.servers.last_mut(), around.last_mut())
            else {
                continue;
            };
            match name {
                "unit" => {
                    let unit = rest.trim().strip_suffix(".service");
                    server.keeper = unit.map(|unit| Keeper::Service(unit.to_string()));
                }
                "process" => {
                    server.running = two_numbers(&mut words).map(running);
                    if let Some(running) = &mut server.running {
                        running.user = words.next().unwrap_or_default().to_string();
                    }
                    around.window = words.next().unwrap_or("0").to_string();
                }
                "container" => {
                    let engine = match words.next() {
                        Some("podman") => Engine::Podman,
                        _ => Engine::Docker,
                    };
                    let Some(name) = words.next() else { continue };
                    server.keeper = Some(Keeper::Container(engine, name.to_string()));
                    if words.next() == Some("true") {
                        server.running = two_numbers(&mut words).map(running);
                        if let Some(address) = words.next() {
                            server.address = address.to_string();
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if part == "panes" {
            let pane = line.split_once(' ');
            panes.extend(pane.and_then(|(pid, at)| Some((pid.parse().ok()?, at.to_string()))));
            continue;
        }
        let (Some(server), Some(around)) = (search.servers.last_mut(), around.last_mut()) else {
            continue;
        };
        match part {
            "server" => {
                let folder = line.strip_prefix("folder ").unwrap_or_default();
                server.folder = folder.trim_end_matches('/').to_string();
            }
            "properties" => {
                properties.push_str(line);
                properties.push('\n');
                server.settings = read_settings(&properties);
            }
            "files" if line.ends_with(".sh") => server.scripts.push(line.to_string()),
            "files" if line.ends_with(".jar") => server.jars.push(line.to_string()),
            "files" => server.eula |= line.trim() == "eula=true",
            "process" | "container" => {
                if let Some(running) = &mut server.running {
                    running.command.push_str(line.trim());
                }
            }
            "groups" => {
                around.groups.push_str(line);
                around.groups.push('\n');
            }
            // Two lines each: numbers and name, then the command line.
            "parents" => {
                let last = around.parents.last_mut();
                if let Some(last) = last.filter(|p| p.command.is_none()) {
                    last.command = Some(line.trim().to_string());
                    continue;
                }
                let mut words = line.splitn(3, ' ');
                let numbers = two_numbers(&mut words);
                around.parents.extend(numbers.map(|(pid, start)| Parent {
                    pid,
                    start,
                    name: words.next().unwrap_or_default().to_string(),
                    command: None,
                }));
            }
            _ => {}
        }
    }
    for (server, around) in search.servers.iter_mut().zip(around) {
        let Some(running) = &mut server.running else {
            continue;
        };
        let pane = |pid: u32| {
            let pane = panes.iter().find(|(pane, _)| *pane == pid);
            pane.map(|(_, at)| Terminal::Tmux(at.clone()))
        };
        // Java itself is the pane's program when a session was made for it.
        running.terminal = pane(running.pid).or_else(|| {
            around.parents.iter().find_map(|p| {
                if p.name.to_ascii_lowercase().starts_with("screen") {
                    return Some(Terminal::Screen(p.pid, around.window.clone()));
                }
                pane(p.pid)
            })
        });
        let scripts = around.parents.iter().take_while(|p| is_script(p));
        running.scripts = scripts.map(|p| (p.pid, p.start)).collect();
        // tmux started from a login belongs to that, not to the game.
        let service = super::monitor::service_of(&around.groups).service;
        if let Some(service) = service.filter(|s| !s.starts_with("tmux")) {
            server.keeper.get_or_insert(Keeper::Service(service));
        }
    }
    let mut seen = std::collections::HashSet::new();
    search.servers.retain(|s| seen.insert(s.folder.clone()));
    search.servers.sort_by_key(|s| s.running.is_none());
    search
}

/// A shell that runs a script, not one somebody types in.
fn is_script(p: &Parent) -> bool {
    let shells = ["sh", "bash", "dash", "zsh", "ash", "busybox"];
    let command = p.command.as_deref().unwrap_or_default();
    let mut words = command.split_whitespace().skip(1);
    p.name.ends_with(".sh")
        || shells.contains(&p.name.as_str()) && words.any(|w| w == "-c" || !w.starts_with('-'))
}

/// `key=value` lines, as Java reads them: the last one counts.
fn property<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().rev().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then_some(value.trim())
    })
}

fn read_settings(text: &str) -> Settings {
    let of = |key| property(text, key).map(unescape);
    let default = Settings::default();
    let on = of("enable-rcon").is_some_and(|v| v == "true");
    let password = of("rcon.password").filter(|p| on && !p.is_empty());
    Settings {
        port: of("server-port")
            .and_then(|p| p.parse().ok())
            .unwrap_or(default.port),
        motd: of("motd").unwrap_or_default(),
        world: of("level-name")
            .filter(|w| !w.is_empty())
            .unwrap_or(default.world),
        rcon: password.map(|password| {
            let port = of("rcon.port").and_then(|p| p.parse().ok());
            (port.unwrap_or(25575), password)
        }),
    }
}

/// Java writes `é` as `\u00e9` and puts a backslash before `:` and `=`.
fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let code: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&code, 16).ok();
                out.extend(code.and_then(char::from_u32));
            }
            Some('n') => out.push('\n'),
            Some('t') => out.push(' '),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// Runs a script as `user` when this is root: tmux and screen belong to one.
fn as_user(user: &str, script: &str) -> String {
    let (user, script) = (sh_quote(user), sh_quote(script));
    format!("if [ \"$(id -u)\" = 0 ] && [ {user} != root ]; then exec su -s /bin/sh {user} -c {script}; fi; exec sh -c {script}")
}

/// Runs a script as who the folder belongs to: root would leave files there
/// that the game can't touch.
fn as_owner(folder: &str, script: &str) -> String {
    let (folder, script) = (sh_quote(folder), sh_quote(script));
    format!("o=$(stat -c %U {folder} 2>/dev/null); case \"$(id -u) $o\" in '0 root'|'0 UNKNOWN'|'0 ') ;; '0 '*) exec su -s /bin/sh \"$o\" -c {script};; esac; exec sh -c {script}")
}

// ---------- the remote console ----------

/// A signed-in remote console. One stays open while somebody looks: the game
/// writes a line to its log for each that comes and goes.
struct Console<S> {
    stream: S,
    next: i32,
    /// The way to ask for the players and the pace that works here.
    list: usize,
    pace: usize,
    no_mspt: bool,
}

type SshConsole = Console<russh::ChannelStream<russh::client::Msg>>;

const LOGIN: i32 = 3;
const COMMAND: i32 = 2;
/// Longer answers come in several pieces of this size.
const PIECE: usize = 4096;
/// The game reads no more than this at once, and hangs up on longer ones.
const LONGEST: usize = 1446;

impl<S: AsyncRead + AsyncWrite + Unpin> Console<S> {
    async fn sign_in(stream: S, password: &str) -> anyhow::Result<Self> {
        let mut console = Self {
            stream,
            next: 1,
            list: 0,
            pace: 0,
            no_mspt: false,
        };
        let id = console.send(LOGIN, password).await?;
        loop {
            let (answered, kind, _) = console.receive().await?;
            if answered == -1 {
                bail!("The remote console doesn't take the password in server.properties. Restart the game, so that it reads the file again.");
            }
            // Some send an empty line first.
            if answered == id && kind == COMMAND {
                return Ok(console);
            }
        }
    }

    async fn send(&mut self, kind: i32, text: &str) -> anyhow::Result<i32> {
        let id = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        // In one piece: the game takes what it reads at once for a packet.
        let mut packet = Vec::with_capacity(text.len() + 14);
        packet.extend_from_slice(&(text.len() as i32 + 10).to_le_bytes());
        packet.extend_from_slice(&id.to_le_bytes());
        packet.extend_from_slice(&kind.to_le_bytes());
        packet.extend_from_slice(text.as_bytes());
        packet.extend_from_slice(&[0, 0]);
        self.stream.write_all(&packet).await?;
        self.stream.flush().await?;
        Ok(id)
    }

    async fn receive(&mut self) -> anyhow::Result<(i32, i32, Vec<u8>)> {
        let mut four = [0; 4];
        self.stream.read_exact(&mut four).await?;
        let length = i32::from_le_bytes(four);
        if !(10..=1 << 20).contains(&length) {
            bail!("That isn't a Minecraft remote console");
        }
        let mut packet = vec![0; length as usize];
        self.stream.read_exact(&mut packet).await?;
        let number = |at: usize| {
            let bytes = packet[at..at + 4].try_into().expect("four bytes");
            i32::from_le_bytes(bytes)
        };
        let (id, kind) = (number(0), number(4));
        packet.truncate(packet.len() - 2);
        Ok((id, kind, packet.split_off(8)))
    }

    /// Runs a command and returns what the game says to it.
    async fn run(&mut self, command: &str) -> anyhow::Result<String> {
        let command = one_line(command);
        if command.len() > LONGEST {
            bail!("This command is too long for the remote console");
        }
        let work = async {
            let id = self.send(COMMAND, &command).await?;
            let (mut answer, mut mark) = (Vec::new(), None);
            loop {
                let (answered, _, piece) = self.receive().await?;
                if answered != id {
                    if Some(answered) == mark {
                        break;
                    }
                    continue;
                }
                let full = piece.len() >= PIECE;
                answer.extend_from_slice(&piece);
                match mark {
                    // It could be all, or the first of many: something else
                    // is asked, whose answer ends this one. Not before: the
                    // game reads one thing at a time.
                    None if full => mark = Some(self.send(0, "").await?),
                    None => break,
                    Some(_) => {}
                }
            }
            anyhow::Ok(String::from_utf8_lossy(&answer).into_owned())
        };
        tokio::time::timeout(Duration::from_secs(120), work)
            .await
            .context("The game doesn't answer")?
    }

    /// Everybody who plays.
    async fn players(&mut self) -> anyhow::Result<Option<Vec<String>>> {
        // "list" alone may be a plugin's own, with nicknames.
        const WAYS: [&str; 3] = ["minecraft:list uuids", "list uuids", "list"];
        while let Some(way) = WAYS.get(self.list) {
            if let Some(names) = read_players(&self.run(way).await?) {
                return Ok(Some(names));
            }
            self.list += 1;
        }
        Ok(None)
    }

    /// How the game keeps up. Paper and Spigot have `tps`, newer games
    /// `tick query`, and Forge its own.
    async fn pace(&mut self) -> anyhow::Result<Option<Pace>> {
        type Read = fn(&str) -> Option<Pace>;
        const WAYS: [(&str, Read); 4] = [
            ("tps", read_tps),
            ("tick query", read_tick_query),
            ("neoforge tps", read_forge),
            ("forge tps", read_forge),
        ];
        while let Some((way, read)) = WAYS.get(self.pace) {
            if let Some(mut pace) = read(&self.run(way).await?) {
                if pace.ms.is_none() && !self.no_mspt {
                    pace.ms = read_mspt(&self.run("mspt").await?);
                    self.no_mspt = pace.ms.is_none();
                }
                return Ok(Some(pace));
            }
            self.pace += 1;
        }
        Ok(None)
    }
}

/// Opens the remote console of a server.
async fn open_console(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
) -> anyhow::Result<SshConsole> {
    let Some((port, password)) = &server.settings.rcon else {
        bail!("The remote console is off");
    };
    let stream = reach(manager, sid, &server.address, *port).await?;
    let signed_in = Console::sign_in(stream, password);
    tokio::time::timeout(Duration::from_secs(10), signed_in)
        .await
        .context("The remote console doesn't answer")?
}

async fn reach(
    manager: &SharedSshSessionManager,
    sid: &str,
    address: &str,
    port: u16,
) -> anyhow::Result<russh::ChannelStream<russh::client::Msg>> {
    let handle = connection(manager, sid).await?;
    let channel = handle
        .channel_open_direct_tcpip(address, port.into(), "127.0.0.1", 0)
        .await;
    match channel {
        Ok(channel) => Ok(channel.into_stream()),
        Err(russh::Error::ChannelOpenFailure(
            russh::ChannelOpenFailure::AdministrativelyProhibited,
        )) => bail!("This server doesn't allow tunnels (AllowTcpForwarding in /etc/ssh/sshd_config), and the remote console needs one"),
        Err(_) => bail!("Nothing answers on port {port}"),
    }
}

/// Types a command into the terminal the game runs in.
async fn type_command(
    manager: &SharedSshSessionManager,
    sid: &str,
    running: &Running,
    command: &str,
) -> anyhow::Result<()> {
    let command = one_line(command);
    let line = match &running.terminal {
        Some(Terminal::Tmux(target)) => {
            let target = sh_quote(target);
            // -l: these are letters, not names of keys.
            format!(
                "tmux send-keys -t {target} -l -- {} && tmux send-keys -t {target} Enter",
                sh_quote(&command)
            )
        }
        Some(Terminal::Screen(pid, window)) => {
            // screen reads these as its own.
            let mut escaped = String::new();
            for c in command.chars() {
                if matches!(c, '\\' | '^' | '$') {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            format!(
                "screen -S {pid} -p {} -X stuff {}",
                sh_quote(window),
                sh_quote(&format!("{escaped}\r"))
            )
        }
        None => bail!("There is no way to send it commands"),
    };
    let (status, out, err) = exec(manager, sid, &as_user(&running.user, &line)).await?;
    if status != 0 {
        // screen complains on the wrong side.
        let said = err.lines().last().or(out.lines().last());
        bail!("{}", said.unwrap_or("Its terminal didn't take the command"));
    }
    Ok(())
}

fn one_line(command: &str) -> String {
    let command = command.trim().trim_start_matches('/');
    command.replace(['\r', '\n'], " ")
}

/// What a command brought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Said(String),
    /// It was typed into the game's terminal: what it says is in its log.
    Typed,
}

/// The way commands reach a game. Its remote console stays open for as long
/// as this is kept.
#[derive(Clone, Default)]
pub struct Wire(Arc<Kept>);

#[derive(Default)]
struct Kept {
    console: Mutex<Option<SshConsole>>,
    runtime: std::sync::OnceLock<tokio::runtime::Handle>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        // Closing takes the runtime, and the last one to let go of this may
        // be a window.
        let _inside = self.runtime.get().map(tokio::runtime::Handle::enter);
        self.console.get_mut().take();
    }
}

/// What work on a console gives back, along with the console.
type Worked<'a, T> =
    std::pin::Pin<Box<dyn Future<Output = (SshConsole, anyhow::Result<T>)> + Send + 'a>>;

impl Wire {
    pub async fn run(
        &self,
        manager: &SharedSshSessionManager,
        sid: &str,
        server: &Server,
        command: &str,
    ) -> anyhow::Result<Answer> {
        if server.settings.rcon.is_some() {
            let run = |mut console: SshConsole| -> Worked<'_, String> {
                Box::pin(async move {
                    let answer = console.run(command).await;
                    (console, answer)
                })
            };
            match self.with(manager, sid, server, run).await {
                Ok(answer) => return Ok(Answer::Said(plain(&answer))),
                Err(why) if !server.has_terminal() => return Err(why),
                Err(_) => {}
            }
        }
        let Some(running) = &server.running else {
            bail!("It isn't running");
        };
        type_command(manager, sid, running, command).await?;
        Ok(Answer::Typed)
    }

    /// Does something with the console. The game may have closed the one that
    /// is kept, when it restarted: then it is done with a new one.
    async fn with<'a, T>(
        &self,
        manager: &SharedSshSessionManager,
        sid: &str,
        server: &Server,
        work: impl Fn(SshConsole) -> Worked<'a, T>,
    ) -> anyhow::Result<T> {
        self.0.runtime.get_or_init(tokio::runtime::Handle::current);
        let mut kept = self.0.console.lock().await;
        if let Some(console) = kept.take() {
            let (console, done) = work(console).await;
            match done {
                Ok(done) => {
                    *kept = Some(console);
                    return Ok(done);
                }
                // It may have done it, and only be slow.
                Err(why) if why.is::<tokio::time::error::Elapsed>() => return Err(why),
                Err(_) => {}
            }
        }
        let (console, done) = work(open_console(manager, sid, server).await?).await;
        let done = done?;
        *kept = Some(console);
        Ok(done)
    }
}

// ---------- how it is doing ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub version: String,
    pub motd: String,
    pub online: u32,
    pub most: u32,
    /// Some of the players: the game names a dozen at most.
    pub sample: Vec<String>,
    /// The server's picture, a PNG.
    pub icon: Option<Vec<u8>>,
}

/// What there is to see of a game that runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    /// None while it starts.
    pub status: Option<Status>,
    /// Everybody who plays, when the console says.
    pub players: Option<Vec<String>>,
    pub pace: Option<Pace>,
    /// None when it ended.
    pub usage: Option<Use>,
    /// Why the console doesn't work although it is on.
    pub trouble: Option<String>,
}

pub async fn look(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    wire: &Wire,
    before: Option<Use>,
) -> Look {
    let console = async {
        if server.settings.rcon.is_none() {
            return (None, None, None);
        }
        let ask = |mut console: SshConsole| -> Worked<'_, _> {
            Box::pin(async move {
                let players = match console.players().await {
                    Ok(players) => players,
                    Err(why) => return (console, Err(why)),
                };
                let pace = console.pace().await;
                (console, pace.map(|pace| (players, pace)))
            })
        };
        match wire.with(manager, sid, server, ask).await {
            Ok((players, pace)) => (players, pace, None),
            Err(why) => (None, None, Some(why.to_string())),
        }
    };
    let usage = async {
        let pid = server.running.as_ref()?.pid;
        usage(manager, sid, pid, before).await.ok()
    };
    let (status, usage, (players, pace, trouble)) =
        tokio::join!(status(manager, sid, server), usage, console);
    let status = status.ok();
    Look {
        players,
        pace,
        usage,
        // While it starts nothing answers yet.
        trouble: trouble.filter(|_| status.is_some()),
        status,
    }
}

/// Asks like the game's server list does. Works without the console.
async fn status(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
) -> anyhow::Result<Status> {
    let ask = async {
        let port = server.settings.port;
        let stream = reach(manager, sid, &server.address, port).await?;
        ask_status(stream, &server.address, port).await
    };
    tokio::time::timeout(Duration::from_secs(6), ask)
        .await
        .context("The game doesn't answer")?
}

async fn ask_status<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    address: &str,
    port: u16,
) -> anyhow::Result<Status> {
    let mut hello = vec![0];
    // -1: "which version are you?"
    put_number(&mut hello, -1);
    put_number(&mut hello, address.len() as i32);
    hello.extend_from_slice(address.as_bytes());
    hello.extend_from_slice(&port.to_be_bytes());
    put_number(&mut hello, 1);
    let mut out = Vec::new();
    put_number(&mut out, hello.len() as i32);
    out.extend_from_slice(&hello);
    out.extend_from_slice(&[1, 0]);
    stream.write_all(&out).await?;
    stream.flush().await?;
    let _whole = take_number(&mut stream).await?;
    if take_number(&mut stream).await? != 0 {
        bail!("That isn't a Minecraft server");
    }
    let length = take_number(&mut stream).await?;
    if !(2..=1 << 21).contains(&length) {
        bail!("That isn't a Minecraft server");
    }
    let mut json = vec![0; length as usize];
    stream.read_exact(&mut json).await?;
    read_status(&json)
}

/// The game's way to write numbers: seven bits at a time.
fn put_number(out: &mut Vec<u8>, n: i32) {
    let mut n = n as u32;
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

async fn take_number<S: AsyncRead + Unpin>(stream: &mut S) -> anyhow::Result<i32> {
    let mut n = 0u32;
    for i in 0..5 {
        let byte = stream.read_u8().await?;
        n |= u32::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(n as i32);
        }
    }
    bail!("That isn't a Minecraft server")
}

fn read_status(json: &[u8]) -> anyhow::Result<Status> {
    use base64::Engine as _;
    let all: Value = serde_json::from_slice(json)?;
    let players = &all["players"];
    let count = |name: &str| players[name].as_u64().unwrap_or(0) as u32;
    let icon = all["favicon"].as_str();
    let icon = icon.and_then(|f| f.strip_prefix("data:image/png;base64,"));
    let decode = |text: &str| {
        let text: String = text.split_whitespace().collect();
        base64::engine::general_purpose::STANDARD.decode(text).ok()
    };
    Ok(Status {
        version: plain(all["version"]["name"].as_str().unwrap_or_default()),
        motd: plain(&words(&all["description"])),
        online: count("online"),
        most: count("max"),
        sample: players["sample"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["name"].as_str())
            .filter(|name| is_player(name))
            .map(str::to_string)
            .collect(),
        icon: icon.and_then(decode),
    })
}

/// The text of a chat message, however it is put together.
fn words(message: &Value) -> String {
    match message {
        Value::String(text) => text.clone(),
        Value::Array(all) => all.iter().map(words).collect(),
        Value::Object(parts) => {
            let own = parts.get("text").and_then(Value::as_str).unwrap_or("");
            let more = parts.get("extra").map(words).unwrap_or_default();
            format!("{own}{more}")
        }
        _ => String::new(),
    }
}

/// Names go into commands. Bedrock players come with a dot in front.
pub fn is_player(name: &str) -> bool {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '*' | '-');
    (1..=32).contains(&name.chars().count()) && name.chars().all(plain)
}

/// `There are 2 of a max of 20 players online: Ana (069a79f4-…), Bob (…)`
fn read_players(answer: &str) -> Option<Vec<String>> {
    let answer = plain(answer);
    let (head, names) = answer.split_once(':')?;
    if !head.contains("players online") {
        return None;
    }
    let names = names.split(',');
    let names = names.filter_map(|name| name.split_whitespace().next());
    let names = names.filter(|name| is_player(name)).map(str::to_string);
    Some(names.collect())
}

/// How the game keeps up.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pace {
    /// Steps a second: 20 is all it should.
    pub tps: f32,
    /// Milliseconds one takes. Over 50 it falls behind.
    pub ms: Option<f32>,
}

fn first_number(text: &str) -> Option<f32> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .find_map(|word| word.trim_matches('.').parse().ok())
}

/// The first number after `words`.
fn number_after(text: &str, words: &str) -> Option<f32> {
    first_number(text.split_once(words)?.1)
}

/// `TPS from last 1m, 5m, 15m: 20.0, 19.98, *20.0`, or Folia's report with a
/// line for its regions.
fn read_tps(answer: &str) -> Option<Pace> {
    let answer = plain(answer);
    let last = answer.lines().find(|l| l.contains("TPS from last"));
    let tps = match last {
        Some(line) => first_number(line.rsplit_once(':')?.1)?,
        None => number_after(&answer, "Lowest Region TPS:")?,
    };
    Some(Pace {
        tps: tps.min(20.),
        ms: None,
    })
}

/// `Server tick times (avg/min/max) from last 5s, 10s, 1m:`, and below it
/// `◴ 2.5/1.2/10.3, 2.4/…`
fn read_mspt(answer: &str) -> Option<f32> {
    let answer = plain(answer);
    number_after(answer.split_once("tick times")?.1, ":")
}

/// `Average time per tick: 3.5ms (Target: 50.0ms)`
fn read_tick_query(answer: &str) -> Option<Pace> {
    let ms = number_after(answer, "Average time per tick:")?;
    Some(Pace {
        tps: (1000. / ms.max(1.)).min(20.),
        ms: Some(ms),
    })
}

/// `Overall: Mean tick time: 1.2 ms. Mean TPS: 20.0`, or in newer ones
/// `Overall: 20.000 TPS (1.234 ms/tick)`
fn read_forge(answer: &str) -> Option<Pace> {
    let answer = plain(answer);
    let line = answer.lines().find(|l| l.trim().starts_with("Overall"))?;
    let (tps, ms) = match number_after(line, "Mean TPS:") {
        Some(tps) => (tps, number_after(line, "tick time:")),
        None => (number_after(line, ":")?, number_after(line, "(")),
    };
    Some(Pace {
        tps: tps.min(20.),
        ms,
    })
}

/// Processor and memory the game uses.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Use {
    /// Percent of one core.
    pub cpu: Option<f32>,
    pub memory: u64,
    ticks: u64,
    /// Seconds since the server itself started.
    at: f64,
}

impl Use {
    /// How long the game has been running, in seconds.
    pub fn up(&self, running: &Running) -> f64 {
        (self.at - running.start as f64 / 100.).max(0.)
    }
}

async fn usage(
    manager: &SharedSshSessionManager,
    sid: &str,
    pid: u32,
    before: Option<Use>,
) -> anyhow::Result<Use> {
    let script =
        format!("cut -d' ' -f1 /proc/uptime; getconf PAGESIZE; sed 's/^.*) //' /proc/{pid}/stat");
    let (_, out, _) = exec(manager, sid, &script).await?;
    read_usage(&out, before).context("It isn't running")
}

fn read_usage(out: &str, before: Option<Use>) -> Option<Use> {
    let mut lines = out.lines();
    let at: f64 = lines.next()?.trim().parse().ok()?;
    let page: u64 = lines.next()?.trim().parse().unwrap_or(4096);
    let fields: Vec<&str> = lines.next()?.split_whitespace().collect();
    if matches!(fields.first(), Some(&"Z" | &"X")) {
        return None;
    }
    let field = |n: usize| fields.get(n - 3)?.parse::<u64>().ok();
    let ticks = field(14)? + field(15)?;
    // A hundred ticks a second, on every Linux there is.
    let cpu = before.filter(|b| at > b.at);
    let cpu = cpu.map(|b| (ticks.saturating_sub(b.ticks) as f64 / (at - b.at)) as f32);
    Some(Use {
        cpu,
        memory: field(24)? * page,
        ticks,
        at,
    })
}

// ---------- who may play ----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lists {
    /// Operators: they may do everything in the game.
    pub ops: Vec<String>,
    /// Name and reason.
    pub banned: Vec<(String, String)>,
    /// Who may join while `only_allowed`.
    pub allowed: Vec<String>,
    pub only_allowed: bool,
}

pub async fn lists(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
) -> anyhow::Result<Lists> {
    let script = format!(
        "cd {} || exit 1; for f in ops banned-players whitelist; do echo \"@@$f\"; cat $f.json; echo; done 2>/dev/null; echo @@settings; cat server.properties; exit 0",
        sh_quote(folder)
    );
    let (_, out, _) = exec(manager, sid, &script).await?;
    Ok(read_lists(&out))
}

fn read_lists(out: &str) -> Lists {
    let part = |name: &str| {
        let after = out.split_once(&format!("@@{name}\n")).map_or("", |p| p.1);
        after.split_once("\n@@").map_or(after, |p| p.0)
    };
    let names = |name: &str| -> Vec<(String, String)> {
        let all: Vec<Value> = serde_json::from_str(part(name)).unwrap_or_default();
        let text = |entry: &Value, key: &str| entry[key].as_str().unwrap_or("").to_string();
        let all = all
            .iter()
            .map(|entry| (text(entry, "name"), text(entry, "reason")));
        all.filter(|(name, _)| is_player(name)).collect()
    };
    let only = |name: &str| names(name).into_iter().map(|(name, _)| name).collect();
    Lists {
        ops: only("ops"),
        banned: names("banned-players"),
        allowed: only("whitelist"),
        only_allowed: property(part("settings"), "white-list") == Some("true"),
    }
}

// ---------- starting and stopping ----------

/// How starting, stopping or a backup went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Yes,
    NeedsRoot,
}

const NOT_ALLOWED: &str = "Permission denied";

async fn run(manager: &SharedSshSessionManager, sid: &str, script: &str) -> anyhow::Result<Done> {
    let (status, _, err) = exec(manager, sid, script).await?;
    outcome(status, &err)
}

fn outcome(status: u32, err: &str) -> anyhow::Result<Done> {
    if status == 0 {
        return Ok(Done::Yes);
    }
    let said = err.lines().rfind(|l| !l.trim().is_empty());
    let said = said.unwrap_or("It didn't work").trim();
    let lower = said.to_lowercase();
    if lower.contains("permission denied") || lower.contains("not permitted") {
        return Ok(Done::NeedsRoot);
    }
    bail!("{said}")
}

async fn service(
    manager: &SharedSshSessionManager,
    sid: &str,
    name: &str,
    action: services::Action,
) -> anyhow::Result<Done> {
    Ok(match services::act(manager, sid, name, action).await? {
        services::Acted::Done => Done::Yes,
        services::Acted::NeedsPassword => Done::NeedsRoot,
    })
}

fn container(engine: Engine, action: &str, name: &str) -> String {
    format!(
        "PATH=\"$PATH:/usr/local/bin:/snap/bin\" {} {action} {}",
        engine.command(),
        sh_quote(name)
    )
}

/// Ends the game, which saves the world first, and waits for it.
pub async fn stop(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
) -> anyhow::Result<Done> {
    match (&server.keeper, &server.running) {
        (_, None) => Ok(Done::Yes),
        (Some(Keeper::Service(name)), _) => {
            service(manager, sid, name, services::Action::Stop).await
        }
        // The world can take longer to save than the usual 10 seconds.
        (Some(Keeper::Container(engine, name)), _) => {
            run(manager, sid, &container(*engine, "stop -t 120", name)).await
        }
        (None, Some(running)) => run(manager, sid, &stop_script(running)).await,
    }
}

/// Asked to end, Java saves like after "stop" in the console. A script that
/// would start it again ends right after it.
fn stop_script(running: &Running) -> String {
    let scripts = running.scripts.iter();
    let scripts: Vec<String> = scripts.map(|(p, s)| format!("{p}:{s}")).collect();
    format!(
        r#"export LC_ALL=C
runs() {{ set -- "$1" $(sed 's/^.*) //' "/proc/${{1%%:*}}/stat" 2>/dev/null); case "$2" in ""|Z|X) return 1;; esac; [ "${{21}}" = "${{1#*:}}" ]; }}
game={}:{}; runs $game || exit 0; kill "${{game%%:*}}" || exit 1
i=0; while runs $game; do i=$((i + 1)); [ $i -lt 600 ] || {{ echo "It was asked to stop two minutes ago and still runs" >&2; exit 1; }}; sleep 0.2; done
for p in {}; do runs $p && kill "${{p%%:*}}"; done; exit 0"#,
        running.pid,
        running.start,
        scripts.join(" ")
    )
}

/// Starts the game. `before` is the command line it had last, for one without
/// a start script.
pub async fn start(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    before: Option<&str>,
) -> anyhow::Result<Done> {
    match &server.keeper {
        Some(Keeper::Service(name)) => {
            return service(manager, sid, name, services::Action::Start).await
        }
        Some(Keeper::Container(engine, name)) => {
            return run(manager, sid, &container(*engine, "start", name)).await
        }
        None => {}
    }
    let Some(launch) = launch(server, before) else {
        bail!(
            "There is no start script in {}. Put one there, called start.sh.",
            server.folder
        );
    };
    let script = as_owner(&server.folder, &start_script(server, &launch));
    run(manager, sid, &script).await
}

/// In a tmux of its own, or a screen, so that its console stays at hand.
fn start_script(server: &Server, launch: &str) -> String {
    // tmux gives dots and colons a meaning.
    let name = server.name();
    let name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let folder = sh_quote(&server.folder);
    // A login shell knows where Java is.
    let launch = sh_quote(&format!("exec sh -lc {}", sh_quote(launch)));
    format!(
        r#"cd {folder} || exit 1; [ -w . ] || {{ echo '{NOT_ALLOWED}' >&2; exit 1; }}
n=mc-{name}; run={launch}
if command -v tmux >/dev/null 2>&1; then
  tmux has-session -t "=$n" 2>/dev/null && n=$n-$$
  tmux new-session -d -s "$n" -c "$PWD" "$run" \; set-window-option -t "$n" remain-on-exit on || exit 1
  i=0; while [ $i -lt 8 ]; do i=$((i + 1)); sleep 0.4
    s=$(tmux list-panes -t "$n" -F '#{{pane_dead}} #{{pane_dead_status}}' 2>/dev/null | head -1); [ "${{s%% *}}" = 1 ] || continue
    said=$(tmux capture-pane -p -t "$n" | grep -v -e '^ *$' -e '^Pane is dead' | tail -1); tmux kill-session -t "$n"
    [ "${{s#* }}" = 0 ] && exit 0; echo "${{said:-It ended right away}}" >&2; exit 1
  done
  tmux set-window-option -t "$n" remain-on-exit off
elif command -v screen >/dev/null 2>&1; then screen -dmS "$n" sh -c "$run"
else nohup sh -c "$run" >/dev/null 2>&1 </dev/null & fi"#
    )
}

/// What to run in the game's folder.
fn launch(server: &Server, before: Option<&str>) -> Option<String> {
    const USUAL: [&str; 5] = [
        "start.sh",
        "run.sh",
        "start-server.sh",
        "startserver.sh",
        "launch.sh",
    ];
    let has = |name: &&&str| server.scripts.iter().any(|s| s == **name);
    let usual = USUAL.iter().find(has).map(|name| name.to_string());
    let script = usual.or_else(|| {
        let mut others = server.scripts.iter();
        others.find(|s| s.contains("start")).cloned()
    });
    if let Some(script) = script {
        let script = sh_quote(&format!("./{script}"));
        return Some(format!(
            "if [ -x {script} ]; then {script}; else sh {script}; fi"
        ));
    }
    if let Some(before) = before.filter(|c| c.contains("-jar ") || c.contains(" @")) {
        return Some(before.to_string());
    }
    match server.jars.as_slice() {
        [jar] => Some(format!("java -jar {} nogui", sh_quote(jar))),
        _ => None,
    }
}

/// Stops it and starts it again.
pub async fn restart(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    before: Option<&str>,
) -> anyhow::Result<Done> {
    match &server.keeper {
        Some(Keeper::Service(name)) => {
            return service(manager, sid, name, services::Action::Restart).await
        }
        Some(Keeper::Container(engine, name)) => {
            return run(manager, sid, &container(*engine, "restart -t 120", name)).await
        }
        None => {}
    }
    match stop(manager, sid, server).await? {
        Done::Yes => start(manager, sid, server, before).await,
        no => Ok(no),
    }
}

/// Turns the remote console on, with a password nobody can guess. The game
/// reads it when it starts. While it runs it may write over it, so it has to
/// be stopped.
pub async fn turn_on_console(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
) -> anyhow::Result<Done> {
    let password = uuid::Uuid::new_v4().simple().to_string();
    let script = as_owner(folder, &console_script(folder, &password));
    run(manager, sid, &script).await
}

/// Turns the remote console on, stopping the game for it when it runs.
pub async fn restart_with_console(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    before: Option<&str>,
) -> anyhow::Result<Done> {
    if stop(manager, sid, server).await? == Done::NeedsRoot {
        return Ok(Done::NeedsRoot);
    }
    let on = turn_on_console(manager, sid, &server.folder).await?;
    if on == Done::NeedsRoot || server.running.is_none() {
        return Ok(on);
    }
    start(manager, sid, server, before).await
}

/// Everything else in the file stays as it is, byte by byte. Another game may
/// have the usual port already.
fn console_script(folder: &str, password: &str) -> String {
    format!(
        r#"export LC_ALL=C; cd {} || exit 1; f=server.properties; [ -w $f ] || {{ echo '{NOT_ALLOWED}' >&2; exit 1; }}
p=$(sed -n 's/^rcon\.port=\([1-9][0-9]*\).*/\1/p' $f | tail -1); p=${{p:-25575}}
while (ss -ltn || netstat -ltn) 2>/dev/null | grep -q "[:.]$p "; do p=$((p + 1)); done
new=$(mktemp) || exit 1; grep -vE '^ *(enable-rcon|rcon\.port|rcon\.password|rcon\.ip|broadcast-rcon-to-ops) *=' $f >"$new"
# Paper keeps it to this machine with rcon.ip. Others don't mind.
printf '%s\n' enable-rcon=true rcon.port=$p rcon.password={password} rcon.ip=127.0.0.1 broadcast-rcon-to-ops=false >>"$new"
cat "$new" >$f; s=$?; rm -f "$new"; exit $s"#,
        sh_quote(folder)
    )
}

// ---------- backups ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub name: String,
    pub path: String,
    pub size: u64,
    /// Unix time.
    pub made: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The worlds alone.
    World,
    /// Everything but what the game makes again by itself.
    All,
}

/// Newest first.
pub async fn backups(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
) -> anyhow::Result<Vec<Backup>> {
    let script = format!(
        "cd {}/backups 2>/dev/null && for f in *.tar.gz; do [ -f \"$f\" ] && stat -c '%Y %s %n' -- \"$f\"; done; exit 0",
        sh_quote(folder)
    );
    let (_, out, _) = exec(manager, sid, &script).await?;
    Ok(read_backups(&out, folder))
}

fn read_backups(out: &str, folder: &str) -> Vec<Backup> {
    let read = |line: &str| {
        let mut words = line.splitn(3, ' ');
        let made = words.next()?.parse().ok()?;
        let size = words.next()?.parse().ok()?;
        let name = words.next()?.to_string();
        Some(Backup {
            path: format!("{folder}/backups/{name}"),
            name,
            size,
            made,
        })
    };
    let mut all: Vec<Backup> = out.lines().filter_map(read).collect();
    all.sort_by_key(|b| std::cmp::Reverse(b.made));
    all
}

/// Packs the world (or everything) into `backups/`, telling how far it got
/// in percent. Meanwhile the game doesn't touch the world's files.
pub async fn back_up(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    wire: &Wire,
    what: What,
    mut progress: impl FnMut(f32),
    stopped: impl Future<Output = ()>,
) -> anyhow::Result<Done> {
    let live = server.listens();
    if live {
        hold_saving(manager, sid, server, wire).await?;
    }
    let script = as_owner(&server.folder, &pack_script(server, what));
    let on_out = |data: &[u8]| {
        let text = String::from_utf8_lossy(data);
        let numbers = text.lines().next_back().and_then(|l| l.split_once(' '));
        let numbers = numbers.map(|(a, b)| (a.trim().parse::<f32>(), b.trim().parse::<f32>()));
        if let Some((Ok(done), Ok(all))) = numbers {
            progress((done * 100. / all.max(1.)).min(100.));
        }
    };
    let packed = follow(manager, sid, &script, on_out, stopped).await;
    if live {
        let_it_save(manager, sid, server, wire).await?;
    }
    let (status, err) = packed?;
    outcome(status, &err)
}

/// Makes the game write everything down now, and nothing after that.
async fn hold_saving(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    wire: &Wire,
) -> anyhow::Result<()> {
    let log = sh_quote(&server.log());
    let size = format!("stat -c %s {log} 2>/dev/null || echo 0");
    let (_, from, _) = exec(manager, sid, &size).await?;
    wire.run(manager, sid, server, "save-off").await?;
    let flushed = wire.run(manager, sid, server, "save-all flush").await?;
    if flushed == Answer::Typed {
        let from: u64 = from.trim().parse().unwrap_or(0);
        let wait = format!("i=0; while [ $i -lt 120 ]; do tail -c +{} {log} | grep -qE 'Saved the (game|world)' && exit 0; i=$((i + 1)); sleep 0.5; done; exit 0", from + 1);
        exec(manager, sid, &wait).await?;
    }
    Ok(())
}

/// Turns the game's own saving back on. Without it a crash would cost
/// everything since, so it doesn't give up at once.
pub async fn let_it_save(
    manager: &SharedSshSessionManager,
    sid: &str,
    server: &Server,
    wire: &Wire,
) -> anyhow::Result<()> {
    let mut tries = 0;
    loop {
        let Err(why) = wire.run(manager, sid, server, "save-on").await else {
            return Ok(());
        };
        tries += 1;
        if tries == 20 {
            bail!("The game's own saving is still off. Type save-on in its console. ({why})");
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

fn pack_script(server: &Server, what: What) -> String {
    let world = sh_quote(&server.settings.world);
    let (name, list) = match what {
        // Worlds that plugins made too: every folder with a level.dat.
        What::World => ("world", format!("for d in {world} {world}_nether {world}_the_end */level.dat; do d=${{d%/level.dat}}; [ -d \"$d\" ] && echo \"$d\"; done | sort -u")),
        What::All => ("server", "ls -A | grep -vxE 'backups|cache|logs|crash-reports|libraries|versions|bundler|\\.cache'".to_string()),
    };
    // It says how many KB it read out of how many. An unfinished one never
    // looks like a backup.
    format!(
        r#"export LC_ALL=C; cd {} || exit 1; mkdir -p backups 2>/dev/null; [ -w backups ] || {{ echo '{NOT_ALLOWED}' >&2; exit 1; }}
to="backups/{name}-$(date +%Y-%m-%d_%H-%M-%S).tar.gz"; list=$(mktemp) || exit 1; {list} > "$list"; [ -s "$list" ] || {{ rm -f "$list"; echo 'There is no world yet' >&2; exit 1; }}
all=$(tr '\n' '\0' <"$list" | xargs -0 du -sk -- 2>/dev/null | awk '{{ s += $1 }} END {{ print s + 0 }}'); free=$(df -Pk backups | awk 'NR == 2 {{ print $4 }}')
[ "$free" -gt "$all" ] || {{ rm -f "$list"; echo 'There is too little space left on the disk for it' >&2; exit 1; }}
nice -n 19 tar -czf "$to.part" -T "$list" 2>/dev/null & t=$!; trap 'kill $t 2>/dev/null; rm -f "$to.part" "$list"; exit 1' TERM HUP INT
while kill -0 $t 2>/dev/null; do echo "$(awk '/^rchar/ {{ print int($2 / 1024) }}' /proc/$t/io 2>/dev/null) $all"; sleep 1 & wait $!; done; wait $t; s=$?; rm -f "$list"
if [ $s -le 1 ] && [ -s "$to.part" ]; then mv "$to.part" "$to"; else rm -f "$to.part"; echo 'Packing it failed' >&2; exit 1; fi"#,
        sh_quote(&server.folder)
    )
}

/// Puts a backup back. What is there now goes to a folder beside the
/// backups. The game has to be stopped.
pub async fn restore(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
    backup: &Backup,
) -> anyhow::Result<Done> {
    let script = restore_script(folder, &backup.name);
    run(manager, sid, &as_owner(folder, &script)).await
}

fn restore_script(folder: &str, name: &str) -> String {
    format!(
        r#"export LC_ALL=C; cd {} || exit 1; [ -w . ] || {{ echo '{NOT_ALLOWED}' >&2; exit 1; }}
b=backups/{}; list=$(mktemp) || exit 1; trap 'rm -f "$list"' EXIT
tar -tzf "$b" >"$list" 2>/dev/null && [ -s "$list" ] || {{ echo 'This backup is damaged' >&2; exit 1; }}
all=$(gzip -dc "$b" | wc -c); free=$(df -Pk . | awk 'NR == 2 {{ print $4 }}'); [ "$free" -gt "$((all / 1024))" ] || {{ echo 'There is too little space left on the disk for it' >&2; exit 1; }}
old="backups/before-$(date +%Y-%m-%d_%H-%M-%S)"; mkdir "$old" || exit 1
sed 's|^\./||' "$list" | cut -d/ -f1 | sort -u | while read -r d; do case "$d" in ''|backups) continue;; esac; [ ! -e "$d" ] || mv -- "$d" "$old/" || exit 1; done || {{ echo "The files that are there couldn't be moved to $old" >&2; exit 1; }}
tar -xzf "$b" || {{ echo "Unpacking failed. The files from before are in $old" >&2; exit 1; }}"#,
        sh_quote(folder),
        sh_quote(name)
    )
}

pub async fn delete_backup(
    manager: &SharedSshSessionManager,
    sid: &str,
    backup: &Backup,
) -> anyhow::Result<Done> {
    let script = format!("export LC_ALL=C; rm -f -- {}", sh_quote(&backup.path));
    run(manager, sid, &script).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUND: &str = "@@hidden mcuser
@@server
folder /srv/survival
@@properties
#Minecraft server properties
server-port=25570
motd=\\u00a7aHi\\: all
level-name=earth
enable-rcon=true
rcon.port=25580
rcon.password=s\\=cret

@@files
paper.jar
start.sh
eula=true

@@process 400 900 ana 
java -Xms1G -Xmx4G -jar paper.jar nogui 
@@groups
0::/user.slice/user-1000.slice/session-3.scope
@@parents
390 880 start.sh
/bin/bash ./start.sh 
385 870 sh
sh -c exec ./start.sh 
380 800 bash
-bash 
370 700 tmux: server
tmux 
@@server
folder /srv/lobby
@@properties
enable-rcon=true
rcon.password=
@@files
server.jar
@@unit lobby.service
@@process 500 901 mc 2
java -jar server.jar
@@groups
0::/system.slice/lobby.service
@@parents
@@panes
380 main:0.1
1 other:0.0
@@server
folder /var/lib/mc/data
@@properties
server-port=25565
@@files
@@container docker mc true 700 950 172.18.0.2
java -jar /data/x.jar
@@server
folder /home/ana/old/
@@properties
@@files
eula=false
@@server
folder /srv/lobby
@@properties
@@files
";

    #[test]
    fn finds_servers_and_how_they_run() {
        let search = read_search(FOUND);
        assert_eq!(search.hidden.as_deref(), Some("mcuser"));
        let names: Vec<String> = search.servers.iter().map(Server::name).collect();
        assert_eq!(names, ["survival", "lobby", "mc", "old"]);
        let survival = &search.servers[0];
        assert_eq!(survival.settings.port, 25570);
        assert_eq!(survival.settings.world, "earth");
        assert_eq!(plain(&survival.settings.motd), "Hi: all");
        assert_eq!(survival.settings.rcon, Some((25580, "s=cret".into())));
        let running = survival.running.as_ref().unwrap();
        assert_eq!(running.terminal, Some(Terminal::Tmux("main:0.1".into())));
        assert_eq!(running.command, "java -Xms1G -Xmx4G -jar paper.jar nogui");
        assert_eq!(running.most_memory(), Some(4 << 30));
        assert_eq!((running.pid, running.start), (400, 900));
        // Not the shell somebody types in.
        assert_eq!(running.scripts, [(390, 880), (385, 870)]);
        assert!(survival.eula && survival.keeper.is_none() && survival.listens());
        let lobby = &search.servers[1];
        assert_eq!(lobby.keeper, Some(Keeper::Service("lobby".into())));
        assert!(lobby.settings.rcon.is_none() && !lobby.listens());
        let boxed = &search.servers[2];
        assert_eq!(boxed.address, "172.18.0.2");
        assert_eq!(boxed.running.as_ref().unwrap().pid, 700);
        assert_eq!(
            boxed.keeper,
            Some(Keeper::Container(Engine::Docker, "mc".into()))
        );
        assert!(search.servers[3].running.is_none());
    }

    #[test]
    fn a_name_that_says_something() {
        let mut server = Server {
            folder: "/srv/9a3b1c5e-0000-4000-8000-000000000000".into(),
            ..Server::default()
        };
        server.settings.motd = "§6Rex SMP\nwelcome".into();
        assert_eq!(server.name(), "Rex SMP");
        server.folder = "/srv/skyblock".into();
        assert_eq!(server.name(), "skyblock");
    }

    #[test]
    fn knows_how_to_start_one() {
        let mut server = Server {
            jars: vec!["paper.jar".into()],
            ..Server::default()
        };
        assert_eq!(
            launch(&server, None).unwrap(),
            "java -jar 'paper.jar' nogui"
        );
        let before = "java -Xmx4G -jar paper.jar nogui";
        assert_eq!(launch(&server, Some(before)).unwrap(), before);
        server.scripts = vec!["backup.sh".into(), "start.sh".into()];
        assert!(launch(&server, Some(before))
            .unwrap()
            .contains("./start.sh"));
        server.scripts.clear();
        server.jars.push("other.jar".into());
        assert_eq!(launch(&server, None), None);
    }

    #[test]
    #[cfg(unix)]
    fn turning_the_console_on_keeps_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("server.properties");
        let before = b"#x\nmotd=Caf\xe9\nenable-rcon=false\nrcon.port=0\nlevel-name=world";
        std::fs::write(&file, before).unwrap();
        let script = console_script(folder.path().to_str().unwrap(), "pw");
        let mut sh = std::process::Command::new("sh");
        assert!(sh.args(["-c", &script]).status().unwrap().success());
        let new = std::fs::read(&file).unwrap();
        assert!(new.starts_with(b"#x\nmotd=Caf\xe9\nlevel-name=world\nenable-rcon=true\n"));
        let (port, password) = read_settings(&String::from_utf8_lossy(&new)).rcon.unwrap();
        assert!(port >= 25575 && password == "pw");
    }

    #[test]
    fn answers_of_the_console() {
        let names = |answer: &str| read_players(answer);
        assert_eq!(
            names("There are 2 of a max of 20 players online: Ana (069a79f4-44e9), .Bob_1 (x)")
                .unwrap(),
            ["Ana", ".Bob_1"]
        );
        let nobody = "There are 0 of a max of 20 players online: ";
        assert!(names(nobody).unwrap().is_empty());
        assert_eq!(names("Unknown command"), None);

        let tps = |answer: &str| read_tps(answer).map(|p| p.tps);
        let from = "§6TPS from last 1m, 5m, 15m: ";
        assert_eq!(tps(&format!("{from}§a*20.0, §a19.9, §a20.0")), Some(20.));
        assert_eq!(tps(&format!("{from}§c12.31, §a19.9, §a20.0")), Some(12.31));
        assert_eq!(
            tps("Server Health Report\n - Lowest Region TPS: 18.5"),
            Some(18.5)
        );
        assert_eq!(tps("Unknown or incomplete command"), None);
        let mspt = "§6Server tick times §e(§7avg§e/§7min§e/§7max§e)§6 from last 5s, 10s, 1m§6:\n§6◴ §a2.5§7/§a1.2§7/§a10.3§e, §a2.4§7/§a1§7/§a9";
        assert_eq!(read_mspt(mspt), Some(2.5));
        let query = "The game is running normally\nTarget tick rate: 20.0 per second.\nAverage time per tick: 100.0ms (Target: 50.0ms)";
        let slow = Pace {
            tps: 10.,
            ms: Some(100.),
        };
        assert_eq!(read_tick_query(query), Some(slow));
        let fine = Some(Pace {
            tps: 20.,
            ms: Some(1.2),
        });
        let old = "Dim 0: Mean tick time: 9 ms\nOverall: Mean tick time: 1.2 ms. Mean TPS: 20.000";
        assert_eq!(read_forge(old), fine);
        assert_eq!(read_forge("Overall: 20.000 TPS (1.2 ms/tick)"), fine);
    }

    #[test]
    fn reads_the_server_list_answer() {
        let json = br#"{"version":{"name":"Paper 26.4.1","protocol":800},"players":{"max":20,"online":2,"sample":[{"name":"Ana","id":"x"},{"name":"\u00a7cbuy now","id":"y"}]},"description":{"text":"","extra":["\u00a7aMy ",{"text":"server"}]},"favicon":"data:image/png;base64,iVBO\nRw=="}"#;
        let status = read_status(json).unwrap();
        assert_eq!(status.version, "Paper 26.4.1");
        assert_eq!(status.motd, "My server");
        assert_eq!((status.online, status.most), (2, 20));
        assert_eq!(status.sample, ["Ana"]);
        assert_eq!(status.icon.unwrap(), b"\x89PNG");
    }

    #[test]
    fn how_much_it_uses() {
        let stat = |ticks| {
            format!("100.5\n4096\nS 1 1 1 0 -1 4 1 1 1 1 {ticks} 50 1 1 20 0 1 0 5 1 1000 1")
        };
        let first = read_usage(&stat(100), None).unwrap();
        assert_eq!((first.cpu, first.memory), (None, 1000 * 4096));
        let later = stat(300).replace("100.5", "102.5");
        assert_eq!(read_usage(&later, Some(first)).unwrap().cpu, Some(100.));
        assert_eq!(read_usage(&stat(1).replace("\nS ", "\nZ "), None), None);
        assert_eq!(read_usage("100.5\n4096\n", None), None);
    }

    #[test]
    fn reads_who_may_play() {
        let out = r#"@@ops
[{"uuid":"x","name":"Ana","level":4}]
@@banned-players
[
  {"uuid":"y","name":"Max","reason":"griefing","expires":"forever"}
]

@@whitelist

@@settings
#x
white-list=true
"#;
        let lists = read_lists(out);
        assert_eq!(lists.ops, ["Ana"]);
        assert_eq!(lists.banned, [("Max".to_string(), "griefing".to_string())]);
        assert!(lists.allowed.is_empty() && lists.only_allowed);
        assert_eq!(read_lists(""), Lists::default());
    }

    /// A stand-in for the game's side of the remote console.
    async fn fake_console(mut stream: tokio::io::DuplexStream) {
        loop {
            let mut head = [0; 12];
            if stream.read_exact(&mut head).await.is_err() {
                return;
            }
            let number = |at: usize| i32::from_le_bytes(head[at..at + 4].try_into().unwrap());
            let (length, id, kind) = (number(0), number(4), number(8));
            let mut text = vec![0; length as usize - 8];
            stream.read_exact(&mut text).await.unwrap();
            let text = String::from_utf8_lossy(&text[..text.len() - 2]).into_owned();
            let said = |text: &str| (id, 0, text.to_string());
            let answers = match (kind, text.as_str()) {
                (LOGIN, "right") => vec![(id, COMMAND, String::new())],
                (LOGIN, _) => vec![(-1, COMMAND, String::new())],
                (COMMAND, "long") => vec![said(&"a".repeat(PIECE)), said(&"b".repeat(10))],
                (COMMAND, "list uuids") => {
                    vec![said("There are 1 of a max of 5 players online: Ana (x)")]
                }
                (COMMAND, "tick query") => vec![said("Average time per tick: 5.0ms")],
                (COMMAND, command) => vec![said(&format!("Unknown: {command}"))],
                _ => vec![said("Unknown request 0")],
            };
            for (id, kind, text) in answers {
                let mut packet = (text.len() as i32 + 10).to_le_bytes().to_vec();
                packet.extend_from_slice(&id.to_le_bytes());
                packet.extend_from_slice(&kind.to_le_bytes());
                packet.extend_from_slice(text.as_bytes());
                packet.extend_from_slice(&[0, 0]);
                stream.write_all(&packet).await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn talks_to_the_remote_console() {
        let (here, there) = tokio::io::duplex(64 * 1024);
        tokio::spawn(fake_console(there));
        let mut console = Console::sign_in(here, "right").await.unwrap();
        assert_eq!(console.run("/say hi\n").await.unwrap(), "Unknown: say hi");
        let long = console.run("long").await.unwrap();
        assert_eq!(long.len(), PIECE + 10);
        assert!(long.ends_with('b'));
        assert_eq!(console.players().await.unwrap().unwrap(), ["Ana"]);
        let pace = console.pace().await.unwrap().unwrap();
        assert_eq!((pace.tps, pace.ms), (20., Some(5.)));
        // It remembers what works here.
        assert_eq!((console.list, console.pace), (1, 1));
        assert!(console.run(&"x".repeat(2000)).await.is_err());

        let (here, there) = tokio::io::duplex(1024);
        tokio::spawn(fake_console(there));
        let wrong = Console::sign_in(here, "wrong").await;
        assert!(wrong.err().unwrap().to_string().contains("password"));
    }

    #[tokio::test]
    async fn asks_like_the_server_list() {
        let (here, mut there) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let length = take_number(&mut there).await.unwrap();
            let mut hello = vec![0; length as usize];
            there.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello[0], 0);
            assert_eq!(&hello[1..6], &[0xff, 0xff, 0xff, 0xff, 0x0f]);
            assert_eq!(hello.last(), Some(&1));
            let mut ask = [0; 2];
            there.read_exact(&mut ask).await.unwrap();
            assert_eq!(ask, [1, 0]);
            let text = "x".repeat(300);
            let json = format!(r#"{{"players":{{"max":5,"online":1}},"description":"{text}"}}"#);
            let mut body = vec![0];
            put_number(&mut body, json.len() as i32);
            body.extend_from_slice(json.as_bytes());
            let mut out = Vec::new();
            put_number(&mut out, body.len() as i32);
            out.extend_from_slice(&body);
            there.write_all(&out).await.unwrap();
        });
        let status = ask_status(here, "127.0.0.1", 25565).await.unwrap();
        assert_eq!((status.online, status.most, status.motd.len()), (1, 5, 300));
    }

    #[test]
    fn backups_newest_first() {
        let out = "100 5 world-a.tar.gz\n300 7 my old one.tar.gz\n";
        let all = read_backups(out, "/srv/mc");
        assert_eq!(all[0].name, "my old one.tar.gz");
        assert_eq!(all[1].path, "/srv/mc/backups/world-a.tar.gz");
    }

    #[test]
    #[cfg(unix)]
    fn scripts_are_valid_sh() {
        let server = Server {
            folder: "/srv/it's mine".into(),
            ..Server::default()
        };
        let running = Running {
            scripts: vec![(7, 8)],
            ..running((5, 6))
        };
        let start = start_script(&server, "java -jar 'a b.jar'");
        for script in [
            FIND.to_string(),
            stop_script(&running),
            as_owner(&server.folder, &start),
            start,
            pack_script(&server, What::World),
            pack_script(&server, What::All),
            restore_script(&server.folder, "world it's.tar.gz"),
            console_script(&server.folder, "pw"),
            as_user("ana", "tmux ls"),
        ] {
            let ok = std::process::Command::new("sh")
                .args(["-n", "-c", &script])
                .status()
                .unwrap()
                .success();
            assert!(ok, "{script}");
        }
    }
}
