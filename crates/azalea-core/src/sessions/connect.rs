//! Shared connection path for terminals, batch commands, MCP and key installs:
//! jump host chains, then authentication with keys, the system agent,
//! passwords and keyboard-interactive (2FA) prompts.

use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg};
use russh::{MethodKind, MethodSet};
use tokio::io::{AsyncRead, AsyncWrite};

use super::dial::{Heard, Listening, Trial};
use super::manager::ssh_preferences;
use super::trouble::{Failed, Trouble};
use crate::keys::{get_host_password, load_key_pair};
use crate::models::Host;
use crate::store::SharedDatabase;

/// Longest jump chain followed, counting every hop before the target.
pub const MAX_JUMPS: usize = 4;
/// Servers may send any number of info requests; stop a runaway exchange.
const MAX_PROMPT_ROUNDS: usize = 8;

#[derive(Clone, Debug, serde::Serialize)]
pub struct AuthPromptField {
    pub prompt: String,
    pub echo: bool,
}

#[derive(Clone, Debug)]
pub struct AuthPromptRequest {
    pub host_name: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<AuthPromptField>,
}

/// Answers keyboard-interactive prompts, usually by asking the user.
/// `None` means the user cancelled.
pub trait AuthPrompter: Send + Sync {
    fn ask(&self, request: AuthPromptRequest) -> BoxFuture<'_, Option<Vec<String>>>;
}

pub type DynAgent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;

/// The agent the user's own `ssh` would use: `SSH_AUTH_SOCK` on Unix, the
/// OpenSSH named pipe or Pageant on Windows.
pub async fn connect_system_agent() -> Option<DynAgent> {
    #[cfg(unix)]
    {
        AgentClient::connect_env()
            .await
            .ok()
            .map(|agent| agent.dynamic())
    }
    #[cfg(windows)]
    {
        if let Ok(agent) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            return Some(agent.dynamic());
        }
        AgentClient::connect_pageant()
            .await
            .ok()
            .map(|agent| agent.dynamic())
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// An authenticated session plus the jump sessions it tunnels through, which
/// must stay alive for as long as the target session is used.
pub struct Chain<H: client::Handler> {
    pub session: client::Handle<H>,
    pub jumps: Vec<Arc<client::Handle<H>>>,
}

/// One hop of an OpenSSH `ProxyJump` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JumpSpec {
    pub user: String,
    pub host: String,
    pub port: u16,
}

impl JumpSpec {
    /// `user@host:port`, bracketing IPv6 addresses.
    pub fn display(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == 22 {
            format!("{}@{host}", self.user)
        } else {
            format!("{}@{host}:{}", self.user, self.port)
        }
    }
}

/// Prefix of the ids given to jump hops that are not saved hosts.
pub const ADHOC_HOP_PREFIX: &str = "jump:";

/// Parses `[user@]host[:port]` hops separated by commas, as in OpenSSH's
/// `ProxyJump` (also `ssh://user@host:port` and `[v6::addr]:port`).
/// Hops without a user use `default_user`.
pub fn parse_proxy_jump(spec: &str, default_user: &str) -> anyhow::Result<Vec<JumpSpec>> {
    let mut hops = Vec::new();
    for raw in spec.split(',') {
        let raw = raw.trim();
        let raw = raw
            .strip_prefix("ssh://")
            .unwrap_or(raw)
            .trim_end_matches('/');
        if raw.is_empty() {
            anyhow::bail!("Empty jump host in \"{spec}\".");
        }
        let (user, rest) = match raw.rsplit_once('@') {
            Some((user, rest)) => (user.to_string(), rest),
            None => (default_user.to_string(), raw),
        };
        let (host, port) = if let Some(after) = rest.strip_prefix('[') {
            let (host, tail) = after
                .split_once(']')
                .ok_or_else(|| anyhow::anyhow!("Unclosed [ in jump host \"{raw}\"."))?;
            let port = match tail.strip_prefix(':') {
                Some(port) => port.parse::<u16>().ok(),
                None if tail.is_empty() => Some(22),
                None => None,
            };
            (host.to_string(), port)
        } else if rest.matches(':').count() >= 2 {
            // A bare IPv6 address; it needs brackets to carry a port.
            (rest.to_string(), Some(22))
        } else {
            match rest.split_once(':') {
                Some((host, port)) => (host.to_string(), port.parse::<u16>().ok()),
                None => (rest.to_string(), Some(22)),
            }
        };
        let port = port
            .filter(|p| *p != 0)
            .ok_or_else(|| anyhow::anyhow!("Bad port in jump host \"{raw}\"."))?;
        let ok = |value: &str| {
            !value.is_empty()
                && value.len() <= 255
                && !value
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || "\"'#\\,@".contains(c))
        };
        if !ok(&user) || !ok(&host) {
            anyhow::bail!("Jump host \"{raw}\" is not user@host:port.");
        }
        hops.push(JumpSpec { user, host, port });
    }
    if hops.len() > MAX_JUMPS {
        anyhow::bail!("Jump chains can be at most {MAX_JUMPS} hosts long.");
    }
    Ok(hops)
}

/// A stand-in host for a `ProxyJump` hop. It borrows `via`'s key and always
/// tries the system agent, like `ssh -J` would.
fn adhoc_hop(spec: &JumpSpec, via: &Host) -> Host {
    let mut hop = via.clone();
    hop.id = format!("{ADHOC_HOP_PREFIX}{}", spec.display());
    hop.name = spec.display();
    hop.hostname = spec.host.clone();
    hop.port = spec.port as i64;
    hop.username = spec.user.clone();
    hop.group_id = None;
    hop.mac_address = None;
    hop.os_id = None;
    hop.options = crate::models::HostOptions {
        use_agent: true,
        ..Default::default()
    };
    hop
}

/// Whether `host` is a `ProxyJump` stand-in rather than a saved host.
pub fn is_adhoc_hop(host: &Host) -> bool {
    host.id.starts_with(ADHOC_HOP_PREFIX)
}

/// Hosts to connect through, outermost first, ending with `host`.
pub fn resolve_route(db: &SharedDatabase, host: &Host) -> anyhow::Result<Vec<Host>> {
    let mut route = vec![host.clone()];
    let mut seen = HashSet::from([host.id.clone()]);
    let mut current = host.clone();
    loop {
        if let Some(id) = current.options.jump_host_id.clone() {
            if route.len() > MAX_JUMPS {
                anyhow::bail!(
                    "Jump chain for {} is longer than {MAX_JUMPS} hosts.",
                    host.name
                );
            }
            if !seen.insert(id.clone()) {
                anyhow::bail!("Jump hosts for {} loop back on themselves.", host.name);
            }
            let jump = db.lock().get_host(&id)?.ok_or_else(|| {
                anyhow::anyhow!("The jump host for {} no longer exists.", host.name)
            })?;
            route.push(jump.clone());
            current = jump;
            continue;
        }
        if let Some(spec) = current.options.proxy_jump.as_deref() {
            let hops = parse_proxy_jump(spec, &current.username)
                .map_err(|err| anyhow::anyhow!("{}: {err}", current.name))?;
            // ProxyJump lists the outermost hop first; route is built inward-out.
            for hop in hops.iter().rev() {
                if route.len() > MAX_JUMPS {
                    anyhow::bail!(
                        "Jump chain for {} is longer than {MAX_JUMPS} hosts.",
                        host.name
                    );
                }
                route.push(adhoc_hop(hop, &current));
            }
        }
        break;
    }
    route.reverse();
    Ok(route)
}

