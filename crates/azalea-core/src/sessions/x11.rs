//! X11 forwarding (ssh -X): programs started on the server open their
//! windows on this computer's display.
//!
//! The server is given a made-up cookie. Each X connection it forwards
//! starts with the client's setup block, which carries that cookie; we check
//! it, swap in the real cookie for the local display (from `xauth`), and
//! then just copy bytes. The real cookie never leaves this machine, and a
//! connection without the made-up one is dropped.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const AUTH_PROTO: &str = "MIT-MAGIC-COOKIE-1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    /// `None` / `unix`: the local socket. A path: a socket file (XQuartz).
    pub host: Option<String>,
    pub number: u32,
    pub screen: u32,
}

/// `:0`, `:1.0`, `localhost:10.0`, `unix:0`, `/tmp/launch-x/org.xquartz:0`.
pub fn parse_display(raw: &str) -> Option<Display> {
    let raw = raw.trim();
    let colon = raw.rfind(':')?;
    let (host, rest) = (&raw[..colon], &raw[colon + 1..]);
    let (number, screen) = match rest.split_once('.') {
        Some((n, s)) => (n.parse().ok()?, s.parse().ok()?),
        None => (rest.parse().ok()?, 0),
    };
    let host = (!host.is_empty()).then(|| host.to_string());
    Some(Display {
        host,
        number,
        screen,
    })
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Opens a connection to the local X server.
pub async fn connect(display: &Display) -> std::io::Result<Box<dyn Stream>> {
    match display.host.as_deref() {
        #[cfg(unix)]
        None | Some("unix") => {
            let path = format!("/tmp/.X11-unix/X{}", display.number);
            Ok(Box::new(tokio::net::UnixStream::connect(path).await?))
        }
        #[cfg(unix)]
        Some(path) if path.starts_with('/') => {
            // XQuartz: the socket file is the part before ":n".
            let socket = format!("{path}:{}", display.number);
            Ok(Box::new(tokio::net::UnixStream::connect(socket).await?))
        }
        host => {
            let host = match host {
                None | Some("unix") => "127.0.0.1",
                Some(h) => h,
            };
            let port = 6000 + display.number as u16;
            Ok(Box::new(
                tokio::net::TcpStream::connect((host, port)).await?,
            ))
        }
    }
}

/// The real cookie for `display_env`, from `xauth list`. None when there is
/// no xauth or no entry (the X server may then take no auth at all).
pub fn local_cookie(display_env: &str) -> Option<Vec<u8>> {
    let out = std::process::Command::new("xauth")
        .args(["list", display_env])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let _ = parts.next()?;
            (parts.next()? == AUTH_PROTO).then(|| parts.next().map(str::to_string))?
        })
        .and_then(|hex| from_hex(&hex))
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// What a session's forwarded X connections need.
#[derive(Clone)]
pub struct Route {
    pub display: Display,
    pub fake: Vec<u8>,
    pub real: Option<Vec<u8>>,
}

fn routes() -> &'static Mutex<HashMap<String, Route>> {
    static ROUTES: OnceLock<Mutex<HashMap<String, Route>>> = OnceLock::new();
    ROUTES.get_or_init(Default::default)
}

/// Sets up forwarding for a session from this machine's `$DISPLAY`. Returns
/// the made-up cookie (hex) and screen to send to the server.
pub fn prepare(session_id: &str) -> Result<(String, u32), String> {
    let display_env = std::env::var("DISPLAY")
        .ok()
        .filter(|d| !d.is_empty())
        .ok_or("no local X display ($DISPLAY is empty)")?;
    let display =
        parse_display(&display_env).ok_or_else(|| format!("can't read DISPLAY={display_env}"))?;
    let fake: Vec<u8> = (0..16).map(|_| rand::random::<u8>()).collect();
    let real = local_cookie(&display_env);
    let screen = display.screen;
    routes().lock().insert(
        session_id.to_string(),
        Route {
            display,
            fake: fake.clone(),
            real,
        },
    );
    Ok((to_hex(&fake), screen))
}

pub fn route(session_id: &str) -> Option<Route> {
    routes().lock().get(session_id).cloned()
}

pub fn forget(session_id: &str) {
    routes().lock().remove(session_id);
}

fn pad4(n: usize) -> usize {
    (4 - n % 4) % 4
}

