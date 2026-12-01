//! Online status for host lists: a plain TCP connect to the SSH port, no
//! handshake and no credentials, so it cannot trigger host key prompts.

use std::time::{Duration, Instant};

use futures_util::{stream, StreamExt};
use serde::Serialize;

use crate::store::SharedDatabase;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const CONCURRENCY: usize = 16;
const MAX_HOSTS: usize = 500;

#[derive(Serialize)]
pub struct HostProbe {
    pub host_id: String,
    pub online: bool,
    pub latency_ms: Option<u64>,
    /// True when the result is for the first jump host, since the target is
    /// only reachable through it.
    pub via_jump: bool,
}

#[tauri::command]
pub async fn probe_hosts(
    db: tauri::State<'_, SharedDatabase>,
    host_ids: Vec<String>,
) -> Result<Vec<HostProbe>, String> {
    let db = db.inner().clone();
    let targets: Vec<(String, String, u16, bool)> = host_ids
        .into_iter()
        .take(MAX_HOSTS)
        .filter_map(|id| {
            let host = db.lock().get_host(&id).ok().flatten()?;
            let route = crate::sessions::connect::resolve_route(&db, &host).ok()?;
            let first = route.first()?;
            Some((
                id,
                first.hostname.clone(),
                first.port as u16,
                route.len() > 1,
            ))
        })
        .collect();

    let results = stream::iter(targets.into_iter().map(
        |(host_id, hostname, port, via_jump)| async move {
            let started = Instant::now();
            let reached = tokio::time::timeout(
                PROBE_TIMEOUT,
                tokio::net::TcpStream::connect((hostname.as_str(), port)),
            )
            .await;
            let online = matches!(reached, Ok(Ok(_)));
            HostProbe {
                host_id,
                online,
                latency_ms: online.then(|| started.elapsed().as_millis() as u64),
                via_jump,
            }
        },
    ))
    .buffer_unordered(CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    Ok(results)
}