/// Longest wait for the server to finish the SSH handshake once it took the
/// connection.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest wait during sign-in. Servers that look up names or delay after a
/// wrong password need more than a moment.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(75);
/// Pauses before trying again when a server hangs up before sign-in, which
/// busy servers do on purpose (sshd's MaxStartups).
const HANDSHAKE_RETRIES: [Duration; 2] = [Duration::from_millis(500), Duration::from_millis(1800)];
/// Connections used up on one sign-in. Servers hang up after a few failed
/// tries (MaxAuthTries); the next connection goes on where the last stopped.
const SIGN_IN_CONNECTIONS: usize = 4;

/// Counts the questions the user is looking at right now. While one is open,
/// the clock on the server stands still.
#[derive(Clone, Default)]
pub struct Prompting(Arc<AtomicUsize>);

pub struct PromptOpen(Arc<AtomicUsize>);

impl Prompting {
    /// Stops the clock until the guard is dropped.
    pub fn pause(&self) -> PromptOpen {
        self.0.fetch_add(1, Ordering::SeqCst);
        PromptOpen(self.0.clone())
    }

    fn open(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }
}

impl Drop for PromptOpen {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `work`'s result, or None when it took longer than `limit`, not counting
/// the time the user spent answering.
async fn within<T>(
    limit: Duration,
    prompting: &Prompting,
    work: impl Future<Output = T>,
) -> Option<T> {
    const TICK: Duration = Duration::from_millis(250);
    tokio::pin!(work);
    let mut waited = Duration::ZERO;
    loop {
        match tokio::time::timeout(TICK, &mut work).await {
            Ok(done) => return Some(done),
            Err(_) if prompting.open() => {}
            Err(_) => {
                waited += TICK;
                if waited >= limit {
                    return None;
                }
            }
        }
    }
}

/// Whether the connection went away, as opposed to the server saying no.
fn hung_up(err: &russh::Error) -> bool {
    use std::io::ErrorKind as K;
    match err {
        russh::Error::HUP
        | russh::Error::Disconnect
        | russh::Error::SendError
        | russh::Error::RecvError => true,
        russh::Error::IO(e) => matches!(
            e.kind(),
            K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe | K::UnexpectedEof
        ),
        _ => false,
    }
}

/// Algorithms that "Allow old algorithms" adds.
const OLD_ALGORITHMS: [&str; 8] = [
    "diffie-hellman-group14-sha1",
    "diffie-hellman-group-exchange-sha1",
    "diffie-hellman-group1-sha1",
    "aes256-cbc",
    "aes192-cbc",
    "aes128-cbc",
    "hmac-sha1",
    "hmac-sha1-etm@openssh.com",
];

/// Why the handshake with `hop` failed, in a sentence.
fn explain_handshake(hop: &Host, err: &russh::Error, heard: &Heard) -> anyhow::Error {
    let name = &hop.name;
    if let Some(line) = heard.not_ssh() {
        let lower = line.to_lowercase();
        return if lower.contains("not allowed") || lower.contains("maxstartups") {
            anyhow::anyhow!("{name} turns connections away right now (\"{line}\"). That passes; try again in a minute.")
        } else {
            anyhow::anyhow!(
                "What answers on port {} of {name} is not SSH: \"{line}\"",
                hop.port
            )
        };
    }
    match err {
        russh::Error::NoCommonAlgo { theirs, .. } => {
            // Their list also carries extension markers (ext-info-s, kex-strict-…).
            let list = theirs
                .iter()
                .filter(|name| !name.starts_with("ext-info") && !name.starts_with("kex-strict"))
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if theirs.iter().any(|t| OLD_ALGORITHMS.contains(&t.as_str())) {
                Failed::new(
                    Trouble::OldAlgorithms,
                    format!("{name} only speaks an old kind of SSH that is off by default because it is weak ({list})."),
                )
            } else {
                anyhow::anyhow!("{name} only speaks SSH algorithms Azalea doesn't have ({list}).")
            }
        }
        russh::Error::UnknownKey => Failed::new(
            Trouble::ServerKey,
            format!("The server key of {name} was not accepted, so nothing was sent to it."),
        ),
        err if hung_up(err) => anyhow::anyhow!(
            "{name} closed the connection before sign-in. It may be restarting or busy, or it blocks your address for a while (fail2ban)."
        ),
        err => anyhow::anyhow!("The SSH handshake with {name} failed: {err}"),
    }
}

/// A connected socket or tunnel to one hop.
enum Line {
    Tcp(tokio::net::TcpStream),
    Tunnel(russh::ChannelStream<client::Msg>),
}

/// Everything about a connection that stays the same for all of its hops.
struct Route<'a, H: client::Handler> {
    db: &'a SharedDatabase,
    target: &'a Host,
    config: &'a (dyn Fn() -> client::Config + Send + Sync),
    make_handler: &'a (dyn Fn(&Host, bool) -> anyhow::Result<H> + Send + Sync),
    prompting: &'a Prompting,
    log: &'a (dyn Fn(String) + Send + Sync),
}

impl<H: client::Handler<Error = russh::Error> + Send + 'static> Route<'_, H> {
    async fn line(
        &self,
        hop: &Host,
        through: Option<(&client::Handle<H>, &Host)>,
    ) -> anyhow::Result<Line> {
        let Some((previous, via)) = through else {
            (self.log)(format!(
                "Connecting to {}:{} as {}...",
                hop.hostname, hop.port, hop.username
            ));
            // The first hop's own proxy, else the one set on the target.
            let proxy = hop.options.proxy.as_deref();
            return Ok(Line::Tcp(
                match proxy.or(self.target.options.proxy.as_deref()) {
                    Some(spec) => {
                        let proxy = super::proxy::parse_proxy(spec)?;
                        (self.log)(format!("Through the proxy {}...", proxy.display()));
                        super::proxy::connect_via(&proxy, &hop.hostname, hop.port as u16)
                            .await
                            .map_err(|err| {
                                Failed::new(Trouble::Unreachable, format!("{}: {err:#}", hop.name))
                            })?
                    }
                    None => super::dial::dial(&hop.hostname, hop.port as u16).await?,
                },
            ));
        };
        (self.log)(format!(
            "Tunneling to {}:{} through {}...",
            hop.hostname, hop.port, via.name
        ));
        let opening = previous.channel_open_direct_tcpip(
            hop.hostname.clone(),
            hop.port as u32,
            "127.0.0.1",
            0,
        );
        match within(HANDSHAKE_TIMEOUT, self.prompting, opening).await {
            Some(Ok(channel)) => Ok(Line::Tunnel(channel.into_stream())),
            Some(Err(err)) => Err(Failed::new(
                Trouble::Unreachable,
                format!(
                    "{} can't reach {} at {}:{} ({err}). Check that address as seen from {}.",
                    via.name, hop.name, hop.hostname, hop.port, via.name
                ),
            )),
            None => Err(Failed::new(
                Trouble::Unreachable,
                format!(
                    "{} didn't answer through {} (timed out). It may be off, or a firewall blocks the port.",
                    hop.name, via.name
                ),
            )),
        }
    }

