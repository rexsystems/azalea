//! Live session sharing, the app side: create a share on the account's
//! Azalea server, then stream the terminal to it, end-to-end encrypted.
//!
//! The key is made here and only travels in the link's `#fragment`, so the
//! server relays bytes it can't read. Frames are AES-256-GCM: a 12-byte
//! nonce, then the sealed `[kind][payload]`.

use std::sync::Arc;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use rand::RngCore;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::commands::accounts::SharedAccountRegistry;
use crate::store::accounts::AccountKind;
use crate::sync::SharedSyncState;

pub const KIND_OUTPUT: u8 = 1;
pub const KIND_SNAPSHOT: u8 = 2;
pub const KIND_RESIZE: u8 = 3;
pub const KIND_META: u8 = 4;
pub const KIND_ENDED: u8 = 5;
pub const KIND_INPUT: u8 = 0x10;

#[derive(Clone)]
pub struct ShareKey(Arc<Aes256Gcm>, [u8; 32]);

impl ShareKey {
    pub fn generate() -> Self {
        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        Self::from_bytes(raw)
    }

    pub fn from_bytes(raw: [u8; 32]) -> Self {
        Self(Arc::new(Aes256Gcm::new(&raw.into())), raw)
    }

    /// For the link: base64url without padding.
    pub fn to_link_part(&self) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.1)
    }

    pub fn seal(&self, kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        let mut plain = Vec::with_capacity(payload.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(payload);
        let sealed = self
            .0
            .encrypt(Nonce::from_slice(&nonce), plain.as_slice())
            .expect("AES-GCM encryption does not fail for in-memory buffers");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        out
    }

    pub fn open(&self, frame: &[u8]) -> Option<(u8, Vec<u8>)> {
        if frame.len() < 12 + 16 + 1 {
            return None;
        }
        let plain = self
            .0
            .decrypt(Nonce::from_slice(&frame[..12]), &frame[12..])
            .ok()?;
        let (kind, rest) = plain.split_first()?;
        Some((*kind, rest.to_vec()))
    }
}

/// A share made on the server.
#[derive(Clone)]
pub struct Created {
    pub id: String,
    /// The link to send: anyone with it can watch (and type, if allowed).
    pub link: String,
    /// Where the app streams to.
    pub host_ws_url: String,
    pub key: ShareKey,
    api_base: String,
    access_token: String,
}

