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
pub fn list_activity(app: &AppHandle, query: ActivityQuery) -> R<Vec<ActivityEntry>> {
    azalea_core::activity::list_activity(db(app), query)
}
pub fn clear_activity(app: &AppHandle) -> R<()> {
    azalea_core::activity::clear_activity(db(app))
}
pub fn list_port_forwards(app: &AppHandle, host_id: String) -> R<Vec<PortForward>> {
    c::forwards::list_port_forwards(db(app), Some(host_id))
}
pub fn create_port_forward(app: &AppHandle, input: CreatePortForwardInput) -> R<PortForward> {
    c::forwards::create_port_forward(db(app), input)
}
pub fn delete_port_forward(app: &AppHandle, id: String) -> R<()> {
    c::forwards::delete_port_forward(db(app), id)
}
pub async fn start_forward(
    app: &AppHandle,
    session_id: String,
    forward_id: String,
) -> R<PortForwardStatus> {
    c::forwards::start_forward(app.clone(), db(app), sessions(app), session_id, forward_id).await
}
pub async fn stop_forward(app: &AppHandle, session_id: String, forward_id: String) -> R<()> {
    c::forwards::stop_forward(app.clone(), sessions(app), session_id, forward_id).await
}
pub async fn list_active_forwards(
    app: &AppHandle,
    session_id: String,
) -> R<Vec<PortForwardStatus>> {
    c::forwards::list_active_forwards(sessions(app), session_id).await
}
// ---------- batch commands ----------

pub use azalea_core::sessions::batch::BatchEvent;

/// run_batch_command: events arrive on `on_event` until the batch completes.
pub async fn run_batch_command(
    app: &AppHandle,
    batch_id: String,
    host_ids: Vec<String>,
    command: String,
    timeout_seconds: Option<u64>,
    on_event: impl Fn(BatchEvent) + Send + Sync + 'static,
) -> R<()> {
    azalea_core::sessions::batch::run_batch_command(
        db(app),
        batch_id,
        host_ids,
        command,
        timeout_seconds,
        azalea_core::host::ipc::Channel::new(on_event),
    )
    .await
}
pub fn cancel_batch_command(batch_id: String) -> R<()> {
    azalea_core::sessions::batch::cancel_batch_command(batch_id)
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
static BROWSER_LOGIN_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static BROWSER_LOGIN_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// `isBrowserLoginPending()`: true while a browser sign-in waits for its callback.
pub fn is_browser_login_pending() -> bool {
    BROWSER_LOGIN_PENDING.load(std::sync::atomic::Ordering::SeqCst)
}

pub async fn sync_browser_login(app: &AppHandle) -> R<()> {
    use std::sync::atomic::Ordering;
    let generation = BROWSER_LOGIN_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    BROWSER_LOGIN_PENDING.store(true, Ordering::SeqCst);
    let result = c::sync::sync_browser_login(
        app.clone(),
        sync(app),
        reg(app),
        app.state::<c::sync::BrowserLoginState>(),
    )
    .await;
    if BROWSER_LOGIN_GENERATION.load(Ordering::SeqCst) == generation {
        BROWSER_LOGIN_PENDING.store(false, Ordering::SeqCst);
    }
    result
}
pub fn sync_cancel_browser_login(app: &AppHandle) {
    c::sync::sync_cancel_browser_login(app.state::<c::sync::BrowserLoginState>())
}
pub fn sync_submit_browser_login_code(app: &AppHandle, code: String) -> R<()> {
    c::sync::sync_submit_browser_login_code(app.state::<c::sync::BrowserLoginState>(), code)
}
pub async fn reauth_personal_cloud(app: &AppHandle) -> R<()> {
    c::accounts::reauth_personal_cloud(app.clone(), reg(app), sync(app)).await
}
pub async fn sync_status(app: &AppHandle) -> R<SyncStatus> {
    c::sync::sync_status(sync(app), db(app)).await
}

// ---------- terminals ----------

// ---------- session recordings ----------

pub use azalea_core::recording::{Cast, RecordingInfo};

/// Starts recording a session into a new asciicast file; returns its path.
pub fn start_recording(
    app: &AppHandle,
    session_id: &str,
    title: &str,
    cols: u32,
    rows: u32,
) -> R<String> {
    azalea_core::recording::start(app, session_id, title, cols, rows)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| e.to_string())
}
pub fn stop_recording(app: &AppHandle, session_id: &str) -> Option<String> {
    azalea_core::recording::stop_and_notify(app, session_id)
        .map(|p| p.to_string_lossy().into_owned())
}
pub fn is_recording(session_id: &str) -> bool {
    azalea_core::recording::is_recording(session_id)
}
pub fn list_recordings(app: &AppHandle) -> R<Vec<RecordingInfo>> {
    azalea_core::recording::list(app).map_err(|e| e.to_string())
}
pub fn load_recording(path: &str) -> R<Cast> {
    azalea_core::recording::load(std::path::Path::new(path)).map_err(|e| e.to_string())
}
pub fn delete_recording(app: &AppHandle, path: &str) -> R<()> {
    azalea_core::recording::delete(app, std::path::Path::new(path)).map_err(|e| e.to_string())
}
pub fn recordings_dir(app: &AppHandle) -> R<String> {
    azalea_core::recording::recordings_dir(app)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| e.to_string())
}

pub async fn write_terminal(app: &AppHandle, session_id: String, data: String) -> R<()> {
    if is_local_session(&session_id) {
        c::local_terminal::write_local_terminal(locals(app), session_id, data)
    } else {
        c::ssh::write_terminal(sessions(app), TerminalWriteInput { session_id, data }).await
    }
}

