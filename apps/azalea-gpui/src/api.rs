//! lib/api.ts: calls into the backend in `azalea-core`, by command name.
//!
//! Quick database reads run in place; anything that talks to the network or
//! a session is `async` and should go through [`crate::bridge::run`].

use azalea_core::commands as c;
use azalea_core::host::AppHandle;
pub use azalea_core::models::*;
pub use azalea_core::store::accounts::{AccountKind, AccountRecord};
pub use azalea_core::sync::SyncStatus;

use azalea_core::commands::accounts::SharedAccountRegistry;
use azalea_core::sessions::local::SharedLocalTerminalManager;
use azalea_core::sessions::manager::SharedSshSessionManager;
use azalea_core::store::SharedDatabase;
use azalea_core::sync::SharedSyncState;

pub type R<T> = Result<T, String>;

fn db(app: &AppHandle) -> azalea_core::host::State<'static, SharedDatabase> {
    app.state::<SharedDatabase>()
}
fn reg(app: &AppHandle) -> azalea_core::host::State<'static, SharedAccountRegistry> {
    app.state::<SharedAccountRegistry>()
}
fn sync(app: &AppHandle) -> azalea_core::host::State<'static, SharedSyncState> {
    app.state::<SharedSyncState>()
}
fn sessions(app: &AppHandle) -> azalea_core::host::State<'static, SharedSshSessionManager> {
    app.state::<SharedSshSessionManager>()
}
fn locals(app: &AppHandle) -> azalea_core::host::State<'static, SharedLocalTerminalManager> {
    app.state::<SharedLocalTerminalManager>()
}

/// Local terminal sessions use ids starting with `local-`.
pub fn is_local_session(id: &str) -> bool {
    id.starts_with("local-")
}

// ---------- hosts / groups / keys / snippets ----------

pub fn list_hosts(app: &AppHandle) -> R<Vec<Host>> {
    c::hosts::list_hosts(db(app))
}
pub fn create_host(app: &AppHandle, input: CreateHostInput) -> R<Host> {
    c::hosts::create_host(db(app), input)
}
pub fn update_host(app: &AppHandle, id: String, input: UpdateHostInput) -> R<Host> {
    c::hosts::update_host(db(app), id, input)
}
pub fn delete_host(app: &AppHandle, id: String) -> R<()> {
    c::hosts::delete_host(db(app), id)
}
pub fn host_has_password(id: String) -> R<bool> {
    c::hosts::host_has_password(id)
}
pub fn list_groups(app: &AppHandle) -> R<Vec<HostGroup>> {
    c::groups::list_groups(db(app))
}
pub fn list_keys(app: &AppHandle) -> R<Vec<SshKeyRecord>> {
    c::keys::list_keys(db(app))
}
pub fn private_key_present(id: String) -> R<bool> {
    c::keys::private_key_present(id)
}
pub fn list_snippets(app: &AppHandle) -> R<Vec<Snippet>> {
    c::snippets::list_snippets(db(app))
}

// ---------- accounts / sync ----------

pub fn list_accounts(app: &AppHandle) -> R<Vec<AccountRecord>> {
    c::accounts::list_accounts(reg(app))
}
pub fn active_account(app: &AppHandle) -> R<Option<AccountRecord>> {
    c::accounts::active_account(reg(app))
}
pub fn accounts_onboarded(app: &AppHandle) -> R<bool> {
    c::accounts::accounts_onboarded(reg(app))
}
pub fn set_accounts_onboarded(app: &AppHandle, onboarded: bool) -> R<()> {
    c::accounts::set_accounts_onboarded(reg(app), onboarded)
}
pub async fn sync_status(app: &AppHandle) -> R<SyncStatus> {
    c::sync::sync_status(sync(app), db(app)).await
}

// ---------- terminals ----------

pub async fn write_terminal(app: &AppHandle, session_id: String, data: String) -> R<()> {
    if is_local_session(&session_id) {
        c::local_terminal::write_local_terminal(locals(app), session_id, data)
    } else {
        c::ssh::write_terminal(sessions(app), TerminalWriteInput { session_id, data }).await
    }
}

