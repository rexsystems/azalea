//! Opening the TCP connection to a server the way browsers do ("Happy
//! Eyeballs", RFC 8305): IPv6 and IPv4 addresses of a name are tried side by
//! side, each with a short head start, and the first that answers is used. A
//! plain `connect` tries them one after the other and can sit two minutes on
//! an address that doesn't answer.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, StreamExt};
use futures_util::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use super::trouble::{Failed, Trouble};

/// Longest wait for a connection, all addresses together.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DNS_TIMEOUT: Duration = Duration::from_secs(8);
/// Head start of an address over the next one.
const HEAD_START: Duration = Duration::from_millis(250);

/// Takes turns between address families, starting with the resolver's choice.
fn take_turns(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first) = addrs.first().map(SocketAddr::is_ipv6) else {
        return addrs;
    };
    let (a, b): (Vec<_>, Vec<_>) = addrs.into_iter().partition(|x| x.is_ipv6() == first);
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    let mut out = Vec::new();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) => out.extend(x.into_iter().chain(y)),
        }
    }
}

async fn resolve(host: &str, port: u16) -> anyhow::Result<Vec<SocketAddr>> {
    // A resolver that just woke up with the network often fails once.
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        let found = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host, port))).await;
        if let Ok(Ok(found)) = found {
            let mut addrs: Vec<SocketAddr> = Vec::new();
            for addr in found {
                if !addrs.contains(&addr) {
                    addrs.push(addr);
                }
            }
            if !addrs.is_empty() {
                return Ok(take_turns(addrs));
            }
        }
    }
    Err(Failed::new(
        Trouble::Unreachable,
        format!("Can't find a server named \"{host}\". Check the address, your internet connection or your VPN."),
    ))
}

/// The first of `addrs` that `connect` gets through to, or how each failed.
async fn race<T, F, Fut>(addrs: &[SocketAddr], connect: F) -> Result<T, Vec<io::Error>>
where
    F: Fn(SocketAddr) -> Fut,
    Fut: Future<Output = io::Result<T>>,
{
    let mut waiting = addrs.iter().copied();
    let mut running = FuturesUnordered::new();
    let mut failed = Vec::new();
    running.extend(waiting.next().map(&connect));
    let next = tokio::time::sleep(HEAD_START);
    tokio::pin!(next);
    while !running.is_empty() {
        tokio::select! {
            Some(result) = running.next() => match result {
                Ok(stream) => return Ok(stream),
                Err(err) => {
                    failed.push(err);
                    running.extend(waiting.next().map(&connect));
                }
            },
            () = &mut next, if waiting.len() > 0 => {
                running.extend(waiting.next().map(&connect));
                next.as_mut().reset(tokio::time::Instant::now() + HEAD_START);
            }
        }
    }
    Err(failed)
}

fn explain(host: &str, port: u16, failed: &[io::Error]) -> String {
    use io::ErrorKind as K;
    let any = |kinds: &[K]| failed.iter().any(|e| kinds.contains(&e.kind()));
    if any(&[K::ConnectionRefused]) {
        format!("Connection refused: nothing answers on port {port} of {host}. Check the port, and that SSH is running there.")
    } else if any(&[K::NetworkUnreachable, K::HostUnreachable, K::NetworkDown]) {
        format!("{host} is unreachable from here. Check your network or VPN.")
    } else if failed.is_empty() || any(&[K::TimedOut]) {
        format!("{host} didn't answer on port {port} (timed out). It may be off, or a firewall blocks the port.")
    } else {
        format!("Could not reach {host} on port {port}: {}", failed[0])
    }
}

/// Connects to `host:port`. Errors are sentences for people.
pub async fn dial(host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let addrs = resolve(host, port).await?;
    let raced = tokio::time::timeout(CONNECT_TIMEOUT, race(&addrs, TcpStream::connect)).await;
    let stream = match raced {
        Ok(Ok(stream)) => stream,
        Ok(Err(failed)) => {
            return Err(Failed::new(
                Trouble::Unreachable,
                explain(host, port, &failed),
            ))
        }
        Err(_) => return Err(Failed::new(Trouble::Unreachable, explain(host, port, &[]))),
    };
    // Send each keystroke at once instead of waiting to fill a packet.
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// What a server says first is worth keeping: when it isn't an SSH greeting,
/// it tells what went wrong ("Not allowed at this time", an HTTP error).
const HEARD_MAX: usize = 512;

#[derive(Default)]
struct Ear {
    bytes: parking_lot::Mutex<Vec<u8>>,
    fate: AtomicU8,
    reader: AtomicWaker,
}

/// Whether a connection is still being set up, was kept, or was given up on.
const OPENING: u8 = 0;
const KEPT: u8 = 1;
const CUT: u8 = 2;

#[derive(Clone)]
pub struct Heard(Arc<Ear>);

impl Heard {
    /// The first line, when it isn't SSH.
    pub fn not_ssh(&self) -> Option<String> {
        let bytes = self.0.bytes.lock();
        if bytes.is_empty() || bytes.windows(4).any(|w| w == b"SSH-") {
            return None;
        }
        let text = String::from_utf8_lossy(&bytes);
        let line: String = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())?
            .chars()
            .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
            .take(120)
            .collect();
        (!line.is_empty()).then_some(line)
    }
}