/// `px`: the terminal area in pixels, so programs that size pictures from the
/// window (`kitty icat`) see a real size instead of 0.
pub async fn resize_terminal(
    app: &AppHandle,
    session_id: String,
    cols: u32,
    rows: u32,
    px: (u32, u32),
) -> R<()> {
    if is_local_session(&session_id) {
        let clamp = |v: u32| v.min(u16::MAX as u32) as u16;
        c::local_terminal::resize_local_terminal(
            locals(app),
            session_id,
            cols as u16,
            rows as u16,
            clamp(px.0),
            clamp(px.1),
        )
    } else {
        c::ssh::resize_terminal(
            sessions(app),
            TerminalResizeInput {
                session_id,
                cols,
                rows,
                width_px: px.0,
                height_px: px.1,
            },
        )
        .await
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
    c::wol::wake_on_lan(WakeOnLanInput {
        mac_address,
        broadcast,
    })
}
pub async fn probe_hosts(app: &AppHandle, host_ids: Vec<String>) -> R<Vec<c::probe::HostProbe>> {
    c::probe::probe_hosts(db(app), host_ids).await
}

// ---------- ssh sessions ----------

pub async fn prepare_ssh(app: &AppHandle, host_id: String) -> R<String> {
    c::ssh::prepare_ssh(db(app), sessions(app), host_id).await
}
pub async fn start_ssh(app: &AppHandle, session_id: String, cols: u32, rows: u32) -> R<()> {
    c::ssh::start_ssh(
        app.clone(),
        db(app),
        sessions(app),
        ConnectInput {
            host_id: session_id,
            cols,
            rows,
        },
    )
    .await
}
pub async fn reconnect_ssh(app: &AppHandle, session_id: String, cols: u32, rows: u32) -> R<()> {
    c::ssh::reconnect_ssh(
        app.clone(),
        db(app),
        sessions(app),
        ReconnectInput {
            session_id,
            cols,
            rows,
        },
    )
    .await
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
    c::local_terminal::start_local_terminal(
        app.clone(),
        locals(app),
        session_id,
        cols,
        rows,
        crate::prefs::local_shell(),
    )
}
pub fn list_local_shells() -> Vec<azalea_core::sessions::local::LocalShell> {
    c::local_terminal::list_local_shells()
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
pub fn list_known_hosts(app: &AppHandle) -> R<Vec<azalea_core::models::KnownHostRecord>> {
    c::known_hosts::list_known_hosts(db(app))
}
pub fn forget_known_host(app: &AppHandle, hostname: String, port: i64) -> R<bool> {
    c::known_hosts::forget_known_host(db(app), hostname, port)
}
pub fn respond_host_key(session_id: String, accept: bool) -> R<()> {
    c::known_hosts::respond_host_key(session_id, accept)
}
pub fn respond_auth_prompt(session_id: String, answers: Option<Vec<String>>) -> R<()> {
    c::known_hosts::respond_auth_prompt(session_id, answers)
}

pub async fn log_session_command(
    app: &AppHandle,
    session_id: String,
    command: String,
    source: String,
) -> R<()> {
    azalea_core::activity::log_session_command(db(app), sessions(app), session_id, command, source)
        .await
}

// ---------- keys ----------

pub fn generate_key(app: &AppHandle, name: String, algorithm: Option<String>) -> R<SshKeyRecord> {
    c::keys::generate_key(db(app), CreateKeyInput { name, algorithm })
}
pub fn import_key(
    app: &AppHandle,
    name: String,
    private_key_pem: String,
    passphrase: Option<String>,
) -> R<SshKeyRecord> {
    c::keys::import_key(
        db(app),
        ImportKeyInput {
            name,
            private_key_pem,
            passphrase,
        },
    )
}
pub fn delete_key(app: &AppHandle, id: String) -> R<()> {
    c::keys::delete_key(db(app), id)
}
pub async fn export_private_key(app: &AppHandle, id: String) -> R<String> {
    c::keys::export_private_key(app.clone(), db(app), id).await
}
pub async fn install_public_key(
    app: &AppHandle,
    key_id: String,
    host_id: String,
) -> R<InstallPublicKeyResult> {
    c::keys::install_public_key(
        app.clone(),
        db(app),
        InstallPublicKeyInput { key_id, host_id },
    )
    .await
}

// ---------- snippets ----------

pub fn create_snippet(app: &AppHandle, input: CreateSnippetInput) -> R<Snippet> {
    c::snippets::create_snippet(db(app), input)
}
pub fn update_snippet(app: &AppHandle, id: String, input: CreateSnippetInput) -> R<()> {
    c::snippets::update_snippet(db(app), id, input)
}
pub fn delete_snippet(app: &AppHandle, id: String) -> R<()> {
    c::snippets::delete_snippet(db(app), id)
}

// ---------- files ----------

pub use c::files::{DialogFilter, PickedTextFile};

pub fn filter(name: &str, extensions: &[&str]) -> DialogFilter {
    DialogFilter {
        name: name.into(),
        extensions: extensions.iter().map(|e| e.to_string()).collect(),
    }
}
pub async fn pick_text_file(
    app: &AppHandle,
    filters: Vec<DialogFilter>,
) -> R<Option<PickedTextFile>> {
    c::files::pick_text_file(app.clone(), filters).await
}
pub async fn save_text_file(
    app: &AppHandle,
    default_name: String,
    filters: Vec<DialogFilter>,
    contents: String,
) -> R<Option<String>> {
    c::files::save_text_file(app.clone(), default_name, filters, contents).await
}

// ---------- backup ----------

pub use c::backup::{
    decrypt_backup_json, is_encrypted_backup, ImportBackupResult, ImportResult,
    MIN_BACKUP_PASSPHRASE_CHARS,
};

pub fn export_backup(app: &AppHandle, settings: Option<serde_json::Value>) -> R<String> {
    c::backup::export_backup(db(app), settings)
}
pub fn export_backup_encrypted(
    app: &AppHandle,
    settings: Option<serde_json::Value>,
    passphrase: &str,
) -> R<String> {
    c::backup::export_backup_encrypted(db(app), settings, passphrase)
}
pub fn import_backup(app: &AppHandle, data: String, replace: bool) -> R<ImportBackupResult> {
    let input = serde_json::from_value(serde_json::json!({ "data": data, "replace": replace }))
        .map_err(|e| e.to_string())?;
    c::backup::import_backup(db(app), input)
}
pub fn import_data_file(app: &AppHandle, data: String, replace: bool) -> R<ImportResult> {
    c::backup::import_data_file(db(app), data, replace)
}

// ---------- desktop preferences ----------

pub use azalea_core::desktop_prefs::{DesktopPreferences, DesktopPrefsStatus};
pub use azalea_core::discord::PresenceMode;

pub fn desktop_prefs_get(app: &AppHandle) -> DesktopPrefsStatus {
    azalea_core::desktop_prefs::desktop_prefs_get(
        app.state::<azalea_core::desktop_prefs::DesktopPrefs>(),
        app.state::<azalea_core::discord::DiscordPresence>(),
    )
}
pub fn desktop_prefs_set(
    app: &AppHandle,
    preferences: DesktopPreferences,
) -> R<DesktopPrefsStatus> {
    azalea_core::desktop_prefs::desktop_prefs_set(
        app.clone(),
        app.state::<azalea_core::desktop_prefs::DesktopPrefs>(),
        app.state::<azalea_core::discord::DiscordPresence>(),
        preferences,
    )
}

pub fn set_crash_reporting_enabled(enabled: bool) {
    azalea_core::crash_report::set_crash_reporting_enabled(enabled)
}

// ---------- ~/.ssh import ----------

pub use c::ssh_import::{ImportSshDirResult, SshDirHostCandidate, SshDirScanResult};

pub async fn scan_ssh_dir(app: &AppHandle) -> R<SshDirScanResult> {
    c::ssh_import::scan_ssh_dir(db(app)).await
}
pub fn import_ssh_dir(
    app: &AppHandle,
    key_paths: Vec<String>,
    hosts: Vec<SshDirHostCandidate>,
    passphrase: Option<String>,
) -> R<ImportSshDirResult> {
    c::ssh_import::import_ssh_dir(
        db(app),
        c::ssh_import::ImportSshDirInput {
            key_paths,
            hosts,
            passphrase,
        },
    )
}

// ---------- OpenSSH config export ----------

pub use azalea_core::openssh::ExportStatus as SshConfigExportStatus;

pub fn ssh_config_export_status(app: &AppHandle) -> SshConfigExportStatus {
    azalea_core::openssh::openssh_export_status(app.state::<azalea_core::openssh::OpenSshExport>())
}
pub async fn ssh_config_export_set(app: &AppHandle, enabled: bool) -> R<SshConfigExportStatus> {
    azalea_core::openssh::openssh_export_set(
        app.clone(),
        app.state::<azalea_core::openssh::OpenSshExport>(),
        enabled,
    )
    .await
}

// ---------- voice assistant ----------

pub use azalea_core::voice::Preferences as VoicePreferences;

/// `VoiceStatus` from lib/voice.ts. The core's status keeps its fields
/// private, so it is read through its serialized form like the web did.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub preferences: VoicePrefsView,
    pub phase: String,
    pub message: String,
    pub model_ready: bool,
    pub download_percent: u8,
    pub tts_ready: bool,
    pub tts_download_percent: u8,
    pub speech_available: bool,
    pub tray_available: bool,
    pub last_command: Option<String>,
    pub last_reply: Option<String>,
    pub reply_error: Option<String>,
    pub microphone: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoicePrefsView {
    pub enabled: bool,
    pub keep_in_tray: bool,
    pub voice_replies: bool,
    pub allow_wake_on_lan: bool,
    pub language: String,
    pub sensitivity: f32,
}

pub fn voice_status_from(value: &serde_json::Value) -> Option<VoiceStatus> {
    serde_json::from_value(value.clone()).ok()
}

fn voice_view(status: azalea_core::voice::Status) -> R<VoiceStatus> {
    serde_json::to_value(status)
        .and_then(serde_json::from_value)
        .map_err(|e| e.to_string())
}

fn voice_state(
    app: &AppHandle,
) -> azalea_core::host::State<'static, azalea_core::voice::VoiceAssistant> {
    app.state::<azalea_core::voice::VoiceAssistant>()
}

pub fn voice_status(app: &AppHandle) -> R<VoiceStatus> {
    voice_view(azalea_core::voice::voice_status(voice_state(app)))
}
pub async fn voice_set_preferences(app: &AppHandle, prefs: VoicePrefsView) -> R<VoiceStatus> {
    let prefs: VoicePreferences = serde_json::to_value(prefs)
        .and_then(serde_json::from_value)
        .map_err(|e| e.to_string())?;
    voice_view(
        azalea_core::voice::voice_set_preferences(app.clone(), voice_state(app), prefs).await?,
    )
}
pub async fn voice_download_model(app: &AppHandle) -> R<VoiceStatus> {
    voice_view(azalea_core::voice::voice_download_model(app.clone(), voice_state(app)).await?)
}
pub async fn voice_download_tts(app: &AppHandle) -> R<VoiceStatus> {
    voice_view(azalea_core::voice::voice_download_tts(app.clone(), voice_state(app)).await?)
}
pub async fn voice_restart(app: &AppHandle) -> R<VoiceStatus> {
    voice_view(azalea_core::voice::voice_restart(app.clone(), voice_state(app)).await?)
}
pub async fn voice_test_reply(app: &AppHandle) -> R<()> {
    azalea_core::voice::voice_test_reply(voice_state(app)).await
}

// ---------- AI ----------

pub use c::ai::{AiModelInfo, AiWebSource};

fn ai_cancels(app: &AppHandle) -> azalea_core::host::State<'static, c::ai::AiCancelMap> {
    app.state::<c::ai::AiCancelMap>()
}
fn accounts(app: &AppHandle) -> azalea_core::host::State<'static, SharedAccountRegistry> {
    app.state::<SharedAccountRegistry>()
}

