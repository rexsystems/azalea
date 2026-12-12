//! Mosh sessions: sign in over SSH as usual, start `mosh-server` there, then
//! run the local `mosh-client` against it in a pseudo-terminal. The SSH
//! connection stays open for the file browser and port forwards; the shell
//! itself survives roaming and bad networks through Mosh's UDP link.

use std::path::{Path, PathBuf};

use russh::client;
use russh::ChannelMsg;

/// Why a Mosh session could not start; each falls back to plain SSH.
#[derive(Debug)]
pub enum MoshUnavailable {
    NoClient,
    JumpHost,
    NoServer,
    Failed(String),
}

impl std::fmt::Display for MoshUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoClient => f.write_str(
                "mosh-client is not installed on this computer (install the mosh package)",
            ),
            Self::JumpHost => f.write_str("Mosh cannot reach a server behind a jump host"),
            Self::NoServer => f.write_str("mosh-server is not installed on the server"),
            Self::Failed(why) => write!(f, "mosh-server did not start: {why}"),
        }
    }
}

fn client_name() -> &'static str {
    if cfg!(windows) {
        "mosh-client.exe"
    } else {
        "mosh-client"
    }
}

/// Finds `mosh-client`: `AZALEA_MOSH_CLIENT`, then `PATH`, then the usual
/// Homebrew and MacPorts folders that GUI apps on macOS do not get in `PATH`.
pub fn find_client() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AZALEA_MOSH_CLIENT").map(PathBuf::from) {
        return path.is_file().then_some(path);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
        dirs.push(PathBuf::from(extra));
    }
    dirs.into_iter()
        .map(|dir| dir.join(client_name()))
        .find(|candidate| candidate.is_file())
}

/// Finds `MOSH CONNECT <port> <key>` in mosh-server's output.
pub fn parse_connect(output: &str) -> Option<(u16, String)> {
    output.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        if parts.next()? != "MOSH" || parts.next()? != "CONNECT" {
            return None;
        }
        let port = parts.next()?.parse::<u16>().ok().filter(|p| *p != 0)?;
        let key = parts.next()?;
        // The key is 22 characters of base64 (128 bits, no padding).
        let valid = key.len() == 22
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/');
        valid.then(|| (port, key.to_string()))
    })
}

/// Marker the start script prints when mosh-server is missing.
const NO_SERVER: &str = "AZALEA_NO_MOSH_SERVER";

/// The command run over SSH. `sh` keeps it working whatever the login shell
/// is; Homebrew and /usr/local are added because non-interactive shells
/// often miss them.
fn server_command(locale: &str) -> String {
    format!(
        "sh -c 'PATH=\"$PATH:/usr/local/bin:/opt/homebrew/bin:/opt/local/bin\"; \
         command -v mosh-server >/dev/null 2>&1 || {{ echo {NO_SERVER}; exit 127; }}; \
         exec mosh-server new -s -c 256 -l LANG={locale} 2>&1'"
    )
}

async fn run_once<H: client::Handler>(
    session: &client::Handle<H>,
    locale: &str,
) -> Result<(u16, String), MoshUnavailable> {
    let mut channel = session
        .channel_open_session()
        .await
        .map_err(|e| MoshUnavailable::Failed(e.to_string()))?;
    channel
        .exec(true, server_command(locale))
        .await
        .map_err(|e| MoshUnavailable::Failed(e.to_string()))?;
    let mut output = Vec::new();
    let wait = async {
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    output.extend_from_slice(&data);
                    if output.len() > 64 * 1024 {
                        break;
                    }
                }
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
        }
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(20), wait).await;
    let _ = channel.close().await;
    let text = String::from_utf8_lossy(&output);
    if text.contains(NO_SERVER) {
        return Err(MoshUnavailable::NoServer);
    }
    parse_connect(&text).ok_or_else(|| {
        let why = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .find(|l| !l.starts_with("mosh-server") && !l.starts_with('['))
            .unwrap_or("no MOSH CONNECT line")
            .chars()
            .take(200)
            .collect::<String>();
        MoshUnavailable::Failed(why)
    })
}