    async fn shake<S>(
        &self,
        config: Arc<client::Config>,
        stream: S,
        handler: H,
    ) -> (
        Option<Result<client::Handle<H>, russh::Error>>,
        Heard,
        Trial,
    )
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (stream, heard, trial) = Listening::new(stream);
        let shaking = client::connect_stream(config, stream, handler);
        let shaken = within(HANDSHAKE_TIMEOUT, self.prompting, shaking).await;
        (shaken, heard, trial)
    }

    /// Connects to one hop and finishes the SSH handshake with it.
    async fn open(
        &self,
        hop: &Host,
        is_target: bool,
        through: Option<(&client::Handle<H>, &Host)>,
    ) -> anyhow::Result<client::Handle<H>> {
        let mut pauses = HANDSHAKE_RETRIES.iter();
        loop {
            let line = self.line(hop, through).await?;
            let handler = (self.make_handler)(hop, is_target)?;
            let mut config = (self.config)();
            config.preferred = ssh_preferences(
                self.db
                    .lock()
                    .get_known_host(&hop.hostname, hop.port)
                    .ok()
                    .flatten()
                    .map(|known| known.key_type)
                    .as_deref(),
                hop.options.legacy_algorithms,
            );
            let config = Arc::new(config);
            let (shaken, heard, trial) = match line {
                Line::Tcp(stream) => self.shake(config, stream, handler).await,
                Line::Tunnel(stream) => self.shake(config, stream, handler).await,
            };
            match shaken {
                Some(Ok(session)) => {
                    trial.keep();
                    return Ok(session);
                }
                Some(Err(err)) => {
                    // "Exceeded MaxStartups" is a busy server; other words
                    // before SSH mean it won't talk to us.
                    let busy = heard
                        .not_ssh()
                        .is_none_or(|line| line.to_lowercase().contains("maxstartups"));
                    match pauses.next().filter(|_| busy && hung_up(&err)) {
                        Some(pause) => {
                            (self.log)(format!("{} hung up. Trying again...", hop.name));
                            tokio::time::sleep(*pause).await;
                        }
                        None => return Err(explain_handshake(hop, &err, &heard)),
                    }
                }
                None => anyhow::bail!(match heard.not_ssh() {
                    Some(line) => format!(
                        "What answers on port {} of {} is not SSH: \"{line}\"",
                        hop.port, hop.name
                    ),
                    None => format!(
                        "{} took the connection but never answered (timed out). Is port {} really SSH?",
                        hop.name, hop.port
                    ),
                }),
            }
        }
    }
}

/// Connects to `host`, hopping through its jump hosts. `make_handler` builds
/// the server-key checker for each hop; `log` receives progress lines.
///
/// A server that hangs up during the handshake gets another try, and a
/// sign-in that a server cuts short goes on over a new connection.
pub async fn connect_chain<H, F>(
    db: &SharedDatabase,
    host: &Host,
    config: &(dyn Fn() -> client::Config + Send + Sync),
    make_handler: F,
    prompter: Option<&dyn AuthPrompter>,
    prompting: &Prompting,
    log: &(dyn Fn(String) + Send + Sync),
) -> anyhow::Result<Chain<H>>
where
    H: client::Handler<Error = russh::Error> + Send + 'static,
    F: Fn(&Host, bool) -> anyhow::Result<H> + Send + Sync,
{
    let hops = resolve_route(db, host)?;
    let last = hops.len() - 1;
    let mut jumps: Vec<Arc<client::Handle<H>>> = Vec::new();
    let route = Route {
        db,
        target: host,
        config,
        make_handler: &make_handler,
        prompting,
        log,
    };

    for (index, hop) in hops.iter().enumerate() {
        let is_target = index == last;
        let mut sign_in = SignIn::new(db, hop, prompting, log).await;
        let mut connections = 0;
        let session = loop {
            let through = jumps
                .last()
                .map(|previous| (previous.as_ref(), &hops[index - 1]));
            let mut session = route.open(hop, is_target, through).await?;
            connections += 1;
            log(format!("Authenticating to {}...", hop.name));
            let signing = sign_in.run(&mut session, prompter);
            match within(SIGN_IN_TIMEOUT, prompting, signing).await {
                Some(Ok(Signed::In)) => break session,
                Some(Ok(Signed::HungUp))
                    if connections < SIGN_IN_CONNECTIONS && sign_in.has_more() =>
                {
                    log(format!(
                        "{} hung up. Going on where it stopped...",
                        hop.name
                    ));
                }
                Some(Ok(_)) => return Err(sign_in.failed(!is_target)),
                Some(Err(err)) => return Err(err),
                None => anyhow::bail!("{} stopped answering during sign-in (timed out).", hop.name),
            }
        };
        if is_target {
            return Ok(Chain { session, jumps });
        }
        jumps.push(Arc::new(session));
    }
    unreachable!("route always ends with the target host")
}

/// A FIDO/U2F hardware-backed key (sk-ssh-ed25519, sk-ecdsa-sha2-nistp256).
pub fn is_security_key(key: &russh::keys::PublicKey) -> bool {
    matches!(
        key.algorithm(),
        russh::keys::Algorithm::SkEd25519 | russh::keys::Algorithm::SkEcdsaSha2NistP256
    )
}

/// Why a certificate can't be used right now (expired, not yet valid).
pub fn certificate_problem(cert: &russh::keys::Certificate) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if cert.valid_before() <= now {
        let when = chrono::DateTime::from_timestamp(cert.valid_before() as i64, 0)
            .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_default();
        return Some(format!("The SSH certificate expired on {when}"));
    }
    if cert.valid_after() > now {
        return Some("The SSH certificate isn't valid yet".to_string());
    }
    None
}

/// The host's certificate, checked against the key it is meant for.
pub fn certificate_for(
    host: &Host,
    key: &russh::keys::PublicKey,
) -> Result<Option<russh::keys::Certificate>, String> {
    let Some(text) = host.options.certificate.as_deref() else {
        return Ok(None);
    };
    let cert = russh::keys::Certificate::from_openssh(text.trim())
        .map_err(|e| format!("The SSH certificate couldn't be read: {e}"))?;
    if cert.public_key() != key.key_data() {
        return Err("The SSH certificate is for a different key than this host's".to_string());
    }
    if let Some(why) = certificate_problem(&cert) {
        return Err(why);
    }
    if !cert.valid_principals().is_empty()
        && !cert.valid_principals().iter().any(|p| p == &host.username)
    {
        return Err(format!(
            "The SSH certificate isn't valid for user {} (it is for {})",
            host.username,
            cert.valid_principals().join(", ")
        ));
    }
    Ok(Some(cert))
}

/// One way to sign in. Each is offered once, over however many connections.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Way {
    /// No credentials at all. Some servers allow it (Tailscale SSH), and all
    /// of them answer with the ways they do allow.
    Open,
    Certificate,
    Key,
    /// A key in the system agent, by fingerprint.
    Agent(String),
    Password,
    Questions,
}

