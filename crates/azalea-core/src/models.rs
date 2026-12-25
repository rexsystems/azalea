use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HostGroup {
    pub id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGroupInput {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGroupInput {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Host {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub port: i64,
    pub username: String,
    pub auth_type: String,
    pub key_id: Option<String>,
    pub group_id: Option<String>,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub os_id: Option<String>,
    #[serde(default)]
    pub last_connected_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub options: HostOptions,
}

/// Line settings of a serial console (the baud rate is the host's port).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialSettings {
    /// 5 to 8.
    pub data_bits: u8,
    /// "none", "even" or "odd".
    pub parity: String,
    /// 1 or 2.
    pub stop_bits: u8,
    /// "none", "hardware" (RTS/CTS) or "software" (XON/XOFF).
    pub flow: String,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            data_bits: 8,
            parity: "none".into(),
            stop_bits: 1,
            flow: "none".into(),
        }
    }
}

impl SerialSettings {
    /// "8N1" style.
    pub fn short(&self) -> String {
        let p = match self.parity.as_str() {
            "even" => 'E',
            "odd" => 'O',
            _ => 'N',
        };
        format!("{}{p}{}", self.data_bits, self.stop_bits)
    }

    /// Reads "8N1" / "7E1" / "8N2".
    pub fn parse_short(s: &str, flow: &str) -> Option<Self> {
        let s = s.trim().to_uppercase();
        let mut c = s.chars();
        let data_bits = c.next()?.to_digit(10)? as u8;
        let parity = match c.next()? {
            'N' => "none",
            'E' => "even",
            'O' => "odd",
            _ => return None,
        };
        let stop_bits = c.next()?.to_digit(10)? as u8;
        if c.next().is_some() || !(5..=8).contains(&data_bits) || !(1..=2).contains(&stop_bits) {
            return None;
        }
        Some(Self {
            data_bits,
            parity: parity.into(),
            stop_bits,
            flow: flow.into(),
        })
    }
}

/// Per-host extras, stored as one JSON column so new ones need no migration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct HostOptions {
    /// Saved host to tunnel through (ProxyJump). Chains are followed.
    pub jump_host_id: Option<String>,
    /// Jump hosts that are not saved hosts, in OpenSSH `ProxyJump` form:
    /// `user@host:port`, comma separated, outermost first. Used only when
    /// `jump_host_id` is empty. Hops sign in with the system agent, this
    /// host's key, or by asking.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_jump: Option<String>,
    /// An HTTP or SOCKS5 proxy for the first connection:
    /// `socks5://user:pass@host:1080` or `http://host:3128`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    /// Environment variables sent with the shell (SetEnv). The server only
    /// takes the names its AcceptEnv allows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<EnvVar>,
    /// Open the shell with Mosh when the server and this computer have it,
    /// and fall back to plain SSH when they do not.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mosh: bool,
    /// Plain Telnet instead of SSH (old network gear). Unencrypted; no SFTP,
    /// keys, jump hosts or forwarding.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub telnet: bool,
    /// A serial console instead of the network: the host's address is the
    /// device (/dev/ttyUSB0, COM3) and its port the baud rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<SerialSettings>,
    /// Attach this tmux session on every connect (created when missing),
    /// so work survives dropped connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux: Option<String>,
    /// Record every terminal session to this host (asciicast files).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub record_sessions: bool,
    /// Offer keys from the system ssh-agent (1Password, Bitwarden, ssh-add).
    pub use_agent: bool,
    /// Let the server use the local agent (ForwardAgent).
    pub forward_agent: bool,
    /// Show the server's X11 programs on this computer's display (ssh -X).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forward_x11: bool,
    /// Typed into the shell once it is ready, for example `tmux attach`.
    pub startup_command: Option<String>,
    /// An OpenSSH user certificate for this host's key (the contents of
    /// `id_ed25519-cert.pub`), signed by a CA the server trusts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    /// Seconds between keepalives (ServerAliveInterval). None: the default
    /// (30s); Some(0): off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u32>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    /// One of the fixed label colors, used to tell environments apart.
    pub color: Option<String>,
    /// Off keeps the terminal plain even with a label color; on (the
    /// default) frames and tints the terminal in it while you're connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_session: Option<bool>,
    /// Ask before risky commands and pastes of several lines, for servers
    /// that matter (see `risky`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub protect: bool,
    /// Also offer algorithms that are out of date (SHA-1, CBC), for old
    /// routers and servers that speak nothing newer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_algorithms: bool,
}

