//! Reaching the first SSH server through an HTTP or SOCKS5 proxy, like
//! OpenSSH's `ProxyCommand nc -X 5 -x proxy:1080 %h %p`.

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use base64::Engine;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    Socks5,
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxySpec {
    /// The address shown in logs, without the password.
    pub fn display(&self) -> String {
        let scheme = match self.kind {
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Http => "http",
        };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{scheme}://{host}:{}", self.port)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads `socks5://user:pass@host:1080` or `http://host:3128`. `socks5h` and
/// `socks` mean SOCKS5 too; the proxy always looks the server's name up.
pub fn parse_proxy(spec: &str) -> anyhow::Result<ProxySpec> {
    let spec = spec.trim();
    let (scheme, rest) = spec
        .split_once("://")
        .ok_or_else(|| anyhow!("Write the proxy as socks5://host:port or http://host:port."))?;
    let kind = match scheme.to_ascii_lowercase().as_str() {
        "socks5" | "socks5h" | "socks" => ProxyKind::Socks5,
        "http" => ProxyKind::Http,
        other => bail!("Proxy type {other} isn't supported. Use socks5:// or http://."),
    };
    let rest = rest.trim_end_matches('/');
    if rest.contains('/') || rest.contains('?') || rest.contains('#') {
        bail!("A proxy address has no path: socks5://host:port.");
    }
    let (auth, hostport) = match rest.rsplit_once('@') {
        Some((auth, hostport)) => (Some(auth), hostport),
        None => (None, rest),
    };
    let (username, password) = match auth {
        Some(auth) => {
            let (user, pass) = match auth.split_once(':') {
                Some((u, p)) => (u, Some(p)),
                None => (auth, None),
            };
            (
                Some(percent_decode(user)).filter(|u| !u.is_empty()),
                pass.map(percent_decode),
            )
        }
        None => (None, None),
    };
    let default_port = match kind {
        ProxyKind::Socks5 => 1080,
        ProxyKind::Http => 8080,
    };
    let (host, port) = if let Some(inner) = hostport.strip_prefix('[') {
        let (host, after) = inner
            .split_once(']')
            .ok_or_else(|| anyhow!("The proxy's IPv6 address is missing a ]."))?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok(),
            None if after.is_empty() => Some(default_port),
            None => None,
        };
        (host.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((host, port)) => (host.to_string(), port.parse::<u16>().ok()),
            None => (hostport.to_string(), Some(default_port)),
        }
    };
    let port = port
        .filter(|p| *p > 0)
        .ok_or_else(|| anyhow!("The proxy's port should be a number from 1 to 65535."))?;
    if host.is_empty() {
        bail!("The proxy address is missing its host.");
    }
    Ok(ProxySpec {
        kind,
        host,
        port,
        username,
        password,
    })
}

/// Opens a TCP stream to `host:port` through the proxy.
pub async fn connect_via(proxy: &ProxySpec, host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(15),
        TcpStream::connect((proxy.host.as_str(), proxy.port)),
    )
    .await
    .map_err(|_| anyhow!("The proxy {} did not answer", proxy.display()))?
    .with_context(|| format!("Could not reach the proxy {}", proxy.display()))?;
    let handshake = async {
        match proxy.kind {
            ProxyKind::Socks5 => socks5(&mut stream, proxy, host, port).await,
            ProxyKind::Http => http_connect(&mut stream, proxy, host, port).await,
        }
    };
    tokio::time::timeout(Duration::from_secs(20), handshake)
        .await
        .map_err(|_| anyhow!("The proxy {} did not finish connecting", proxy.display()))??;
    Ok(stream)
}

async fn socks5(
    stream: &mut TcpStream,
    proxy: &ProxySpec,
    host: &str,
    port: u16,
) -> anyhow::Result<()> {
    let with_login = proxy.username.is_some();
    if with_login {
        stream.write_all(&[5, 2, 0, 2]).await?;
    } else {
        stream.write_all(&[5, 1, 0]).await?;
    }
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).await?;
    if reply[0] != 5 {
        bail!("{} is not a SOCKS5 proxy", proxy.display());
    }
    match reply[1] {
        0 => {}
        2 if with_login => {
            let user = proxy.username.as_deref().unwrap_or("").as_bytes();
            let pass = proxy.password.as_deref().unwrap_or("").as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                bail!("The proxy user name and password must each be under 256 bytes");
            }
            let mut msg = vec![1, user.len() as u8];
            msg.extend_from_slice(user);
            msg.push(pass.len() as u8);
            msg.extend_from_slice(pass);
            stream.write_all(&msg).await?;
            let mut status = [0u8; 2];
            stream.read_exact(&mut status).await?;
            if status[1] != 0 {
                bail!("The proxy refused the user name or password");
            }
        }
        0xff => bail!(
            "The proxy {} wants a sign-in method Azalea doesn't offer{}",
            proxy.display(),
            if with_login {
                ""
            } else {
                "; add user:password@ to the address"
            }
        ),
        other => bail!("The proxy picked an unknown sign-in method ({other})"),
    }
    let mut req = vec![5, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            req.push(1);
            req.extend_from_slice(&ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            req.push(4);
            req.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            if host.len() > 255 {
                bail!("The server name is too long for SOCKS5");
            }
            req.push(3);
            req.push(host.len() as u8);
            req.extend_from_slice(host.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&req).await?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await?;
    if head[1] != 0 {
        let why = match head[1] {
            1 => "general failure",
            2 => "not allowed by its rules",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "TTL expired",
            7 => "command not supported",
            8 => "address type not supported",
            _ => "unknown error",
        };
        bail!("The proxy could not reach {host}:{port}: {why}");
    }
    // Skip the bound address in the reply.
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            len[0] as usize
        }
        _ => bail!("The proxy sent a reply Azalea can't read"),
    };
    let mut rest = vec![0u8; skip + 2];
    stream.read_exact(&mut rest).await?;
    Ok(())
}

