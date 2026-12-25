//! What a server has open: websites, programs with a web page, databases. A
//! tunnel brings any of them to this computer, also when the port is closed
//! to the rest of the world.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::containers;
use super::manager::SharedSshSessionManager;
use super::sftp_ops::{connection, exec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub port: u16,
    /// Where on the server it can be reached: mostly 127.0.0.1.
    pub address: String,
    /// Others can reach it too, unless a firewall is in the way.
    pub public: bool,
    /// The program behind it: `node`, or a container's name.
    pub program: Option<String>,
    /// What usually is on this port: "PostgreSQL".
    pub usual: Option<&'static str>,
    pub web: Option<Web>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Web {
    pub https: bool,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listening {
    pub ports: Vec<Port>,
    /// Names of the websites the web server here is set up for.
    pub sites: Vec<String>,
    /// The server refuses tunnels.
    pub no_tunnels: bool,
}

/// Ports that never have a web page, by what is there. Asking them for one
/// only fills their logs.
const USUAL: [(u16, &str); 28] = [
    (21, "FTP"),
    (22, "SSH"),
    (25, "Mail"),
    (53, "DNS"),
    (110, "Mail"),
    (111, "RPC"),
    (139, "Windows shares"),
    (143, "Mail"),
    (445, "Windows shares"),
    (465, "Mail"),
    (587, "Mail"),
    (853, "DNS"),
    (993, "Mail"),
    (995, "Mail"),
    (1433, "SQL Server"),
    (2049, "NFS"),
    (3306, "MySQL"),
    (3389, "Remote desktop"),
    (4190, "Mail"),
    (5432, "PostgreSQL"),
    (5672, "RabbitMQ"),
    (5900, "VNC"),
    (6379, "Redis"),
    (11211, "Memcached"),
    (25565, "Minecraft"),
    (25575, "Minecraft's remote console"),
    (27017, "MongoDB"),
    (33060, "MySQL"),
];

const SCRIPT: &str = r#"export LC_ALL=C
echo @@ports
if command -v ss >/dev/null 2>&1; then ss -ltnpH 2>/dev/null | awk '{print $4, $6}'
elif command -v netstat >/dev/null 2>&1; then netstat -ltnp 2>/dev/null | awk 'NR>2{print $4, $7}'
else awk 'FNR>1 && $4=="0A"{print "hex:" $2}' /proc/net/tcp /proc/net/tcp6 2>/dev/null; fi
echo @@sites
{ grep -rhoE '^[[:space:]]*(server_name|ServerName|ServerAlias)[[:space:]]+[^;#]+' /etc/nginx/nginx.conf /etc/nginx/sites-enabled /etc/nginx/conf.d /etc/apache2/sites-enabled /etc/httpd/conf.d
grep -hoE '^[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}' /etc/caddy/Caddyfile; } 2>/dev/null
exit 0"#;

pub async fn list(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<Listening> {
    let (out, containers) =
        futures_util::join!(exec(manager, sid, SCRIPT), containers::list(manager, sid));
    let (_, out, _) = out?;
    let (ports, sites) = out.split_once("@@sites").unwrap_or((&out, ""));
    let mut found = Listening {
        ports: parse_ports(ports),
        sites: parse_sites(sites),
        no_tunnels: false,
    };
    if let Ok(containers::Listing::Containers(_, list)) = containers {
        for port in &mut found.ports {
            let mark = format!("{} → ", port.port);
            let of = |c: &&containers::Container| c.ports.split(", ").any(|p| p.starts_with(&mark));
            if let Some(container) = list.iter().find(of) {
                port.program = Some(container.name.clone());
            }
        }
    }
    let asked: Vec<(usize, String, u16)> = found
        .ports
        .iter()
        .enumerate()
        .filter(|(_, p)| p.usual.is_none())
        .map(|(i, p)| (i, p.address.clone(), p.port))
        .take(40)
        .collect();
    let answers: Vec<(usize, Probe)> = stream::iter(asked)
        .map(|(i, address, port)| async move { (i, probe(manager, sid, &address, port).await) })
        .buffer_unordered(6)
        .collect()
        .await;
    for (i, answer) in answers {
        match answer {
            Probe::Web(web) => found.ports[i].web = Some(web),
            Probe::NoTunnel => found.no_tunnels = true,
            Probe::SomethingElse => {}
        }
    }
    found
        .ports
        .sort_by_key(|p| (p.web.is_none(), p.usual.is_some(), p.port));
    Ok(found)
}

fn parse_ports(out: &str) -> Vec<Port> {
    let mut ports: BTreeMap<u16, Port> = BTreeMap::new();
    for line in out.lines().filter(|l| !l.starts_with("@@")) {
        let (at, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let Some((address, port)) = split_address(at) else {
            continue;
        };
        // users:(("node",pid=12,fd=3)) from ss, 12/node from netstat.
        let program = rest
            .split_once("((\"")
            .and_then(|(_, r)| r.split_once('"'))
            .map(|(name, _)| name)
            .or_else(|| rest.split_once('/').map(|(_, name)| name.trim()))
            .filter(|name| !name.is_empty());
        let public = matches!(address.as_str(), "0.0.0.0" | "*" | "::");
        let local = address.starts_with("127.") || address == "::1";
        let reach = if public {
            "127.0.0.1".to_string()
        } else {
            address
        };
        let entry = ports.entry(port).or_insert_with(|| Port {
            port,
            address: reach.clone(),
            public: false,
            program: None,
            usual: USUAL
                .iter()
                .find(|(p, _)| *p == port)
                .map(|(_, name)| *name),
            web: None,
        });
        entry.public |= !local;
        // 127.0.0.1 always works where ::1 might not.
        if reach == "127.0.0.1" {
            entry.address = reach;
        }
        if entry.program.is_none() {
            entry.program = program.map(str::to_string);
        }
    }
    ports.into_values().collect()
}

/// `0.0.0.0:80`, `[::]:80`, `*:80`, `127.0.0.53%lo:53`, or `hex:0100007F:1F90`.
fn split_address(at: &str) -> Option<(String, u16)> {
    if let Some(hex) = at.strip_prefix("hex:") {
        let (address, port) = hex.split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let address = match address {
            "0100007F" => "127.0.0.1",
            a if a.bytes().all(|b| b == b'0') => "0.0.0.0",
            a if a.ends_with("01000000") && a.starts_with("00000000") => "::1",
            _ => return None,
        };
        return Some((address.to_string(), port));
    }
    let (address, port) = at.rsplit_once(':')?;
    let address = address.trim_matches(['[', ']']);
    let address = address.split('%').next()?;
    let address = address.strip_prefix("::ffff:").unwrap_or(address);
    Some((address.to_string(), port.parse().ok()?))
}

fn parse_sites(out: &str) -> Vec<String> {
    let mut sites: Vec<String> = out
        .split_whitespace()
        .filter(|w| !matches!(*w, "server_name" | "ServerName" | "ServerAlias"))
        .map(|w| w.trim_end_matches(';').to_lowercase())
        .filter(|w| {
            let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
            w.contains('.') && w.bytes().all(plain) && !w.ends_with(|c: char| c.is_ascii_digit())
        })
        .collect();
    sites.sort();
    sites.dedup();
    // www.example.com beside example.com is the same site.
    let all = sites.clone();
    sites.retain(|site| {
        let bare = site.strip_prefix("www.");
        !bare.is_some_and(|bare| all.iter().any(|s| s == bare))
    });
    sites
}

// ---------- is there a web page? ----------

enum Probe {
    Web(Web),
    SomethingElse,
    NoTunnel,
}

async fn probe(manager: &SharedSshSessionManager, sid: &str, address: &str, port: u16) -> Probe {
    let Ok(handle) = connection(manager, sid).await else {
        return Probe::SomethingElse;
    };
    let ask = async {
        let opened = handle
            .channel_open_direct_tcpip(address, port.into(), "127.0.0.1", 0)
            .await;
        let channel = match opened {
            Ok(channel) => channel,
            Err(russh::Error::ChannelOpenFailure(
                russh::ChannelOpenFailure::AdministrativelyProhibited,
            )) => return Probe::NoTunnel,
            Err(_) => return Probe::SomethingElse,
        };
        let mut stream = channel.into_stream();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: Azalea\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(request.as_bytes()).await.is_err() {
            return Probe::SomethingElse;
        }
        let (mut answer, mut buf) = (Vec::new(), vec![0u8; 16 * 1024]);
        while answer.len() < 64 * 1024 && !is_enough(&answer) {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => answer.extend_from_slice(&buf[..n]),
            }
        }
        understand(&answer).map_or(Probe::SomethingElse, Probe::Web)
    };
    tokio::time::timeout(Duration::from_secs(4), ask)
        .await
        .unwrap_or(Probe::SomethingElse)
}

fn is_enough(answer: &[u8]) -> bool {
    let text = String::from_utf8_lossy(answer).to_ascii_lowercase();
    text.contains("</title>") || text.contains("<body")
}

/// What an answer to `GET /` says. None when it isn't one.
fn understand(answer: &[u8]) -> Option<Web> {
    // An alert in the language of HTTPS.
    if answer.starts_with(&[0x15, 0x03]) {
        return Some(Web {
            https: true,
            title: None,
        });
    }
    if !answer.starts_with(b"HTTP/") {
        return None;
    }
    let text = String::from_utf8_lossy(answer);
    // Only ASCII changes, so places in one are places in the other.
    let lower = text.to_ascii_lowercase();
    let status = text.split_whitespace().nth(1).unwrap_or_default();
    let asks_for_https = ["https port", "https server", "speaking plain http"]
        .iter()
        .any(|words| lower.contains(words));
    let https = status == "400" && asks_for_https;
    let title = lower.find("<title").and_then(|at| {
        let start = at + text[at..].find('>')? + 1;
        let end = start + text[start..].find('<')?;
        Some(entities(&text[start..end]))
    });
    Some(Web {
        https,
        title: title.filter(|t| !t.is_empty() && !https),
    })
}

fn entities(text: &str) -> String {
    let plain = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&ndash;", "–")
        .replace("&mdash;", "—")
        .replace("&middot;", "·")
        .replace("&amp;", "&");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match plain.char_indices().nth(80) {
        Some((at, _)) => format!("{}…", &plain[..at]),
        None => plain,
    }
}

// ---------- tunnels ----------

/// A port of the server on this computer. It goes away with this value.
#[derive(Debug)]
pub struct Tunnel {
    pub local_port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Opens a tunnel to `port` of the server, on the same port here when it is
/// free. It outlives reconnects of the session.
pub async fn tunnel(
    manager: &SharedSshSessionManager,
    sid: &str,
    address: &str,
    port: u16,
) -> anyhow::Result<Tunnel> {
    // Ports under 1024 belong to the system.
    let wanted = if port >= 1024 { port } else { port + 8000 };
    let v4 = match TcpListener::bind(("127.0.0.1", wanted)).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let local_port = v4.local_addr()?.port();
    // "localhost" can mean either.
    let v6 = TcpListener::bind(("::1", local_port)).await.ok();
    let (manager, sid, address) = (manager.clone(), sid.to_string(), address.to_string());
    let task = tokio::spawn(async move {
        let mut open = tokio::task::JoinSet::new();
        loop {
            let other = async {
                match &v6 {
                    Some(v6) => v6.accept().await,
                    None => std::future::pending().await,
                }
            };
            let accepted = tokio::select! {
                accepted = v4.accept() => accepted,
                accepted = other => accepted,
                // Done ones are cleared away.
                Some(_) = open.join_next() => continue,
            };
            let Ok((mut here, from)) = accepted else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let _ = here.set_nodelay(true);
            let (manager, sid, address) = (manager.clone(), sid.clone(), address.clone());
            open.spawn(async move {
                let Ok(handle) = connection(&manager, &sid).await else {
                    return;
                };
                let (ip, from) = (from.ip().to_string(), u32::from(from.port()));
                let channel = handle
                    .channel_open_direct_tcpip(address, port.into(), ip, from)
                    .await;
                if let Ok(channel) = channel {
                    let mut there = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
                }
            });
        }
    });
    Ok(Tunnel { local_port, task })
}

/// An address of the server's own, as programs print it:
/// `http://localhost:3000/path`. Gives the port, whether it is HTTPS, and the
/// rest.
pub fn own_address(url: &str) -> Option<(u16, bool, String)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let host = host.to_ascii_lowercase();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && !port.contains(']') => (name, port.parse().ok()?),
        _ => (host.as_str(), if https { 443 } else { 80 }),
    };
    let own = matches!(
        name,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]" | "[::]"
    ) || name.ends_with(".localhost");
    own.then(|| (port, https, path.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_ss_and_netstat_say() {
        let out = "@@ports\n0.0.0.0:22 users:((\"sshd\",pid=1,fd=3))\n[::]:22 \n127.0.0.1:5432 \n127.0.0.53%lo:53 \n*:3000 users:((\"node\",pid=7,fd=9))\n[::1]:9000 \n10.0.0.5:8080 55/java\n";
        let ports = parse_ports(out);
        let of = |port: u16| ports.iter().find(|p| p.port == port).unwrap();
        assert_eq!(ports.len(), 6);
        assert!(of(22).public && of(22).program.as_deref() == Some("sshd"));
        assert!(!of(5432).public && of(5432).usual == Some("PostgreSQL"));
        assert_eq!(of(53).address, "127.0.0.53");
        assert_eq!(
            (of(3000).address.as_str(), of(3000).program.as_deref()),
            ("127.0.0.1", Some("node"))
        );
        assert_eq!((of(9000).address.as_str(), of(9000).public), ("::1", false));
        let java = of(8080);
        assert_eq!((java.address.as_str(), java.public), ("10.0.0.5", true));
        assert_eq!(java.program.as_deref(), Some("java"));
        let hex = parse_ports("hex:0100007F:1F90\nhex:00000000000000000000000000000000:0050\n");
        assert_eq!((hex[0].port, hex[0].public), (80, true));
        assert_eq!((hex[1].port, hex[1].public), (8080, false));
    }

    #[test]
    fn finds_the_names_of_websites() {
        let out = "  server_name example.com www.example.com;\nserver_name _;\n ServerName api.example.com\nserver_name ~^(.+)$ 10.0.0.1 *.test.com;\nshop.example.org\n";
        assert_eq!(
            parse_sites(out),
            ["api.example.com", "example.com", "shop.example.org"]
        );
    }

    #[test]
    fn knows_a_web_page_when_it_sees_one() {
        let page =
            b"HTTP/1.1 200 OK\r\nServer: x\r\n\r\n<html><head><TITLE>\n My &amp; app </TITLE>";
        assert_eq!(understand(page).unwrap().title.as_deref(), Some("My & app"));
        assert!(understand(&[0x15, 3, 1, 0, 2]).unwrap().https);
        let nginx = b"HTTP/1.1 400 Bad Request\r\n\r\n<title>400 The plain HTTP request was sent to HTTPS port</title>";
        let nginx = understand(nginx).unwrap();
        assert!(nginx.https && nginx.title.is_none());
        assert_eq!(understand(b"SSH-2.0-OpenSSH"), None);
        assert_eq!(
            understand(b"HTTP/1.1 404 Not Found\r\n\r\n"),
            Some(Web::default())
        );
    }

    #[test]
    fn addresses_programs_print() {
        let of = |url| own_address(url);
        let plain = |port, path: &str| Some((port, false, path.to_string()));
        assert_eq!(of("http://localhost:3000/a?b"), plain(3000, "/a?b"));
        assert_eq!(of("http://127.0.0.1:8000"), plain(8000, ""));
        assert_eq!(of("https://0.0.0.0"), Some((443, true, String::new())));
        assert_eq!(of("http://[::1]:5173/"), plain(5173, "/"));
        assert_eq!(of("http://app.localhost:80/"), plain(80, "/"));
        assert_eq!(of("https://example.com:3000"), None);
        assert_eq!(of("ftp://localhost"), None);
    }
}
