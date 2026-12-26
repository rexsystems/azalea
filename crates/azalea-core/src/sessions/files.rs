//! Files' own connections to servers. One opens when a server's files are
//! first looked at, without a terminal, comes back by itself after a drop and
//! closes when it was left alone for a while.
//!
//! Everything that works on a session id (listing, transfers, commands) takes
//! `files:<host id>` too, and `files:<host id>:root` for the same server as
//! root: SFTP then talks to an sftp-server started with sudo, and commands run
//! under sudo.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use russh::{client, ChannelMsg};
use russh_sftp::client::SftpSession;
use serde::{Deserialize, Serialize};

use super::connect::Prompting;
use super::events::emit_log;
use super::manager::{
    keepalive, ssh_session_config, Connection, SharedSshSessionManager, SshClientHandler,
    TerminalPrompter,
};
use super::pulse::Pulse;
use super::trouble::{Failed, Trouble};
use crate::host::AppHandle;
use crate::store::SharedDatabase;

type Handle = Arc<client::Handle<SshClientHandler>>;

const PREFIX: &str = "files:";
const ROOT: &str = ":root";
/// A connection nobody used for this long is closed. The next look at the
/// files opens it again.
const IDLE: i64 = 15 * 60;
/// Longest wait for a command that reports nothing on its way.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(600);

pub fn session_id(host_id: &str, root: bool) -> String {
    format!("{PREFIX}{host_id}{}", if root { ROOT } else { "" })
}

/// The host of a Files session id, and whether it means root.
pub fn parse(session_id: &str) -> Option<(&str, bool)> {
    let rest = session_id.strip_prefix(PREFIX)?;
    Some(match rest.strip_suffix(ROOT) {
        Some(host_id) => (host_id, true),
        None => (rest, false),
    })
}

/// Whether files can be opened as root, and what that takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RootAccess {
    Granted,
    NeedsPassword,
    WrongPassword,
    /// It can't, for this reason.
    No(String),
}

/// How commands become root.
#[derive(Clone)]
enum Sudo {
    /// Signed in as root already.
    NotNeeded,
    /// No password asked.
    Free,
    Password(Arc<String>),
}

struct Live {
    connection: Connection,
    sftp: Option<Arc<SftpSession>>,
    root: Option<Arc<SftpSession>>,
    /// Watches for a dead link; ends with this.
    watch: tokio::task::JoinHandle<()>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.watch.abort();
    }
}

impl Live {
    fn in_use(&self) -> bool {
        [&self.sftp, &self.root]
            .into_iter()
            .flatten()
            .any(|sftp| Arc::strong_count(sftp) > 1)
    }
}

/// One server as Files sees it.
pub struct FileLink {
    app: AppHandle,
    db: SharedDatabase,
    host_id: String,
    /// Held while connecting, so everyone who needs the server waits for the
    /// same attempt.
    live: tokio::sync::Mutex<Option<Live>>,
    sudo: parking_lot::Mutex<Option<Sudo>>,
    /// Unix time of the last use.
    used: AtomicI64,
    /// Cloned by commands that go on for long; it stays open for them.
    kept: Arc<()>,
    /// Nobody wants it anymore. An attempt that is under way stops.
    closed: tokio::sync::watch::Sender<bool>,
}

/// The link for `host_id`, made on first use.
async fn link(
    app: &AppHandle,
    db: &SharedDatabase,
    manager: &SharedSshSessionManager,
    host_id: &str,
) -> Arc<FileLink> {
    manager
        .lock()
        .await
        .file_links
        .entry(host_id.to_string())
        .or_insert_with(|| {
            Arc::new(FileLink {
                app: app.clone(),
                db: db.clone(),
                host_id: host_id.to_string(),
                live: Default::default(),
                sudo: Default::default(),
                used: AtomicI64::new(0),
                kept: Arc::default(),
                closed: tokio::sync::watch::Sender::new(false),
            })
        })
        .clone()
}