/// Reads the client's setup block from `remote`, checks the made-up cookie
/// and returns the block rewritten with the real one (or with none).
pub async fn rewrite_setup<R: AsyncRead + Unpin>(
    remote: &mut R,
    route: &Route,
) -> std::io::Result<Vec<u8>> {
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::PermissionDenied, m.to_string());
    let mut head = [0u8; 12];
    remote.read_exact(&mut head).await?;
    let big = match head[0] {
        b'B' => true,
        b'l' => false,
        _ => return Err(bad("not an X11 setup")),
    };
    let u16_at = |i: usize| -> usize {
        let b = [head[i], head[i + 1]];
        (if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }) as usize
    };
    let (name_len, data_len) = (u16_at(6), u16_at(8));
    let mut name = vec![0u8; name_len + pad4(name_len)];
    remote.read_exact(&mut name).await?;
    let mut data = vec![0u8; data_len + pad4(data_len)];
    remote.read_exact(&mut data).await?;
    if &name[..name_len] != AUTH_PROTO.as_bytes() || data[..data_len] != route.fake[..] {
        return Err(bad("X11 connection with the wrong cookie"));
    }
    let put16 = |v: usize| -> [u8; 2] {
        if big {
            (v as u16).to_be_bytes()
        } else {
            (v as u16).to_le_bytes()
        }
    };
    let mut out = head[..6].to_vec();
    match &route.real {
        Some(real) => {
            out.extend(put16(AUTH_PROTO.len()));
            out.extend(put16(real.len()));
            out.extend([0, 0]);
            out.extend(AUTH_PROTO.as_bytes());
            out.extend(std::iter::repeat_n(0, pad4(AUTH_PROTO.len())));
            out.extend(real);
            out.extend(std::iter::repeat_n(0, pad4(real.len())));
        }
        None => {
            out.extend(put16(0));
            out.extend(put16(0));
            out.extend([0, 0]);
        }
    }
    Ok(out)
}

/// One forwarded X connection: check and rewrite the setup, then copy.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut remote: S, route: Route) {
    let setup = match rewrite_setup(&mut remote, &route).await {
        Ok(s) => s,
        Err(_) => return,
    };
    let Ok(mut local) = connect(&route.display).await else {
        return;
    };
    if local.write_all(&setup).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut remote, &mut local).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays() {
        assert_eq!(
            parse_display(":0"),
            Some(Display {
                host: None,
                number: 0,
                screen: 0
            })
        );
        assert_eq!(
            parse_display("localhost:10.2"),
            Some(Display {
                host: Some("localhost".into()),
                number: 10,
                screen: 2
            })
        );
        assert_eq!(
            parse_display("/private/tmp/com.apple.launchd.x/org.xquartz:0").map(|d| d.host),
            Some(Some("/private/tmp/com.apple.launchd.x/org.xquartz".into()))
        );
        assert_eq!(parse_display("nope"), None);
    }

    fn setup(cookie: &[u8]) -> Vec<u8> {
        let mut v = vec![b'l', 0, 11, 0, 0, 0];
        v.extend((AUTH_PROTO.len() as u16).to_le_bytes());
        v.extend((cookie.len() as u16).to_le_bytes());
        v.extend([0, 0]);
        v.extend(AUTH_PROTO.as_bytes());
        v.extend([0, 0]); // 18 → 20
        v.extend(cookie);
        v
    }

    #[tokio::test]
    async fn swaps_the_cookie() {
        let route = Route {
            display: Display {
                host: None,
                number: 0,
                screen: 0,
            },
            fake: vec![1; 16],
            real: Some(vec![9; 16]),
        };
        let mut input: &[u8] = &setup(&[1; 16]);
        let out = rewrite_setup(&mut input, &route).await.unwrap();
        assert_eq!(out, setup(&[9; 16]));

        let mut wrong: &[u8] = &setup(&[2; 16]);
        assert!(rewrite_setup(&mut wrong, &route).await.is_err());

        let no_auth = Route {
            real: None,
            ..route
        };
        let mut input: &[u8] = &setup(&[1; 16]);
        let out = rewrite_setup(&mut input, &no_auth).await.unwrap();
        assert_eq!(out, vec![b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(from_hex(&to_hex(&[0, 171, 255])), Some(vec![0, 171, 255]));
    }
}
