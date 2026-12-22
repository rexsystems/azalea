use crate::models::TrustHostKeyInput;
use crate::sessions::{resolve_host_key_prompt, take_pending_mismatch};
use crate::store::SharedDatabase;

/// Trusts the key that was reported for this session's mismatch. The key
/// material comes from the handshake, never from the caller.
pub fn trust_host_key(
    db: crate::host::State<'_, SharedDatabase>,
    input: TrustHostKeyInput,
) -> Result<(), String> {
    let record = take_pending_mismatch(&input.session_id)
        .ok_or_else(|| "No host key change is pending for this session.".to_string())?;

    db.lock()
        .upsert_known_host(&record)
        .map_err(|err| err.to_string())
}

/// The server keys Azalea has trusted, by host and port.
pub fn list_known_hosts(
    db: crate::host::State<'_, SharedDatabase>,
) -> Result<Vec<crate::models::KnownHostRecord>, String> {
    db.lock().list_known_hosts().map_err(|err| err.to_string())
}

/// Forgets one server key; the next connection to it asks again.
pub fn forget_known_host(
    db: crate::host::State<'_, SharedDatabase>,
    hostname: String,
    port: i64,
) -> Result<bool, String> {
    db.lock()
        .delete_known_host(&hostname, port)
        .map_err(|err| err.to_string())
}

/// Answers the prompt shown the first time a server key is seen.
pub fn respond_host_key(session_id: String, accept: bool) -> Result<(), String> {
    if resolve_host_key_prompt(&session_id, accept) {
        Ok(())
    } else {
        Err("No host key prompt is pending for this session.".to_string())
    }
}

/// Answers a keyboard-interactive (2FA) prompt. `None` cancels the sign-in.
pub fn respond_auth_prompt(session_id: String, answers: Option<Vec<String>>) -> Result<(), String> {
    if crate::sessions::resolve_auth_prompt(&session_id, answers) {
        Ok(())
    } else {
        Err("No sign-in prompt is pending for this session.".to_string())
    }
}