async fn known_link(
    manager: &SharedSshSessionManager,
    host_id: &str,
) -> anyhow::Result<Arc<FileLink>> {
    manager
        .lock()
        .await
        .file_links
        .get(host_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Session not found"))
}

/// Connects to the host's files, or does nothing when that is the case.
pub async fn open(
    app: &AppHandle,
    db: &SharedDatabase,
    manager: &SharedSshSessionManager,
    host_id: &str,
) -> anyhow::Result<()> {
    let link = link(app, db, manager, host_id).await;
    link.sftp(manager, false).await.map(|_| ())
}

/// Connects like [`open`], for commands alone: some servers have no SFTP.
pub async fn connect(
    app: &AppHandle,
    db: &SharedDatabase,
    manager: &SharedSshSessionManager,
    host_id: &str,
) -> anyhow::Result<()> {
    let link = link(app, db, manager, host_id).await;
    link.handle(manager).await.map(|_| ())
}

/// Closes the host's connection and forgets the sudo password.
pub async fn close(manager: &SharedSshSessionManager, host_id: &str) {
    let link = manager.lock().await.file_links.remove(host_id);
    if let Some(link) = link {
        link.closed.send_replace(true);
        *link.sudo.lock() = None;
        if let Some(live) = link.live.lock().await.take() {
            live.connection.close().await;
        }
    }
}

/// The SFTP channel of a Files session.
pub(super) async fn sftp(
    manager: &SharedSshSessionManager,
    host_id: &str,
    root: bool,
) -> anyhow::Result<Arc<SftpSession>> {
    known_link(manager, host_id)
        .await?
        .sftp(manager, root)
        .await
}

/// Forgets the SFTP channel of a Files session, after it broke.
pub(super) async fn drop_sftp(manager: &SharedSshSessionManager, host_id: &str, root: bool) {
    let Ok(link) = known_link(manager, host_id).await else {
        return;
    };
    let mut live = link.live.lock().await;
    if let Some(live) = live.as_mut() {
        if root {
            live.root = None;
        } else {
            live.sftp = None;
        }
    }
}

/// Runs a command on a Files session, under sudo for root, with `input` typed
/// into it. Returns (exit status, stdout, stderr).
pub(super) async fn exec(
    manager: &SharedSshSessionManager,
    host_id: &str,
    root: bool,
    command: &str,
    input: &[u8],
) -> anyhow::Result<(u32, String, String)> {
    let (handle, command, mut typed, _kept) = prepare(manager, host_id, root, command).await?;
    typed.extend_from_slice(input);
    run(&handle, &command, &typed).await
}

/// What it takes to run a command on a Files session: the connection, the
/// command as it goes out, what to type into it first, and something that
/// keeps the connection open while it is held.
pub(super) async fn prepare(
    manager: &SharedSshSessionManager,
    host_id: &str,
    root: bool,
    command: &str,
) -> anyhow::Result<(Handle, String, Vec<u8>, Arc<()>)> {
    let link = known_link(manager, host_id).await?;
    let handle = link.handle(manager).await?;
    let (command, typed) = if root {
        as_root(&link.sudo_now()?, command)
    } else {
        (command.to_string(), Vec::new())
    };
    Ok((handle, command, typed, link.kept.clone()))
}

/// `command` as root, and what to type into it first.
fn as_root(sudo: &Sudo, command: &str) -> (String, Vec<u8>) {
    match sudo {
        Sudo::NotNeeded => (command.to_string(), Vec::new()),
        Sudo::Free => (format!("sudo -n {command}"), Vec::new()),
        // -k: ask even when sudo remembers us, or the password line would be
        // read by the command itself.
        Sudo::Password(password) => (
            format!("sudo -k -S -p '' {command}"),
            format!("{password}\n").into_bytes(),
        ),
    }
}

/// Runs a command on its own channel, with `input` typed into it.
pub(super) async fn run(
    handle: &Handle,
    command: &str,
    input: &[u8],
) -> anyhow::Result<(u32, String, String)> {
    let work = async {
        let mut channel = handle.channel_open_session().await?;
        channel.exec(true, command).await?;
        if !input.is_empty() {
            channel.data(input).await?;
        }
        channel.eof().await?;
        let (mut out, mut err, mut status) = (Vec::new(), Vec::new(), None);
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => out.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    anyhow::bail!("The command was stopped ({signal_name:?})")
                }
                ChannelMsg::Failure => {
                    anyhow::bail!("This server doesn't run commands for this account")
                }
                _ => {}
            }
            if out.len() > 8 * 1024 * 1024 {
                break;
            }
        }
        if status.is_none() && handle.is_closed() {
            anyhow::bail!("{}", super::sftp_ops::CONNECTION_LOST);
        }
        Ok((
            status.unwrap_or(0),
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        ))
    };
    tokio::time::timeout(COMMAND_TIMEOUT, work)
        .await
        .map_err(|_| anyhow::anyhow!("The server took too long"))?
}