pub fn ai_set_api_key(provider_id: String, api_key: String) -> R<()> {
    c::ai::ai_set_api_key(provider_id, api_key)
}
pub fn ai_clear_api_key(provider_id: String) -> R<()> {
    c::ai::ai_clear_api_key(provider_id)
}
pub fn ai_api_key_present(provider_id: String) -> R<bool> {
    c::ai::ai_api_key_present(provider_id)
}
pub fn ai_chat_cancel(app: &AppHandle, request_id: String) -> R<()> {
    c::ai::ai_chat_cancel(request_id, ai_cancels(app))
}
pub async fn ai_list_models(
    app: &AppHandle,
    provider_id: String,
    base_url: String,
) -> R<Vec<AiModelInfo>> {
    c::ai::ai_list_models(provider_id, base_url, sync(app), accounts(app)).await
}
pub async fn ai_server_config(app: &AppHandle) -> R<serde_json::Value> {
    c::ai::ai_server_config(sync(app), accounts(app)).await
}
pub async fn ai_web_search(
    app: &AppHandle,
    request_id: String,
    provider: String,
    query: String,
    base_url: String,
) -> R<Vec<AiWebSource>> {
    c::ai::ai_web_search(request_id, provider, query, base_url, ai_cancels(app)).await
}
/// `aiChat`: one non-streamed reply. `messages` are (role, content).
pub async fn ai_chat(
    app: &AppHandle,
    provider_id: String,
    dialect: String,
    base_url: String,
    model: String,
    messages: Vec<(String, String)>,
) -> R<String> {
    let input: c::ai::AiChatInput = serde_json::from_value(serde_json::json!({
        "providerId": provider_id,
        "dialect": dialect,
        "baseUrl": base_url,
        "model": model,
        "messages": messages.into_iter().map(|(role, content)| serde_json::json!({"role": role, "content": content})).collect::<Vec<_>>(),
    }))
    .map_err(|e| e.to_string())?;
    let result = c::ai::ai_chat(input, sync(app), accounts(app)).await?;
    Ok(result.content)
}

/// A picture sent with a chat message: MIME type and base64 bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct AiImage {
    pub mime: String,
    pub data: String,
}