impl Way {
    fn name(&self) -> &'static str {
        match self {
            Way::Open => "",
            Way::Certificate => "the certificate",
            Way::Key => "the key",
            Way::Agent(_) => "the keys in the SSH agent",
            Way::Password => "the saved password",
            Way::Questions => "the answer",
        }
    }
}

/// How a round of sign-in ended.
#[derive(Debug, PartialEq, Eq)]
enum Signed {
    In,
    HungUp,
    No,
}

/// The server's word on one way to sign in.
#[derive(PartialEq, Eq)]
enum Answer {
    Yes,
    No,
    HungUp,
}

/// Which agent key got into a host last time, in its [host facts].
///
/// [host facts]: crate::store::db::Database::host_fact
const AGENT_KEY_FACT: &str = "agent-key";
/// Agent keys offered in total. Each connection only takes a few.
const MAX_AGENT_KEYS: usize = 12;
/// Longest wait for one agent key: password managers ask the user, hardware
/// keys want a touch.
const AGENT_TIMEOUT: Duration = Duration::from_secs(120);
/// Times the user may mistype a code before the connection fails.
const QUESTION_ROUNDS: usize = 3;

/// Signing in to one hop: the server is asked what it allows, then gets, in
/// order, the host's certificate and key, the system agent's keys, the saved
/// password, and answers to its questions (one-time codes, PAM prompts).
struct SignIn<'a> {
    db: &'a SharedDatabase,
    host: &'a Host,
    prompting: &'a Prompting,
    log: &'a (dyn Fn(String) + Send + Sync),
    password: Option<String>,
    /// What the server said no to.
    refused: Vec<&'static str>,
    /// What couldn't even be offered, in sentences.
    problems: Vec<String>,
    tried: HashSet<Way>,
    /// Steps passed on this connection, when the server wants several. The
    /// next connection starts over with them.
    passed: Vec<Way>,
    /// Ways the connection broke on, so it isn't clear what the server thinks
    /// of them. They get one more go.
    again: HashSet<Way>,
    /// What the server last said it takes; None before it was asked.
    allowed: Option<MethodSet>,
    /// What it said the first time. Some servers strike off what was tried.
    takes: Option<MethodSet>,
    /// The agent has keys that weren't offered yet.
    agent_left: bool,
}

impl<'a> SignIn<'a> {
    async fn new(
        db: &'a SharedDatabase,
        host: &'a Host,
        prompting: &'a Prompting,
        log: &'a (dyn Fn(String) + Send + Sync),
    ) -> Self {
        let mut problems = Vec::new();
        let password = if is_adhoc_hop(host) {
            None
        } else {
            // The system keychain may ask the user to unlock it first.
            let _open = prompting.pause();
            let id = host.id.clone();
            match tokio::task::spawn_blocking(move || get_host_password(&id)).await {
                Ok(Ok(password)) => password,
                Ok(Err(err)) => {
                    problems.push(format!("The saved password can't be read: {err}."));
                    None
                }
                Err(_) => None,
            }
        };
        Self {
            db,
            host,
            prompting,
            log,
            password,
            refused: Vec::new(),
            problems,
            tried: HashSet::new(),
            passed: Vec::new(),
            again: HashSet::new(),
            allowed: None,
            takes: None,
            agent_left: false,
        }
    }

    fn allows(&self, kind: MethodKind) -> bool {
        self.allowed.as_ref().is_none_or(|set| set.contains(&kind))
    }

    fn due(&self, way: &Way) -> bool {
        !self.tried.contains(way)
    }

    fn wants_agent(&self) -> bool {
        self.host.options.use_agent || (self.host.key_id.is_none() && self.password.is_none())
    }

    fn problem(&mut self, what: String) {
        if !self.problems.contains(&what) {
            (self.log)(what.clone());
            self.problems.push(what);
        }
    }

    /// Whether another connection has anything left to offer.
    fn has_more(&self) -> bool {
        if !self.passed.is_empty() {
            return true;
        }
        let key = self.host.key_id.is_some() && self.allows(MethodKind::PublicKey);
        (key && self.due(&Way::Key))
            || (self.agent_left && self.allows(MethodKind::PublicKey))
            || (self.password.is_some()
                && self.due(&Way::Password)
                && self.allows(MethodKind::Password))
            || (self.due(&Way::Questions) && self.allows(MethodKind::KeyboardInteractive))
    }

    /// Why nobody got in.
    fn failed(&self, is_jump: bool) -> anyhow::Error {
        let host = self.host;
        let name = if is_jump {
            format!("The jump host {}", host.name)
        } else {
            host.name.clone()
        };
        if self.refused.is_empty() && self.problems.is_empty() && !self.again.is_empty() {
            return anyhow::anyhow!(
                "{name} closed the connection during sign-in. It may be busy, or it blocks your address for a while (fail2ban)."
            );
        }
        let mut said = Vec::new();
        if !self.refused.is_empty() {
            said.push(format!(
                "{name} didn't accept {} for {}.",
                either(&self.refused),
                host.username
            ));
        }
        said.extend(self.problems.iter().cloned());

        let took = |kind| self.takes.as_ref().is_none_or(|set| set.contains(&kind));
        let takes = self.takes.as_ref().and_then(taken);
        let by_typing = took(MethodKind::Password) || took(MethodKind::KeyboardInteractive);
        let idle_password = self.password.is_some() && !by_typing;
        let idle_key = host.key_id.is_some() && !took(MethodKind::PublicKey);
        match takes {
            Some(takes) if idle_password || idle_key => {
                let it = if said.is_empty() { name.as_str() } else { "It" };
                let what = if idle_password { "passwords" } else { "keys" };
                said.push(format!("{it} doesn't take {what}, only {takes}."));
            }
            Some(takes) if said.is_empty() => said.push(format!(
                "Nothing is saved to sign in to {name} with. It takes {takes}."
            )),
            _ if said.is_empty() => {
                said.push(format!("Nothing is saved to sign in to {name} with."))
            }
            _ => {}
        }
        if host.username == "root" && self.refused.contains(&Way::Password.name()) {
            said.push(
                "Many servers turn root away with a password even when it is right; try another user, or a key."
                    .into(),
            );
        }
        let only_keys = self.takes.is_some() && !by_typing;
        let trouble = if only_keys {
            Trouble::NeedsKey
        } else {
            Trouble::SignIn
        };
        Failed::new(trouble, said.join(" "))
    }

