//! The terminal of an SSH session: opens a shell on a signed-in connection and
//! carries keystrokes and output until one side ends it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use russh::{client, Channel, ChannelMsg, Pty};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;

use super::events::{emit_log, emit_output};
use super::manager::{SshClientHandler, TermSize};
use super::pulse::Pulse;
use super::trouble::{Failed, Trouble};
use crate::host::AppHandle;
use crate::models::{Host, HostOsUpdatedEvent};
use crate::store::SharedDatabase;

/// Time for the server to open a terminal after sign-in.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// Once the shell ended, time for the rest of its output to arrive.
const LAST_WORDS: Duration = Duration::from_millis(800);
/// A shell that ends by itself this soon was never meant to be used.
const TOO_SOON: Duration = Duration::from_secs(4);
/// When the shell is up, wait this long before asking what the server runs.
const PROBE_DELAY: Duration = Duration::from_millis(1500);

/// Whether a host can be asked what it runs, in its [host facts]: when it last
/// was (Unix time), or [`NEVER`].
///
/// [host facts]: crate::store::db::Database::host_fact
const PROBE_FACT: &str = "os-probe";
/// The connection broke when the host was asked.
const NEVER: &str = "never";

pub(super) enum Ended {
    /// `exit`, Ctrl+D.
    Exited,
    /// The connection went away, or the user closed it.
    Disconnected,
}

/// Requests whose answer is still to come. Servers answer in order.
#[derive(Clone, Copy)]
enum Asked {
    Terminal,
    X11,
    Agent,
    Shell,
}

pub(super) struct Shell<'a> {
    pub app: &'a AppHandle,
    pub db: &'a SharedDatabase,
    pub session_id: &'a str,
    pub host: &'a Host,
    pub session: &'a client::Handle<SshClientHandler>,
    /// The host is being asked what it runs right now.
    probing: AtomicBool,
}

pub(super) struct Opened {
    channel: Channel<client::Msg>,
    asked: VecDeque<Asked>,
}

impl<'a> Shell<'a> {
    pub fn new(
        app: &'a AppHandle,
        db: &'a SharedDatabase,
        session_id: &'a str,
        host: &'a Host,
        session: &'a client::Handle<SshClientHandler>,
    ) -> Self {
        Self {
            app,
            db,
            session_id,
            host,
            session,
            probing: AtomicBool::new(false),
        }
    }

    fn log(&self, line: &str) {
        emit_log(self.app, self.session_id, line);
    }

    /// Opens a terminal with a shell in it.
    pub async fn open(&self, size: TermSize) -> anyhow::Result<Opened> {
        self.log("Opening shell...");
        match tokio::time::timeout(OPEN_TIMEOUT, self.open_now(size)).await {
            Ok(opened) => opened,
            Err(_) => anyhow::bail!(
                "{} signed you in but never opened a terminal (timed out)",
                self.host.name
            ),
        }
    }

