//! What a session tells the app: log lines, status changes and output.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::host::AppHandle;
use crate::models::{ConnectionLogEvent, TerminalOutputEvent, TerminalStatusEvent};
use crate::sessions::trouble::Trouble;

tokio::task_local! {
    /// Whether the connection attempt this task runs is still the one its tab
    /// shows. Closing the tab or reconnecting clears it, and from then on the
    /// old attempt keeps quiet instead of failing the new one.
    pub(super) static CURRENT: Arc<AtomicBool>;
}

/// The running attempt was closed or replaced by a newer one.
pub(super) fn stale() -> bool {
    CURRENT
        .try_with(|current| !current.load(Ordering::SeqCst))
        .unwrap_or(false)
}

pub(super) fn emit_output(app: &AppHandle, session_id: &str, data: &[u8]) {
    if stale() {
        return;
    }
    crate::recording::on_output(session_id, data);
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data);
    let _ = app.emit(
        "terminal-output",
        TerminalOutputEvent {
            session_id: session_id.to_string(),
            data: encoded,
        },
    );
}

pub(super) fn emit_log(app: &AppHandle, session_id: &str, message: &str) {
    if stale() {
        return;
    }
    let _ = app.emit(
        "connection-log",
        ConnectionLogEvent {
            session_id: session_id.to_string(),
            message: message.to_string(),
        },
    );
}

pub(super) fn emit_status(app: &AppHandle, session_id: &str, status: &str) {
    send_status(app, session_id, status, None, None);
}

pub(super) fn emit_error(app: &AppHandle, session_id: &str, error: String, why: Option<Trouble>) {
    send_status(app, session_id, "error", Some(error), why);
}

fn send_status(
    app: &AppHandle,
    session_id: &str,
    status: &str,
    error: Option<String>,
    trouble: Option<Trouble>,
) {
    if stale() {
        return;
    }
    let _ = app.emit(
        "terminal-status",
        TerminalStatusEvent {
            session_id: session_id.to_string(),
            status: status.to_string(),
            error,
            trouble,
        },
    );
}
