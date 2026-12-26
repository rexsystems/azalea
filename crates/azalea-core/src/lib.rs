// Phones compile without the desktop-only pieces (serial, Mosh, local shells),
// which leaves some of their helpers unused there.
#![cfg_attr(mobile, allow(unused_imports, unused_variables, dead_code))]

pub mod activity;
pub mod agent_chat;
pub mod agents;
pub mod commands;
pub mod crash_report;
#[cfg(desktop)]
pub mod desktop_prefs;
#[cfg(desktop)]
pub mod discord;
pub mod host;
pub mod keys;
pub mod mcp;
pub mod models;
pub mod openssh;
pub mod recording;
pub mod risky;
pub mod sessions;
pub mod share;
pub mod store;
pub mod sync;
#[cfg(desktop)]
pub mod voice;

use crate::commands::{accounts, ai, sync as sync_commands};
pub use host::AppHandle;
use sessions::{init_local_terminal_manager, init_session_manager};
use store::init_database;
use sync::init_sync_state;

/// Parse `+67` / `+build.67` from a semver version.
fn semver_build_number(version: &semver::Version) -> Option<u64> {
    let raw = version.build.as_str();
    if raw.is_empty() {
        return None;
    }
    raw.strip_prefix("build.")
        .unwrap_or(raw)
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
}

pub fn version_with_build_is_newer(current: &semver::Version, remote: &semver::Version) -> bool {
    if remote.major != current.major
        || remote.minor != current.minor
        || remote.patch != current.patch
        || remote.pre != current.pre
    {
        return remote > current;
    }
    match (semver_build_number(current), semver_build_number(remote)) {
        (Some(cur), Some(rem)) => rem > cur,
        // Stamped release is newer than an unstamped local/dev build of the same core version.
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (None, None) => false,
    }
}

/// Everything the backend needs, set up once at startup (the old Tauri `setup` hook).
///
/// The UI shell calls this, installs its [`host::HostBackend`] with
/// [`host::AppHandle::set_backend`], then calls [`start_background`].
pub fn init() -> anyhow::Result<AppHandle> {
    init_with(AppHandle::new(APP_IDENTIFIER))
}

/// [`init`] for a shell that made the [`AppHandle`] itself, for example to
/// give it the phone's app data directory.
pub fn init_with(app: AppHandle) -> anyhow::Result<AppHandle> {
    let _ = dotenvy::dotenv();
    match app.path().app_data_dir() {
        Ok(dir) => match store::legacy_migration::migrate_legacy_data_dir(&dir) {
            Ok(store::legacy_migration::MigrationOutcome::NothingToDo) => {}
            Ok(outcome) => eprintln!("Legacy data migration: {outcome:?}"),
            Err(error) => eprintln!("Legacy data migration failed: {error}"),
        },
        Err(error) => eprintln!("No app data directory: {error}"),
    }
    let registry = accounts::init_accounts(app.handle())?;
    let active = registry.lock().active().cloned();
    let active_id = active
        .as_ref()
        .map(|a| a.id.clone())
        .ok_or_else(|| anyhow::anyhow!("No active account"))?;
    let db = init_database(app.handle(), &active_id)?;
    activity::prune(&db);
    keys::keyring::init_storage(app.handle())?;
    let sync_state = init_sync_state();
    if let Some(account) = active {
        let mut sync = sync_state.blocking_lock();
        sync.bind_account(account.id, account.kind, account.base_url, account.web_url);
    }
    app.manage(registry);
    app.manage(db);
    app.manage(init_session_manager());
    app.manage(init_local_terminal_manager());
    app.manage(sync_state);
    app.manage(ai::AiCancelMap::default());
    app.manage(ai::SharedVoiceAiConfig::default());
    app.manage(sync_commands::BrowserLoginState::default());
    #[cfg(desktop)]
    {
        let desktop = desktop_prefs::DesktopPrefs::new(app.handle())?;
        app.manage(discord::DiscordPresence::new(desktop.discord_presence()));
        app.manage(desktop);
    }
    Ok(app)
}

/// Starts the services that talk back to the UI (ssh config export, MCP
/// server, voice assistant and tray). Call after the UI backend is installed.
#[cfg(desktop)]
pub fn start_background(app: &AppHandle) -> anyhow::Result<()> {
    if let Err(error) = openssh::init(app.handle()) {
        eprintln!("Could not start the ssh config export: {error}");
    }
    if let Err(error) = mcp::init(app.handle()) {
        eprintln!("Could not start the MCP server: {error}");
    }
    let voice = voice::VoiceAssistant::new(app.handle())?;
    app.manage(voice.clone());
    if let Err(error) = voice::setup_tray(app.handle(), &voice) {
        eprintln!("Could not initialize the system tray: {error}");
    }
    let app = app.clone();
    host::async_runtime::spawn_blocking(move || voice.restart(app));
    Ok(())
}

/// Whether closing the main window should hide it to the tray instead of quitting.
#[cfg(desktop)]
pub fn should_close_to_tray(app: &AppHandle) -> bool {
    voice::VoiceAssistant::should_close_to_tray(app)
}

/// The same identifier Tauri used, so existing data directories and keychain
/// entries are found.
pub const APP_IDENTIFIER: &str = "me.rexsystems.azalea.desktop";

#[cfg(test)]
mod version_compare_tests {
    use super::*;
    use semver::Version;

    #[test]
    fn build_metadata_compares() {
        let a = Version::parse("0.1.1+66").unwrap();
        let b = Version::parse("0.1.1+67").unwrap();
        assert!(version_with_build_is_newer(&a, &b));
        assert!(!version_with_build_is_newer(&b, &a));
        assert!(!version_with_build_is_newer(&b, &b));
    }

    #[test]
    fn unstamped_loses_to_stamped() {
        let local = Version::parse("0.1.1").unwrap();
        let remote = Version::parse("0.1.1+67").unwrap();
        assert!(version_with_build_is_newer(&local, &remote));
    }
}