/// Finds out whether files can be opened as root. See [`unlock_sudo`].
pub async fn unlock_root(
    manager: &SharedSshSessionManager,
    host_id: &str,
    password: Option<String>,
) -> anyhow::Result<RootAccess> {
    let access = unlock_sudo(manager, host_id, password).await?;
    let link = known_link(manager, host_id).await?;
    let needed = !matches!(*link.sudo.lock(), Some(Sudo::NotNeeded));
    if access == RootAccess::Granted && needed {
        return link.start_root(manager).await;
    }
    Ok(access)
}

/// Finds out whether commands can run as root, trying `password` when sudo
/// wants one. Without one, the password saved for signing in gets a try: it
/// usually is the same, and this server knows it already.
pub async fn unlock_sudo(
    manager: &SharedSshSessionManager,
    host_id: &str,
    password: Option<String>,
) -> anyhow::Result<RootAccess> {
    let link = known_link(manager, host_id).await?;
    let handle = link.handle(manager).await?;
    let (status, out, _) = run(&handle, "id -u && sudo -n true", &[]).await?;
    if out.trim() == "0" {
        *link.sudo.lock() = Some(Sudo::NotNeeded);
        return Ok(RootAccess::Granted);
    }
    if status == 0 {
        *link.sudo.lock() = Some(Sudo::Free);
        return Ok(RootAccess::Granted);
    }
    let given = password.is_some();
    let password = match password {
        Some(password) => Some(password),
        None => {
            let id = host_id.to_string();
            tokio::task::spawn_blocking(move || crate::keys::get_host_password(&id))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
        }
    };
    let Some(password) = password else {
        // Tells "no sudo here" from "sudo wants a password".
        let (_, _, err) = run(&handle, "sudo -n true", &[]).await?;
        return Ok(refusal(&err).unwrap_or(RootAccess::NeedsPassword));
    };
    let sudo = Sudo::Password(Arc::new(password));
    let (command, input) = as_root(&sudo, "true");
    let (status, _, err) = run(&handle, &command, &input).await?;
    if status == 0 {
        *link.sudo.lock() = Some(sudo);
        return Ok(RootAccess::Granted);
    }
    Ok(match refusal(&err) {
        Some(no) => no,
        None if given => RootAccess::WrongPassword,
        None => RootAccess::NeedsPassword,
    })
}

/// Why sudo will never say yes, going by its words. None when it only didn't
/// like the password.
fn refusal(err: &str) -> Option<RootAccess> {
    let lower = err.to_lowercase();
    let no = |why: &str| Some(RootAccess::No(why.to_string()));
    if lower.contains("not found") || lower.contains("no such file") {
        no("There is no sudo on this server. Connect as root to change these files.")
    } else if lower.contains("not in the sudoers")
        || lower.contains("may not run sudo")
        || lower.contains("not allowed to execute")
    {
        no("This user may not use sudo on this server.")
    } else if lower.contains("must have a tty") {
        no("This server only allows sudo in a terminal (requiretty in /etc/sudoers).")
    } else {
        None
    }
}

/// Where distributions keep the sftp-server program.
const SFTP_SERVERS: &str = "/usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server /usr/lib/ssh/sftp-server /usr/libexec/sftp-server /usr/lib/sftp-server /usr/local/libexec/sftp-server";

/// Runs the program behind SFTP, wherever this server has it.
pub(super) fn run_sftp_server() -> String {
    format!(
        "for s in {SFTP_SERVERS} $(awk '/^[ \\t]*Subsystem[ \\t]+sftp/{{print $3}}' /etc/ssh/sshd_config /etc/ssh/sshd_config.d/*.conf 2>/dev/null); do [ -x \"$s\" ] && exec \"$s\"; done; exit 127"
    )
}