/// Hangs up when dropped, unless the connection was [kept](Self::keep). The
/// SSH handshake runs in a task of its own that would otherwise hold on to the
/// server after everyone stopped waiting, and servers count such connections
/// against the next try.
pub struct Trial(Heard);

impl Trial {
    pub fn keep(self) {
        self.0 .0.fate.store(KEPT, Ordering::SeqCst);
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let ear = &self.0 .0;
        if ear
            .fate
            .compare_exchange(OPENING, CUT, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            ear.reader.wake();
        }
    }
}

/// Passes a connection through and keeps the first bytes that arrive.
pub struct Listening<S> {
    inner: S,
    heard: Heard,
    full: bool,
}

impl<S> Listening<S> {
    pub fn new(inner: S) -> (Self, Heard, Trial) {
        let heard = Heard(Arc::default());
        let stream = Self {
            inner,
            heard: heard.clone(),
            full: false,
        };
        (stream, heard.clone(), Trial(heard))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Listening<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let ear = self.heard.0.clone();
        if ear.fate.load(Ordering::Relaxed) != KEPT {
            ear.reader.register(cx.waker());
            if ear.fate.load(Ordering::SeqCst) == CUT {
                return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
            }
        }
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if !self.full {
            let new = &buf.filled()[before..];
            let mut bytes = ear.bytes.lock();
            let room = HEARD_MAX - bytes.len();
            bytes.extend_from_slice(&new[..new.len().min(room)]);
            self.full = bytes.len() >= HEARD_MAX;
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Listening<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn families_take_turns() {
        let list = [
            "[::1]:22",
            "[::2]:22",
            "[::3]:22",
            "1.1.1.1:22",
            "2.2.2.2:22",
        ];
        let got = take_turns(list.iter().map(|a| addr(a)).collect());
        let want = [
            "[::1]:22",
            "1.1.1.1:22",
            "[::2]:22",
            "2.2.2.2:22",
            "[::3]:22",
        ];
        assert_eq!(got, want.map(addr));
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_that_never_answers_does_not_hold_up_the_rest() {
        let started = tokio::time::Instant::now();
        let got = race(&[addr("[::1]:22"), addr("1.1.1.1:22")], |a| async move {
            if a.is_ipv6() {
                std::future::pending::<()>().await;
            }
            Ok(a)
        })
        .await
        .unwrap();
        assert_eq!(got, addr("1.1.1.1:22"));
        assert_eq!(started.elapsed(), HEAD_START);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_moves_on_at_once_and_all_failures_are_kept() {
        let started = tokio::time::Instant::now();
        let failed = race(&[addr("[::1]:22"), addr("1.1.1.1:22")], |_| async {
            Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused))
        })
        .await
        .unwrap_err();
        assert_eq!(failed.len(), 2);
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(explain("pi", 22, &failed).contains("refused"));
        assert!(explain("pi", 22, &[]).contains("timed out"));
    }

    #[tokio::test]
    async fn a_greeting_that_is_not_ssh_is_quoted() {
        use tokio::io::AsyncReadExt;
        let (mut near, far) = tokio::io::duplex(64);
        tokio::io::AsyncWriteExt::write_all(&mut near, b"Not allowed at this time\r\n")
            .await
            .unwrap();
        drop(near);
        let (mut stream, heard, _trial) = Listening::new(far);
        assert_eq!(heard.not_ssh(), None);
        let mut all = Vec::new();
        stream.read_to_end(&mut all).await.unwrap();
        assert_eq!(heard.not_ssh().unwrap(), "Not allowed at this time");

        let (mut near, far) = tokio::io::duplex(64);
        tokio::io::AsyncWriteExt::write_all(&mut near, b"hello\r\nSSH-2.0-OpenSSH_9.8\r\n")
            .await
            .unwrap();
        drop(near);
        let (mut stream, heard, _trial) = Listening::new(far);
        stream.read_to_end(&mut all).await.unwrap();
        assert_eq!(heard.not_ssh(), None);
    }

    #[tokio::test]
    async fn giving_up_hangs_up() {
        use tokio::io::AsyncReadExt;
        let (_near, far) = tokio::io::duplex(64);
        let (mut stream, _heard, trial) = Listening::new(far);
        let reading = tokio::spawn(async move { stream.read_u8().await });
        tokio::task::yield_now().await;
        drop(trial);
        assert!(reading.await.unwrap().is_err());

        let (mut near, far) = tokio::io::duplex(64);
        let (mut stream, _heard, trial) = Listening::new(far);
        trial.keep();
        tokio::io::AsyncWriteExt::write_all(&mut near, b"x")
            .await
            .unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'x');
    }
}
