use uuid::Uuid;

use crate::models::{CreatePortForwardInput, PortForward, PortForwardStatus};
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
    let forward = PortForward {
        id: Uuid::new_v4().to_string(),
        host_id: input.host_id,
        label: input.label,
        local_port: input.local_port,
        remote_host: input.remote_host,
        remote_port: input.remote_port,
        created_at: chrono::Utc::now().timestamp(),
    };
    db.lock()
        .insert_port_forward(&forward)
        .map_err(|err| err.to_string())?;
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