/// One message of a chat request.
#[derive(Clone, Debug, PartialEq)]
pub struct AiTurn {
    pub role: String,
    pub content: String,
    pub images: Vec<AiImage>,
}

impl AiTurn {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            images: Vec::new(),
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "role": self.role,
            "content": self.content,
            "images": self.images.iter().map(|i| serde_json::json!({"mime": i.mime, "data": i.data})).collect::<Vec<_>>(),
        })
    }
}

/// `aiChatStream`: deltas arrive on `on_event` until done or error.
#[allow(clippy::too_many_arguments)]
pub async fn ai_chat_stream(
    app: &AppHandle,
    request_id: String,
    provider_id: String,
    dialect: String,
    base_url: String,
    model: String,
    messages: Vec<AiTurn>,
    on_event: impl Fn(c::ai::AiStreamEvent) + Send + Sync + 'static,
) -> R<()> {
    let input: c::ai::AiChatInput = serde_json::from_value(serde_json::json!({
        "providerId": provider_id,
        "dialect": dialect,
        "baseUrl": base_url,
        "model": model,
        "messages": messages.iter().map(AiTurn::to_json).collect::<Vec<_>>(),
    }))
    .map_err(|e| e.to_string())?;
    c::ai::ai_chat_stream(
        request_id,
        input,
        azalea_core::host::ipc::Channel::new(on_event),
        ai_cancels(app),
        sync(app),
        accounts(app),
    )
    .await
}

// ---------- MCP (AI tools) ----------

pub use azalea_core::mcp::{McpPrefs, McpStatus};

fn mcp_server(app: &AppHandle) -> azalea_core::host::State<'static, azalea_core::mcp::McpServer> {
    app.state::<azalea_core::mcp::McpServer>()
}
pub fn mcp_status(app: &AppHandle) -> McpStatus {
    azalea_core::mcp::mcp_status(mcp_server(app))
}
pub fn mcp_set_prefs(app: &AppHandle, prefs: McpPrefs) -> R<McpStatus> {
    azalea_core::mcp::mcp_set_prefs(app.clone(), mcp_server(app), prefs)
}
pub fn mcp_regenerate_token(app: &AppHandle) -> R<McpStatus> {
    azalea_core::mcp::mcp_regenerate_token(mcp_server(app))
}
pub async fn mcp_connect_claude_code(app: &AppHandle) -> R<String> {
    azalea_core::mcp::mcp_connect_claude_code(mcp_server(app)).await
}

// ---------- sync section ----------

pub async fn sync_logout(app: &AppHandle) -> R<()> {
    c::sync::sync_logout(sync(app), db(app), reg(app)).await
}
pub use azalea_core::sync::TWO_FACTOR_REQUIRED;

pub async fn sync_password_login(
    app: &AppHandle,
    email: String,
    password: String,
    totp_code: Option<String>,
) -> R<()> {
    c::sync::sync_password_login(
        sync(app),
        reg(app),
        c::sync::PasswordLoginInput {
            email,
            password,
            totp_code,
        },
    )
    .await
}
pub async fn sync_setup_passphrase(
    app: &AppHandle,
    passphrase: String,
    settings: serde_json::Value,
) -> R<String> {
    c::sync::sync_setup_passphrase(sync(app), db(app), passphrase, Some(settings)).await
}
pub async fn sync_unlock(
    app: &AppHandle,
    passphrase: Option<String>,
    recovery_key: Option<String>,
) -> R<i64> {
    c::sync::sync_unlock(
        sync(app),
        db(app),
        c::sync::UnlockInput {
            passphrase,
            recovery_key,
        },
    )
    .await
}
/// The preview as the web app saw it: `{status, remote_version, local, remote}`.
pub async fn sync_preview(app: &AppHandle, settings: serde_json::Value) -> R<serde_json::Value> {
    let preview = c::sync::sync_preview(sync(app), db(app), Some(settings)).await?;
    serde_json::to_value(preview).map_err(|e| e.to_string())
}
pub async fn sync_now(
    app: &AppHandle,
    settings: serde_json::Value,
    resolution: Option<String>,
) -> R<serde_json::Value> {
    let outcome = c::sync::sync_now(sync(app), db(app), Some(settings), resolution).await?;
    serde_json::to_value(outcome).map_err(|e| e.to_string())
}

// ---------- account profiles ----------

fn input<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> R<T> {
    serde_json::from_value(v).map_err(|e| e.to_string())
}

pub use azalea_core::sync::{ConnectSelfhostResult, SelfHostProbe};
pub use c::accounts::ConnectPersonalCloudResult;

pub async fn probe_selfhost(base_url: String, web_url: Option<String>) -> R<SelfHostProbe> {
    c::sync::probe_selfhost(input(
        serde_json::json!({ "base_url": base_url, "web_url": web_url }),
    )?)
    .await
}
pub async fn connect_selfhost(
    app: &AppHandle,
    label: String,
    base_url: String,
    web_url: Option<String>,
    email: String,
    password: String,
    totp_code: Option<String>,
) -> R<ConnectSelfhostResult> {
    let i = input(serde_json::json!({
        "label": label, "base_url": base_url, "web_url": web_url, "email": email,
        "password": password, "totp_code": totp_code
    }))?;
    c::accounts::connect_selfhost(app.clone(), reg(app), db(app), sync(app), i).await
}
pub async fn connect_personal_cloud(
    app: &AppHandle,
    provider: &str,
) -> R<ConnectPersonalCloudResult> {
    let i = input(serde_json::json!({ "provider": provider }))?;
    c::accounts::connect_personal_cloud(app.clone(), reg(app), db(app), sync(app), i).await
}
pub async fn add_account(
    app: &AppHandle,
    kind: &str,
    label: String,
    base_url: Option<String>,
    web_url: Option<String>,
) -> R<AccountRecord> {
    let i = input(
        serde_json::json!({ "kind": kind, "label": label, "base_url": base_url, "web_url": web_url }),
    )?;
    c::accounts::add_account(app.clone(), reg(app), db(app), sync(app), i).await
}
pub fn rename_account(app: &AppHandle, id: String, label: String) -> R<AccountRecord> {
    c::accounts::rename_account(reg(app), id, label)
}
pub async fn switch_account(app: &AppHandle, id: String) -> R<AccountRecord> {
    c::accounts::switch_account(app.clone(), reg(app), db(app), sync(app), id).await
}
pub async fn remove_account(app: &AppHandle, id: String) -> R<AccountRecord> {
    c::accounts::remove_account(app.clone(), reg(app), db(app), sync(app), id).await
}
pub fn copy_account_data(app: &AppHandle, from_id: String, replace: bool) -> R<ImportBackupResult> {
    let i = input(serde_json::json!({ "from_id": from_id, "replace": replace }))?;
    c::accounts::copy_account_data(app.clone(), reg(app), db(app), i)
}

