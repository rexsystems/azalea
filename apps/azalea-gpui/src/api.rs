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