    /// Takes down what the server said about `way`.
    async fn heard<H: client::Handler>(
        &mut self,
        session: &client::Handle<H>,
        way: Way,
        result: Result<AuthResult, russh::Error>,
    ) -> Answer {
        let gone = match &result {
            Ok(AuthResult::Success) => return Answer::Yes,
            // russh reports a lost connection as a refusal that names no
            // ways to go on.
            Ok(AuthResult::Failure {
                remaining_methods, ..
            }) if remaining_methods.is_empty() => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                session.is_closed()
            }
            Ok(_) => false,
            Err(err) => hung_up(err) || session.is_closed(),
        };
        if gone && self.again.insert(way.clone()) {
            // The line broke, or the server ran out of patience with what came
            // before. This way deserves a proper try, first in line.
            return Answer::HungUp;
        }
        self.tried.insert(way.clone());
        if let Ok(AuthResult::Failure {
            remaining_methods,
            partial_success,
        }) = &result
        {
            if !remaining_methods.is_empty() {
                self.takes.get_or_insert_with(|| remaining_methods.clone());
                self.allowed = Some(remaining_methods.clone());
            }
            if *partial_success {
                (self.log)("That was right; the server wants one more step...".to_string());
                self.passed.push(way);
                return Answer::No;
            }
        }
        if way == Way::Open {
            // Asking is free: servers don't count it as a failed try.
            return if gone { Answer::HungUp } else { Answer::No };
        }
        match &result {
            Err(err) if !gone => self.problem(format!("Offering {} failed: {err}.", way.name())),
            _ => {
                if !self.refused.contains(&way.name()) {
                    self.refused.push(way.name());
                    (self.log)(format!("The server didn't accept {}", way.name()));
                }
            }
        }
        if gone {
            Answer::HungUp
        } else {
            Answer::No
        }
    }

    async fn run<H: client::Handler>(
        &mut self,
        session: &mut client::Handle<H>,
        prompter: Option<&dyn AuthPrompter>,
    ) -> anyhow::Result<Signed> {
        if !self.passed.is_empty() {
            // A new connection knows nothing of the steps already taken.
            for way in std::mem::take(&mut self.passed) {
                self.tried.remove(&way);
            }
            self.tried.remove(&Way::Open);
            self.allowed = None;
        }
        macro_rules! take {
            ($answer:expr) => {
                match $answer {
                    Answer::Yes => return Ok(Signed::In),
                    Answer::HungUp => return Ok(Signed::HungUp),
                    Answer::No => {}
                }
            };
        }

        if self.allowed.is_none() && self.due(&Way::Open) {
            let result = session.authenticate_none(&self.host.username).await;
            let answer = self.heard(session, Way::Open, result).await;
            if answer == Answer::Yes {
                (self.log)("The server let us in without credentials".to_string());
            }
            take!(answer);
        }
        // What the user chose goes first; the rest is there as a fallback.
        if self.host.auth_type == "password" {
            take!(self.offer_password(session).await);
        }
        take!(self.offer_key(session).await);
        take!(self.offer_agent(session).await);
        take!(self.offer_password(session).await);
        take!(self.answer_questions(session, prompter).await?);
        Ok(Signed::No)
    }

    async fn offer_password<H: client::Handler>(
        &mut self,
        session: &mut client::Handle<H>,
    ) -> Answer {
        if !self.due(&Way::Password) || !self.allows(MethodKind::Password) {
            return Answer::No;
        }
        let Some(password) = self.password.clone() else {
            return Answer::No;
        };
        let result = session
            .authenticate_password(&self.host.username, password)
            .await;
        self.heard(session, Way::Password, result).await
    }

    /// One-time codes, and passwords on servers that ask for them this way.
    async fn answer_questions<H: client::Handler>(
        &mut self,
        session: &mut client::Handle<H>,
        prompter: Option<&dyn AuthPrompter>,
    ) -> anyhow::Result<Answer> {
        for round in 0..QUESTION_ROUNDS {
            // A password that was just turned down is not worth repeating.
            let password = self.password.clone().filter(|_| self.due(&Way::Password));
            if !self.due(&Way::Questions)
                || !self.allows(MethodKind::KeyboardInteractive)
                || (prompter.is_none() && password.is_none())
            {
                break;
            }
            let quiz = Quiz {
                host: self.host,
                password: password.as_deref(),
                prompter,
                prompting: self.prompting,
                again: round > 0,
            };
            match quiz.run(session).await {
                Ok(Quizzed::In) => return Ok(Answer::Yes),
                Ok(Quizzed::OneMore(allowed)) => {
                    (self.log)("That was right; the server wants one more step...".to_string());
                    self.tried.insert(Way::Questions);
                    self.passed.push(Way::Questions);
                    self.allowed = Some(allowed);
                    // Such as the key after the code.
                    let key = self.offer_key(session).await;
                    return Ok(if key == Answer::No {
                        self.offer_password(session).await
                    } else {
                        key
                    });
                }
                Ok(Quizzed::Wrong { by_user }) => {
                    if by_user {
                        (self.log)("The server didn't accept the answer".to_string());
                    } else {
                        // The saved password; from here on the user is asked.
                        self.tried.insert(Way::Password);
                        self.refused.push(Way::Password.name());
                        (self.log)("The server didn't accept the saved password".to_string());
                    }
                    if by_user && round + 1 == QUESTION_ROUNDS {
                        self.tried.insert(Way::Questions);
                        self.refused.push(Way::Questions.name());
                    }
                }
                Ok(Quizzed::NotAsked) => {
                    self.tried.insert(Way::Questions);
                }
                Err(err) if err.downcast_ref::<russh::Error>().is_some_and(hung_up) => {
                    if self.again.insert(Way::Questions) {
                        return Ok(Answer::HungUp);
                    }
                    self.tried.insert(Way::Questions);
                    self.problem("The server closed the connection during sign-in.".into());
                    return Ok(Answer::HungUp);
                }
                Err(err) => {
                    self.tried.insert(Way::Questions);
                    self.problem(format!("{err}."));
                }
            }
        }
        Ok(Answer::No)
    }

    /// The host's own key, its certificate first: servers that trust a CA
    /// often don't list the key itself.
    async fn offer_key<H: client::Handler>(&mut self, session: &mut client::Handle<H>) -> Answer {
        if !self.due(&Way::Key) || !self.allows(MethodKind::PublicKey) {
            return Answer::No;
        }
        let Some(key_id) = self.host.key_id.clone() else {
            return Answer::No;
        };
        let loaded = {
            let _open = self.prompting.pause();
            tokio::task::spawn_blocking(move || load_key_pair(&key_id)).await
        };
        let key = match loaded {
            Ok(Ok(key)) => Arc::new(key),
            Ok(Err(err)) => {
                self.tried.insert(Way::Key);
                self.problem(format!("The key can't be loaded: {err}."));
                return Answer::No;
            }
            Err(_) => return Answer::No,
        };
        let hashes = self.hashes(session, key.algorithm().is_rsa()).await;
        if self.due(&Way::Certificate) {
            match certificate_for(self.host, key.public_key()) {
                Ok(Some(cert)) => {
                    let result = session
                        .authenticate_openssh_cert(
                            &self.host.username,
                            PrivateKeyWithHashAlg::new(key.clone(), hashes[0]),
                            cert,
                        )
                        .await;
                    match self.heard(session, Way::Certificate, result).await {
                        Answer::No if self.allows(MethodKind::PublicKey) => {}
                        answer => {
                            if answer == Answer::Yes {
                                (self.log)("Signed in with an SSH certificate".to_string());
                            }
                            return answer;
                        }
                    }
                }
                Ok(None) => {}
                Err(why) => {
                    self.tried.insert(Way::Certificate);
                    self.problem(format!("{why}."));
                }
            }
        }
        let mut answer = Answer::No;
        for hash in hashes {
            let result = session
                .authenticate_publickey(
                    &self.host.username,
                    PrivateKeyWithHashAlg::new(key.clone(), hash),
                )
                .await;
            answer = self.heard(session, Way::Key, result).await;
            if answer != Answer::No || !self.allows(MethodKind::PublicKey) {
                break;
            }
        }
        answer
    }

    /// Signature hashes to try with a key, best first.
    async fn hashes<H: client::Handler>(
        &self,
        session: &client::Handle<H>,
        rsa: bool,
    ) -> Vec<Option<HashAlg>> {
        if !rsa {
            return vec![None];
        }
        // Prefer rsa-sha2-* (RFC 8332). A server that doesn't say what it
        // takes is modern and shy, or so old that it only knows SHA-1.
        match session.best_supported_rsa_hash().await {
            Ok(Some(hash)) => vec![hash],
            _ if self.host.options.legacy_algorithms => vec![Some(HashAlg::Sha512), None],
            _ => vec![Some(HashAlg::Sha512)],
        }
    }

    async fn offer_agent<H: client::Handler>(&mut self, session: &mut client::Handle<H>) -> Answer {
        self.agent_left = false;
        if !self.wants_agent() || !self.allows(MethodKind::PublicKey) {
            return Answer::No;
        }
        let asked_for = self.host.options.use_agent;
        let Some(mut agent) = connect_system_agent().await else {
            if asked_for {
                self.problem("No SSH agent is running on this computer.".into());
            }
            return Answer::No;
        };
        let mut identities = {
            // Password managers ask the user before they list their keys.
            let _open = self.prompting.pause();
            let listing = tokio::time::timeout(AGENT_TIMEOUT, agent.request_identities());
            listing.await.ok().and_then(Result::ok).unwrap_or_default()
        };
        if identities.is_empty() {
            if asked_for {
                self.problem("The SSH agent has no keys.".into());
            }
            return Answer::No;
        }
        let print = |identity: &AgentIdentity| {
            identity
                .public_key()
                .fingerprint(HashAlg::Sha256)
                .to_string()
        };
        // The key that worked last time goes first.
        let favorite = self.db.lock().host_fact(&self.host.id, AGENT_KEY_FACT);
        identities.sort_by_key(|identity| Some(print(identity)) != favorite);
        let mut left: Vec<AgentIdentity> = identities
            .into_iter()
            .take(MAX_AGENT_KEYS)
            .filter(|identity| self.due(&Way::Agent(print(identity))))
            .collect();
        left.reverse();
        while let Some(identity) = left.pop() {
            self.agent_left = !left.is_empty();
            let print = print(&identity);
            let way = Way::Agent(print.clone());
            let key = identity.public_key().into_owned();
            let hash = self.hashes(session, key.algorithm().is_rsa()).await[0];
            // Hardware keys (FIDO/U2F, `ssh-keygen -t ed25519-sk`) live in
            // the agent and wait for a touch.
            if is_security_key(&key) {
                (self.log)("Touch your security key to sign in…".to_string());
            }
            let user = &self.host.username;
            let signing = async {
                match identity {
                    AgentIdentity::Certificate { certificate, .. } => {
                        session
                            .authenticate_certificate_with(user, certificate, hash, &mut agent)
                            .await
                    }
                    _ => {
                        session
                            .authenticate_publickey_with(user, key, hash, &mut agent)
                            .await
                    }
                }
            };
            let result = {
                let _open = self.prompting.pause();
                tokio::time::timeout(AGENT_TIMEOUT, signing).await
            };
            let result = match result {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(_)) if session.is_closed() => Err(russh::Error::HUP),
                Ok(Err(err)) => {
                    // Usually the user said no to the password manager.
                    self.agent_left = false;
                    self.problem(format!("The SSH agent didn't sign: {err}."));
                    return Answer::No;
                }
                Err(_) => {
                    self.agent_left = false;
                    self.problem("The SSH agent didn't answer.".into());
                    return Answer::HungUp;
                }
            };
            match self.heard(session, way, result).await {
                Answer::Yes => {
                    (self.log)("Signed in with a key from the SSH agent".to_string());
                    let _ = self
                        .db
                        .lock()
                        .set_host_fact(&self.host.id, AGENT_KEY_FACT, &print);
                    return Answer::Yes;
                }
                Answer::HungUp => return Answer::HungUp,
                // The key was right, and the server wants something else too.
                Answer::No if !self.allows(MethodKind::PublicKey) => return Answer::No,
                Answer::No => {}
            }
        }
        Answer::No
    }
}

