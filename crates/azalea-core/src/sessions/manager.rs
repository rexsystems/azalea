use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use russh::client;
use russh::keys::{HashAlg, PublicKeyOrCertificate};
use russh::{cipher, kex, mac, Channel, ChannelMsg, Disconnect, Preferred};
use std::borrow::Cow;

/// Returns true when `home` looks like an actual user home directory. Refuses
/// system directories (`/`, `/etc/*`, `/var/*`, `/usr/*`, ...) that would let
/// a hostile SSH server redirect an authorized_keys install to a system path.
///
/// Accepted shapes:
///   * `/home/<any>` (Linux)
///   * `/Users/<any>` (macOS)
///   * `/root` when the login user is `root`
///   * `/export/home/<any>` (Solaris-style)
///   * `C:/Users/<any>` and forward-slashed variants (Windows via OpenSSH)
fn looks_like_user_home(home: &str, username: &str) -> bool {
    let home = home.trim().trim_end_matches('/');
    if home.is_empty() {
        return false;
    }
    // Windows drive path normalization.
    let normalized = home.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();

    if username.eq_ignore_ascii_case("root") && (normalized == "/root" || normalized == "/var/root")
    {
        return true;
    }

    for prefix in [
        "/home/",
        "/Users/",
        "/export/home/",
        "/private/var/root/",
        "/var/lib/",
    ] {
        if normalized.starts_with(prefix) {
            // Require at least one path component after the prefix so `/home/`
            // alone doesn't slip through.
            if normalized.len() > prefix.len() {
                return true;
            }
        }
    }
    // Windows: C:/Users/<name>
    lower.starts_with("c:/users/") && lower.len() > "c:/users/".len()
}

/// Strict set of SSH algorithms Azalea negotiates by default.
///
/// russh's `Preferred::DEFAULT` still advertises `hmac-sha1` and
/// `hmac-sha1-etm@openssh.com`. SHA-1 as a MAC has real practical attacks; we
/// drop it. Users stuck talking to legacy servers can opt in via the
/// `AZALEA_ALLOW_LEGACY_SSH=1` environment variable, which falls back to
/// russh's defaults (still no CBC ciphers, still no DH-group1).
pub(crate) fn strict_ssh_preferences() -> Preferred {
    if std::env::var("AZALEA_ALLOW_LEGACY_SSH").ok().as_deref() == Some("1") {
        return Preferred::DEFAULT;
    }
    Preferred {
        kex: Cow::Borrowed(&[
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::DH_G16_SHA512,
            kex::DH_G14_SHA256,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
            kex::EXTENSION_SUPPORT_AS_SERVER,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ]),
        key: Preferred::DEFAULT.key,
        host_key_certificates: Preferred::DEFAULT.host_key_certificates,
        cipher: Cow::Borrowed(&[
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_GCM,
            cipher::AES_256_CTR,
            cipher::AES_192_CTR,
            cipher::AES_128_CTR,
        ]),
        mac: Cow::Borrowed(&[
            mac::HMAC_SHA512_ETM,
            mac::HMAC_SHA256_ETM,
            mac::HMAC_SHA512,
            mac::HMAC_SHA256,
        ]),
        compression: Preferred::DEFAULT.compression,
    }
}
use crate::host::AppHandle;
use russh_sftp::client::SftpSession;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::keys::public_key_identity;
use crate::models::{
    ConnectionLogEvent, FileEntry, ForwardKind, Host, HostKeyMismatchEvent, HostKeyUnknownEvent,
    HostOsUpdatedEvent, InstallPublicKeyResult, KnownHostRecord, PortForward, PortForwardStatus,
    SftpListResult, SftpTransferProgress, TerminalOutputEvent, TerminalStatusEvent,
};
use crate::store::SharedDatabase;

pub struct SshClientHandler {
    db: SharedDatabase,
    app: AppHandle,
    session_id: String,
    hostname: String,
    port: i64,
    key_mismatch: Arc<parking_lot::Mutex<bool>>,
    /// Only the target of a chain with ForwardAgent on may open agent channels.
    forward_agent: bool,
}

/// Bridges a server-opened agent channel to local keys: the Azalea Keychain
/// when it has keys (desktop), otherwise the system agent.
async fn bridge_agent_channel(app: AppHandle, channel: Channel<client::Msg>) {
    let stream = channel.into_stream();
    #[cfg(desktop)]
    {
        let has_keys = app
            .state::<SharedDatabase>()
            .lock()
            .list_keys()
            .map(|keys| !keys.is_empty())
            .unwrap_or(false);
        if has_keys {
            let _ = crate::openssh::serve_agent_stream(app, stream).await;
            return;
        }
    }
    let _ = &app;
    if let Some(agent) = super::connect::connect_system_agent().await {
        let mut local = agent.into_inner();
        let mut remote = stream;
        let _ = tokio::io::copy_bidirectional(&mut remote, &mut local).await;
    }
}

type AuthPromptAnswers = parking_lot::Mutex<HashMap<String, oneshot::Sender<Option<Vec<String>>>>>;

fn auth_prompt_answers() -> &'static AuthPromptAnswers {
    static ANSWERS: std::sync::OnceLock<AuthPromptAnswers> = std::sync::OnceLock::new();
    ANSWERS.get_or_init(Default::default)
}

/// Delivers the user's answers to a waiting keyboard-interactive prompt.
pub fn resolve_auth_prompt(session_id: &str, answers: Option<Vec<String>>) -> bool {
    match auth_prompt_answers().lock().remove(session_id) {
        Some(tx) => tx.send(answers).is_ok(),
        None => false,
    }
}

#[derive(Clone, serde::Serialize)]
struct AuthPromptEvent {
    session_id: String,
    host_name: String,
    name: String,
    instructions: String,
    prompts: Vec<super::connect::AuthPromptField>,
}

/// How long a 2FA prompt waits for the user before the sign-in fails.
const AUTH_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

struct TerminalPrompter {
    app: AppHandle,
    session_id: String,
}

impl super::connect::AuthPrompter for TerminalPrompter {
    fn ask(
        &self,
        request: super::connect::AuthPromptRequest,
    ) -> futures_util::future::BoxFuture<'_, Option<Vec<String>>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            auth_prompt_answers()
                .lock()
                .insert(self.session_id.clone(), tx);
            let sent = self.app.emit(
                "auth-prompt",
                AuthPromptEvent {
                    session_id: self.session_id.clone(),
                    host_name: request.host_name,
                    name: request.name,
                    instructions: request.instructions,
                    prompts: request.prompts,
                },
            );
            if sent.is_err() {
                auth_prompt_answers().lock().remove(&self.session_id);
                return None;
            }
            let answer = tokio::time::timeout(AUTH_PROMPT_TIMEOUT, rx).await;
            auth_prompt_answers().lock().remove(&self.session_id);
            match answer {
                Ok(Ok(answers)) => answers,
                _ => None,
            }
        })
    }
}

/// How long the handshake waits for the user to accept an unknown host key.
const HOST_KEY_PROMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

type HostKeyDecisions = parking_lot::Mutex<HashMap<String, oneshot::Sender<bool>>>;
type PendingMismatches = parking_lot::Mutex<HashMap<String, KnownHostRecord>>;

fn host_key_decisions() -> &'static HostKeyDecisions {
    static DECISIONS: std::sync::OnceLock<HostKeyDecisions> = std::sync::OnceLock::new();
    DECISIONS.get_or_init(Default::default)
}

fn pending_mismatches() -> &'static PendingMismatches {
    static PENDING: std::sync::OnceLock<PendingMismatches> = std::sync::OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Answers a pending "unknown host key" prompt. Returns false when no prompt
/// is waiting, so the frontend cannot approve keys out of band.
pub fn resolve_host_key_prompt(session_id: &str, accept: bool) -> bool {
    let sender = host_key_decisions().lock().remove(session_id);
    match sender {
        Some(tx) => tx.send(accept).is_ok(),
        None => false,
    }
}

/// Consumes the host key recorded when a mismatch was reported, so trusting a
/// key is only possible for a mismatch this session actually saw.
pub fn take_pending_mismatch(session_id: &str) -> Option<KnownHostRecord> {
    pending_mismatches().lock().remove(session_id)
}

fn clear_host_key_state(session_id: &str) {
    host_key_decisions().lock().remove(session_id);
    pending_mismatches().lock().remove(session_id);
}

type TransferCancels = parking_lot::Mutex<HashMap<String, Arc<AtomicBool>>>;

fn transfer_cancels() -> &'static TransferCancels {
    static CANCELS: std::sync::OnceLock<TransferCancels> = std::sync::OnceLock::new();
    CANCELS.get_or_init(Default::default)
}

fn register_transfer_cancel(transfer_id: &str) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    transfer_cancels()
        .lock()
        .insert(transfer_id.to_string(), flag.clone());
    flag
}

