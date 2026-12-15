//! Live terminal sharing: a relay between one Azalea app (the host) and the
//! people it sent a link to (viewers, in a browser).
//!
//! End-to-end encrypted: the app encrypts every frame with a key that only
//! lives in the link's `#fragment`, which browsers never send to a server.
//! This relay sees opaque bytes, frame sizes and viewer counts, nothing
//! else. Shares live in memory and end when the host stops, goes away for
//! a few minutes, or after a day.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc};

use super::extractors::AuthUser;
use crate::auth::{hash_token, random_token};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// One frame from the host (already encrypted by the app).
const MAX_FRAME: usize = 1024 * 1024;
const MAX_VIEWERS: usize = 25;
const MAX_SHARES_PER_USER: usize = 5;
/// A share whose host is gone this long ends.
const HOST_GRACE: Duration = Duration::from_secs(5 * 60);
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// What reaches the host besides viewers' (encrypted) input.
enum ToHost {
    Input(Vec<u8>),
    /// Presence: {"t":"joined"|"left"|"resync","viewers":n}.
    Event(String),
}

struct Share {
    owner: String,
    host_token_hash: String,
    created: Instant,
    to_viewers: broadcast::Sender<Vec<u8>>,
    to_host: mpsc::Sender<ToHost>,
    host_rx: Mutex<Option<mpsc::Receiver<ToHost>>>,
    viewers: AtomicUsize,
    /// When the host last left (None while connected).
    host_gone_since: Mutex<Option<Instant>>,
    /// Closes every viewer when the share ends.
    ended: tokio::sync::watch::Sender<bool>,
}

type Shares = Mutex<HashMap<String, Arc<Share>>>;

fn shares() -> &'static Shares {
    static SHARES: OnceLock<Shares> = OnceLock::new();
    SHARES.get_or_init(|| {
        // The sweeper ends abandoned shares.
        tokio::spawn(async {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                sweep();
            }
        });
        Mutex::new(HashMap::new())
    })
}

fn sweep() {
    let mut map = shares().lock();
    map.retain(|_, s| {
        let host_gone = s
            .host_gone_since
            .lock()
            .is_some_and(|t| t.elapsed() > HOST_GRACE);
        let keep = !host_gone && s.created.elapsed() < MAX_AGE;
        if !keep {
            let _ = s.ended.send(true);
        }
        keep
    });
}

fn get_share(id: &str) -> Option<Arc<Share>> {
    shares().lock().get(id).cloned()
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/shares", post(create_share))
        .route("/v1/shares/{id}", delete(end_share))
        .route("/v1/shares/{id}/host", get(host_ws))
        .route("/v1/shares/{id}/view", get(view_ws))
        .route("/s/{id}", get(viewer_page))
        .route("/s/assets/xterm.js", get(xterm_js))
        .route("/s/assets/xterm.css", get(xterm_css))
}

async fn create_share(AuthUser(claims): AuthUser) -> ApiResult<Json<Value>> {
    let mut map = shares().lock();
    let mine = map.values().filter(|s| s.owner == claims.sub).count();
    if mine >= MAX_SHARES_PER_USER {
        return Err(ApiError::Conflict(format!(
            "You can share up to {MAX_SHARES_PER_USER} sessions at once. Stop one first."
        )));
    }
    // 128 bits: unguessable, and still useless without the key in the link.
    let id = random_token()[..32].to_string();
    let host_token = random_token();
    let (to_viewers, _) = broadcast::channel(512);
    let (to_host, host_rx) = mpsc::channel(256);
    let (ended, _) = tokio::sync::watch::channel(false);
    map.insert(
        id.clone(),
        Arc::new(Share {
            owner: claims.sub,
            host_token_hash: hash_token(&host_token),
            created: Instant::now(),
            to_viewers,
            to_host,
            host_rx: Mutex::new(Some(host_rx)),
            viewers: AtomicUsize::new(0),
            host_gone_since: Mutex::new(Some(Instant::now())),
            ended,
        }),
    );
    Ok(Json(json!({ "id": id, "hostToken": host_token })))
}

async fn end_share(AuthUser(claims): AuthUser, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let mut map = shares().lock();
    match map.get(&id) {
        Some(s) if s.owner == claims.sub => {
            let _ = s.ended.send(true);
            map.remove(&id);
            Ok(StatusCode::NO_CONTENT)
        }
        _ => Err(ApiError::NotFound("share not found".into())),
    }
}

#[derive(Deserialize)]
struct HostQuery {
    token: String,
}