    async fn open_now(&self, (cols, rows, px_w, px_h): TermSize) -> anyhow::Result<Opened> {
        let options = &self.host.options;
        let channel = match self.session.channel_open_session().await {
            Ok(channel) => channel,
            Err(russh::Error::ChannelOpenFailure(why)) => {
                return Err(Failed::new(
                    Trouble::NoTerminal,
                    format!(
                        "{} signed you in but doesn't open terminals for this account ({why:?})",
                        self.host.name
                    ),
                ))
            }
            Err(err) => return Err(err.into()),
        };
        let mut asked = VecDeque::new();
        channel
            .request_pty(
                true,
                "xterm-256color",
                cols,
                rows,
                px_w,
                px_h,
                // Backspace takes whole characters in programs without their
                // own line editing.
                &[(Pty::IUTF8, 1)],
            )
            .await?;
        asked.push_back(Asked::Terminal);
        if options.forward_x11 {
            match super::x11::prepare(self.session_id) {
                Ok((cookie, screen)) => {
                    channel
                        .request_x11(true, false, super::x11::AUTH_PROTO, cookie, screen)
                        .await?;
                    asked.push_back(Asked::X11);
                    self.log("X11 forwarding on");
                }
                Err(why) => self.log(&format!("X11 forwarding off: {why}")),
            }
        }
        if options.forward_agent {
            channel.agent_forward(true).await?;
            asked.push_back(Asked::Agent);
            self.log("Agent forwarding on");
        }
        for var in &options.env {
            channel
                .set_env(false, var.name.as_str(), var.value.as_str())
                .await?;
        }
        if !options.env.is_empty() {
            self.log(&format!(
                "Sent {} environment variable(s); the server keeps those its AcceptEnv allows",
                options.env.len()
            ));
        }
        channel.request_shell(true).await?;
        asked.push_back(Asked::Shell);
        self.log("Shell ready");
        if let Some(command) = options.startup_command.as_deref() {
            let line = format!("{}\n", command.trim_end());
            channel.data(line.as_bytes()).await?;
            crate::activity::record(self.db, {
                let mut entry = crate::activity::entry(
                    "command",
                    self.host,
                    self.session_id,
                    command.to_string(),
                );
                entry.source = Some("startup".into());
                entry
            });
        }
        if let Some(name) = options.tmux.as_deref() {
            self.log("Attaching tmux session");
            let line = format!("{}\n", super::tmux::attach_line(name));
            channel.data(line.as_bytes()).await?;
        }
        Ok(Opened { channel, asked })
    }

    /// Carries the terminal until it ends.
    pub async fn run(
        &self,
        opened: Opened,
        mut input_rx: mpsc::UnboundedReceiver<Vec<u8>>,
        mut resize_rx: watch::Receiver<TermSize>,
        cancel_rx: &mut oneshot::Receiver<()>,
    ) -> anyhow::Result<Ended> {
        let Opened { channel, mut asked } = opened;
        let started = Instant::now();
        let pulse = Pulse::new();
        let typed = AtomicBool::new(false);
        let (mut reader, writer) = channel.split();

        // Its own future: a server that is slow to take a big paste must not
        // stop its output from being read, or both sides wait forever.
        let typing = async {
            loop {
                tokio::select! {
                    input = input_rx.recv() => match input {
                        Some(data) => {
                            typed.store(true, Ordering::Relaxed);
                            pulse.typed();
                            writer.data_bytes(data).await?;
                        }
                        None => return Ok::<(), russh::Error>(()),
                    },
                    Ok(()) = resize_rx.changed() => {
                        let (cols, rows, px_w, px_h) = *resize_rx.borrow_and_update();
                        crate::recording::on_resize(self.session_id, cols, rows);
                        writer.window_change(cols, rows, px_w, px_h).await?;
                    }
                }
            }
        };
        let watching = pulse.watch(
            self.session,
            super::manager::keepalive(self.host.options.keepalive_secs),
        );
        let learning = self.learn_os();
        tokio::pin!(typing, watching, learning);
        let (mut typing_over, mut learned) = (false, false);

        let mut said: Vec<u8> = Vec::new();
        // Some(true) once the shell ended by itself, Some(false) when it was
        // killed, which is what a reboot does.
        let mut clean: Option<bool> = None;
        let mut last_call: Option<Instant> = None;
        let mut cancelled = false;
        let mut lost = false;

        loop {
            tokio::select! {
                _ = &mut *cancel_rx => {
                    cancelled = true;
                    break;
                }
                message = reader.wait() => match message {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        pulse.heard();
                        if started.elapsed() < TOO_SOON && said.len() < 16 * 1024 {
                            said.extend_from_slice(&data);
                        }
                        emit_output(self.app, self.session_id, &data);
                    }
                    Some(ChannelMsg::Success) => {
                        asked.pop_front();
                    }
                    Some(ChannelMsg::Failure) => match asked.pop_front() {
                        Some(Asked::Terminal) => {
                            self.log("The server gave no terminal (PTY); full-screen programs won't work")
                        }
                        Some(Asked::X11) => {
                            super::x11::forget(self.session_id);
                            self.log("The server refused X11 forwarding");
                        }
                        Some(Asked::Agent) => self.log("The server refused agent forwarding"),
                        Some(Asked::Shell) => return Err(Failed::new(
                            Trouble::NoTerminal,
                            format!(
                                "{} signed you in but doesn't give this account a shell. Files may still work.",
                                self.host.name
                            ),
                        )),
                        None => {}
                    },
                    Some(ChannelMsg::ExitStatus { .. }) | Some(ChannelMsg::Eof) => {
                        clean.get_or_insert(true);
                        last_call.get_or_insert(Instant::now() + LAST_WORDS);
                    }
                    Some(ChannelMsg::ExitSignal { .. }) => {
                        clean = Some(false);
                        last_call.get_or_insert(Instant::now() + LAST_WORDS);
                    }
                    Some(ChannelMsg::Close) => {
                        clean.get_or_insert(true);
                        break;
                    }
                    None => {
                        lost = clean.is_none();
                        break;
                    }
                    _ => {}
                },
                result = &mut typing, if !typing_over => {
                    typing_over = true;
                    match result {
                        // The channel closed under the user's fingers; its
                        // last messages say why.
                        Err(_) => { last_call.get_or_insert(Instant::now() + LAST_WORDS); }
                        Ok(()) => {
                            cancelled = true;
                            break;
                        }
                    }
                }
                _ = &mut watching => {
                    self.log(&format!("{} stopped answering", self.host.name));
                    break;
                }
                _ = &mut learning, if !learned => learned = true,
                _ = tokio::time::sleep_until(last_call.unwrap_or(started)), if last_call.is_some() => break,
            }
        }

