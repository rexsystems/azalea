//! Online status for host lists: a plain TCP connect to the SSH port, no
//! handshake and no credentials, so it cannot trigger host key prompts.

use std::collections::HashMap;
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

pub async fn probe_hosts(
    db: crate::host::State<'_, SharedDatabase>,
    host_ids: Vec<String>,
) -> Result<Vec<HostProbe>, String> {
    let db = db.inner().clone();
    // One knock per door: hosts behind the same jump host share its answer.
    // Servers count connections that don't sign in, and turn everyone away
    // for a while when there are many.
    let mut doors: HashMap<(String, u16), Vec<(String, bool)>> = HashMap::new();
    for id in host_ids.into_iter().take(MAX_HOSTS) {
        let Some(host) = db.lock().get_host(&id).ok().flatten() else {
            continue;
        };
        let Ok(route) = crate::sessions::connect::resolve_route(&db, &host) else {
            continue;
        };
        if let Some(first) = route.first() {
            doors
                .entry((first.hostname.clone(), first.port as u16))
                .or_default()
                .push((id, route.len() > 1));
        }
    }

    let results = stream::iter(
        doors
            .into_iter()
            .map(|((hostname, port), hosts)| async move {
                let started = Instant::now();
                let reached = tokio::time::timeout(
                    PROBE_TIMEOUT,
                    crate::sessions::dial::dial(&hostname, port),
                )
                .await;
                let online = matches!(reached, Ok(Ok(_)));
                let latency_ms = online.then(|| started.elapsed().as_millis() as u64);
                hosts
                    .into_iter()
                    .map(|(host_id, via_jump)| HostProbe {
                        host_id,
                        online,
                        latency_ms,
                        via_jump,
                    })
                    .collect::<Vec<_>>()
            }),
    )
    .buffer_unordered(CONCURRENCY)
    .concat()
    .await;
    Ok(results)
}