async fn host_ws(
    Path(id): Path<String>,
    Query(q): Query<HostQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(share) = get_share(&id) else {
        return (StatusCode::NOT_FOUND, "share not found").into_response();
    };
    if !constant_time_eq(
        hash_token(&q.token).as_bytes(),
        share.host_token_hash.as_bytes(),
    ) {
        return (StatusCode::FORBIDDEN, "wrong host token").into_response();
    }
    let Some(rx) = share.host_rx.lock().take() else {
        return (StatusCode::CONFLICT, "the host is already connected").into_response();
    };
    ws.max_message_size(MAX_FRAME)
        .on_upgrade(move |socket| run_host(share, rx, socket))
}

async fn run_host(share: Arc<Share>, mut rx: mpsc::Receiver<ToHost>, socket: WebSocket) {
    *share.host_gone_since.lock() = None;
    let (mut sink, mut stream) = socket.split();
    let mut ended = share.ended.subscribe();
    // Tell the host who's already watching.
    let n = share.viewers.load(Ordering::SeqCst);
    let _ = sink
        .send(Message::Text(
            json!({"t": "hello", "viewers": n}).to_string().into(),
        ))
        .await;
    loop {
        tokio::select! {
            msg = stream.next() => match msg {
                Some(Ok(Message::Binary(bytes))) => {
                    // Nobody watching is fine: the frame just goes nowhere.
                    let _ = share.to_viewers.send(bytes.to_vec());
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = sink.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Text(t))) if t.as_str() == "end" => {
                    let _ = share.ended.send(true);
                    break;
                }
                Some(Ok(_)) => {}
                _ => break,
            },
            out = rx.recv() => match out {
                Some(ToHost::Input(bytes)) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Some(ToHost::Event(text)) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = ended.changed() => break,
        }
    }
    if *share.ended.borrow() {
        shares().lock().retain(|_, s| !Arc::ptr_eq(s, &share));
        return;
    }
    // Back in the drawer for a reconnect.
    *share.host_rx.lock() = Some(rx);
    *share.host_gone_since.lock() = Some(Instant::now());
}

async fn view_ws(Path(id): Path<String>, ws: WebSocketUpgrade) -> Response {
    let Some(share) = get_share(&id) else {
        return (StatusCode::NOT_FOUND, "share not found").into_response();
    };
    if share.viewers.load(Ordering::SeqCst) >= MAX_VIEWERS {
        return (StatusCode::TOO_MANY_REQUESTS, "too many viewers").into_response();
    }
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| run_viewer(share, socket))
}

fn presence(share: &Share, kind: &str) {
    let n = share.viewers.load(Ordering::SeqCst);
    let _ = share
        .to_host
        .try_send(ToHost::Event(json!({"t": kind, "viewers": n}).to_string()));
}

async fn run_viewer(share: Arc<Share>, socket: WebSocket) {
    let mut frames = share.to_viewers.subscribe();
    share.viewers.fetch_add(1, Ordering::SeqCst);
    // The host answers with the current screen.
    presence(&share, "joined");
    let (mut sink, mut stream) = socket.split();
    let mut ended = share.ended.subscribe();
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Ok(bytes) => {
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // Fell behind: ask the host for a fresh screen.
                    presence(&share, "resync");
                }
                Err(_) => break,
            },
            msg = stream.next() => match msg {
                Some(Ok(Message::Binary(bytes))) => {
                    // Encrypted input; the host drops it unless it allowed typing.
                    let _ = share.to_host.try_send(ToHost::Input(bytes.to_vec()));
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = sink.send(Message::Pong(p)).await;
                }
                Some(Ok(_)) => {}
                _ => break,
            },
            _ = ended.changed() => {
                let _ = sink.send(Message::Text(json!({"t": "ended"}).to_string().into())).await;
                break;
            }
        }
    }
    share.viewers.fetch_sub(1, Ordering::SeqCst);
    presence(&share, "left");
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

const PAGE: &str = include_str!("share_page/index.html");

async fn viewer_page(Path(id): Path<String>) -> Response {
    if !id.chars().all(|c| c.is_ascii_hexdigit()) || id.len() != 32 {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                // Nothing from other sites: the key sits in this page's address.
                "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'self' ws: wss:; font-src data:; img-src data:; base-uri 'none'; frame-ancestors 'none'",
            ),
        ],
        PAGE,
    )
        .into_response()
}

// xterm.js, served from here so the viewer page loads nothing from other
// sites (a script from elsewhere could read the key in the address).
async fn xterm_js() -> Response {
    asset(
        "text/javascript; charset=utf-8",
        include_str!("share_page/xterm.js"),
    )
}

async fn xterm_css() -> Response {
    asset(
        "text/css; charset=utf-8",
        include_str!("share_page/xterm.css"),
    )
}

fn asset(kind: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