async fn server_credentials(
    sync: &SharedSyncState,
    registry: &SharedAccountRegistry,
) -> Result<(String, String), String> {
    let account = registry
        .lock()
        .active()
        .cloned()
        .filter(|a| a.kind == AccountKind::Selfhost)
        .ok_or_else(|| {
            "Sharing goes through your Azalea server: switch to (or add) an Azalea server account in Accounts.".to_string()
        })?;
    let shared = sync.clone();
    let account_id = account.id.clone();
    tokio::spawn(async move {
        let mut state = shared.lock().await;
        crate::sync::share_credentials(&mut state, &account_id)
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Could not restore the server account session.".to_string())?
}

fn ws_url(api_base: &str, path: &str) -> String {
    let base = api_base.trim_end_matches('/');
    let rest = base
        .strip_prefix("https://")
        .map(|r| format!("wss://{r}"))
        .or_else(|| base.strip_prefix("http://").map(|r| format!("ws://{r}")))
        .unwrap_or_else(|| base.to_string());
    format!("{rest}{path}")
}

pub async fn create(
    sync: &SharedSyncState,
    registry: &SharedAccountRegistry,
) -> Result<Created, String> {
    let (api_base, token) = server_credentials(sync, registry).await?;
    create_at(api_base, token).await
}

/// Creates a share on a given server with an access token.
pub async fn create_at(api_base: String, token: String) -> Result<Created, String> {
    let api_base = api_base.trim_end_matches('/').to_string();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let res = client
        .post(format!("{api_base}/v1/shares"))
        .bearer_auth(&token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(|e| format!("Couldn't reach your Azalea server: {e}"))?;
    let status = res.status();
    let body: serde_json::Value = res.json().await.unwrap_or_default();
    if status.as_u16() == 404 {
        return Err(
            "Your Azalea server is too old for live sharing. Update it, then try again.".into(),
        );
    }
    if !status.is_success() {
        let msg = body
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("the server refused");
        return Err(format!("Couldn't start sharing: {msg}"));
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let host_token = body
        .get("hostToken")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if id.is_empty() || host_token.is_empty() {
        return Err("The server's answer was not understood.".into());
    }
    let key = ShareKey::generate();
    Ok(Created {
        link: format!("{api_base}/s/{id}#k={}", key.to_link_part()),
        host_ws_url: ws_url(
            &api_base,
            &format!("/v1/shares/{id}/host?token={host_token}"),
        ),
        id,
        key,
        api_base,
        access_token: token,
    })
}

/// What the host task reports to the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected,
    /// Viewers now watching. `joined` asks for a fresh screen.
    Viewers {
        count: usize,
        joined: bool,
    },
    /// Decrypted keystrokes from a viewer.
    Input(Vec<u8>),
    /// Lost the server; retrying.
    Reconnecting(String),
    Ended,
}

/// What the app sends to the host task: sealed frames, or a stop.
pub enum Outgoing {
    Frame(Vec<u8>),
    Stop,
}

/// Streams frames to the server until stopped, reconnecting on drops.
pub async fn run_host(
    created: Created,
    mut out_rx: mpsc::Receiver<Outgoing>,
    events: mpsc::UnboundedSender<Event>,
) {
    let key = created.key.clone();
    let mut attempt = 0u32;
    'outer: loop {
        let ws = match tokio_tungstenite::connect_async(created.host_ws_url.as_str()).await {
            Ok((ws, _)) => ws,
            Err(e) => {
                attempt += 1;
                if attempt > 30 {
                    let _ = events.send(Event::Ended);
                    break;
                }
                let _ = events.send(Event::Reconnecting(e.to_string()));
                tokio::time::sleep(Duration::from_secs(u64::from(attempt.min(10)))).await;
                continue;
            }
        };
        attempt = 0;
        let _ = events.send(Event::Connected);
        let (mut sink, mut stream) = ws.split();
        let mut ping = tokio::time::interval(Duration::from_secs(25));
        loop {
            tokio::select! {
                out = out_rx.recv() => match out {
                    Some(Outgoing::Frame(frame)) => {
                        if sink.send(Message::Binary(frame.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Outgoing::Stop) | None => {
                        let _ = sink.send(Message::Binary(key.seal(KIND_ENDED, b"").into())).await;
                        let _ = sink.send(Message::Text("end".into())).await;
                        let _ = sink.close().await;
                        break 'outer;
                    }
                },
                msg = stream.next() => match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some((KIND_INPUT, data)) = key.open(&bytes) {
                            let _ = events.send(Event::Input(data));
                        }
                    }
                    Some(Ok(Message::Text(t))) => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) {
                            let count = v.get("viewers").and_then(|n| n.as_u64()).unwrap_or(0) as usize;
                            let kind = v.get("t").and_then(|k| k.as_str()).unwrap_or("");
                            let joined = matches!(kind, "joined" | "resync");
                            let _ = events.send(Event::Viewers { count, joined });
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = events.send(Event::Reconnecting("connection lost".into()));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    // Tell the server to forget it (also ends it if the socket was down).
    let _ = reqwest::Client::new()
        .delete(format!("{}/v1/shares/{}", created.api_base, created.id))
        .bearer_auth(&created.access_token)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let _ = events.send(Event::Ended);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let key = ShareKey::generate();
        let frame = key.seal(KIND_OUTPUT, b"hello");
        assert_eq!(key.open(&frame), Some((KIND_OUTPUT, b"hello".to_vec())));
        // Another key can't read it; tampering is caught.
        assert_eq!(ShareKey::generate().open(&frame), None);
        let mut bad = frame.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert_eq!(key.open(&bad), None);
        assert_eq!(key.to_link_part().len(), 43);
    }

    #[test]
    fn every_frame_gets_a_fresh_nonce() {
        let key = ShareKey::generate();
        let a = key.seal(KIND_OUTPUT, b"same");
        let b = key.seal(KIND_OUTPUT, b"same");
        assert_ne!(a[..12], b[..12]);
        assert_ne!(a, b);
    }

    #[test]
    fn short_or_empty_frames_are_refused() {
        let key = ShareKey::generate();
        assert_eq!(key.open(&[]), None);
        assert_eq!(key.open(&[0u8; 28]), None);
        // An empty payload still carries its kind byte.
        let frame = key.seal(KIND_ENDED, b"");
        assert_eq!(key.open(&frame), Some((KIND_ENDED, Vec::new())));
    }

    #[test]
    fn link_part_holds_the_key() {
        use base64::Engine;
        let key = ShareKey::generate();
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(key.to_link_part())
            .unwrap();
        let again = ShareKey::from_bytes(raw.try_into().unwrap());
        let frame = key.seal(KIND_INPUT, b"ls\r");
        assert_eq!(again.open(&frame), Some((KIND_INPUT, b"ls\r".to_vec())));
    }

    #[test]
    fn ws_urls() {
        assert_eq!(
            ws_url("https://a.example/api", "/v1/x"),
            "wss://a.example/api/v1/x"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:9482/", "/v1/x"),
            "ws://127.0.0.1:9482/v1/x"
        );
    }
}