/// "a, b or c".
fn either(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [only] => only.to_string(),
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    }
}

/// What a server takes, in words.
fn taken(set: &MethodSet) -> Option<String> {
    let mut words: Vec<&str> = Vec::new();
    for kind in set.iter() {
        let word = match kind {
            MethodKind::PublicKey => "a key",
            MethodKind::Password => "a password",
            MethodKind::KeyboardInteractive if set.contains(&MethodKind::Password) => "a code",
            MethodKind::KeyboardInteractive => "a password or a code",
            _ => continue,
        };
        words.push(word);
    }
    (!words.is_empty()).then(|| either(&words))
}

/// The server's questions during sign-in (keyboard-interactive).
struct Quiz<'a> {
    host: &'a Host,
    /// Answers a question that is plainly about the password.
    password: Option<&'a str>,
    prompter: Option<&'a dyn AuthPrompter>,
    prompting: &'a Prompting,
    /// The last answer was wrong.
    again: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Quizzed {
    In,
    /// Right, and the server wants another way too.
    OneMore(MethodSet),
    /// `by_user`: the user typed it; otherwise the saved password was sent.
    Wrong {
        by_user: bool,
    },
    /// The server doesn't ask questions after all.
    NotAsked,
}

impl Quiz<'_> {
    async fn run<H: client::Handler>(
        &self,
        session: &mut client::Handle<H>,
    ) -> anyhow::Result<Quizzed> {
        let mut reply = session
            .authenticate_keyboard_interactive_start(&self.host.username, None)
            .await?;
        let mut password_sent = false;
        let mut asked = false;

        for _ in 0..MAX_PROMPT_ROUNDS {
            match reply {
                KeyboardInteractiveAuthResponse::Success => return Ok(Quizzed::In),
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    if partial_success {
                        return Ok(Quizzed::OneMore(remaining_methods));
                    }
                    if remaining_methods.is_empty() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        if session.is_closed() {
                            return Err(russh::Error::HUP.into());
                        }
                    }
                    return Ok(if asked || password_sent {
                        Quizzed::Wrong { by_user: asked }
                    } else {
                        Quizzed::NotAsked
                    });
                }
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    let about_password = |prompt: &russh::client::Prompt| {
                        !prompt.echo && prompt.prompt.to_ascii_lowercase().contains("password")
                    };
                    let responses = match (self.password, prompts.as_slice()) {
                        (_, []) => Vec::new(),
                        (Some(password), [only]) if !password_sent && about_password(only) => {
                            password_sent = true;
                            vec![password.to_string()]
                        }
                        _ => {
                            asked = true;
                            let _open = self.prompting.pause();
                            self.ask(name, instructions, &prompts).await?
                        }
                    };
                    reply = session
                        .authenticate_keyboard_interactive_respond(responses)
                        .await?;
                }
            }
        }
        anyhow::bail!("The server kept asking questions")
    }

    async fn ask(
        &self,
        name: String,
        instructions: String,
        prompts: &[russh::client::Prompt],
    ) -> anyhow::Result<Vec<String>> {
        let prompter = self.prompter.ok_or_else(|| {
            anyhow::anyhow!("The server asks for a code; connect from a terminal tab")
        })?;
        let instructions = if self.again {
            format!("That wasn't accepted. Try again. {instructions}")
        } else {
            instructions
        };
        let answers = prompter
            .ask(AuthPromptRequest {
                host_name: self.host.name.clone(),
                name,
                instructions: instructions.trim().to_string(),
                prompts: prompts
                    .iter()
                    .map(|p| AuthPromptField {
                        prompt: p.prompt.clone(),
                        echo: p.echo,
                    })
                    .collect(),
            })
            .await
            .ok_or_else(|| anyhow::anyhow!("Sign-in cancelled"))?;
        if answers.len() != prompts.len() {
            anyhow::bail!("Wrong number of answers");
        }
        Ok(answers)
    }
}

