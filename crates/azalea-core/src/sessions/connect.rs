//! Shared connection path for terminals, batch commands, MCP and key installs:
//! jump host chains, then authentication with keys, the system agent,
//! passwords and keyboard-interactive (2FA) prompts.

use std::collections::HashSet;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg};

use crate::keys::{get_host_password, load_key_pair};
use crate::models::Host;
use crate::store::SharedDatabase;

/// Longest jump chain followed, counting every hop before the target.
pub const MAX_JUMPS: usize = 4;
/// Agent keys offered before moving on, so servers with MaxAuthTries 6
/// still leave room for a password.
const MAX_AGENT_KEYS: usize = 5;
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

/// Connects to `host`, hopping through its jump hosts. `make_handler` builds
/// the server-key checker for each hop; `log` receives progress lines.
pub async fn connect_chain<H, F>(
    db: &SharedDatabase,
    host: &Host,
    config: Arc<client::Config>,
    make_handler: F,
    prompter: Option<&dyn AuthPrompter>,
    log: &(dyn Fn(String) + Send + Sync),
) -> anyhow::Result<Chain<H>>
where
    H: client::Handler<Error = russh::Error> + Send + 'static,
    F: Fn(&Host, bool) -> anyhow::Result<H>,
{
    let route = resolve_route(db, host)?;
    let last = route.len() - 1;
    let mut jumps: Vec<Arc<client::Handle<H>>> = Vec::new();

    for (index, hop) in route.iter().enumerate() {
        let is_target = index == last;
        let handler = make_handler(hop, is_target)?;
        let mut session = match jumps.last() {
            None => {
                log(format!(
                    "Connecting to {}:{} as {}...",
                    hop.hostname, hop.port, hop.username
                ));
                // The first hop's own proxy, else the one set on the target.
                let proxy = hop
                    .options
                    .proxy
                    .as_deref()
                    .or(host.options.proxy.as_deref());
                match proxy {
                    Some(spec) => {
                        let proxy = super::proxy::parse_proxy(spec)?;
                        log(format!("Through the proxy {}...", proxy.display()));
                        let stream =
                            super::proxy::connect_via(&proxy, &hop.hostname, hop.port as u16)
                                .await
                                .map_err(|err| anyhow::anyhow!("{}: {err}", hop.name))?;
                        client::connect_stream(config.clone(), stream, handler)
                            .await
                            .map_err(|err| anyhow::anyhow!("Could not reach {}: {err}", hop.name))?
                    }
                    None => client::connect(
                        config.clone(),
                        (hop.hostname.as_str(), hop.port as u16),
                        handler,
                    )
                    .await
                    .map_err(|err| anyhow::anyhow!("Could not reach {}: {err}", hop.name))?,
                }
            }
            Some(previous) => {
                log(format!(
                    "Tunneling to {}:{} through {}...",
                    hop.hostname,
                    hop.port,
                    route[index - 1].name
                ));
                let channel = previous
                    .channel_open_direct_tcpip(
                        hop.hostname.clone(),
                        hop.port as u32,
                        "127.0.0.1",
                        0,
                    )
                    .await
                    .map_err(|err| {
                        anyhow::anyhow!(
                            "{} could not open a tunnel to {}: {err}",
                            route[index - 1].name,
                            hop.name
                        )
                    })?;
                client::connect_stream(config.clone(), channel.into_stream(), handler)
                    .await
                    .map_err(|err| anyhow::anyhow!("Could not reach {}: {err}", hop.name))?
            }
        };
        log(format!("Authenticating to {}...", hop.name));
        authenticate(&mut session, hop, prompter, log)
            .await
            .map_err(|err| anyhow::anyhow!("{}: {err}", hop.name))?;
        if is_target {
            return Ok(Chain { session, jumps });
        }
        jumps.push(Arc::new(session));
    }
    unreachable!("route always ends with the target host")
}

