//! The server half of SOCKS 4, 4a and 5 (no authentication, CONNECT only),
//! enough for `ssh -D` style dynamic forwarding: browsers and tools on this
//! computer ask for a host and port, and the SSH server makes the connection.

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Where a SOCKS client wants to go, and how to answer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocksRequest {
    pub host: String,
    pub port: u16,
    pub version: u8,
}

const MAX_NAME: usize = 255;

async fn read_until_nul<S: AsyncRead + Unpin>(stream: &mut S) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let byte = stream.read_u8().await?;
        if byte == 0 {
            return Ok(out);
        }
        if out.len() >= MAX_NAME {
            anyhow::bail!("SOCKS field too long");
        }
        out.push(byte);
    }
}

/// Reads the greeting and CONNECT request. Anything else gets the protocol's
/// refusal and an error.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
) -> anyhow::Result<SocksRequest> {
    match stream.read_u8().await? {
        4 => {
            let command = stream.read_u8().await?;
            let port = stream.read_u16().await?;
            let mut ip = [0u8; 4];
            stream.read_exact(&mut ip).await?;
            let _user = read_until_nul(stream).await?;
            if command != 1 {
                reply(stream, 4, false).await?;
                anyhow::bail!("Only SOCKS CONNECT is supported");
            }
            // 0.0.0.x with x != 0 means SOCKS 4a: a host name follows.
            let host = if ip[0] == 0 && ip[1] == 0 && ip[2] == 0 && ip[3] != 0 {
                String::from_utf8(read_until_nul(stream).await?)?
            } else {
                std::net::Ipv4Addr::from(ip).to_string()
            };
            Ok(SocksRequest {
                host,
                port,
                version: 4,
            })
        }
        5 => {
            let count = stream.read_u8().await? as usize;
            let mut methods = vec![0u8; count];
            stream.read_exact(&mut methods).await?;
            if !methods.contains(&0) {
                stream.write_all(&[5, 0xff]).await?;
                anyhow::bail!("The SOCKS client wants a password; none is offered");
            }
            stream.write_all(&[5, 0]).await?;
            let mut head = [0u8; 4];
            stream.read_exact(&mut head).await?;
            if head[0] != 5 {
                anyhow::bail!("Bad SOCKS 5 request");
            }
            let host = match head[3] {
                1 => {
                    let mut ip = [0u8; 4];
                    stream.read_exact(&mut ip).await?;
                    std::net::Ipv4Addr::from(ip).to_string()
                }
                3 => {
                    let len = stream.read_u8().await? as usize;
                    let mut name = vec![0u8; len];
                    stream.read_exact(&mut name).await?;
                    String::from_utf8(name)?
                }
                4 => {
                    let mut ip = [0u8; 16];
                    stream.read_exact(&mut ip).await?;
                    std::net::Ipv6Addr::from(ip).to_string()
                }
                _ => {
                    reply_v5(stream, 8).await?;
                    anyhow::bail!("Unknown SOCKS address type");
                }
            };
            let port = stream.read_u16().await?;
            if head[1] != 1 {
                reply_v5(stream, 7).await?;
                anyhow::bail!("Only SOCKS CONNECT is supported");
            }
            if host.is_empty() {
                reply_v5(stream, 8).await?;
                anyhow::bail!("Empty SOCKS host");
            }
            Ok(SocksRequest {
                host,
                port,
                version: 5,
            })
        }
        other => anyhow::bail!("Not a SOCKS client (first byte {other})"),
    }
}

async fn reply_v5<S: AsyncWrite + Unpin>(stream: &mut S, code: u8) -> std::io::Result<()> {
    stream.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

/// Tells the client whether the server reached the target.
pub async fn reply<S: AsyncWrite + Unpin>(
    stream: &mut S,
    version: u8,
    ok: bool,
) -> std::io::Result<()> {
    if version == 4 {
        stream
            .write_all(&[0, if ok { 0x5a } else { 0x5b }, 0, 0, 0, 0, 0, 0])
            .await
    } else {
        // 5 = connection refused, close enough for any tunnel failure.
        reply_v5(stream, if ok { 0 } else { 5 }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn run(client_bytes: Vec<u8>) -> (anyhow::Result<SocksRequest>, Vec<u8>) {
        let (mut client, mut server) = tokio::io::duplex(1024);
        client.write_all(&client_bytes).await.unwrap();
        let result = accept(&mut server).await;
        drop(server);
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).await.unwrap();
        (result, answer)
    }

    #[tokio::test]
    async fn socks5_names_and_addresses() {
        let mut bytes = vec![5, 1, 0, 5, 1, 0, 3, 11];
        bytes.extend_from_slice(b"example.com");
        bytes.extend_from_slice(&443u16.to_be_bytes());
        let (req, answer) = run(bytes).await;
        assert_eq!(
            req.unwrap(),
            SocksRequest {
                host: "example.com".into(),
                port: 443,
                version: 5
            }
        );
        assert_eq!(answer, [5, 0]);

        let (req, _) = run(vec![5, 1, 0, 5, 1, 0, 1, 10, 0, 0, 7, 0, 80]).await;
        assert_eq!(req.unwrap().host, "10.0.0.7");

        let mut v6 = vec![5, 1, 0, 5, 1, 0, 4];
        v6.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
        v6.extend_from_slice(&22u16.to_be_bytes());
        assert_eq!(run(v6).await.0.unwrap().host, "::1");
    }

    #[tokio::test]
    async fn socks4_and_4a() {
        let (req, _) = run(vec![4, 1, 0, 80, 192, 168, 1, 2, b'u', 0]).await;
        assert_eq!(
            req.unwrap(),
            SocksRequest {
                host: "192.168.1.2".into(),
                port: 80,
                version: 4
            }
        );
        let mut a = vec![4, 1, 0, 80, 0, 0, 0, 1, 0];
        a.extend_from_slice(b"intranet.local\0");
        assert_eq!(run(a).await.0.unwrap().host, "intranet.local");
    }

    #[tokio::test]
    async fn refusals_are_answered() {
        // Password-only client.
        let (req, answer) = run(vec![5, 1, 2]).await;
        assert!(req.is_err());
        assert_eq!(answer, [5, 0xff]);
        // BIND instead of CONNECT.
        let (req, answer) = run(vec![5, 1, 0, 5, 2, 0, 1, 1, 2, 3, 4, 0, 80]).await;
        assert!(req.is_err());
        assert_eq!(&answer[..4], &[5, 0, 5, 7]);
        assert!(run(b"GET / HTTP/1.1\r\n".to_vec()).await.0.is_err());
    }
}