#[cfg(test)]
mod tests {
    use super::super::trouble::trouble_of;
    use super::*;
    use crate::models::HostOptions;

    fn host(id: &str, jump: Option<&str>) -> Host {
        Host {
            id: id.into(),
            name: id.into(),
            hostname: format!("{id}.example"),
            port: 22,
            username: "root".into(),
            auth_type: "none".into(),
            key_id: None,
            group_id: None,
            mac_address: None,
            os_id: None,
            last_connected_at: None,
            created_at: 0,
            updated_at: 0,
            options: HostOptions {
                jump_host_id: jump.map(Into::into),
                ..Default::default()
            },
        }
    }

    fn db_with(hosts: &[Host]) -> SharedDatabase {
        let path = std::env::temp_dir().join(format!("azalea-route-{}.db", uuid::Uuid::new_v4()));
        let db = crate::store::db::Database::open_path(path).unwrap();
        for h in hosts {
            db.insert_host(h).unwrap();
        }
        Arc::new(parking_lot::Mutex::new(db))
    }

    #[test]
    fn route_lists_jump_hosts_outermost_first() {
        let target = host("app", Some("inner"));
        let db = db_with(&[
            host("bastion", None),
            host("inner", Some("bastion")),
            target.clone(),
        ]);
        let route: Vec<String> = resolve_route(&db, &target)
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(route, ["bastion", "inner", "app"]);
        assert_eq!(
            db.lock()
                .get_host("inner")
                .unwrap()
                .unwrap()
                .options
                .jump_host_id
                .as_deref(),
            Some("bastion")
        );
    }

    #[test]
    fn loops_missing_hosts_and_long_chains_are_rejected() {
        let a = host("a", Some("b"));
        let db = db_with(&[a.clone(), host("b", Some("a"))]);
        assert!(resolve_route(&db, &a)
            .unwrap_err()
            .to_string()
            .contains("loop"));

        let orphan = host("orphan", Some("gone"));
        let db = db_with(std::slice::from_ref(&orphan));
        assert!(resolve_route(&db, &orphan)
            .unwrap_err()
            .to_string()
            .contains("no longer exists"));

        let mut chain = vec![host("h0", None)];
        for i in 1..=MAX_JUMPS + 1 {
            chain.push(host(&format!("h{i}"), Some(&format!("h{}", i - 1))));
        }
        let target = chain.last().unwrap().clone();
        let db = db_with(&chain);
        assert!(resolve_route(&db, &target)
            .unwrap_err()
            .to_string()
            .contains("longer"));
    }