impl HostOptions {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Trims text, drops empty values and unknown colors, dedupes tags.
    pub fn normalized(mut self) -> Self {
        fn clean(value: Option<String>, max: usize) -> Option<String> {
            value
                .map(|v| v.trim().chars().take(max).collect::<String>())
                .filter(|v| !v.is_empty())
        }
        self.jump_host_id = clean(self.jump_host_id, 64);
        self.proxy_jump = clean(self.proxy_jump, 512)
            .filter(|spec| crate::sessions::connect::parse_proxy_jump(spec, "root").is_ok());
        if self.jump_host_id.is_some() {
            self.proxy_jump = None;
        }
        self.proxy =
            clean(self.proxy, 512).filter(|spec| crate::sessions::proxy::parse_proxy(spec).is_ok());
        let mut env: Vec<EnvVar> = Vec::new();
        for var in self.env {
            let name = var.name.trim().to_string();
            if is_env_name(&name) && !env.iter().any(|e| e.name == name) {
                env.push(EnvVar {
                    name,
                    value: var.value.chars().take(1024).collect(),
                });
            }
        }
        env.truncate(32);
        self.env = env;
        self.startup_command = clean(self.startup_command, 1024);
        self.certificate = clean(self.certificate, 16 * 1024);
        self.keepalive_secs = self.keepalive_secs.map(|s| s.min(3600));
        self.notes = clean(self.notes, 4000);
        self.color = clean(self.color, 16).filter(|c| HOST_COLORS.contains(&c.as_str()));
        let mut tags: Vec<String> = Vec::new();
        for tag in self.tags {
            let tag: String = tag.trim().chars().take(32).collect();
            if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
        tags.truncate(12);
        self.tags = tags;
        self
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

/// A name a shell can export: letters, digits and _, not starting with a digit.
pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 64
}

/// Reads `NAME=value` lines; blank lines and `#` comments are skipped.
pub fn parse_env_lines(text: &str) -> Result<Vec<EnvVar>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| format!("Line {} needs NAME=value.", i + 1))?;
        let name = name.trim();
        if !is_env_name(name) {
            return Err(format!(
                "Line {}: {name} is not a variable name (letters, digits and _).",
                i + 1
            ));
        }
        out.push(EnvVar {
            name: name.to_string(),
            value: value.to_string(),
        });
    }
    Ok(out)
}