/// Starts mosh-server over `session`, trying the two common UTF-8 locales.
pub async fn start_server<H: client::Handler>(
    session: &client::Handle<H>,
) -> Result<(u16, String), MoshUnavailable> {
    match run_once(session, "C.UTF-8").await {
        Err(MoshUnavailable::Failed(why)) if why.to_ascii_lowercase().contains("locale") => {
            run_once(session, "en_US.UTF-8").await
        }
        other => other,
    }
}

/// The locale mosh-client needs: the user's own when it is UTF-8.
pub fn client_locale() -> Option<&'static str> {
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .is_some_and(|v| {
            let v = v.to_ascii_lowercase();
            v.contains("utf-8") || v.contains("utf8")
        });
    if utf8 {
        None
    } else if cfg!(target_os = "macos") {
        Some("en_US.UTF-8")
    } else {
        Some("C.UTF-8")
    }
}

#[cfg(desktop)]
pub struct MoshClient {
    pub master: Box<dyn portable_pty::MasterPty + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    pub reader: Box<dyn std::io::Read + Send>,
    pub child: Box<dyn portable_pty::Child + Send + Sync>,
}

/// Runs `mosh-client <ip> <port>` with the session key in its environment.
#[cfg(desktop)]
pub fn spawn_client(
    client: &Path,
    ip: std::net::IpAddr,
    port: u16,
    key: &str,
    cols: u32,
    rows: u32,
) -> anyhow::Result<MoshClient> {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    let pty = native_pty_system().openpty(PtySize {
        rows: rows.clamp(1, u16::MAX as u32) as u16,
        cols: cols.clamp(1, u16::MAX as u32) as u16,
        pixel_width: 0,
        pixel_height: 0,
    })?;
    let mut cmd = CommandBuilder::new(client);
    cmd.arg(ip.to_string());
    cmd.arg(port.to_string());
    cmd.env("MOSH_KEY", key);
    cmd.env("TERM", "xterm-256color");
    if let Some(locale) = client_locale() {
        cmd.env("LC_ALL", locale);
    }
    let child = pty.slave.spawn_command(cmd)?;
    drop(pty.slave);
    let reader = pty.master.try_clone_reader()?;
    let writer = pty.master.take_writer()?;
    Ok(MoshClient {
        master: pty.master,
        writer,
        reader,
        child,
    })
}

/// The address mosh-client should send UDP to.
pub async fn resolve(hostname: &str, port: i64) -> anyhow::Result<std::net::IpAddr> {
    let port = u16::try_from(port).unwrap_or(22);
    tokio::net::lookup_host((hostname, port))
        .await?
        .next()
        .map(|a| a.ip())
        .ok_or_else(|| anyhow::anyhow!("{hostname} has no address"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_line_is_found_and_checked() {
        let out = "\r\nMOSH CONNECT 60001 4NeCCgvZFe2RnPgrcU1PQw\r\n\r\n\
                   mosh-server (mosh 1.4.0) [build mosh 1.4.0]\r\n[mosh-server detached, pid = 42]\r\n";
        assert_eq!(
            parse_connect(out),
            Some((60001, "4NeCCgvZFe2RnPgrcU1PQw".to_string()))
        );
        assert_eq!(parse_connect("MOSH CONNECT 0 4NeCCgvZFe2RnPgrcU1PQw"), None);
        assert_eq!(parse_connect("MOSH CONNECT 60001 short"), None);
        assert_eq!(
            parse_connect("MOSH CONNECT 60001 4NeCCgvZFe2RnPgrc;rm -rf"),
            None
        );
        assert_eq!(parse_connect("bash: mosh-server: command not found"), None);
    }

    #[test]
    fn server_command_is_one_shell_word() {
        let cmd = server_command("C.UTF-8");
        assert!(cmd.starts_with("sh -c '") && cmd.ends_with('\''));
        assert_eq!(cmd.matches('\'').count(), 2);
        assert!(cmd.contains("mosh-server new -s -c 256 -l LANG=C.UTF-8"));
    }
}