pub async fn resize_terminal(app: &AppHandle, session_id: String, cols: u32, rows: u32) -> R<()> {
    if is_local_session(&session_id) {
        c::local_terminal::resize_local_terminal(locals(app), session_id, cols as u16, rows as u16)
    } else {
        c::ssh::resize_terminal(sessions(app), TerminalResizeInput { session_id, cols, rows }).await
    }
}

// ---------- groups / hosts extras ----------

pub fn create_group(app: &AppHandle, name: String) -> R<HostGroup> {
    c::groups::create_group(db(app), CreateGroupInput { name })
}
pub fn update_group(app: &AppHandle, id: String, name: String) -> R<HostGroup> {
    c::groups::update_group(db(app), id, UpdateGroupInput { name })
}
pub fn delete_group(app: &AppHandle, id: String) -> R<()> {
    c::groups::delete_group(db(app), id)
}
pub fn move_host_to_group(app: &AppHandle, host_id: String, group_id: Option<String>) -> R<()> {
    c::groups::move_host_to_group(db(app), MoveHostInput { host_id, group_id })
}
pub fn wake_on_lan(mac_address: String, broadcast: Option<String>) -> R<()> {
    c::wol::wake_on_lan(WakeOnLanInput { mac_address, broadcast })
}
pub async fn probe_hosts(app: &AppHandle, host_ids: Vec<String>) -> R<Vec<c::probe::HostProbe>> {
    c::probe::probe_hosts(db(app), host_ids).await
}

// ---------- ssh sessions ----------

pub async fn prepare_ssh(app: &AppHandle, host_id: String) -> R<String> {
    c::ssh::prepare_ssh(db(app), sessions(app), host_id).await
}
pub async fn start_ssh(app: &AppHandle, session_id: String, cols: u32, rows: u32) -> R<()> {
    c::ssh::start_ssh(app.clone(), db(app), sessions(app), ConnectInput { host_id: session_id, cols, rows }).await
}
pub async fn reconnect_ssh(app: &AppHandle, session_id: String, cols: u32, rows: u32) -> R<()> {
    c::ssh::reconnect_ssh(app.clone(), db(app), sessions(app), ReconnectInput { session_id, cols, rows }).await
}
pub async fn disconnect_ssh(app: &AppHandle, session_id: String) -> R<()> {
    c::ssh::disconnect_ssh(sessions(app), session_id).await
}
pub async fn disconnect_all_ssh(app: &AppHandle) -> R<()> {
    c::ssh::disconnect_all_ssh(sessions(app)).await
}
pub fn create_local_session_id() -> String {
    format!("local-{}", uuid::Uuid::new_v4())
}
pub fn start_local_terminal(app: &AppHandle, session_id: String, cols: u16, rows: u16) -> R<()> {
    c::local_terminal::start_local_terminal(app.clone(), locals(app), session_id, cols, rows)
}
pub fn close_local_terminal(app: &AppHandle, session_id: String) -> R<()> {
    c::local_terminal::close_local_terminal(locals(app), session_id)
}
pub fn close_all_local_terminals(app: &AppHandle) -> R<()> {
    c::local_terminal::close_all_local_terminals(locals(app))
}
pub fn trust_host_key(app: &AppHandle, session_id: String) -> R<()> {
    c::known_hosts::trust_host_key(db(app), TrustHostKeyInput { session_id })
}
pub fn respond_host_key(session_id: String, accept: bool) -> R<()> {
    c::known_hosts::respond_host_key(session_id, accept)
}
pub fn respond_auth_prompt(session_id: String, answers: Option<Vec<String>>) -> R<()> {
    c::known_hosts::respond_auth_prompt(session_id, answers)
}

pub async fn log_session_command(app: &AppHandle, session_id: String, command: String, source: String) -> R<()> {
    azalea_core::activity::log_session_command(db(app), sessions(app), session_id, command, source).await
}