pub const HOST_COLORS: [&str; 6] = ["red", "orange", "yellow", "green", "blue", "purple"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateHostInput {
    pub name: String,
    pub hostname: String,
    pub port: i64,
    pub username: String,
    pub auth_type: String,
    pub key_id: Option<String>,
    pub group_id: Option<String>,
    pub password: Option<String>,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub options: Option<HostOptions>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateHostInput {
    pub name: Option<String>,
    pub hostname: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub auth_type: Option<String>,
    pub key_id: Option<Option<String>>,
    pub group_id: Option<Option<String>>,
    pub password: Option<String>,
    pub mac_address: Option<Option<String>>,
    #[serde(default)]
    pub options: Option<HostOptions>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeOnLanInput {
    pub mac_address: String,
    #[serde(default)]
    pub broadcast: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshKeyRecord {
    pub id: String,
    pub name: String,
    pub public_key: String,
    pub key_type: String,
    pub fingerprint: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateKeyInput {
    pub name: String,
    #[serde(default)]
    pub algorithm: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPublicKeyInput {
    pub key_id: String,
    pub host_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct InstallPublicKeyResult {
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportKeyInput {
    pub name: String,
    pub private_key_pem: String,
    pub passphrase: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectInput {
    pub host_id: String,
    pub cols: u32,
    pub rows: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalWriteInput {
    pub session_id: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalResizeInput {
    pub session_id: String,
    pub cols: u32,
    pub rows: u32,
    /// Size of the terminal area in pixels, 0 when unknown.
    #[serde(default)]
    pub width_px: u32,
    #[serde(default)]
    pub height_px: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconnectInput {
    pub session_id: String,
    pub cols: u32,
    pub rows: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalOutputEvent {
    pub session_id: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalStatusEvent {
    pub session_id: String,
    pub status: String,
    pub error: Option<String>,
    /// The kind of `error`, when there is a way out of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<crate::sessions::trouble::Trouble>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionLogEvent {
    pub session_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveHostInput {
    pub host_id: String,
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownHostRecord {
    pub hostname: String,
    pub port: i64,
    pub key_type: String,
    pub public_key: String,
    pub fingerprint: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostKeyMismatchEvent {
    pub session_id: String,
    pub hostname: String,
    pub port: i64,
    pub key_type: String,
    pub old_fingerprint: String,
    pub new_fingerprint: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostKeyUnknownEvent {
    pub session_id: String,
    pub hostname: String,
    pub port: i64,
    pub key_type: String,
    pub fingerprint: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostOsUpdatedEvent {
    pub host_id: String,
    pub os_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustHostKeyInput {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub command: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSnippetInput {
    pub name: String,
    pub command: String,
}

/// What a port forward does, like ssh's `-L`, `-R` and `-D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardKind {
    /// `-L`: listen on `127.0.0.1:local_port`, connect to
    /// `remote_host:remote_port` from the server.
    Local,
    /// `-R`: the server listens on its `remote_port` (loopback only) and
    /// connections come back to `remote_host:local_port` on this computer.
    Remote,
    /// `-D`: a SOCKS4/5 proxy on `127.0.0.1:local_port`; the server connects
    /// wherever each client asks.
    Dynamic,
}

impl ForwardKind {
    pub fn parse(value: &str) -> Self {
        match value {
            "remote" => Self::Remote,
            "dynamic" => Self::Dynamic,
            _ => Self::Local,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Dynamic => "dynamic",
        }
    }
}

fn local_kind() -> String {
    ForwardKind::Local.as_str().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortForward {
    pub id: String,
    pub host_id: String,
    pub label: String,
    pub local_port: i64,
    pub remote_host: String,
    pub remote_port: i64,
    pub created_at: i64,
    /// `local` | `remote` | `dynamic`; see [`ForwardKind`].
    #[serde(default = "local_kind")]
    pub kind: String,
}

impl PortForward {
    pub fn kind(&self) -> ForwardKind {
        ForwardKind::parse(&self.kind)
    }

    /// One line in ssh's own notation, for lists and status messages.
    pub fn describe(&self) -> String {
        match self.kind() {
            ForwardKind::Local => format!(
                "127.0.0.1:{} → {}:{}",
                self.local_port, self.remote_host, self.remote_port
            ),
            ForwardKind::Remote => format!(
                "server:{} → {}:{}",
                self.remote_port, self.remote_host, self.local_port
            ),
            ForwardKind::Dynamic => format!("SOCKS on 127.0.0.1:{}", self.local_port),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePortForwardInput {
    pub host_id: String,
    pub label: String,
    pub local_port: i64,
    pub remote_host: String,
    pub remote_port: i64,
    #[serde(default = "local_kind")]
    pub kind: String,
}

/// Live status for a running (or failed) port forward.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortForwardStatus {
    pub session_id: String,
    pub forward_id: String,
    pub label: String,
    pub local_port: i64,
    pub remote_host: String,
    pub remote_port: i64,
    #[serde(default = "local_kind")]
    pub kind: String,
    /// `listening` | `connected` | `failed` | `stopped`
    pub state: String,
    pub connections: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SftpListResult {
    pub path: String,
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SftpListInput {
    pub session_id: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SftpTransferProgress {
    pub transfer_id: String,
    pub session_id: String,
    pub filename: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub done: bool,
    pub cancelled: bool,
}

/// One line of the local activity log.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ActivityEntry {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub at: i64,
    /// `connect` | `connect_failed` | `disconnect` | `command` | `file`
    pub kind: String,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub session_id: Option<String>,
    /// For commands: `typed` | `snippet` | `batch` | `ai` | `voice` | `mcp` | `broadcast`.
    pub source: Option<String>,
    pub detail: String,
    pub status: Option<String>,
    pub duration_secs: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct ActivityQuery {
    pub kinds: Vec<String>,
    pub host_id: Option<String>,
    pub search: Option<String>,
    /// Return entries with an id below this, for paging.
    pub before_id: Option<i64>,
    pub limit: Option<i64>,
}