impl FileLink {
    fn touch(&self) {
        self.used
            .store(chrono::Utc::now().timestamp(), Ordering::Relaxed);
    }

    fn sudo_now(&self) -> anyhow::Result<Sudo> {
        self.sudo
            .lock()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Root access has ended. Open the folder as root again."))
    }

    /// The live connection, connecting first when there is none.
    async fn connected<'a>(
        self: &Arc<Self>,
        manager: &SharedSshSessionManager,
        live: &'a mut Option<Live>,
    ) -> anyhow::Result<&'a mut Live> {
        self.touch();
        if live
            .as_ref()
            .is_some_and(|live| live.connection.session.is_closed())
        {
            *live = None;
        }
        if live.is_none() {
            let connection = self.connect(manager).await?;
            *live = Some(Live {
                watch: tokio::spawn(watch(
                    Arc::downgrade(self),
                    connection.session.clone(),
                    self.host()?.options.keepalive_secs,
                )),
                connection,
                sftp: None,
                root: None,
            });
        }
        Ok(live.as_mut().expect("just connected"))
    }

    fn host(&self) -> anyhow::Result<crate::models::Host> {
        self.db
            .lock()
            .get_host(&self.host_id)?
            .ok_or_else(|| anyhow::anyhow!("This host was deleted"))
    }

    async fn connect(&self, manager: &SharedSshSessionManager) -> anyhow::Result<Connection> {
        let host = self.host()?;
        if host.options.telnet || host.options.serial.is_some() {
            anyhow::bail!(
                "{} is not an SSH host, so it has no files to show",
                host.name
            );
        }
        // A terminal that took a one-time code to open is worth sharing.
        if let Some(connection) = manager.lock().await.lend_connection(&host.id) {
            return Ok(connection);
        }
        let session_id = session_id(&host.id, false);
        let prompting = Prompting::default();
        let prompter = TerminalPrompter::new(&self.app, &session_id);
        let key_mismatch = Arc::new(parking_lot::Mutex::new(false));
        let make_handler = |hop: &crate::models::Host, _is_target: bool| {
            Ok(SshClientHandler::new(
                &self.db,
                &self.app,
                &session_id,
                hop,
                &key_mismatch,
                &prompting,
            ))
        };
        let log = |line: String| emit_log(&self.app, &session_id, &line);
        let config = || client::Config {
            // Room for more data on its way: downloads over long distances
            // are limited by this, not by the line.
            window_size: 8 * 1024 * 1024,
            ..ssh_session_config(&host)
        };
        let attempt = super::connect::connect_chain(
            &self.db,
            &host,
            &config,
            make_handler,
            Some(&prompter),
            &prompting,
            &log,
        );
        let mut closed = self.closed.subscribe();
        let chain = tokio::select! {
            chain = attempt => chain,
            _ = closed.wait_for(|closed| *closed) => anyhow::bail!("Cancelled"),
        }
        .map_err(|err| {
            if *key_mismatch.lock() {
                Failed::new(
                    Trouble::ServerKey,
                    "The server's key is not the one Azalea knows, so nothing was sent to it.",
                )
            } else {
                err
            }
        })?;
        let _ = self.db.lock().touch_host_connected(&host.id);
        Ok(Connection {
            session: Arc::new(chain.session),
            jumps: chain.jumps,
            asked_user: prompter.was_answered(),
            lent: Default::default(),
        })
    }

    async fn handle(self: &Arc<Self>, manager: &SharedSshSessionManager) -> anyhow::Result<Handle> {
        let mut live = self.live.lock().await;
        let live = self.connected(manager, &mut live).await?;
        Ok(live.connection.session.clone())
    }

    async fn sftp(
        self: &Arc<Self>,
        manager: &SharedSshSessionManager,
        root: bool,
    ) -> anyhow::Result<Arc<SftpSession>> {
        let sudo = root.then(|| self.sudo_now()).transpose()?;
        let mut live = self.live.lock().await;
        let live = self.connected(manager, &mut live).await?;
        let as_is = matches!(sudo, None | Some(Sudo::NotNeeded));
        let slot = if as_is {
            &mut live.sftp
        } else {
            &mut live.root
        };
        if let Some(sftp) = slot {
            return Ok(sftp.clone());
        }
        let session = &live.connection.session;
        let sftp = match sudo.filter(|_| !as_is) {
            None => super::sftp_ops::open_channel(session).await?,
            Some(sudo) => {
                let start = format!("sh -c {}", super::sftp_ops::sh_quote(&run_sftp_server()));
                let (command, input) = as_root(&sudo, &start);
                let channel = session.channel_open_session().await?;
                channel.exec(true, command).await?;
                if !input.is_empty() {
                    channel.data(&input[..]).await?;
                }
                super::sftp_ops::start_sftp(channel).await.map_err(|_| {
                    anyhow::anyhow!("This server has no sftp-server program to run as root")
                })?
            }
        };
        let sftp = Arc::new(sftp);
        *slot = Some(sftp.clone());
        Ok(sftp)
    }

    /// Opens the root channel once, so a refusal shows up here.
    async fn start_root(
        self: &Arc<Self>,
        manager: &SharedSshSessionManager,
    ) -> anyhow::Result<RootAccess> {
        match self.sftp(manager, true).await {
            Ok(_) => Ok(RootAccess::Granted),
            Err(err) => {
                *self.sudo.lock() = None;
                Ok(RootAccess::No(err.to_string()))
            }
        }
    }
}