async fn rsa_hash<H: client::Handler>(session: &client::Handle<H>) -> Option<HashAlg> {
    // Prefer rsa-sha2-* (RFC 8332); without EXT_INFO still try sha2-512,
    // which modern OpenSSH accepts.
    match session.best_supported_rsa_hash().await {
        Ok(Some(alg)) => alg,
        _ => Some(HashAlg::Sha512),
    }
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

/// Tries, in order: the host's Azalea key, the system agent, the saved
/// password, then keyboard-interactive (one-time codes, PAM prompts).
pub async fn authenticate<H: client::Handler>(
    session: &mut client::Handle<H>,
    host: &Host,
    prompter: Option<&dyn AuthPrompter>,
    log: &(dyn Fn(String) + Send + Sync),
) -> anyhow::Result<()> {
    let mut errors: Vec<String> = Vec::new();
    let password = if is_adhoc_hop(host) {
        None
    } else {
        get_host_password(&host.id)?
    };

    if let Some(key_id) = host.key_id.as_ref() {
        match load_key_pair(key_id) {
            Ok(key_pair) => {
                let hash = rsa_hash(session).await;
                // A certificate for this key goes first: servers that trust
                // a CA often don't list the key itself.
                match certificate_for(host, key_pair.public_key()) {
                    Ok(Some(cert)) => {
                        let auth = session
                            .authenticate_openssh_cert(
                                &host.username,
                                PrivateKeyWithHashAlg::new(Arc::new(key_pair.clone()), hash),
                                cert,
                            )
                            .await?;
                        if auth.success() {
                            log("Signed in with an SSH certificate".to_string());
                            return Ok(());
                        }
                        errors.push("The server didn't accept the certificate".to_string());
                    }
                    Ok(None) => {}
                    Err(why) => {
                        log(why.clone());
                        errors.push(why);
                    }
                }
                let auth = session
                    .authenticate_publickey(
                        &host.username,
                        PrivateKeyWithHashAlg::new(Arc::new(key_pair), hash),
                    )
                    .await?;
                if auth.success() {
                    return Ok(());
                }
                errors.push("Public key authentication failed".to_string());
            }
            Err(err) => errors.push(format!("Could not load SSH key: {err}")),
        }
    }

    let agent_wanted = host.options.use_agent || (host.key_id.is_none() && password.is_none());
    if agent_wanted {
        match connect_system_agent().await {
            Some(mut agent) => {
                let identities = agent.request_identities().await.unwrap_or_default();
                if identities.is_empty() {
                    errors.push("The SSH agent has no keys".to_string());
                }
                for identity in identities.into_iter().take(MAX_AGENT_KEYS) {
                    let key = identity.public_key().into_owned();
                    let hash = if key.algorithm().is_rsa() {
                        rsa_hash(session).await
                    } else {
                        None
                    };
                    // Hardware keys (FIDO/U2F, `ssh-keygen -t ed25519-sk`)
                    // live in the agent and wait for a touch.
                    if is_security_key(&key) {
                        log("Touch your security key to sign in…".to_string());
                    }
                    let attempt = match identity {
                        russh::keys::agent::AgentIdentity::Certificate { certificate, .. } => {
                            if let Some(why) = certificate_problem(&certificate) {
                                log(why);
                                continue;
                            }
                            session
                                .authenticate_certificate_with(
                                    &host.username,
                                    certificate,
                                    hash,
                                    &mut agent,
                                )
                                .await
                        }
                        _ => {
                            session
                                .authenticate_publickey_with(&host.username, key, hash, &mut agent)
                                .await
                        }
                    };
                    match attempt {
                        Ok(auth) if auth.success() => {
                            log("Signed in with a key from the SSH agent".to_string());
                            return Ok(());
                        }
                        Ok(_) => {}
                        Err(err) => {
                            errors.push(format!("SSH agent declined to sign: {err}"));
                            break;
                        }
                    }
                }
                errors.push("No SSH agent key was accepted".to_string());
            }
            None if host.options.use_agent => {
                errors.push("No SSH agent is running".to_string());
            }
            None => {}
        }
    }

    if let Some(password) = password.as_ref() {
        let auth = session
            .authenticate_password(&host.username, password)
            .await?;
        if auth.success() {
            return Ok(());
        }
        errors.push("Password authentication failed".to_string());
    }

    if prompter.is_some() || password.is_some() {
        match keyboard_interactive(session, host, password.as_deref(), prompter).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(err) => errors.push(err.to_string()),
        }
    }

    if errors.is_empty() {
        anyhow::bail!("No credentials configured for host");
    }
    anyhow::bail!(errors.join("; "));
}

/// Ok(false) when the server does not offer keyboard-interactive at all.
async fn keyboard_interactive<H: client::Handler>(
    session: &mut client::Handle<H>,
    host: &Host,
    password: Option<&str>,
    prompter: Option<&dyn AuthPrompter>,
) -> anyhow::Result<bool> {
    let mut reply = session
        .authenticate_keyboard_interactive_start(&host.username, None)
        .await?;
    let mut password_sent = false;
    let mut asked = false;

    for _ in 0..MAX_PROMPT_ROUNDS {
        match reply {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => {
                if asked || password_sent {
                    anyhow::bail!("The server rejected the answers");
                }
                return Ok(false);
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let responses = if prompts.is_empty() {
                    Vec::new()
                } else if let (Some(password), false, [only]) =
                    (password, password_sent, prompts.as_slice())
                {
                    if !only.echo && only.prompt.to_ascii_lowercase().contains("password") {
                        password_sent = true;
                        vec![password.to_string()]
                    } else {
                        ask(prompter, host, name, instructions, &prompts, &mut asked).await?
                    }
                } else {
                    ask(prompter, host, name, instructions, &prompts, &mut asked).await?
                };
                reply = session
                    .authenticate_keyboard_interactive_respond(responses)
                    .await?;
            }
        }
    }
    anyhow::bail!("The server kept asking questions; gave up")
}

async fn ask(
    prompter: Option<&dyn AuthPrompter>,
    host: &Host,
    name: String,
    instructions: String,
    prompts: &[russh::client::Prompt],
    asked: &mut bool,
) -> anyhow::Result<Vec<String>> {
    let prompter = prompter.ok_or_else(|| {
        anyhow::anyhow!("The server asks for a code; connect from a terminal tab")
    })?;
    *asked = true;
    let answers = prompter
        .ask(AuthPromptRequest {
            host_name: host.name.clone(),
            name,
            instructions,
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

#[cfg(test)]
mod tests {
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

    #[tokio::test]
    async fn one_time_codes_are_asked_for_and_sent() {
        let mut session = otp_session().await;
        let prompter = FixedPrompter("123456", Default::default());
        let ok = keyboard_interactive(&mut session, &host("otp", None), None, Some(&prompter))
            .await
            .unwrap();
        assert!(ok);
        let asked = prompter.1.lock();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].prompts[0].prompt, "Verification code: ");
        assert!(!asked[0].prompts[0].echo);
    }

    #[tokio::test]
    async fn a_wrong_code_fails_and_no_prompter_means_no_guessing() {
        let mut session = otp_session().await;
        let prompter = FixedPrompter("000000", Default::default());
        assert!(
            keyboard_interactive(&mut session, &host("otp", None), None, Some(&prompter))
                .await
                .is_err()
        );

        let mut session = otp_session().await;
        let err = keyboard_interactive(&mut session, &host("otp", None), None, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("asks for a code"));
    }
}