    #[test]
    fn proxy_jump_values_parse_like_openssh() {
        let hops = parse_proxy_jump("ops@bastion:2222, [fd00::1]:22,inner", "me").unwrap();
        assert_eq!(
            hops,
            [
                JumpSpec {
                    user: "ops".into(),
                    host: "bastion".into(),
                    port: 2222
                },
                JumpSpec {
                    user: "me".into(),
                    host: "fd00::1".into(),
                    port: 22
                },
                JumpSpec {
                    user: "me".into(),
                    host: "inner".into(),
                    port: 22
                },
            ]
        );
        assert_eq!(hops[0].display(), "ops@bastion:2222");
        assert_eq!(hops[1].display(), "me@[fd00::1]");
        assert_eq!(
            parse_proxy_jump("ssh://a@b:23", "x").unwrap()[0].display(),
            "a@b:23"
        );
        let v6 = &parse_proxy_jump("ops@2001:db8::7", "me").unwrap()[0];
        assert_eq!((v6.host.as_str(), v6.port), ("2001:db8::7", 22));
        for bad in [
            "",
            "a,,b",
            "host:0",
            "host:99999",
            "a b",
            "x@y\nProxyCommand",
            "[::1",
        ] {
            assert!(parse_proxy_jump(bad, "me").is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn proxy_jump_hops_join_the_route() {
        let mut bastion = host("bastion", None);
        bastion.options.proxy_jump = Some("edge@gateway:2200".into());
        let target = host("app", Some("bastion"));
        let db = db_with(&[bastion, target.clone()]);
        let route = resolve_route(&db, &target).unwrap();
        let names: Vec<&str> = route.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["edge@gateway:2200", "bastion", "app"]);
        assert!(is_adhoc_hop(&route[0]));
        assert_eq!(route[0].port, 2200);
        assert!(route[0].options.use_agent);

        let mut direct = host("direct", None);
        direct.options.proxy_jump = Some("a@one,b@two".into());
        let db = db_with(std::slice::from_ref(&direct));
        let ids: Vec<String> = resolve_route(&db, &direct)
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(ids, ["jump:a@one", "jump:b@two", "direct"]);
    }

    #[test]
    fn options_are_cleaned_before_saving() {
        let cleaned = HostOptions {
            jump_host_id: Some("  ".into()),
            startup_command: Some("  tmux attach  ".into()),
            color: Some("pink".into()),
            tags: vec![" prod ".into(), "PROD".into(), "".into(), "web".into()],
            ..Default::default()
        }
        .normalized();
        assert_eq!(cleaned.jump_host_id, None);
        assert_eq!(cleaned.startup_command.as_deref(), Some("tmux attach"));
        assert_eq!(cleaned.color, None);
        assert_eq!(cleaned.tags, ["prod", "web"]);
        assert!(HostOptions::default().is_empty());

        let jump = HostOptions {
            proxy_jump: Some(" ops@bastion:2222 ".into()),
            ..Default::default()
        }
        .normalized();
        assert_eq!(jump.proxy_jump.as_deref(), Some("ops@bastion:2222"));
        let bad = HostOptions {
            proxy_jump: Some("bad host".into()),
            ..Default::default()
        }
        .normalized();
        assert_eq!(bad.proxy_jump, None);
        // Older vaults and backups serialize the same as before.
        assert_eq!(
            serde_json::to_string(&HostOptions::default()).unwrap(),
            r#"{"jump_host_id":null,"use_agent":false,"forward_agent":false,"startup_command":null,"notes":null,"tags":[],"color":null}"#
        );
    }

    struct OtpServer;

    impl russh::server::Handler for OtpServer {
        type Error = russh::Error;
        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            _user: &str,
            _submethods: &str,
            response: Option<russh::server::Response<'a>>,
        ) -> Result<russh::server::Auth, Self::Error> {
            Ok(match response {
                None => russh::server::Auth::Partial {
                    name: "Two-factor".into(),
                    instructions: "Enter the code from your app".into(),
                    prompts: vec![("Verification code: ".into(), false)].into(),
                },
                Some(mut answers) => match answers.next() {
                    Some(code) if code.as_ref() == b"123456" => russh::server::Auth::Accept,
                    _ => russh::server::Auth::reject(),
                },
            })
        }
    }

    struct AnyKey;
    impl client::Handler for AnyKey {
        type Error = russh::Error;
        async fn check_server_key(
            &mut self,
            _: &russh::keys::PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    struct FixedPrompter(&'static str, parking_lot::Mutex<Vec<AuthPromptRequest>>);
    impl AuthPrompter for FixedPrompter {
        fn ask(&self, request: AuthPromptRequest) -> BoxFuture<'_, Option<Vec<String>>> {
            self.1.lock().push(request);
            let answer = self.0.to_string();
            Box::pin(async move { Some(vec![answer]) })
        }
    }

    async fn otp_session() -> client::Handle<AnyKey> {
        let key = russh::keys::PrivateKey::random(
            &mut russh::keys::key::safe_rng(),
            russh::keys::Algorithm::Ed25519,
        )
        .unwrap();
        let config = Arc::new(russh::server::Config {
            keys: vec![key],
            ..Default::default()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            if let Ok(session) = russh::server::run_stream(config, socket, OtpServer).await {
                let _ = session.await;
            }
        });
        client::connect(
            Arc::new(client::Config {
                preferred: super::super::manager::strict_ssh_preferences(),
                ..Default::default()
            }),
            addr,
            AnyKey,
        )
        .await
        .unwrap()
    }

    async fn quiz(answer: Option<&'static str>) -> (anyhow::Result<Quizzed>, usize) {
        let mut session = otp_session().await;
        let host = host("otp", None);
        let prompter = answer.map(|answer| FixedPrompter(answer, Default::default()));
        let result = Quiz {
            host: &host,
            password: None,
            prompter: prompter.as_ref().map(|p| p as &dyn AuthPrompter),
            prompting: &Prompting::default(),
            again: false,
        }
        .run(&mut session)
        .await;
        let asked = prompter.map(|p| p.1.into_inner()).unwrap_or_default();
        for request in &asked {
            assert_eq!(request.prompts[0].prompt, "Verification code: ");
            assert!(!request.prompts[0].echo);
        }
        (result, asked.len())
    }

    #[tokio::test]
    async fn one_time_codes_are_asked_for_and_sent() {
        let (result, asked) = quiz(Some("123456")).await;
        assert_eq!(result.unwrap(), Quizzed::In);
        assert_eq!(asked, 1);
    }

    #[tokio::test]
    async fn a_wrong_code_fails_and_no_prompter_means_no_guessing() {
        let (result, _) = quiz(Some("000000")).await;
        assert_eq!(result.unwrap(), Quizzed::Wrong { by_user: true });
        let (result, _) = quiz(None).await;
        assert!(result.unwrap_err().to_string().contains("asks for a code"));
    }

    #[test]
    fn a_failed_sign_in_says_what_was_tried_and_what_would_work() {
        let db = db_with(&[]);
        let web = host("web", None);
        let deploy = Host {
            username: "deploy".into(),
            ..web.clone()
        };
        let prompting = Prompting::default();
        let state = |host, refused: &[&'static str], takes: &[MethodKind]| SignIn {
            db: &db,
            host,
            prompting: &prompting,
            log: &|_| {},
            password: Some("secret".into()),
            refused: refused.to_vec(),
            problems: Vec::new(),
            tried: refused
                .iter()
                .map(|name| match *name {
                    "the key" => Way::Key,
                    _ => Way::Password,
                })
                .collect(),
            passed: Vec::new(),
            again: HashSet::new(),
            allowed: Some(MethodSet::from(takes)),
            takes: Some(MethodSet::from(takes)),
            agent_left: false,
        };
        let only_keys = state(&web, &[], &[MethodKind::PublicKey]).failed(false);
        assert_eq!(trouble_of(&only_keys), Some(Trouble::NeedsKey));
        assert_eq!(
            only_keys.to_string(),
            "web doesn't take passwords, only a key."
        );
        let both = [MethodKind::PublicKey, MethodKind::Password];
        let root = state(&web, &["the key", "the saved password"], &both).failed(false);
        assert_eq!(trouble_of(&root), Some(Trouble::SignIn));
        assert!(root
            .to_string()
            .starts_with("web didn't accept the key or the saved password for root. Many servers"));
        let jump = state(&deploy, &["the saved password"], &both).failed(true);
        assert_eq!(
            jump.to_string(),
            "The jump host web didn't accept the saved password for deploy."
        );
        let mut empty = state(&web, &[], &both);
        empty.password = None;
        assert_eq!(
            empty.failed(false).to_string(),
            "Nothing is saved to sign in to web with. It takes a key or a password."
        );
    }

    #[test]
    fn the_known_key_type_is_asked_for_first() {
        let first = |known, legacy| ssh_preferences(known, legacy).key[0].as_str().to_string();
        assert_eq!(first(None, false), "ssh-ed25519");
        assert_eq!(
            first(Some("ecdsa-sha2-nistp256"), false),
            "ecdsa-sha2-nistp256"
        );
        assert_eq!(first(Some("ssh-rsa"), false), "rsa-sha2-512");
        assert_eq!(first(Some("rsa-sha2-256"), true), "rsa-sha2-512");
        let offers = |legacy, name: &str| {
            let pref = ssh_preferences(None, legacy);
            pref.kex.iter().any(|kex| kex.as_ref() == name)
        };
        assert!(!offers(false, "diffie-hellman-group14-sha1"));
        assert!(offers(true, "diffie-hellman-group14-sha1"));
        for old in OLD_ALGORITHMS {
            let pref = ssh_preferences(None, true);
            let all: Vec<&str> = (pref.kex.iter().map(|x| x.as_ref()))
                .chain(pref.cipher.iter().map(|x| x.as_ref()))
                .chain(pref.mac.iter().map(|x| x.as_ref()))
                .collect();
            assert!(all.contains(&old), "{old}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_stands_still_while_the_user_reads() {
        let prompting = Prompting::default();
        let limit = Duration::from_secs(10);
        let slow = |secs| tokio::time::sleep(Duration::from_secs(secs));
        assert!(within(limit, &prompting, slow(9)).await.is_some());
        assert!(within(limit, &prompting, slow(11)).await.is_none());
        let asking = async {
            let open = prompting.pause();
            slow(60).await;
            drop(open);
            slow(9).await;
        };
        assert!(within(limit, &prompting, asking).await.is_some());
        let _left_open = prompting.pause();
        assert!(within(limit, &prompting, slow(600)).await.is_some());
    }
}