// ---------- SFTP (FileBrowserPanel) ----------

pub async fn sftp_list(
    app: &AppHandle,
    session_id: String,
    path: Option<String>,
) -> R<SftpListResult> {
    c::sftp::sftp_list(sessions(app), SftpListInput { session_id, path }).await
}
pub async fn sftp_download(
    app: &AppHandle,
    session_id: String,
    remote_path: String,
    local_path: String,
) -> R<u64> {
    c::sftp::sftp_download(
        app.clone(),
        db(app),
        sessions(app),
        session_id,
        remote_path,
        local_path,
    )
    .await
}
pub async fn sftp_upload(
    app: &AppHandle,
    session_id: String,
    local_path: String,
    remote_path: String,
    transfer_id: String,
) -> R<u64> {
    c::sftp::sftp_upload(
        app.clone(),
        db(app),
        sessions(app),
        session_id,
        local_path,
        remote_path,
        transfer_id,
    )
    .await
}
pub async fn sftp_paste_folder(app: &AppHandle, session_id: String) -> R<String> {
    c::sftp::sftp_paste_folder(sessions(app), session_id).await
}
pub async fn sftp_save_bytes(
    app: &AppHandle,
    session_id: String,
    remote_path: String,
    bytes: Vec<u8>,
    private: bool,
) -> R<u64> {
    c::sftp::sftp_save_bytes(
        db(app),
        sessions(app),
        session_id,
        remote_path,
        bytes,
        private,
    )
    .await
}
pub async fn sftp_cancel_transfer(transfer_id: String) -> R<()> {
    c::sftp::sftp_cancel_transfer(transfer_id).await
}
pub async fn sftp_read_text(app: &AppHandle, session_id: String, remote_path: String) -> R<String> {
    c::sftp::sftp_read_text(sessions(app), session_id, remote_path).await
}
pub async fn sftp_write_text(
    app: &AppHandle,
    session_id: String,
    remote_path: String,
    contents: String,
) -> R<u64> {
    c::sftp::sftp_write_text(db(app), sessions(app), session_id, remote_path, contents).await
}

// ---------- Files (pages/files) ----------

pub use azalea_core::sessions::config_check::{checker as config_checker, Verdict};
pub use azalea_core::sessions::files::RootAccess;
pub use azalea_core::sessions::remote_text::{
    Format as TextFormat, Saved, Stamp, TextFile, Version as TextVersion, MAX_BYTES as MAX_TEXT,
};
pub use azalea_core::sessions::sftp_ops::{
    join as remote_join, parent as remote_parent, Hit, Names, RemoteEntry, Trashed, DENIED,
};
pub use azalea_core::sessions::sync::{Direction, Kind as ChangeKind, Plan as SyncPlan};
pub use azalea_core::sessions::transfer::{Conflict, Item, Progress as TransferProgress};
use azalea_core::sessions::trouble::{trouble_of, Trouble};
use azalea_core::sessions::{config_check, files, remote_text, sftp_ops as fm, sync, transfer};

pub type Shared<T> = std::sync::Arc<parking_lot::Mutex<T>>;
type Cancel = std::sync::Arc<std::sync::atomic::AtomicBool>;

fn mgr(app: &AppHandle) -> SharedSshSessionManager {
    sessions(app).inner().clone()
}

/// The id under which a server's files go, as the user who signs in or as
/// root.
pub fn files_session(host_id: &str, root: bool) -> String {
    files::session_id(host_id, root)
}

/// The host of such an id, and whether it means root.
pub fn files_host(sid: &str) -> Option<(&str, bool)> {
    files::parse(sid)
}

/// Why a server's files can't be reached.
#[derive(Clone, Debug)]
pub struct FilesError {
    pub message: String,
    /// Set when the connection itself failed.
    pub trouble: Option<Trouble>,
}

impl From<anyhow::Error> for FilesError {
    fn from(err: anyhow::Error) -> Self {
        Self {
            trouble: trouble_of(&err),
            message: err.to_string(),
        }
    }
}

/// Connects to the server for its files, or does nothing when connected.
pub async fn files_open(app: &AppHandle, host_id: String) -> Result<(), FilesError> {
    let db = db(app).inner().clone();
    Ok(files::open(app, &db, &mgr(app), &host_id).await?)
}
pub async fn files_close(app: &AppHandle, host_id: String) {
    files::close(&mgr(app), &host_id).await
}
/// Gets root for commands on a server, for the panels beside a terminal.
pub async fn unlock_sudo(
    app: &AppHandle,
    host_id: String,
    password: Option<String>,
) -> R<RootAccess> {
    let database = db(app).inner().clone();
    let opened = files::connect(app, &database, &mgr(app), &host_id).await;
    opened.map_err(|e| e.to_string())?;
    files::unlock_sudo(&mgr(app), &host_id, password)
        .await
        .map_err(|e| e.to_string())
}
pub async fn files_unlock_root(
    app: &AppHandle,
    host_id: String,
    password: Option<String>,
) -> R<RootAccess> {
    files::unlock_root(&mgr(app), &host_id, password)
        .await
        .map_err(|e| e.to_string())
}

