use uuid::Uuid;

use crate::models::{CreatePortForwardInput, ForwardKind, PortForward, PortForwardStatus};
use crate::sessions::{start_port_forward, SharedSshSessionManager};
use crate::store::SharedDatabase;

pub fn list_port_forwards(
    db: crate::host::State<'_, SharedDatabase>,
    host_id: Option<String>,
) -> Result<Vec<PortForward>, String> {
    db.lock()
        .list_port_forwards(host_id.as_deref())
        .map_err(|err| err.to_string())
}

pub fn create_port_forward(
    db: crate::host::State<'_, SharedDatabase>,
    input: CreatePortForwardInput,
) -> Result<PortForward, String> {
    let forward = validate_forward(PortForward {
        id: Uuid::new_v4().to_string(),
        host_id: input.host_id,
        label: input.label,
        local_port: input.local_port,
        remote_host: input.remote_host,
        remote_port: input.remote_port,
        created_at: chrono::Utc::now().timestamp(),
        kind: input.kind,
    })?;
    db.lock()
        .insert_port_forward(&forward)
        .map_err(|err| err.to_string())?;
    Ok(forward)
}

fn valid_port(port: i64) -> bool {
    (1..=65535).contains(&port)
}

/// Checks the fields each kind uses and clears the ones it ignores.
fn validate_forward(mut forward: PortForward) -> Result<PortForward, String> {
    let kind = ForwardKind::parse(&forward.kind);
    forward.kind = kind.as_str().to_string();
    forward.label = forward.label.trim().chars().take(80).collect();
    forward.remote_host = forward.remote_host.trim().to_string();
    let host_ok = |h: &str| {
        !h.is_empty() && h.len() <= 255 && !h.chars().any(|c| c.is_control() || c.is_whitespace())
    };
    match kind {
        ForwardKind::Local | ForwardKind::Remote => {
            if !valid_port(forward.local_port) || !valid_port(forward.remote_port) {
                return Err("Ports must be between 1 and 65535.".into());
            }
            if forward.remote_host.is_empty() {
                forward.remote_host = "localhost".into();
            }
            if !host_ok(&forward.remote_host) {
                return Err("The host name is not valid.".into());
            }
        }
        ForwardKind::Dynamic => {
            if !valid_port(forward.local_port) {
                return Err("The SOCKS port must be between 1 and 65535.".into());
            }
            forward.remote_host = String::new();
            forward.remote_port = 0;
        }
    }
    if forward.label.is_empty() {
        forward.label = forward.describe();
    }
    Ok(forward)
}

pub fn delete_port_forward(
    db: crate::host::State<'_, SharedDatabase>,
    id: String,
) -> Result<(), String> {
    db.lock()
        .delete_port_forward(&id)
        .map_err(|err| err.to_string())
}

pub async fn start_forward(
    app: crate::host::AppHandle,
    db: crate::host::State<'_, SharedDatabase>,
    sessions: crate::host::State<'_, SharedSshSessionManager>,
    session_id: String,
    forward_id: String,
) -> Result<PortForwardStatus, String> {
    let forward = {
        let db = db.lock();
        db.list_port_forwards(None)
            .map_err(|err| err.to_string())?
            .into_iter()
            .find(|f| f.id == forward_id)
            .ok_or_else(|| "Forward rule not found".to_string())?
    };

    start_port_forward(app, sessions.inner(), &session_id, forward)
        .await
        .map_err(|err| err.to_string())?;

    sessions
        .lock()
        .await
        .active_forwards(&session_id)
        .into_iter()
        .find(|s| s.forward_id == forward_id)
        .ok_or_else(|| "Forward started but status missing".to_string())
}

pub async fn stop_forward(
    app: crate::host::AppHandle,
    sessions: crate::host::State<'_, SharedSshSessionManager>,
    session_id: String,
    forward_id: String,
) -> Result<(), String> {
    if let Some(status) = sessions.lock().await.stop_forward(&session_id, &forward_id) {
        let _ = app.emit("port-forward-status", status);
    }
    Ok(())
}

pub async fn list_active_forwards(
    sessions: crate::host::State<'_, SharedSshSessionManager>,
    session_id: String,
) -> Result<Vec<PortForwardStatus>, String> {
    Ok(sessions.lock().await.active_forwards(&session_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fwd(kind: &str, local: i64, host: &str, remote: i64) -> PortForward {
        PortForward {
            id: "f".into(),
            host_id: "h".into(),
            label: String::new(),
            local_port: local,
            remote_host: host.into(),
            remote_port: remote,
            created_at: 0,
            kind: kind.into(),
        }
    }

    #[test]
    fn each_kind_checks_its_own_fields() {
        let local = validate_forward(fwd("local", 8080, " db ", 5432)).unwrap();
        assert_eq!(local.remote_host, "db");
        assert_eq!(local.label, "127.0.0.1:8080 → db:5432");

        let remote = validate_forward(fwd("remote", 3000, "", 9000)).unwrap();
        assert_eq!(remote.remote_host, "localhost");
        assert_eq!(remote.label, "server:9000 → localhost:3000");

        let socks = validate_forward(fwd("dynamic", 1080, "ignored", 7)).unwrap();
        assert_eq!((socks.remote_host.as_str(), socks.remote_port), ("", 0));
        assert_eq!(socks.label, "SOCKS on 127.0.0.1:1080");

        let unknown = validate_forward(fwd("weird", 1, "h", 2)).unwrap();
        assert_eq!(unknown.kind, "local");

        assert!(validate_forward(fwd("local", 0, "h", 1)).is_err());
        assert!(validate_forward(fwd("remote", 1, "h", 70000)).is_err());
        assert!(validate_forward(fwd("dynamic", 0, "", 0)).is_err());
        assert!(validate_forward(fwd("local", 1, "a b", 2)).is_err());
    }
}