fn clear_transfer_cancel(transfer_id: &str) {
    transfer_cancels().lock().remove(transfer_id);
}

/// Marks an in-flight SFTP transfer as cancelled. Returns false if no transfer
/// with that id is registered.
pub fn cancel_sftp_transfer(transfer_id: &str) -> bool {
    match transfer_cancels().lock().get(transfer_id) {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

fn emit_transfer_progress(app: &AppHandle, progress: &SftpTransferProgress) {
    let _ = app.emit("sftp-transfer-progress", progress.clone());
}

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let server_public_key = server_public_key.public_key();
        let key_type = server_public_key.algorithm().to_string();
        let public_key = server_public_key.to_openssh().unwrap_or_default();
        let fingerprint = server_public_key.fingerprint(HashAlg::Sha256).to_string();

        let existing = {
            let db = self.db.lock();
            db.get_known_host(&self.hostname, self.port).ok().flatten()
        };

        match existing {
            None => {
                let record = KnownHostRecord {
                    hostname: self.hostname.clone(),
                    port: self.port,
                    key_type: key_type.clone(),
                    public_key: public_key.clone(),
                    fingerprint: fingerprint.clone(),
                    created_at: chrono::Utc::now().timestamp(),
                };

                let (tx, rx) = oneshot::channel();
                host_key_decisions()
                    .lock()
                    .insert(self.session_id.clone(), tx);

                let emitted = self.app.emit(
                    "host-key-unknown",
                    HostKeyUnknownEvent {
                        session_id: self.session_id.clone(),
                        hostname: self.hostname.clone(),
                        port: self.port,
                        key_type,
                        fingerprint,
                        public_key,
                    },
                );
                if emitted.is_err() {
                    clear_host_key_state(&self.session_id);
                    return Ok(false);
                }

                let accepted = match tokio::time::timeout(HOST_KEY_PROMPT_TIMEOUT, rx).await {
                    Ok(Ok(accepted)) => accepted,
                    _ => false,
                };
                clear_host_key_state(&self.session_id);

                if !accepted {
                    return Ok(false);
                }

                let db = self.db.lock();
                let _ = db.upsert_known_host(&record);
                Ok(true)
            }
            Some(known) if known.fingerprint == fingerprint => Ok(true),
            Some(known) => {
                *self.key_mismatch.lock() = true;
                pending_mismatches().lock().insert(
                    self.session_id.clone(),
                    KnownHostRecord {
                        hostname: self.hostname.clone(),
                        port: self.port,
                        key_type: key_type.clone(),
                        public_key: public_key.clone(),
                        fingerprint: fingerprint.clone(),
                        created_at: chrono::Utc::now().timestamp(),
                    },
                );
                let _ = self.app.emit(
                    "host-key-mismatch",
                    HostKeyMismatchEvent {
                        session_id: self.session_id.clone(),
                        hostname: self.hostname.clone(),
                        port: self.port,
                        key_type,
                        old_fingerprint: known.fingerprint,
                        new_fingerprint: fingerprint,
                        public_key,
                    },
                );
                Ok(false)
            }
        }
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if !self.forward_agent {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        reply.accept().await;
        tokio::spawn(bridge_agent_channel(self.app.clone(), channel));
        Ok(())
    }

    async fn server_channel_open_x11(
        &mut self,
        channel: Channel<client::Msg>,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        // Only sessions that asked for X11 have a route.
        match super::x11::route(&self.session_id) {
            Some(route) => {
                reply.accept().await;
                tokio::spawn(super::x11::serve(channel.into_stream(), route));
            }
            None => {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
            }
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let route = remote_routes()
            .lock()
            .get(&(self.session_id.clone(), connected_port))
            .cloned();
        match route {
            Some(route) => {
                reply.accept().await;
                tokio::spawn(serve_remote_connection(route, channel));
            }
            None => {
                reply
                    .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
            }
        }
        Ok(())
    }
}

/// Columns, rows, then width and height in pixels (0 when unknown).
type TermSize = (u32, u32, u32, u32);

struct ActiveSession {
    generation: u64,
    input_tx: mpsc::Sender<Vec<u8>>,
    resize_tx: mpsc::Sender<TermSize>,
    cancel_tx: Option<oneshot::Sender<()>>,
    handle: Option<Arc<client::Handle<SshClientHandler>>>,
    sftp: Option<Arc<SftpSession>>,
    forwards: HashMap<String, ForwardRuntime>,
}

/// Counters and state a running forward shares with its connection tasks.
struct ForwardShared {
    app: AppHandle,
    session_id: String,
    forward: PortForward,
    connections: AtomicUsize,
    listening: AtomicBool,
    last_error: parking_lot::Mutex<Option<String>>,
}

impl ForwardShared {
    fn new(app: AppHandle, session_id: &str, forward: PortForward) -> Arc<Self> {
        Arc::new(Self {
            app,
            session_id: session_id.to_string(),
            forward,
            connections: AtomicUsize::new(0),
            listening: AtomicBool::new(true),
            last_error: parking_lot::Mutex::new(None),
        })
    }

    fn status(&self) -> PortForwardStatus {
        let connections = self.connections.load(Ordering::SeqCst) as u32;
        let state = if !self.listening.load(Ordering::SeqCst) {
            "failed"
        } else if connections > 0 {
            "connected"
        } else {
            "listening"
        };
        let f = &self.forward;
        PortForwardStatus {
            session_id: self.session_id.clone(),
            forward_id: f.id.clone(),
            label: f.label.clone(),
            local_port: f.local_port,
            remote_host: f.remote_host.clone(),
            remote_port: f.remote_port,
            kind: f.kind.clone(),
            state: state.to_string(),
            connections,
            error: self.last_error.lock().clone(),
        }
    }

    fn emit(&self) {
        emit_forward_status(&self.app, &self.status());
    }

    /// Emits only while the forward is still meant to run.
    fn emit_if_running(&self) {
        if self.listening.load(Ordering::SeqCst) {
            self.emit();
        }
    }

    fn fail(&self, message: String) {
        self.listening.store(false, Ordering::SeqCst);
        *self.last_error.lock() = Some(message);
        self.emit();
    }

    fn connection_error(&self, message: String) {
        *self.last_error.lock() = Some(message);
        self.emit_if_running();
    }

    /// Copies both ways for one connection, keeping the count up to date.
    async fn pipe<A, B>(&self, mut a: A, mut b: B)
    where
        A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        *self.last_error.lock() = None;
        self.connections.fetch_add(1, Ordering::SeqCst);
        self.emit();
        let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
        self.connections.fetch_sub(1, Ordering::SeqCst);
        self.emit_if_running();
    }
}

struct ForwardRuntime {
    shared: Arc<ForwardShared>,
    task: JoinHandle<()>,
    /// Extra cleanup, such as cancelling a server-side listener.
    on_stop: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl ForwardRuntime {
    fn to_status(&self, _session_id: &str) -> PortForwardStatus {
        self.shared.status()
    }

    fn shutdown(mut self) -> PortForwardStatus {
        self.shared.listening.store(false, Ordering::SeqCst);
        self.task.abort();
        if let Some(stop) = self.on_stop.take() {
            stop();
        }
        self.shared.status()
    }
}

/// Where connections for a running remote (`-R`) forward go, by session and
/// the port the server listens on.
struct RemoteRoute {
    shared: Arc<ForwardShared>,
    target_host: String,
    target_port: u16,
}

type RemoteRoutes = parking_lot::Mutex<HashMap<(String, u32), Arc<RemoteRoute>>>;

fn remote_routes() -> &'static RemoteRoutes {
    static ROUTES: std::sync::OnceLock<RemoteRoutes> = std::sync::OnceLock::new();
    ROUTES.get_or_init(Default::default)
}

fn emit_forward_status(app: &AppHandle, status: &PortForwardStatus) {
    let _ = app.emit("port-forward-status", status.clone());
}

pub struct SshSessionManager {
    pending_hosts: HashMap<String, Host>,
    session_hosts: HashMap<String, Host>,
    sessions: HashMap<String, ActiveSession>,
    next_generation: u64,
}

impl SshSessionManager {
    pub fn new() -> Self {
        Self {
            pending_hosts: HashMap::new(),
            session_hosts: HashMap::new(),
            sessions: HashMap::new(),
            next_generation: 0,
        }
    }

    pub fn prepare(&mut self, db: SharedDatabase, host_id: String) -> anyhow::Result<String> {
        let host = {
            let db = db.lock();
            db.get_host(&host_id)?
                .ok_or_else(|| anyhow::anyhow!("Host not found"))?
        };

        let session_id = Uuid::new_v4().to_string();
        self.pending_hosts.insert(session_id.clone(), host.clone());
        self.session_hosts.insert(session_id.clone(), host);
        Ok(session_id)
    }

    pub async fn start(
        &mut self,
        app: AppHandle,
        db: SharedDatabase,
        manager: SharedSshSessionManager,
        session_id: String,
        cols: u32,
        rows: u32,
    ) -> anyhow::Result<()> {
        if self.sessions.contains_key(&session_id) {
            return Ok(());
        }

        let host = self
            .pending_hosts
            .remove(&session_id)
            .or_else(|| self.session_hosts.get(&session_id).cloned())
            .ok_or_else(|| anyhow::anyhow!("Session not prepared"))?;

        self.session_hosts.insert(session_id.clone(), host.clone());
        self.spawn_session(app, db, manager, session_id, host, (cols, rows))
    }

    pub async fn reconnect(
        &mut self,
        app: AppHandle,
        db: SharedDatabase,
        manager: SharedSshSessionManager,
        session_id: String,
        cols: u32,
        rows: u32,
    ) -> anyhow::Result<()> {
        self.remove_session(&session_id);

        let host = self
            .session_hosts
            .get(&session_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;

        self.spawn_session(app, db, manager, session_id, host, (cols, rows))
    }

    fn spawn_session(
        &mut self,
        app: AppHandle,
        db: SharedDatabase,
        manager: SharedSshSessionManager,
        session_id: String,
        host: Host,
        (cols, rows): (u32, u32),
    ) -> anyhow::Result<()> {
        emit_status(&app, &session_id, "connecting", None);

        let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>(256);
        let (resize_tx, resize_rx) = mpsc::channel::<TermSize>(16);
        let (cancel_tx, cancel_rx) = oneshot::channel();

        self.next_generation += 1;
        let generation = self.next_generation;

        self.sessions.insert(
            session_id.clone(),
            ActiveSession {
                generation,
                input_tx,
                resize_tx,
                cancel_tx: Some(cancel_tx),
                handle: None,
                sftp: None,
                forwards: HashMap::new(),
            },
        );

        let sid = session_id.clone();
        let app_handle = app.clone();
        tokio::spawn(async move {
            let key_mismatch = Arc::new(parking_lot::Mutex::new(false));
            let connected_at = Arc::new(std::sync::atomic::AtomicI64::new(0));
            let log_host = host.clone();
            let log_db = db.clone();
            let result = run_session(
                app_handle.clone(),
                db,
                connected_at.clone(),
                manager.clone(),
                sid.clone(),
                generation,
                host,
                cols,
                rows,
                input_rx,
                resize_rx,
                cancel_rx,
                key_mismatch.clone(),
            )
            .await;

            manager.lock().await.on_session_ended(&sid, generation);
            crate::recording::stop_and_notify(&app_handle, &sid);

            let started = connected_at.load(Ordering::SeqCst);
            let entry = match (&result, started) {
                (Err(err), 0) => crate::activity::entry(
                    "connect_failed",
                    &log_host,
                    &sid,
                    if *key_mismatch.lock() {
                        "Server key changed".to_string()
                    } else {
                        err.to_string()
                    },
                ),
                (result, started) => {
                    let mut entry = crate::activity::entry(
                        "disconnect",
                        &log_host,
                        &sid,
                        match result {
                            Ok(()) => "Session ended".to_string(),
                            Err(err) => format!("Connection lost: {err}"),
                        },
                    );
                    entry.status = Some(if result.is_ok() { "ok" } else { "error" }.into());
                    entry.duration_secs = Some((chrono::Utc::now().timestamp() - started).max(0));
                    entry
                }
            };
            crate::activity::record(&log_db, entry);

            if let Err(err) = result {
                let message = if *key_mismatch.lock() {
                    "HOST_KEY_CHANGED".to_string()
                } else {
                    err.to_string()
                };
                let _ = app_handle.emit(
                    "terminal-status",
                    TerminalStatusEvent {
                        session_id: sid.clone(),
                        status: "error".to_string(),
                        error: Some(message),
                    },
                );
            }
        });

        Ok(())
    }

    pub fn set_session_handle(
        &mut self,
        session_id: &str,
        generation: u64,
        handle: Arc<client::Handle<SshClientHandler>>,
    ) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            if session.generation == generation {
                session.handle = Some(handle);
            }
        }
    }

    pub fn on_session_ended(&mut self, session_id: &str, generation: u64) {
        let matches = self
            .sessions
            .get(session_id)
            .map(|s| s.generation == generation)
            .unwrap_or(false);
        if matches {
            self.remove_session(session_id);
        }
    }

    fn remove_session(&mut self, session_id: &str) {
        if let Some(mut session) = self.sessions.remove(session_id) {
            for (_, runtime) in session.forwards.drain() {
                runtime.shutdown();
            }
            if let Some(cancel_tx) = session.cancel_tx.take() {
                let _ = cancel_tx.send(());
            }
        }
    }

    pub async fn write(&self, session_id: &str, data: Vec<u8>) -> anyhow::Result<()> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        session
            .input_tx
            .send(data)
            .await
            .map_err(|_| anyhow::anyhow!("Failed to send input to session"))?;
        Ok(())
    }

    /// `px_w` / `px_h`: the terminal's size in pixels, 0 when unknown. Programs
    /// that size pictures from the window (`kitty icat`) read it from the PTY.
    pub async fn resize(
        &self,
        session_id: &str,
        cols: u32,
        rows: u32,
        px_w: u32,
        px_h: u32,
    ) -> anyhow::Result<()> {
        let session = self
            .sessions
            .get(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        session
            .resize_tx
            .send((cols, rows, px_w, px_h))
            .await
            .map_err(|_| anyhow::anyhow!("Failed to resize session"))?;
        Ok(())
    }

    pub fn disconnect(&mut self, session_id: &str) {
        self.remove_session(session_id);
        self.pending_hosts.remove(session_id);
        self.session_hosts.remove(session_id);
    }

    pub fn disconnect_all(&mut self) {
        let ids: Vec<String> = self
            .sessions
            .keys()
            .cloned()
            .chain(self.pending_hosts.keys().cloned())
            .collect();
        for id in ids {
            self.disconnect(&id);
        }
    }

    pub fn session_host(&self, session_id: &str) -> Option<Host> {
        self.session_hosts.get(session_id).cloned()
    }

    pub fn session_handle(
        &self,
        session_id: &str,
    ) -> anyhow::Result<Arc<client::Handle<SshClientHandler>>> {
        self.sessions
            .get(session_id)
            .and_then(|s| s.handle.clone())
            .ok_or_else(|| anyhow::anyhow!("Session not connected"))
    }

    pub fn cached_sftp(&self, session_id: &str) -> Option<Arc<SftpSession>> {
        self.sessions.get(session_id).and_then(|s| s.sftp.clone())
    }

    pub fn store_sftp(&mut self, session_id: &str, sftp: Arc<SftpSession>) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.sftp = Some(sftp);
        }
    }

    pub fn clear_sftp(&mut self, session_id: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.sftp = None;
        }
    }

    fn register_forward(
        &mut self,
        session_id: &str,
        runtime: ForwardRuntime,
    ) -> anyhow::Result<()> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        let forward_id = runtime.shared.forward.id.clone();
        if let Some(old) = session.forwards.insert(forward_id, runtime) {
            old.shutdown();
        }
        Ok(())
    }

    pub fn stop_forward(
        &mut self,
        session_id: &str,
        forward_id: &str,
    ) -> Option<PortForwardStatus> {
        let session = self.sessions.get_mut(session_id)?;
        let runtime = session.forwards.remove(forward_id)?;
        let mut status = runtime.shutdown();
        status.state = "stopped".to_string();
        status.connections = 0;
        status.error = None;
        Some(status)
    }

    pub fn active_forwards(&self, session_id: &str) -> Vec<PortForwardStatus> {
        self.sessions
            .get(session_id)
            .map(|s| {
                s.forwards
                    .values()
                    .map(|runtime| runtime.to_status(session_id))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Default for SshSessionManager {
    fn default() -> Self {
        Self::new()
    }
}

pub async fn open_sftp(
    manager: &SharedSshSessionManager,
    session_id: &str,
) -> anyhow::Result<Arc<SftpSession>> {
    let (cached, handle) = {
        let mgr = manager.lock().await;
        (mgr.cached_sftp(session_id), mgr.session_handle(session_id))
    };

    if let Some(sftp) = cached {
        return Ok(sftp);
    }

    let handle = handle?;
    let channel = handle.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    let sftp = Arc::new(SftpSession::new(channel.into_stream()).await?);

    manager.lock().await.store_sftp(session_id, sftp.clone());
    Ok(sftp)
}

pub async fn sftp_list_dir(
    manager: &SharedSshSessionManager,
    session_id: &str,
    path: Option<String>,
) -> anyhow::Result<SftpListResult> {
    let result = async {
        let sftp = open_sftp(manager, session_id).await?;
        let path = match path.clone() {
            Some(p) if !p.is_empty() => p,
            _ => sftp.canonicalize(".").await?,
        };

        let mut entries: Vec<FileEntry> = Vec::new();
        for entry in sftp.read_dir(&path).await? {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let metadata = entry.metadata();
            entries.push(FileEntry {
                name,
                is_dir: entry.file_type().is_dir(),
                size: metadata.size.unwrap_or(0),
                mtime: metadata.mtime.map(|t| t as i64),
            });
        }

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        Ok::<SftpListResult, anyhow::Error>(SftpListResult { path, entries })
    }
    .await;

    if result.is_err() {
        // Cached SFTP channel may be stale after a reconnect; drop it so the
        // next call re-opens a fresh one.
        manager.lock().await.clear_sftp(session_id);
    }

    result
}

pub async fn sftp_download_file(
    manager: &SharedSshSessionManager,
    session_id: &str,
    remote_path: &str,
    local_path: &str,
) -> anyhow::Result<u64> {
    let sftp = open_sftp(manager, session_id).await?;
    let mut remote = sftp.open(remote_path).await?;
    let mut local = tokio::fs::File::create(local_path).await?;
    let bytes = tokio::io::copy(&mut remote, &mut local).await?;
    Ok(bytes)
}

fn join_remote_path(base: &str, rel: &str) -> String {
    if rel.is_empty() {
        return base.to_string();
    }
    let base = base.trim_end_matches('/');
    if base.is_empty() || base == "/" {
        format!("/{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

/// Walk a local directory for SFTP upload. Skips symlinks so junctions / links
/// cannot pull in paths outside the dropped folder. Relative paths use `/` for
/// the remote side (SFTP always wants POSIX separators).
async fn plan_local_dir_upload(
    root: &std::path::Path,
) -> anyhow::Result<(Vec<String>, Vec<(std::path::PathBuf, String, u64)>)> {
    let mut dirs: Vec<String> = vec![String::new()];
    let mut files: Vec<(std::path::PathBuf, String, u64)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|err| anyhow::anyhow!("Cannot read {}: {err}", dir.display()))?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let file_type = entry.file_type().await?;
            if file_type.is_symlink() {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| anyhow::anyhow!("Path escaped upload root: {}", path.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            if file_type.is_dir() {
                dirs.push(rel);
                stack.push(path);
            } else if file_type.is_file() {
                let len = entry.metadata().await?.len();
                files.push((path, rel, len));
            }
        }
    }

    // Parents before children so create_dir succeeds in order.
    dirs.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    Ok((dirs, files))
}

async fn ensure_remote_dir(sftp: &SftpSession, remote_dir: &str) -> anyhow::Result<()> {
    if sftp.try_exists(remote_dir).await.unwrap_or(false) {
        return Ok(());
    }
    sftp.create_dir(remote_dir)
        .await
        .map_err(|err| anyhow::anyhow!("Could not create remote directory {remote_dir}: {err}"))
}

async fn stream_local_file_to_sftp(
    sftp: &SftpSession,
    local_path: &std::path::Path,
    remote_path: &str,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(u64) -> anyhow::Result<()>,
) -> anyhow::Result<u64> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut local = tokio::fs::File::open(local_path).await?;
    let mut remote = sftp.create(remote_path).await?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut written = 0u64;

    loop {
        if cancel.load(Ordering::SeqCst) {
            drop(remote);
            let _ = sftp.remove_file(remote_path).await;
            anyhow::bail!("Upload cancelled.");
        }

        let n = local.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        remote.write_all(&buf[..n]).await?;
        written += n as u64;
        on_chunk(written)?;
    }

    remote.shutdown().await?;
    Ok(written)
}

pub async fn sftp_upload_file(
    app: &AppHandle,
    manager: &SharedSshSessionManager,
    session_id: &str,
    local_path: &str,
    remote_path: &str,
    transfer_id: &str,
) -> anyhow::Result<u64> {
    let cancel = register_transfer_cancel(transfer_id);
    let local = std::path::Path::new(local_path);
    let display_name = local
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(local_path)
        .to_string();

    let result = async {
        let meta = tokio::fs::metadata(local)
            .await
            .map_err(|err| anyhow::anyhow!("Cannot access {}: {err}", local.display()))?;

        let sftp = open_sftp(manager, session_id).await?;

        if meta.is_dir() {
            let (dirs, files) = plan_local_dir_upload(local).await?;
            let total: u64 = files.iter().map(|(_, _, len)| *len).sum();
            let mut done = 0u64;
            let mut last_emit = 0u64;
            let mut current_name = display_name.clone();

            emit_transfer_progress(
                app,
                &SftpTransferProgress {
                    transfer_id: transfer_id.to_string(),
                    session_id: session_id.to_string(),
                    filename: current_name.clone(),
                    bytes_done: 0,
                    bytes_total: total,
                    done: false,
                    cancelled: false,
                },
            );

            for rel in &dirs {
                if cancel.load(Ordering::SeqCst) {
                    anyhow::bail!("Upload cancelled.");
                }
                let remote_dir = join_remote_path(remote_path, rel);
                ensure_remote_dir(&sftp, &remote_dir).await?;
            }

            for (path, rel, _len) in &files {
                if cancel.load(Ordering::SeqCst) {
                    anyhow::bail!("Upload cancelled.");
                }
                current_name = rel.clone();
                let remote_file = join_remote_path(remote_path, rel);
                let file_start = done;
                let written = stream_local_file_to_sftp(
                    sftp.as_ref(),
                    path,
                    &remote_file,
                    cancel.as_ref(),
                    |file_done| {
                        done = file_start + file_done;
                        if done == total || done.saturating_sub(last_emit) >= 256 * 1024 {
                            last_emit = done;
                            emit_transfer_progress(
                                app,
                                &SftpTransferProgress {
                                    transfer_id: transfer_id.to_string(),
                                    session_id: session_id.to_string(),
                                    filename: current_name.clone(),
                                    bytes_done: done,
                                    bytes_total: total,
                                    done: false,
                                    cancelled: false,
                                },
                            );
                        }
                        Ok(())
                    },
                )
                .await?;
                done = file_start + written;
            }

            Ok(done)
        } else {
            let total = meta.len();
            let mut last_emit = 0u64;

            emit_transfer_progress(
                app,
                &SftpTransferProgress {
                    transfer_id: transfer_id.to_string(),
                    session_id: session_id.to_string(),
                    filename: display_name.clone(),
                    bytes_done: 0,
                    bytes_total: total,
                    done: false,
                    cancelled: false,
                },
            );

            let done = stream_local_file_to_sftp(
                sftp.as_ref(),
                local,
                remote_path,
                cancel.as_ref(),
                |written| {
                    if written == total || written.saturating_sub(last_emit) >= 256 * 1024 {
                        last_emit = written;
                        emit_transfer_progress(
                            app,
                            &SftpTransferProgress {
                                transfer_id: transfer_id.to_string(),
                                session_id: session_id.to_string(),
                                filename: display_name.clone(),
                                bytes_done: written,
                                bytes_total: total,
                                done: false,
                                cancelled: false,
                            },
                        );
                    }
                    Ok(())
                },
            )
            .await?;
            Ok(done)
        }
    }
    .await;

    let cancelled = cancel.load(Ordering::SeqCst);
    clear_transfer_cancel(transfer_id);

    let (bytes_done, bytes_total, is_err) = match &result {
        Ok(n) => (*n, *n, false),
        Err(_) => (0, 0, true),
    };
    emit_transfer_progress(
        app,
        &SftpTransferProgress {
            transfer_id: transfer_id.to_string(),
            session_id: session_id.to_string(),
            filename: display_name,
            bytes_done: if is_err { 0 } else { bytes_done },
            bytes_total: if is_err { 0 } else { bytes_total },
            done: true,
            cancelled,
        },
    );

    result
}

const SFTP_TEXT_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub async fn sftp_read_text_file(
    manager: &SharedSshSessionManager,
    session_id: &str,
    remote_path: &str,
) -> anyhow::Result<String> {
    use tokio::io::AsyncReadExt;

    let sftp = open_sftp(manager, session_id).await?;
    let remote = sftp.open(remote_path).await?;
    let mut buf = Vec::new();
    remote
        .take(SFTP_TEXT_MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .await?;
    if buf.len() as u64 > SFTP_TEXT_MAX_BYTES {
        anyhow::bail!("File is larger than 2 MB - open it locally instead");
    }
    String::from_utf8(buf).map_err(|_| anyhow::anyhow!("File is not valid UTF-8 text"))
}

/// Where pasted pictures and files go on the server, under the home
/// directory, so they never land in the project the shell is in.
pub const PASTE_DIR: &str = ".cache/azalea/pastes";

/// Makes the paste folder on the server (private to the user) and returns
/// its absolute path.
pub async fn sftp_paste_dir(
    manager: &SharedSshSessionManager,
    session_id: &str,
) -> anyhow::Result<String> {
    let result = async {
        let sftp = open_sftp(manager, session_id).await?;
        let home = sftp.canonicalize(".").await?;
        let mut dir = home.trim_end_matches('/').to_string();
        let parts: Vec<&str> = PASTE_DIR.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            dir = join_remote_path(&dir, part);
            if !sftp.try_exists(dir.clone()).await.unwrap_or(false) {
                ensure_remote_dir(&sftp, &dir).await?;
                if i == parts.len() - 1 {
                    let mut attrs = russh_sftp::protocol::FileAttributes::empty();
                    attrs.permissions = Some(0o700);
                    let _ = sftp.set_metadata(dir.clone(), attrs).await;
                }
            }
        }
        Ok::<String, anyhow::Error>(dir)
    }
    .await;
    if result.is_err() {
        manager.lock().await.clear_sftp(session_id);
    }
    result
}

/// Writes `bytes` to a new remote file readable only by the user.
pub async fn sftp_write_bytes(
    manager: &SharedSshSessionManager,
    session_id: &str,
    remote_path: &str,
    bytes: &[u8],
    private: bool,
) -> anyhow::Result<u64> {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    use tokio::io::AsyncWriteExt;

    let sftp = open_sftp(manager, session_id).await?;
    let mut attrs = FileAttributes::empty();
    if private {
        attrs.permissions = Some(0o600);
    }
    // Never replace a file that is already there.
    let mut remote = sftp
        .open_with_flags_and_attributes(
            remote_path,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            attrs.clone(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("Couldn't create {remote_path}: {e}"))?;
    remote.write_all(bytes).await?;
    remote.shutdown().await?;
    if private {
        let _ = sftp.set_metadata(remote_path.to_string(), attrs).await;
    }
    Ok(bytes.len() as u64)
}

pub async fn sftp_write_text_file(
    manager: &SharedSshSessionManager,
    session_id: &str,
    remote_path: &str,
    contents: &str,
) -> anyhow::Result<u64> {
    use tokio::io::AsyncWriteExt;

    if contents.len() as u64 > SFTP_TEXT_MAX_BYTES {
        anyhow::bail!("Content exceeds 2 MB limit");
    }
    let sftp = open_sftp(manager, session_id).await?;
    let mut remote = sftp.create(remote_path).await?;
    remote.write_all(contents.as_bytes()).await?;
    remote.shutdown().await?;
    Ok(contents.len() as u64)
}

pub async fn start_port_forward(
    app: AppHandle,
    manager: &SharedSshSessionManager,
    session_id: &str,
    forward: PortForward,
) -> anyhow::Result<()> {
    let handle = manager.lock().await.session_handle(session_id)?;
    let shared = ForwardShared::new(app, session_id, forward.clone());
    let (task, on_stop) = match forward.kind() {
        ForwardKind::Local => (start_local_forward(handle, shared.clone()).await?, None),
        ForwardKind::Dynamic => (start_dynamic_forward(handle, shared.clone()).await?, None),
        ForwardKind::Remote => start_remote_forward(handle, shared.clone()).await?,
    };
    shared.emit();
    let abort = task.abort_handle();
    let runtime = ForwardRuntime {
        shared: shared.clone(),
        task,
        on_stop,
    };
    if let Err(err) = manager.lock().await.register_forward(session_id, runtime) {
        shared.listening.store(false, Ordering::SeqCst);
        abort.abort();
        return Err(err);
    }
    Ok(())
}

async fn bind_loopback(port: i64) -> anyhow::Result<TcpListener> {
    let port = u16::try_from(port)
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| anyhow::anyhow!("{port} is not a port number"))?;
    TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|err| anyhow::anyhow!("Cannot listen on port {port}: {err}"))
}

/// `-L`: each local connection becomes a direct-tcpip channel.
async fn start_local_forward(
    handle: Arc<client::Handle<SshClientHandler>>,
    shared: Arc<ForwardShared>,
) -> anyhow::Result<JoinHandle<()>> {
    let listener = bind_loopback(shared.forward.local_port).await?;
    Ok(tokio::spawn(async move {
        loop {
            let Ok((tcp, peer)) = listener.accept().await else {
                shared.fail("Listener closed unexpectedly".into());
                break;
            };
            let handle = handle.clone();
            let shared = shared.clone();
            tokio::spawn(async move {
                let f = &shared.forward;
                match handle
                    .channel_open_direct_tcpip(
                        f.remote_host.clone(),
                        f.remote_port as u32,
                        peer.ip().to_string(),
                        peer.port() as u32,
                    )
                    .await
                {
                    Ok(channel) => shared.pipe(tcp, channel.into_stream()).await,
                    Err(err) => shared.connection_error(format!("Remote tunnel failed: {err}")),
                }
            });
        }
    }))
}

/// `-D`: a SOCKS proxy whose connections the server makes.
async fn start_dynamic_forward(
    handle: Arc<client::Handle<SshClientHandler>>,
    shared: Arc<ForwardShared>,
) -> anyhow::Result<JoinHandle<()>> {
    let listener = bind_loopback(shared.forward.local_port).await?;
    Ok(tokio::spawn(async move {
        loop {
            let Ok((mut tcp, peer)) = listener.accept().await else {
                shared.fail("Listener closed unexpectedly".into());
                break;
            };
            let handle = handle.clone();
            let shared = shared.clone();
            tokio::spawn(async move {
                let request = match tokio::time::timeout(
                    std::time::Duration::from_secs(20),
                    super::socks::accept(&mut tcp),
                )
                .await
                {
                    Ok(Ok(request)) => request,
                    Ok(Err(err)) => {
                        shared.connection_error(format!("SOCKS: {err}"));
                        return;
                    }
                    Err(_) => return,
                };
                match handle
                    .channel_open_direct_tcpip(
                        request.host.clone(),
                        request.port as u32,
                        peer.ip().to_string(),
                        peer.port() as u32,
                    )
                    .await
                {
                    Ok(channel) => {
                        if super::socks::reply(&mut tcp, request.version, true)
                            .await
                            .is_ok()
                        {
                            shared.pipe(tcp, channel.into_stream()).await;
                        }
                    }
                    Err(err) => {
                        let _ = super::socks::reply(&mut tcp, request.version, false).await;
                        shared.connection_error(format!(
                            "Could not reach {}:{}: {err}",
                            request.host, request.port
                        ));
                    }
                }
            });
        }
    }))
}

type StopHook = Option<Box<dyn FnOnce() + Send + Sync>>;

/// `-R`: asks the server to listen; its connections arrive through
/// `server_channel_open_forwarded_tcpip` and go to the local target.
async fn start_remote_forward(
    handle: Arc<client::Handle<SshClientHandler>>,
    shared: Arc<ForwardShared>,
) -> anyhow::Result<(JoinHandle<()>, StopHook)> {
    let f = &shared.forward;
    let requested = u32::try_from(f.remote_port)
        .ok()
        .filter(|p| *p != 0 && *p <= 65535)
        .ok_or_else(|| anyhow::anyhow!("{} is not a port number", f.remote_port))?;
    let target_port = u16::try_from(f.local_port)
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| anyhow::anyhow!("{} is not a port number", f.local_port))?;
    let target_host = if f.remote_host.trim().is_empty() {
        "localhost".to_string()
    } else {
        f.remote_host.trim().to_string()
    };
    let key = (shared.session_id.clone(), requested);
    if remote_routes().lock().contains_key(&key) {
        anyhow::bail!("Another forward already uses server port {requested}");
    }
    let bound = handle
        .tcpip_forward(REMOTE_BIND, requested)
        .await
        .map_err(|err| {
            anyhow::anyhow!("The server refused to listen on port {requested}: {err}")
        })?;
    let port = if bound == 0 { requested } else { bound };
    let key = (shared.session_id.clone(), port);
    remote_routes().lock().insert(
        key.clone(),
        Arc::new(RemoteRoute {
            shared: shared.clone(),
            target_host,
            target_port,
        }),
    );
    // Nothing to poll; the task only marks the forward's lifetime.
    let task = tokio::spawn(std::future::pending::<()>());
    let stop: StopHook = Some(Box::new(move || {
        remote_routes().lock().remove(&key);
        let port = key.1;
        tokio::spawn(async move {
            let _ = handle.cancel_tcpip_forward(REMOTE_BIND, port).await;
        });
    }));
    Ok((task, stop))
}

/// Remote forwards listen on the server's loopback only, like ssh without
/// GatewayPorts.
const REMOTE_BIND: &str = "localhost";

/// Connects a server-opened forwarded-tcpip channel to its local target.
async fn serve_remote_connection(route: Arc<RemoteRoute>, channel: Channel<client::Msg>) {
    match tokio::net::TcpStream::connect((route.target_host.as_str(), route.target_port)).await {
        Ok(tcp) => route.shared.pipe(channel.into_stream(), tcp).await,
        Err(err) => {
            let _ = channel.close().await;
            route.shared.connection_error(format!(
                "Could not reach {}:{} on this computer: {err}",
                route.target_host, route.target_port
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_session(
    app: AppHandle,
    db: SharedDatabase,
    connected_at: Arc<std::sync::atomic::AtomicI64>,
    manager: SharedSshSessionManager,
    session_id: String,
    generation: u64,
    host: Host,
    mut cols: u32,
    mut rows: u32,
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    mut resize_rx: mpsc::Receiver<TermSize>,
    mut cancel_rx: oneshot::Receiver<()>,
    key_mismatch: Arc<parking_lot::Mutex<bool>>,
) -> anyhow::Result<()> {
    if host.options.serial.is_some() {
        let _ = generation;
        return run_serial(
            &app,
            &db,
            &connected_at,
            &session_id,
            &host,
            (cols, rows),
            input_rx,
            resize_rx,
            cancel_rx,
        )
        .await;
    }
    if host.options.telnet {
        let _ = generation;
        return run_telnet(
            &app,
            &db,
            &connected_at,
            &session_id,
            &host,
            (cols, rows),
            input_rx,
            resize_rx,
            cancel_rx,
        )
        .await;
    }
    let config = Arc::new(ssh_session_config(&host));

    let target_id = host.id.clone();
    let make_handler = |hop: &Host, is_target: bool| {
        Ok(SshClientHandler {
            db: db.clone(),
            app: app.clone(),
            session_id: session_id.clone(),
            hostname: hop.hostname.clone(),
            port: hop.port,
            key_mismatch: key_mismatch.clone(),
            forward_agent: is_target && hop.id == target_id && hop.options.forward_agent,
        })
    };
    let prompter = TerminalPrompter {
        app: app.clone(),
        session_id: session_id.clone(),
    };
    let log_app = app.clone();
    let log_session = session_id.clone();
    let log = move |line: String| emit_log(&log_app, &log_session, &line);
    let chain = match super::connect::connect_chain(
        &db,
        &host,
        config,
        make_handler,
        Some(&prompter),
        &log,
    )
    .await
    {
        Ok(chain) => chain,
        Err(err) => {
            emit_log(&app, &session_id, &format!("Connection failed: {err}"));
            return Err(err);
        }
    };
    // Jump sessions carry the tunnel; keep them until this session ends.
    let jumps = chain.jumps;
    let session = chain.session;
    emit_log(&app, &session_id, "Authentication successful");
    connected_at.store(chrono::Utc::now().timestamp(), Ordering::SeqCst);
    crate::activity::record(
        &db,
        crate::activity::entry(
            "connect",
            &host,
            &session_id,
            match host.options.jump_host_id {
                Some(_) => "Connected through a jump host".to_string(),
                None => "Connected".to_string(),
            },
        ),
    );

    let session = Arc::new(session);

    let mut reported_os = host.os_id.clone().unwrap_or_default();
    if let Some(os_id) = detect_remote_os(&session).await {
        if host.os_id.as_deref() != Some(os_id.as_str()) {
            if db.lock().set_host_os_id(&host.id, &os_id).is_ok() {
                reported_os = os_id;
            }
        } else {
            reported_os = os_id;
        }
    }

    let _ = db.lock().touch_host_connected(&host.id);
    let _ = app.emit(
        "host-os-updated",
        HostOsUpdatedEvent {
            host_id: host.id.clone(),
            os_id: reported_os,
        },
    );

    #[cfg(desktop)]
    if host.options.mosh {
        match prepare_mosh(&session, &host, jumps.is_empty(), cols, rows, &|line| {
            emit_log(&app, &session_id, &line)
        })
        .await
        {
            Ok(client) => {
                manager
                    .lock()
                    .await
                    .set_session_handle(&session_id, generation, session.clone());
                maybe_record(&app, &session_id, &host, cols, rows);
                emit_status(&app, &session_id, "connected", None);
                let result = run_mosh(
                    &app,
                    &db,
                    &session_id,
                    &host,
                    client,
                    input_rx,
                    resize_rx,
                    cancel_rx,
                )
                .await;
                let _ = session
                    .disconnect(Disconnect::ByApplication, "Session closed", "en")
                    .await;
                drop(jumps);
                return result;
            }
            Err(reason) => emit_log(&app, &session_id, &format!("{reason}. Using SSH instead.")),
        }
    }

    emit_log(&app, &session_id, "Opening shell...");
    let mut channel = session.channel_open_session().await?;
    request_pty(&mut channel, cols, rows).await?;
    if host.options.forward_x11 {
        match super::x11::prepare(&session_id) {
            Ok((cookie, screen)) => {
                match channel
                    .request_x11(true, false, super::x11::AUTH_PROTO, cookie, screen)
                    .await
                {
                    Ok(()) => emit_log(&app, &session_id, "X11 forwarding on"),
                    Err(err) => {
                        super::x11::forget(&session_id);
                        emit_log(&app, &session_id, &format!("X11 forwarding refused: {err}"))
                    }
                }
            }
            Err(why) => emit_log(&app, &session_id, &format!("X11 forwarding off: {why}")),
        }
    }
    if host.options.forward_agent {
        match channel.agent_forward(true).await {
            Ok(()) => emit_log(&app, &session_id, "Agent forwarding on"),
            Err(err) => emit_log(
                &app,
                &session_id,
                &format!("Agent forwarding refused: {err}"),
            ),
        }
    }
    if !host.options.env.is_empty() {
        for var in &host.options.env {
            channel
                .set_env(false, var.name.as_str(), var.value.as_str())
                .await?;
        }
        emit_log(
            &app,
            &session_id,
            &format!(
                "Sent {} environment variable(s); the server keeps those its AcceptEnv allows",
                host.options.env.len()
            ),
        );
    }
    channel.request_shell(false).await?;
    emit_log(&app, &session_id, "Shell ready");
    if let Some(command) = host.options.startup_command.as_deref() {
        let line = format!("{}\n", command.trim_end());
        channel.data(line.as_bytes()).await?;
        crate::activity::record(&db, {
            let mut entry =
                crate::activity::entry("command", &host, &session_id, command.to_string());
            entry.source = Some("startup".into());
            entry
        });
    }
    if let Some(name) = host.options.tmux.as_deref() {
        emit_log(&app, &session_id, "Attaching tmux session");
        let line = format!("{}\n", super::tmux::attach_line(name));
        channel.data(line.as_bytes()).await?;
    }

    manager
        .lock()
        .await
        .set_session_handle(&session_id, generation, session.clone());

    maybe_record(&app, &session_id, &host, cols, rows);

    emit_status(&app, &session_id, "connected", None);

    // Clean shell logout (Ctrl+D / exit) → "exited" (close tab, no reconnect).
    // Cancel / dropped channel → "disconnected" (may reconnect).
    let mut shell_exited = false;
    loop {
        tokio::select! {
            _ = &mut cancel_rx => {
                break;
            }
            maybe_msg = channel.wait() => {
                match maybe_msg {
                    Some(ChannelMsg::Data { data }) => {
                        emit_output(&app, &session_id, data.as_ref());
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        emit_output(&app, &session_id, data.as_ref());
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::ExitStatus { .. }) => {
                        shell_exited = true;
                        break;
                    }
                    Some(ChannelMsg::Close) | None => {
                        break;
                    }
                    _ => {}
                }
            }
            maybe_input = input_rx.recv() => {
                match maybe_input {
                    Some(data) => {
                        channel.data(&data[..]).await?;
                    }
                    None => break,
                }
            }
            maybe_resize = resize_rx.recv() => {
                if let Some((new_cols, new_rows, px_w, px_h)) = maybe_resize {
                    cols = new_cols;
                    rows = new_rows;
                    crate::recording::on_resize(&session_id, cols, rows);
                    channel.window_change(cols, rows, px_w, px_h).await?;
                }
            }
        }
    }

    super::x11::forget(&session_id);
    let _ = session
        .disconnect(Disconnect::ByApplication, "Session closed", "en")
        .await;

    emit_status(
        &app,
        &session_id,
        if shell_exited {
            "exited"
        } else {
            "disconnected"
        },
        None,
    );
    Ok(())
}

/// A serial console session: the device in a reader thread (serial ports
/// are blocking), typed input written straight through.
#[allow(clippy::too_many_arguments)]
async fn run_serial(
    app: &AppHandle,
    db: &SharedDatabase,
    connected_at: &Arc<std::sync::atomic::AtomicI64>,
    session_id: &str,
    host: &Host,
    (cols, rows): (u32, u32),
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    mut resize_rx: mpsc::Receiver<TermSize>,
    mut cancel_rx: oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (
            db,
            connected_at,
            cols,
            rows,
            &mut input_rx,
            &mut resize_rx,
            &mut cancel_rx,
        );
        emit_log(app, session_id, "Serial consoles need the desktop app");
        anyhow::bail!("Serial consoles need the desktop app");
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let settings = host.options.serial.clone().unwrap_or_default();
        let device = host.hostname.trim().to_string();
        let baud = u32::try_from(host.port)
            .ok()
            .filter(|b| *b > 0)
            .unwrap_or(115_200);
        emit_log(
            app,
            session_id,
            &format!("Opening {device} at {baud} baud, {}…", settings.short()),
        );
        let (d, s) = (device.clone(), settings.clone());
        let port = tokio::task::spawn_blocking(move || super::serial::open(&d, baud, &s))
            .await
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let mut port = match port {
            Ok(p) => p,
            Err(why) => {
                emit_log(app, session_id, &why);
                anyhow::bail!(why);
            }
        };
        let mut reader = port
            .try_clone()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, mut rx) = mpsc::channel::<Option<Vec<u8>>>(64);
        {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop.load(Ordering::SeqCst) {
                    match reader.read(&mut buf) {
                        Ok(0) => {}
                        Ok(n) => {
                            if tx.blocking_send(Some(buf[..n].to_vec())).is_err() {
                                return;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(_) => {
                            // Unplugged.
                            let _ = tx.blocking_send(None);
                            return;
                        }
                    }
                }
            });
        }
        connected_at.store(chrono::Utc::now().timestamp(), Ordering::SeqCst);
        let _ = db.lock().touch_host_connected(&host.id);
        crate::activity::record(
            db,
            crate::activity::entry("connect", host, session_id, format!("Opened {device}")),
        );
        maybe_record(app, session_id, host, cols, rows);
        emit_log(app, session_id, "Connected");
        emit_status(app, session_id, "connected", None);
        let mut unplugged = false;
        loop {
            tokio::select! {
                _ = &mut cancel_rx => break,
                data = rx.recv() => match data {
                    Some(Some(bytes)) => emit_output(app, session_id, &bytes),
                    _ => {
                        unplugged = true;
                        break;
                    }
                },
                input = input_rx.recv() => match input {
                    Some(data) => {
                        use std::io::Write;
                        if port.write_all(&data).and_then(|_| port.flush()).is_err() {
                            unplugged = true;
                            break;
                        }
                    }
                    None => break,
                },
                resized = resize_rx.recv() => {
                    if let Some((c, r, _, _)) = resized {
                        crate::recording::on_resize(session_id, c, r);
                    }
                }
            }
        }
        stop.store(true, Ordering::SeqCst);
        if unplugged {
            emit_log(app, session_id, &format!("{device} went away (unplugged?)"));
        }
        emit_status(app, session_id, "disconnected", None);
        Ok(())
    }
}

/// A Telnet session: TCP to the host, the option dance in
/// [`super::telnet`], and the same pump as an SSH shell.
#[allow(clippy::too_many_arguments)]
async fn run_telnet(
    app: &AppHandle,
    db: &SharedDatabase,
    connected_at: &Arc<std::sync::atomic::AtomicI64>,
    session_id: &str,
    host: &Host,
    (cols, rows): (u32, u32),
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    mut resize_rx: mpsc::Receiver<TermSize>,
    mut cancel_rx: oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let size = |v: u32| v.clamp(1, u16::MAX as u32) as u16;
    emit_log(
        app,
        session_id,
        &format!(
            "Connecting to {}:{} (Telnet, unencrypted)...",
            host.hostname, host.port
        ),
    );
    if host.options.jump_host_id.is_some() || host.options.proxy_jump.is_some() {
        emit_log(app, session_id, "Jump hosts are not used for Telnet");
    }
    let port = u16::try_from(host.port).unwrap_or(23);
    let addr = (host.hostname.as_str(), port);
    let stream = match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(err)) => {
            emit_log(app, session_id, &format!("Connection failed: {err}"));
            return Err(err.into());
        }
        Err(_) => {
            emit_log(app, session_id, "Connection failed: timed out");
            anyhow::bail!("Connection timed out");
        }
    };
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();
    let mut telnet = super::telnet::Telnet::new(size(cols), size(rows));
    writer.write_all(&telnet.hello()).await?;

    connected_at.store(chrono::Utc::now().timestamp(), Ordering::SeqCst);
    let _ = db.lock().touch_host_connected(&host.id);
    crate::activity::record(
        db,
        crate::activity::entry(
            "connect",
            host,
            session_id,
            "Connected (Telnet)".to_string(),
        ),
    );
    maybe_record(app, session_id, host, cols, rows);
    emit_log(app, session_id, "Connected");
    emit_status(app, session_id, "connected", None);
    if let Some(command) = host.options.startup_command.as_deref() {
        let line = format!("{}\r", command.trim_end());
        writer
            .write_all(&telnet.encode_input(line.as_bytes()))
            .await?;
    }

    let mut buf = vec![0u8; 16 * 1024];
    let mut closed_by_server = false;
    loop {
        tokio::select! {
            _ = &mut cancel_rx => break,
            read = reader.read(&mut buf) => match read {
                Ok(0) => {
                    closed_by_server = true;
                    break;
                }
                Ok(n) => {
                    let parsed = telnet.parse(&buf[..n]);
                    if !parsed.reply.is_empty() {
                        writer.write_all(&parsed.reply).await?;
                    }
                    if !parsed.data.is_empty() {
                        emit_output(app, session_id, &parsed.data);
                    }
                }
                Err(_) => break,
            },
            input = input_rx.recv() => match input {
                Some(data) => writer.write_all(&telnet.encode_input(&data)).await?,
                None => break,
            },
            resized = resize_rx.recv() => {
                if let Some((c, r, _, _)) = resized {
                    crate::recording::on_resize(session_id, c, r);
                    let msg = telnet.resize(size(c), size(r));
                    if !msg.is_empty() {
                        writer.write_all(&msg).await?;
                    }
                }
            }
        }
    }
    let _ = writer.shutdown().await;
    // The far end hanging up is a logout (close the tab); anything else
    // may reconnect.
    emit_status(
        app,
        session_id,
        if closed_by_server {
            "exited"
        } else {
            "disconnected"
        },
        None,
    );
    Ok(())
}

/// Default seconds between keepalives (OpenSSH's ServerAliveInterval).
pub const DEFAULT_KEEPALIVE_SECS: u32 = 30;
/// Unanswered keepalives before the connection counts as dead.
const KEEPALIVE_MAX: usize = 4;

/// Client settings for an interactive session. Keepalives keep NAT and
/// firewalls from dropping an idle connection, and notice a dead one in
/// about two minutes (then the tab reconnects) instead of hanging.
pub(crate) fn ssh_session_config(host: &Host) -> client::Config {
    let secs = host
        .options
        .keepalive_secs
        .unwrap_or(DEFAULT_KEEPALIVE_SECS);
    let keepalive = (secs > 0).then(|| std::time::Duration::from_secs(secs as u64));
    client::Config {
        // With keepalives the connection is never idle; without, an hour of
        // silence still closes it as before.
        inactivity_timeout: if keepalive.is_some() {
            None
        } else {
            Some(std::time::Duration::from_secs(3600))
        },
        keepalive_interval: keepalive,
        keepalive_max: KEEPALIVE_MAX,
        preferred: strict_ssh_preferences(),
        ..Default::default()
    }
}

fn maybe_record(app: &AppHandle, session_id: &str, host: &Host, cols: u32, rows: u32) {
    if host.options.record_sessions {
        match crate::recording::start(app, session_id, &host.name, cols, rows) {
            Ok(_) => emit_log(app, session_id, "Recording this session"),
            Err(err) => emit_log(app, session_id, &format!("Could not record: {err}")),
        }
    }
}

/// Starts mosh-server over the signed-in session and mosh-client here.
#[cfg(desktop)]
async fn prepare_mosh(
    session: &client::Handle<SshClientHandler>,
    host: &Host,
    direct: bool,
    cols: u32,
    rows: u32,
    log: &(dyn Fn(String) + Send + Sync),
) -> Result<super::mosh::MoshClient, super::mosh::MoshUnavailable> {
    use super::mosh::{self, MoshUnavailable};
    if !direct {
        return Err(MoshUnavailable::JumpHost);
    }
    let client = mosh::find_client().ok_or(MoshUnavailable::NoClient)?;
    log("Starting mosh-server...".to_string());
    let (port, key) = mosh::start_server(session).await?;
    let ip = mosh::resolve(&host.hostname, host.port)
        .await
        .map_err(|e| MoshUnavailable::Failed(e.to_string()))?;
    log(format!("Connecting with Mosh to {ip} (UDP {port})..."));
    if host.options.forward_agent {
        log("Agent forwarding is not available over Mosh".to_string());
    }
    mosh::spawn_client(&client, ip, port, &key, cols, rows)
        .map_err(|e| MoshUnavailable::Failed(format!("mosh-client: {e}")))
}

/// Pumps a mosh-client pseudo-terminal like an SSH shell channel.
#[cfg(desktop)]
#[allow(clippy::too_many_arguments)]
async fn run_mosh(
    app: &AppHandle,
    db: &SharedDatabase,
    session_id: &str,
    host: &Host,
    client: super::mosh::MoshClient,
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    mut resize_rx: mpsc::Receiver<TermSize>,
    mut cancel_rx: oneshot::Receiver<()>,
) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    let super::mosh::MoshClient {
        master,
        mut writer,
        mut reader,
        mut child,
    } = client;
    let mut killer = child.clone_killer();
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    emit_log(app, session_id, "Shell ready (Mosh)");
    if let Some(command) = host.options.startup_command.as_deref() {
        let _ = writer.write_all(format!("{}\r", command.trim_end()).as_bytes());
        let _ = writer.flush();
        crate::activity::record(db, {
            let mut entry = crate::activity::entry("command", host, session_id, command.into());
            entry.source = Some("startup".into());
            entry
        });
    }
    if let Some(name) = host.options.tmux.as_deref() {
        let _ = writer.write_all(format!("{}\r", super::tmux::attach_line(name)).as_bytes());
        let _ = writer.flush();
    }
    let mut cancelled = false;
    loop {
        tokio::select! {
            _ = &mut cancel_rx => {
                cancelled = true;
                break;
            }
            chunk = out_rx.recv() => match chunk {
                Some(data) => emit_output(app, session_id, &data),
                None => break,
            },
            input = input_rx.recv() => match input {
                Some(data) => {
                    writer.write_all(&data)?;
                    writer.flush()?;
                }
                None => break,
            },
            size = resize_rx.recv() => {
                if let Some((cols, rows, px_w, px_h)) = size {
                    crate::recording::on_resize(session_id, cols, rows);
                    let _ = master.resize(portable_pty::PtySize {
                        rows: rows.clamp(1, u16::MAX as u32) as u16,
                        cols: cols.clamp(1, u16::MAX as u32) as u16,
                        pixel_width: px_w.min(u16::MAX as u32) as u16,
                        pixel_height: px_h.min(u16::MAX as u32) as u16,
                    });
                }
            }
        }
    }
    let _ = killer.kill();
    let status = tokio::task::spawn_blocking(move || child.wait()).await;
    let clean = !cancelled && matches!(status, Ok(Ok(ref s)) if s.success());
    emit_status(
        app,
        session_id,
        if clean { "exited" } else { "disconnected" },
        None,
    );
    Ok(())
}

fn emit_output(app: &AppHandle, session_id: &str, data: &[u8]) {
    crate::recording::on_output(session_id, data);
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data);
    let _ = app.emit(
        "terminal-output",
        TerminalOutputEvent {
            session_id: session_id.to_string(),
            data: encoded,
        },
    );
}

async fn request_pty(
    channel: &mut Channel<client::Msg>,
    cols: u32,
    rows: u32,
) -> anyhow::Result<()> {
    channel
        .request_pty(false, "xterm-256color", cols, rows, 0, 0, &[])
        .await?;
    Ok(())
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

fn emit_log(app: &AppHandle, session_id: &str, message: &str) {
    let _ = app.emit(
        "connection-log",
        ConnectionLogEvent {
            session_id: session_id.to_string(),
            message: message.to_string(),
        },
    );
}

fn emit_status(app: &AppHandle, session_id: &str, status: &str, error: Option<String>) {
    let _ = app.emit(
        "terminal-status",
        TerminalStatusEvent {
            session_id: session_id.to_string(),
            status: status.to_string(),
            error,
        },
    );
}

/// One-shot SSH + SFTP install of a public key into `~/.ssh/authorized_keys`.
/// Skips the write when the key blob is already present.
pub async fn install_authorized_key(
    app: AppHandle,
    db: SharedDatabase,
    host: Host,
    public_key_openssh: &str,
) -> anyhow::Result<InstallPublicKeyResult> {
    let identity = public_key_identity(public_key_openssh)
        .ok_or_else(|| anyhow::anyhow!("Invalid public key format"))?;
    let pubkey_line = public_key_openssh
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .ok_or_else(|| anyhow::anyhow!("Public key is empty"))?
        .to_string();

    if host.auth_type == "none" {
        anyhow::bail!(
            "Host has no login method. Add a password or another SSH key first, then install this public key."
        );
    }

    let config = Arc::new(client::Config {
        inactivity_timeout: Some(std::time::Duration::from_secs(60)),
        preferred: strict_ssh_preferences(),
        ..Default::default()
    });

    let session_id = format!("install-key-{}", Uuid::new_v4());
    let key_mismatch = Arc::new(parking_lot::Mutex::new(false));

    let make_handler = |hop: &Host, _is_target: bool| {
        Ok(SshClientHandler {
            db: db.clone(),
            app: app.clone(),
            session_id: session_id.clone(),
            hostname: hop.hostname.clone(),
            port: hop.port,
            key_mismatch: key_mismatch.clone(),
            forward_agent: false,
        })
    };
    let chain = super::connect::connect_chain(&db, &host, config, make_handler, None, &|_| {})
        .await
        .map_err(|err| {
            if *key_mismatch.lock() {
                anyhow::anyhow!(
                    "Host key mismatch - trust the new key from a normal connection first."
                )
            } else {
                err
            }
        })?;
    let _jumps = chain.jumps;
    let session = chain.session;

    let channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    let sftp = SftpSession::new(channel.into_stream()).await?;

    let home = sftp
        .canonicalize(".")
        .await
        .map_err(|err| anyhow::anyhow!("Could not resolve home directory: {err}"))?;

    // Sanity-check the server-reported home before we write authorized_keys
    // into it. A hostile / misconfigured SSH server can return any path from
    // `canonicalize(".")`, and Azalea would happily create `.ssh/` and
    // append a public key there. Refusing suspicious system directories
    // keeps a rogue server from tricking us into writing keys under, say,
    // /etc/skel/ or /var/lib/*.
    if !looks_like_user_home(&home, &host.username) {
        let _ = session
            .disconnect(Disconnect::ByApplication, "Unexpected home directory", "en")
            .await;
        anyhow::bail!(
            "Server returned an unexpected home directory ({home}). Refusing to install the key."
        );
    }

    let ssh_dir = format!("{home}/.ssh");
    let auth_keys_path = format!("{ssh_dir}/authorized_keys");

    if !sftp.try_exists(&ssh_dir).await.unwrap_or(false) {
        sftp.create_dir(&ssh_dir)
            .await
            .map_err(|err| anyhow::anyhow!("Could not create ~/.ssh: {err}"))?;
    }

    let existing = if sftp.try_exists(&auth_keys_path).await.unwrap_or(false) {
        String::from_utf8(sftp.read(&auth_keys_path).await.unwrap_or_default()).unwrap_or_default()
    } else {
        String::new()
    };

    let already_present = existing.lines().any(|line| {
        public_key_identity(line)
            .map(|id| id == identity)
            .unwrap_or(false)
    });

    if already_present {
        let _ = session
            .disconnect(Disconnect::ByApplication, "Key already present", "en")
            .await;
        return Ok(InstallPublicKeyResult {
            status: "already_present".to_string(),
            message: format!(
                "Public key already on {}@{} - nothing to change.",
                host.username, host.hostname
            ),
        });
    }

    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&pubkey_line);
    next.push('\n');

    use tokio::io::AsyncWriteExt;
    {
        let mut file = sftp
            .create(&auth_keys_path)
            .await
            .map_err(|err| anyhow::anyhow!("Could not write authorized_keys: {err}"))?;
        file.write_all(next.as_bytes()).await?;
        file.shutdown().await?;
    }

    let _ = session
        .disconnect(Disconnect::ByApplication, "Key installed", "en")
        .await;

    Ok(InstallPublicKeyResult {
        status: "installed".to_string(),
        message: format!(
            "Public key added to {}@{}:~/.ssh/authorized_keys",
            host.username, host.hostname
        ),
    })
}

pub type SharedSshSessionManager = Arc<tokio::sync::Mutex<SshSessionManager>>;

pub fn init_session_manager() -> SharedSshSessionManager {
    Arc::new(tokio::sync::Mutex::new(SshSessionManager::new()))
}