pub async fn fm_list(
    app: &AppHandle,
    sid: String,
    path: Option<String>,
) -> Result<(String, Vec<RemoteEntry>), FilesError> {
    Ok(fm::list(&mgr(app), &sid, path).await?)
}
pub async fn fm_mkdir(app: &AppHandle, sid: String, path: String) -> R<()> {
    fm::mkdir(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_touch(app: &AppHandle, sid: String, path: String) -> R<()> {
    fm::touch(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_rename(app: &AppHandle, sid: String, from: String, to: String) -> R<()> {
    fm::rename(&mgr(app), &sid, &from, &to)
        .await
        .map_err(|e| e.to_string())
}
/// Writes down what was done to a server's files, for the Logs page.
async fn noted<T>(app: &AppHandle, sid: &str, detail: String, result: R<T>) -> R<T> {
    let (db, manager) = (db(app).inner().clone(), mgr(app));
    azalea_core::activity::record_file(&db, &manager, sid, detail, &result).await;
    result
}
/// Moves things to the server's own trash, where they can come back from.
pub async fn fm_trash(app: &AppHandle, sid: String, paths: Vec<String>) -> R<Trashed> {
    let done = fm::trash(&mgr(app), &sid, &paths).await;
    let done = done.map_err(|e| e.to_string());
    noted(app, &sid, format!("Deleted {}", few(&paths)), done).await
}
pub async fn fm_untrash(app: &AppHandle, sid: String, moved: Vec<(String, String)>) -> R<()> {
    let done = fm::untrash(&mgr(app), &sid, &moved).await;
    let done = done.map_err(|e| e.to_string());
    let paths: Vec<String> = moved.into_iter().map(|(from, _)| from).collect();
    noted(app, &sid, format!("Brought back {}", few(&paths)), done).await
}
pub async fn fm_tidy_trash(app: &AppHandle, sid: String) {
    fm::tidy_trash(&mgr(app), &sid).await
}
/// Deletes for good.
pub async fn fm_remove(app: &AppHandle, sid: String, path: String, cancel: Cancel) -> R<u64> {
    let done = fm::remove(&mgr(app), &sid, &path, &cancel).await;
    let done = done.map_err(|e| e.to_string());
    noted(app, &sid, format!("Deleted {path} for good"), done).await
}
fn few(paths: &[String]) -> String {
    match paths {
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        [] => "nothing".into(),
    }
}
pub async fn fm_names(app: &AppHandle, sid: String) -> Names {
    fm::names(&mgr(app), &sid).await
}
pub async fn fm_chmod(
    app: &AppHandle,
    sid: String,
    path: String,
    mode: u32,
    dir_mode: Option<u32>,
    recursive: bool,
) -> R<u64> {
    fm::chmod(&mgr(app), &sid, &path, mode, dir_mode, recursive)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_chown(
    app: &AppHandle,
    sid: String,
    path: String,
    owner: String,
    recursive: bool,
) -> R<()> {
    fm::chown(&mgr(app), &sid, &path, &owner, recursive)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_search(
    app: &AppHandle,
    sid: String,
    root: String,
    needle: String,
) -> R<Vec<(String, bool, u64, Option<i64>)>> {
    fm::search(&mgr(app), &sid, &root, &needle, 2000)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_search_text(
    app: &AppHandle,
    sid: String,
    root: String,
    needle: String,
) -> R<Vec<Hit>> {
    fm::search_text(&mgr(app), &sid, &root, &needle, 1000)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_remote_copy(
    app: &AppHandle,
    sid: String,
    from: String,
    to: String,
    conflict: Conflict,
) -> R<()> {
    fm::remote_copy(&mgr(app), &sid, &from, &to, conflict)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_folder_size(app: &AppHandle, sid: String, path: String) -> R<u64> {
    fm::folder_size(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_compress(
    app: &AppHandle,
    sid: String,
    dir: String,
    names: Vec<String>,
    archive: String,
) -> R<()> {
    fm::compress(&mgr(app), &sid, &dir, &names, &archive)
        .await
        .map_err(|e| e.to_string())
}
/// Packs things for a download, out of everybody else's sight; returns where.
pub async fn fm_pack_apart(
    app: &AppHandle,
    sid: String,
    dir: String,
    names: Vec<String>,
) -> R<String> {
    fm::pack_apart(&mgr(app), &sid, &dir, &names)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_extract(app: &AppHandle, sid: String, archive: String) -> R<()> {
    fm::extract(&mgr(app), &sid, &archive)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_disk_space(app: &AppHandle, sid: String, path: String) -> Option<(u64, u64)> {
    fm::disk_space(&mgr(app), &sid, &path).await
}
/// The start of a remote file (for a quick look), at most `max` bytes.
pub async fn fm_read_head(app: &AppHandle, sid: String, path: String, max: usize) -> R<Vec<u8>> {
    fm::read_head(&mgr(app), &sid, &path, max)
        .await
        .map_err(|e| e.to_string())
}
pub async fn fm_download(
    app: &AppHandle,
    sid: String,
    remote: String,
    local: std::path::PathBuf,
    conflict: Conflict,
    cancel: Cancel,
    progress: Shared<TransferProgress>,
) -> R<u64> {
    let report = |p: &TransferProgress| *progress.lock() = p.clone();
    let done =
        transfer::download(&mgr(app), &sid, &remote, &local, conflict, &cancel, report).await;
    let detail = format!("Downloaded {remote} to {}", local.display());
    noted(app, &sid, detail, done.map_err(|e| e.to_string())).await
}
pub async fn fm_upload(
    app: &AppHandle,
    sid: String,
    local: std::path::PathBuf,
    remote: String,
    conflict: Conflict,
    cancel: Cancel,
    progress: Shared<TransferProgress>,
) -> R<u64> {
    let report = |p: &TransferProgress| *progress.lock() = p.clone();
    let done = transfer::upload(&mgr(app), &sid, &local, &remote, conflict, &cancel, report).await;
    let detail = format!("Uploaded {} to {remote}", local.display());
    noted(app, &sid, detail, done.map_err(|e| e.to_string())).await
}
/// What it takes to make one folder like the other.
pub async fn fm_sync_plan(
    app: &AppHandle,
    sid: String,
    local: std::path::PathBuf,
    remote: String,
    direction: Direction,
    skip_tools: bool,
) -> R<SyncPlan> {
    sync::plan(&mgr(app), &sid, &local, &remote, direction, skip_tools)
        .await
        .map_err(|e| e.to_string())
}
/// Copies a list of files, up or down.
pub async fn fm_copy_items(
    app: &AppHandle,
    sid: String,
    items: std::sync::Arc<Vec<Item>>,
    direction: Direction,
    cancel: Cancel,
    progress: Shared<TransferProgress>,
) -> R<u64> {
    let report = |p: &TransferProgress| *progress.lock() = p.clone();
    let manager = mgr(app);
    let (done, what) = match direction {
        Direction::ToServer => (
            transfer::upload_items(&manager, &sid, &items, &cancel, report).await,
            "Uploaded",
        ),
        Direction::ToComputer => (
            transfer::download_items(&manager, &sid, &items, &cancel, report).await,
            "Downloaded",
        ),
    };
    let detail = format!("{what} {} files to bring a folder up to date", items.len());
    noted(app, &sid, detail, done.map_err(|e| e.to_string())).await
}

/// Tells whether a file changed: None when it is gone.
pub async fn fm_stamp(app: &AppHandle, sid: String, path: String) -> R<Option<Stamp>> {
    remote_text::stamp(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
pub async fn text_read(app: &AppHandle, sid: String, path: String) -> R<TextFile> {
    remote_text::read(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
/// Saves a text over the file it came from.
pub async fn text_save(
    app: &AppHandle,
    sid: String,
    file: TextFile,
    text: String,
    over_changes: bool,
    despite_mistakes: bool,
) -> R<Saved> {
    let save = remote_text::Save {
        path: &file.path,
        text: &text,
        format: file.format,
        expected: (!over_changes).then_some(file.stamp),
        despite_mistakes,
    };
    let done = remote_text::save(&mgr(app), &sid, save).await;
    let as_root = files_host(&sid).is_some_and(|(_, root)| root);
    let detail = format!(
        "Saved {}{}",
        file.path,
        if as_root { " as root" } else { "" }
    );
    noted(app, &sid, detail, done.map_err(|e| e.to_string())).await
}
pub async fn text_versions(app: &AppHandle, sid: String, path: String) -> R<Vec<TextVersion>> {
    remote_text::versions(&mgr(app), &sid, &path)
        .await
        .map_err(|e| e.to_string())
}
pub async fn text_put_back(
    app: &AppHandle,
    sid: String,
    path: String,
    version: String,
) -> R<Saved> {
    let done = remote_text::put_back(&mgr(app), &sid, &path, &version).await;
    let detail = format!("Put back an earlier version of {path}");
    noted(app, &sid, detail, done.map_err(|e| e.to_string())).await
}
/// What the program behind a config file says about it.
pub async fn config_check(app: &AppHandle, sid: String, path: String) -> Option<Verdict> {
    config_check::check(&mgr(app), &sid, &path).await
}
pub async fn config_apply(app: &AppHandle, sid: String, path: String) -> R<()> {
    let done = config_check::apply(&mgr(app), &sid, &path).await;
    let label = config_checker(&path)
        .and_then(|c| c.apply)
        .map(|a| a.label)
        .unwrap_or_default();
    noted(app, &sid, label, done.map_err(|e| e.to_string())).await
}

// ---------- tmux on the server (app/tmux_ui.rs) ----------

use azalea_core::sessions::tmux as tmuxc;
pub use azalea_core::sessions::tmux::Listing as TmuxListing;

pub async fn tmux_list(app: &AppHandle, sid: String) -> R<TmuxListing> {
    tmuxc::list(&mgr(app), &sid)
        .await
        .map_err(|e| e.to_string())
}
pub async fn tmux_create(app: &AppHandle, sid: String, name: String) -> R<String> {
    tmuxc::create(&mgr(app), &sid, &name)
        .await
        .map_err(|e| e.to_string())
}
pub async fn tmux_kill(app: &AppHandle, sid: String, name: String) -> R<()> {
    tmuxc::kill(&mgr(app), &sid, &name)
        .await
        .map_err(|e| e.to_string())
}
pub async fn tmux_detach(app: &AppHandle, sid: String, name: String) -> R<()> {
    tmuxc::detach(&mgr(app), &sid, &name)
        .await
        .map_err(|e| e.to_string())
}

// ---------- containers on the server (app/containers_ui.rs) ----------

use azalea_core::sessions::containers as containersc;
pub use azalea_core::sessions::containers::{
    Action as ContainerAction, Engine as ContainerEngine, Listing as ContainerListing,
};

pub async fn containers_list(app: &AppHandle, sid: String) -> R<ContainerListing> {
    containersc::list(&mgr(app), &sid)
        .await
        .map_err(|e| e.to_string())
}
pub async fn container_act(
    app: &AppHandle,
    sid: String,
    engine: ContainerEngine,
    name: String,
    action: ContainerAction,
) -> R<()> {
    containersc::act(&mgr(app), &sid, engine, &name, action)
        .await
        .map_err(|e| e.to_string())
}

/// A command on the session's connection, beside the terminal:
/// (exit status, stdout, stderr).
pub async fn session_exec(
    app: &AppHandle,
    sid: String,
    command: String,
) -> R<(u32, String, String)> {
    fm::exec(&mgr(app), &sid, &command)
        .await
        .map_err(|e| e.to_string())
}

// ---------- live sharing (app/share_ui.rs) ----------

pub use azalea_core::share as share_core;

pub async fn share_create(app: &AppHandle) -> R<share_core::Created> {
    share_core::create(sync(app).inner(), reg(app).inner()).await
}

// ---------- hosts from other SSH clients (settings/import.rs, home.rs) ----------

pub use c::client_import::{ClientHost, ClientImportResult, ClientKind};

pub async fn scan_ssh_clients(app: &AppHandle) -> R<Vec<ClientHost>> {
    c::client_import::scan_ssh_clients(db(app)).await
}
pub async fn import_ssh_clients(app: &AppHandle, ids: Vec<String>) -> R<ClientImportResult> {
    c::client_import::import_ssh_clients(db(app), ids).await
}

// ---------- systemd services on the server (app/services_ui.rs) ----------

use azalea_core::sessions::monitor as monitorc;
use azalea_core::sessions::services as servicesc;
pub use azalea_core::sessions::services::{
    Acted as ServiceActed, Action as ServiceAction, Listing as ServiceListing, Service,
};
use azalea_core::sessions::{
    checkup as checkupc, listening as listeningc, logs as logsc, minecraft as minecraftc,
};

pub use azalea_core::sessions::monitor::{App as Program, Monitor, Origin, Reading, Stopped};

/// How the server is doing. The monitor remembers what the next look needs.
pub async fn server_look(app: &AppHandle, sid: String, monitor: Monitor) -> (Monitor, R<Reading>) {
    let (monitor, reading) = monitorc::look(&mgr(app), &sid, monitor).await;
    (monitor, reading.map_err(|e| e.to_string()))
}
pub async fn server_stop(
    app: &AppHandle,
    sid: String,
    processes: Vec<(u32, u64)>,
    force: bool,
) -> R<Stopped> {
    monitorc::stop(&mgr(app), &sid, &processes, force)
        .await
        .map_err(|e| e.to_string())
}
pub async fn server_origin(app: &AppHandle, sid: String, pid: u32) -> R<Origin> {
    monitorc::origin(&mgr(app), &sid, pid)
        .await
        .map_err(|e| e.to_string())
}

pub use azalea_core::sessions::logs::{
    Event as LogEvent, Level as LogLevel, Line as LogLine, Source as LogSource,
    Sources as LogSources,
};

pub async fn log_sources(app: &AppHandle, sid: String) -> LogSources {
    logsc::sources(&mgr(app), &sid).await
}
/// Follows a log until the other end of `events` is dropped.
pub async fn log_follow(
    app: &AppHandle,
    sid: String,
    source: LogSource,
    lines: usize,
    events: tokio::sync::mpsc::UnboundedSender<LogEvent>,
) {
    logsc::follow(&mgr(app), &sid, &source, lines, events).await
}

pub use azalea_core::sessions::listening::{own_address, Listening, Port, Tunnel};

/// What a server has open.
pub async fn server_listening(app: &AppHandle, sid: String) -> R<Listening> {
    listeningc::list(&mgr(app), &sid)
        .await
        .map_err(|e| e.to_string())
}
/// Brings a port of the server to this computer, for as long as the tunnel is
/// kept.
pub async fn server_tunnel(app: &AppHandle, sid: String, address: String, port: u16) -> R<Tunnel> {
    listeningc::tunnel(&mgr(app), &sid, &address, port)
        .await
        .map_err(|e| e.to_string())
}

pub use azalea_core::sessions::checkup::{Finding, Heap, Help, Level as FindingLevel};

/// Looks for what is wrong with a server. `address` is where it can be
/// reached straight from this computer.
pub async fn server_checkup(
    app: &AppHandle,
    sid: String,
    address: Option<String>,
) -> R<Vec<Finding>> {
    let reach = |port: u16| {
        let address = address.clone();
        async move { checkupc::reachable(&address?, port).await }
    };
    checkupc::check(&mgr(app), &sid, reach)
        .await
        .map_err(|e| e.to_string())
}

/// The folders that take the most space on a disk.
pub async fn server_space(app: &AppHandle, sid: String, mount: String) -> R<Vec<Heap>> {
    checkupc::space(&mgr(app), &sid, &mount)
        .await
        .map_err(|e| e.to_string())
}

pub async fn services_list(app: &AppHandle, sid: String) -> R<ServiceListing> {
    servicesc::list(&mgr(app), &sid)
        .await
        .map_err(|e| e.to_string())
}
pub async fn service_act(
    app: &AppHandle,
    sid: String,
    name: String,
    action: ServiceAction,
) -> R<ServiceActed> {
    servicesc::act(&mgr(app), &sid, &name, action)
        .await
        .map_err(|e| e.to_string())
}

// ---------- live folders (pages/files/live.rs) ----------

pub use azalea_core::sessions::live_folder::Event as LiveEvent;

/// Uploads what changes in `local` to `remote` until `cancel`.
pub async fn live_folder_run(
    app: AppHandle,
    sid: String,
    local: std::path::PathBuf,
    remote: String,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    on_event: impl FnMut(LiveEvent) + Send + 'static,
) {
    azalea_core::sessions::live_folder::run(mgr(&app), sid, local, remote, cancel, on_event).await
}

// ---------- Minecraft servers (components/server_panel/minecraft.rs) ----------

pub use azalea_core::sessions::minecraft::{
    is_player, Answer as GameAnswer, Backup as WorldBackup, Done as GameDone, Keeper as GameKeeper,
    Lists as GameLists, Look as GameLook, Search as GameSearch, Server as GameServer,
    What as WhatToPack, Wire as GameWire,
};

pub async fn minecraft_find(app: &AppHandle, sid: String) -> R<GameSearch> {
    let found = minecraftc::find(&mgr(app), &sid).await;
    found.map_err(|e| e.to_string())
}

/// How a game that runs is doing. `before` is the last look: two of them say
/// how busy it is.
pub async fn minecraft_look(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    wire: GameWire,
    before: GameLook,
) -> GameLook {
    minecraftc::look(&mgr(app), &sid, &server, &wire, before.usage).await
}

/// Runs a command in the game's console.
pub async fn minecraft_command(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    wire: GameWire,
    command: String,
) -> R<GameAnswer> {
    let answer = wire.run(&mgr(app), &sid, &server, &command).await;
    answer.map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameAct {
    Start,
    Stop,
    Restart,
    /// Turns the remote console on, with a restart when it runs.
    TurnOnConsole,
}

/// `before` is the command line it had last, for one without a start script.
pub async fn minecraft_act(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    act: GameAct,
    before: Option<String>,
) -> R<GameDone> {
    let (m, before) = (mgr(app), before.as_deref());
    let done = match act {
        GameAct::Start => minecraftc::start(&m, &sid, &server, before).await,
        GameAct::Stop => minecraftc::stop(&m, &sid, &server).await,
        GameAct::Restart => minecraftc::restart(&m, &sid, &server, before).await,
        GameAct::TurnOnConsole => minecraftc::restart_with_console(&m, &sid, &server, before).await,
    };
    done.map_err(|e| e.to_string())
}

pub async fn minecraft_lists(app: &AppHandle, sid: String, folder: String) -> R<GameLists> {
    let lists = minecraftc::lists(&mgr(app), &sid, &folder).await;
    lists.map_err(|e| e.to_string())
}

pub async fn minecraft_backups(
    app: &AppHandle,
    sid: String,
    folder: String,
) -> R<Vec<WorldBackup>> {
    let backups = minecraftc::backups(&mgr(app), &sid, &folder).await;
    backups.map_err(|e| e.to_string())
}

/// Makes a backup, telling `progress` how far it got in percent, until
/// `stopped`.
pub async fn minecraft_back_up(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    wire: GameWire,
    what: WhatToPack,
    progress: impl FnMut(f32),
    stopped: impl std::future::Future<Output = ()>,
) -> R<GameDone> {
    let done = minecraftc::back_up(&mgr(app), &sid, &server, &wire, what, progress, stopped).await;
    done.map_err(|e| e.to_string())
}

/// Turns the game's own saving on, after a backup that was cut short.
pub async fn minecraft_let_it_save(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    wire: GameWire,
) -> R<()> {
    let done = minecraftc::let_it_save(&mgr(app), &sid, &server, &wire).await;
    done.map_err(|e| e.to_string())
}

/// Puts a backup back, with the game stopped meanwhile.
pub async fn minecraft_restore(
    app: &AppHandle,
    sid: String,
    server: GameServer,
    before: Option<String>,
    backup: WorldBackup,
) -> R<GameDone> {
    let m = mgr(app);
    let done = async {
        if minecraftc::stop(&m, &sid, &server).await? == GameDone::NeedsRoot {
            return Ok(GameDone::NeedsRoot);
        }
        let back = minecraftc::restore(&m, &sid, &server.folder, &backup).await;
        // It goes on either way: a failed one leaves what was there.
        if server.running.is_some() && !matches!(back, Ok(GameDone::NeedsRoot)) {
            minecraftc::start(&m, &sid, &server, before.as_deref()).await?;
        }
        back
    };
    done.await.map_err(|e: anyhow::Error| e.to_string())
}

pub async fn minecraft_delete_backup(
    app: &AppHandle,
    sid: String,
    backup: WorldBackup,
) -> R<GameDone> {
    let done = minecraftc::delete_backup(&mgr(app), &sid, &backup).await;
    done.map_err(|e| e.to_string())
}

/// Whether a port of the server can be reached from this computer. None
/// where that says nothing, like in the same network.
pub async fn server_port_open(address: String, port: u16) -> Option<bool> {
    checkupc::reachable(&address, port).await
}