        // Hangs up on the shell even when Files keeps the connection.
        let _ = tokio::time::timeout(Duration::from_secs(1), writer.close()).await;
        let typed = typed.load(Ordering::Relaxed);
        if self.probing.load(Ordering::SeqCst) && !typed && !cancelled && (lost || clean.is_some())
        {
            // It hung up while being asked what it runs. Don't ask again.
            let _ = self
                .db
                .lock()
                .set_host_fact(&self.host.id, PROBE_FACT, NEVER);
        }
        let exited = clean == Some(true) && !cancelled;
        let by_itself = !typed
            && self.host.options.startup_command.is_none()
            && self.host.options.tmux.is_none();
        if exited && by_itself && started.elapsed() < TOO_SOON {
            return Err(Failed::new(
                Trouble::NoTerminal,
                closed_at_once(&self.host.name, &said),
            ));
        }
        Ok(if exited {
            Ended::Exited
        } else {
            Ended::Disconnected
        })
    }

    /// Finds out what the server runs, for its icon. Never needed for the
    /// terminal, so it comes second: some devices do one thing at a time.
    pub async fn learn_os(&self) {
        let last = self.db.lock().host_fact(&self.host.id, PROBE_FACT);
        let now = chrono::Utc::now().timestamp();
        if !probe_due(self.host.os_id.as_deref(), last.as_deref(), now) {
            return;
        }
        tokio::time::sleep(PROBE_DELAY).await;
        self.probing.store(true, Ordering::SeqCst);
        let found = detect_remote_os(self.session).await;
        if self.session.is_closed() {
            // Leaves `probing` set for `run` to see.
            std::future::pending::<()>().await;
        }
        self.probing.store(false, Ordering::SeqCst);
        let db = self.db.lock();
        let _ = db.set_host_fact(&self.host.id, PROBE_FACT, &now.to_string());
        let Some(os_id) = found.filter(|found| self.host.os_id.as_ref() != Some(found)) else {
            return;
        };
        if db.set_host_os_id(&self.host.id, &os_id).is_err() {
            return;
        }
        drop(db);
        let _ = self.app.emit(
            "host-os-updated",
            HostOsUpdatedEvent {
                host_id: self.host.id.clone(),
                os_id,
            },
        );
    }
}

/// What a server runs rarely changes, so it isn't asked on every connect.
fn probe_due(os_id: Option<&str>, last: Option<&str>, now: i64) -> bool {
    const DAY: i64 = 24 * 3600;
    if last == Some(NEVER) {
        return false;
    }
    let wait = if os_id.is_some() { 7 * DAY } else { DAY };
    last.and_then(|last| last.parse::<i64>().ok())
        .is_none_or(|last| now - last >= wait || last > now)
}