async fn http_connect(
    stream: &mut TcpStream,
    proxy: &ProxySpec,
    host: &str,
    port: u16,
) -> anyhow::Result<()> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(user) = &proxy.username {
        let token = base64::engine::general_purpose::STANDARD.encode(format!(
            "{user}:{}",
            proxy.password.as_deref().unwrap_or("")
        ));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    // Read the reply headers one byte at a time, so nothing of the SSH
    // stream that follows is taken.
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            bail!("The proxy's reply is too long");
        }
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            bail!("The proxy closed the connection");
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head);
    let status_line = text.lines().next().unwrap_or("");
    let code = status_line.split_whitespace().nth(1).unwrap_or("");
    match code {
        "200" => Ok(()),
        "407" => bail!("The proxy wants a user name and password: http://user:password@host:port"),
        _ => bail!("The proxy refused to connect to {target}: {status_line}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_addresses() {
        let p = parse_proxy("socks5://127.0.0.1:1080").unwrap();
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!((p.host.as_str(), p.port), ("127.0.0.1", 1080));
        let p = parse_proxy("http://u%40x:p%3Aw@proxy.lan").unwrap();
        assert_eq!(p.kind, ProxyKind::Http);
        assert_eq!(p.port, 8080);
        assert_eq!(p.username.as_deref(), Some("u@x"));
        assert_eq!(p.password.as_deref(), Some("p:w"));
        let p = parse_proxy("socks5h://[::1]:9050").unwrap();
        assert_eq!((p.host.as_str(), p.port), ("::1", 9050));
        assert_eq!(p.display(), "socks5://[::1]:9050");
        assert!(parse_proxy("proxy:1080").is_err());
        assert!(parse_proxy("ftp://x:1").is_err());
        assert!(parse_proxy("http://x:99999").is_err());
        assert!(parse_proxy("http://x:80/path").is_err());
    }

    /// An echo server behind a one-shot proxy that checks what it was asked.
    async fn echo() -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            s.write_all(&buf).await.unwrap();
        });
        addr
    }

    #[tokio::test]
    async fn socks5_with_login() {
        let target = echo().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let paddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut c, _) = listener.accept().await.unwrap();
            let mut hello = [0u8; 4];
            c.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello, [5, 2, 0, 2]);
            c.write_all(&[5, 2]).await.unwrap();
            let mut auth = [0u8; 2 + 3 + 1 + 4];
            c.read_exact(&mut auth).await.unwrap();
            assert_eq!(&auth, b"\x01\x03bob\x04pass");
            c.write_all(&[1, 0]).await.unwrap();
            let mut req = [0u8; 4 + 4 + 2];
            c.read_exact(&mut req).await.unwrap();
            assert_eq!(&req[..4], &[5, 1, 0, 1]);
            let port = u16::from_be_bytes([req[8], req[9]]);
            let mut up = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let mut buf = [0u8; 4];
            c.read_exact(&mut buf).await.unwrap();
            up.write_all(&buf).await.unwrap();
            up.read_exact(&mut buf).await.unwrap();
            c.write_all(&buf).await.unwrap();
        });
        let spec = parse_proxy(&format!("socks5://bob:pass@{paddr}")).unwrap();
        let mut s = connect_via(&spec, "127.0.0.1", target.port())
            .await
            .unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
    }

    #[tokio::test]
    async fn http_connect_and_refusal() {
        let target = echo().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let paddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // First client: allowed.
            let (mut c, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                c.read_exact(&mut b).await.unwrap();
                head.push(b[0]);
            }
            let text = String::from_utf8(head).unwrap();
            let target = text.split_whitespace().nth(1).unwrap().to_string();
            assert!(text.contains("Proxy-Authorization: Basic Ym9iOnB3"));
            let mut up = TcpStream::connect(target).await.unwrap();
            c.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            let mut buf = [0u8; 4];
            c.read_exact(&mut buf).await.unwrap();
            up.write_all(&buf).await.unwrap();
            up.read_exact(&mut buf).await.unwrap();
            c.write_all(&buf).await.unwrap();
            // Second client: refused. The whole request is read first and the
            // socket stays open until the client is done, since closing with
            // unread data resets the connection on Windows.
            let (mut c, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                c.read_exact(&mut b).await.unwrap();
                head.push(b[0]);
            }
            c.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                .await
                .unwrap();
            let _ = c.read(&mut b).await;
        });
        let spec = parse_proxy(&format!("http://bob:pw@{paddr}")).unwrap();
        let mut s = connect_via(&spec, "127.0.0.1", target.port())
            .await
            .unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        let err = connect_via(&spec, "127.0.0.1", 9).await.unwrap_err();
        assert!(err.to_string().contains("403"), "{err}");
    }
}