/// Drops a link's connection once it is dead, or was left alone too long.
async fn watch(link: std::sync::Weak<FileLink>, session: Handle, keepalive_secs: Option<u32>) {
    let every = keepalive(keepalive_secs);
    let pulse = Pulse::new();
    let watched = session.clone();
    let dead = pulse.watch(&watched, every);
    tokio::pin!(dead);
    loop {
        tokio::select! {
            _ = &mut dead => break,
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
        let Some(link) = link.upgrade() else { return };
        let quiet = chrono::Utc::now().timestamp() - link.used.load(Ordering::Relaxed);
        if quiet < IDLE || session.is_closed() {
            continue;
        }
        let live = link.live.lock().await;
        let busy = Arc::strong_count(&link.kept) > 1;
        if busy || live.as_ref().is_some_and(Live::in_use) {
            link.touch();
            continue;
        }
        break;
    }
    // On its own: taking the connection away ends this very task.
    if let Some(link) = link.upgrade() {
        tokio::spawn(async move {
            let taken = {
                let mut live = link.live.lock().await;
                let same = live
                    .as_ref()
                    .is_some_and(|live| Arc::ptr_eq(&live.connection.session, &session));
                if same {
                    live.take()
                } else {
                    None
                }
            };
            if let Some(live) = taken {
                live.connection.close().await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_say_whose_files_and_as_whom() {
        let id = "4a4a3028-516b-4e08-9251-6629ac08aedf";
        assert_eq!(parse(&session_id(id, false)), Some((id, false)));
        assert_eq!(parse(&session_id(id, true)), Some((id, true)));
        assert_eq!(parse(id), None);
    }

    #[test]
    fn sudo_says_no_in_its_own_words() {
        let no = |text| matches!(refusal(text), Some(RootAccess::No(_)));
        assert!(no(
            "bob is not in the sudoers file.\nThis incident has been reported."
        ));
        assert!(no("sh: 1: sudo: not found"));
        assert!(no("sudo: sorry, you must have a tty to run sudo"));
        assert!(!no("Sorry, try again.\nsudo: 1 incorrect password attempt"));
        assert!(!no("sudo: a password is required"));
    }

    #[test]
    fn the_password_goes_to_sudo_and_nowhere_else() {
        let (command, input) = as_root(&Sudo::Password(Arc::new("s3cret".into())), "true");
        assert!(!command.contains("s3cret"));
        assert_eq!(input, b"s3cret\n");
        assert_eq!(
            as_root(&Sudo::Free, "true"),
            ("sudo -n true".into(), vec![])
        );
        assert_eq!(as_root(&Sudo::NotNeeded, "true"), ("true".into(), vec![]));
    }
}
