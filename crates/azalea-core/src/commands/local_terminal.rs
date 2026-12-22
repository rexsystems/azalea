use base64::Engine;

use crate::sessions::{local, SharedLocalTerminalManager};

pub fn start_local_terminal(
    app: crate::host::AppHandle,
    manager: crate::host::State<'_, SharedLocalTerminalManager>,
    session_id: String,
    cols: u16,
    rows: u16,
    shell: Option<String>,
) -> Result<(), String> {
    local::start_local_terminal(app, manager.inner().clone(), session_id, cols, rows, shell)
        .map_err(|err| err.to_string())
}

/// The shells the local terminal can start, the default first.
pub fn list_local_shells() -> Vec<local::LocalShell> {
    local::available_local_shells()
}

pub fn write_local_terminal(
    manager: crate::host::State<'_, SharedLocalTerminalManager>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|err| err.to_string())?;
    manager
        .lock()
        .write(&session_id, &bytes)
        .map_err(|err| err.to_string())
}

pub fn resize_local_terminal(
    manager: crate::host::State<'_, SharedLocalTerminalManager>,
    session_id: String,
    cols: u16,
    rows: u16,
    px_w: u16,
    px_h: u16,
) -> Result<(), String> {
    manager
        .lock()
        .resize(&session_id, cols, rows, px_w, px_h)
        .map_err(|err| err.to_string())
}

pub fn close_local_terminal(
    manager: crate::host::State<'_, SharedLocalTerminalManager>,
    session_id: String,
) -> Result<(), String> {
    manager.lock().close(&session_id);
    Ok(())
}

pub fn close_all_local_terminals(
    manager: crate::host::State<'_, SharedLocalTerminalManager>,
) -> Result<(), String> {
    manager.lock().close_all();
    Ok(())
}