/// Explains a shell that ended the moment it started, with what it said.
fn closed_at_once(name: &str, said: &[u8]) -> String {
    let words = last_line(said);
    match words {
        Some(words) => format!("{name} signed you in, then closed the terminal: \"{words}\""),
        None => format!(
            "{name} signed you in, then closed the terminal without a word. This account may not be allowed a shell; Files may still work."
        ),
    }
}

/// The last line with words in it, without colors and control characters.
fn last_line(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let mut plain = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: up to a final byte in @..~
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\r' => plain.push('\n'),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    let line = plain
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

async fn detect_remote_os(session: &client::Handle<SshClientHandler>) -> Option<String> {
    let mut channel = session.channel_open_session().await.ok()?;
    channel
        .exec(
            true,
            "if [ -d /etc/pve ] || command -v pveversion >/dev/null 2>&1; then echo 'ID=proxmox'; fi; cat /etc/os-release 2>/dev/null; sw_vers -productName 2>/dev/null; uname -s",
        )
        .await
        .ok()?;

    let mut buf = Vec::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, channel.wait()).await {
            Ok(Some(ChannelMsg::Data { ref data })) => buf.extend_from_slice(data),
            Ok(Some(ChannelMsg::ExtendedData { ref data, .. })) => buf.extend_from_slice(data),
            Ok(Some(ChannelMsg::Eof))
            | Ok(Some(ChannelMsg::Close))
            | Ok(Some(ChannelMsg::ExitStatus { .. }))
            | Ok(None) => break,
            Ok(Some(_)) => {}
            Err(_) => break,
        }
    }

    if buf.is_empty() {
        return None;
    }
    parse_os_id(&String::from_utf8_lossy(&buf))
}

fn parse_os_id(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    // Proxmox VE is Debian-based; detect before falling through to ID=debian.
    if lower.contains("id=proxmox")
        || lower.lines().any(|l| {
            let t = l.trim_start();
            t.starts_with("pretty_name=") && t.contains("proxmox")
        })
    {
        return Some("proxmox".into());
    }

    let mut id: Option<String> = None;
    let mut id_like: Option<String> = None;

    for line in raw.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("ID=") {
            id = Some(value.trim_matches('"').trim().to_ascii_lowercase());
        } else if let Some(value) = line.strip_prefix("ID_LIKE=") {
            id_like = Some(value.trim_matches('"').trim().to_ascii_lowercase());
        }
    }

    if let Some(id) = id {
        return Some(normalize_os_id(&id));
    }
    if let Some(id_like) = id_like {
        for token in id_like.split_whitespace() {
            let normalized = normalize_os_id(token);
            if normalized != "linux" {
                return Some(normalized);
            }
        }
    }

    if lower.contains("mac os") || lower.contains("macos") || lower.contains("darwin") {
        return Some("macos".into());
    }
    if lower.contains("freebsd") {
        return Some("freebsd".into());
    }
    if lower.contains("openbsd") {
        return Some("openbsd".into());
    }
    if lower.contains("windows") || lower.contains("mingw") || lower.contains("msys") {
        return Some("windows".into());
    }
    if lower.contains("linux") {
        return Some("linux".into());
    }
    None
}

fn normalize_os_id(id: &str) -> String {
    match id {
        "ubuntu" => "ubuntu",
        "debian" => "debian",
        "fedora" => "fedora",
        "arch" | "archarm" | "endeavouros" | "manjaro" | "garuda" => "arch",
        "centos" => "centos",
        "rhel" | "redhat" => "rhel",
        "rocky" => "rocky",
        "almalinux" | "alma" => "alma",
        "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles" | "suse" => "opensuse",
        "alpine" => "alpine",
        "pop" | "pop-os" => "pop",
        "linuxmint" | "mint" => "mint",
        "kali" => "kali",
        "amzn" | "amazon" | "amazonlinux" => "amazon",
        "raspbian" | "raspberrypi" | "raspios" => "raspberry",
        "gentoo" => "gentoo",
        "void" => "void",
        "nixos" => "nixos",
        "nobara" => "nobara",
        "proxmox" | "pve" => "proxmox",
        other => other,
    }
    .to_string()
}
