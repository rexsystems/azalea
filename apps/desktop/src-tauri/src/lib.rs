//! The Tauri shell of the phone app.
//!
//! The backend is `azalea-core`, the same crate the desktop app (GPUI) runs on,
//! so hosts, keys, sync and SSH behave the same on every device and nothing a
//! newer desktop writes is lost when a phone saves it. This crate only starts
//! Tauri, gives the core a [`HostBackend`] that talks to the webview, and
//! exposes the core's commands under their old names (`commands.rs`, made by
//! `codegen/gen_commands.py`).

mod commands;
mod handler;

use std::path::PathBuf;
use std::sync::Arc;

use azalea_core::host::dialog::{
    FileCallback, FileRequest, MessageDialogButtons, MessageDialogKind, MessageRequest,
};
use azalea_core::host::{AppHandle as CoreApp, HostBackend};
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_prevent_default::Flags;

/// Lets the core reach the webview: events, dialogs and opening links.
struct TauriBackend {
    app: tauri::AppHandle,
}

impl HostBackend for TauriBackend {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, payload);
    }

    fn show_main_window(&self) {
        if let Some(window) = self.app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
        }
    }

    fn exit(&self, code: i32) {
        self.app.exit(code);
    }

    fn set_tray(&self, _visible: bool, _tooltip: &str) {}

    fn pick_file(&self, request: FileRequest, done: FileCallback) {
        file_dialog(&self.app, request)
            .pick_file(move |path| done(path.and_then(|p| p.into_path().ok())));
    }

    fn save_file(&self, request: FileRequest, done: FileCallback) {
        file_dialog(&self.app, request)
            .save_file(move |path| done(path.and_then(|p| p.into_path().ok())));
    }

    fn message(&self, request: MessageRequest, done: Box<dyn FnOnce(bool) + Send>) {
        use tauri_plugin_dialog::{MessageDialogButtons as B, MessageDialogKind as K};
        let kind = match request.kind {
            MessageDialogKind::Info => K::Info,
            MessageDialogKind::Warning => K::Warning,
            MessageDialogKind::Error => K::Error,
        };
        let buttons = match request.buttons {
            MessageDialogButtons::Ok => B::Ok,
            MessageDialogButtons::OkCancel => B::OkCancel,
            MessageDialogButtons::YesNo => B::YesNo,
            MessageDialogButtons::OkCustom(ok) => B::OkCustom(ok),
            MessageDialogButtons::OkCancelCustom(ok, cancel) => B::OkCancelCustom(ok, cancel),
        };
        self.app
            .dialog()
            .message(request.message)
            .title(request.title)
            .kind(kind)
            .buttons(buttons)
            .show(done);
    }

    fn open(&self, target: &str) -> Result<(), String> {
        let opener = self.app.opener();
        let result = if target.contains("://") || target.starts_with("mailto:") {
            opener.open_url(target, None::<&str>)
        } else {
            opener.open_path(target, None::<&str>)
        };
        result.map_err(|e| e.to_string())
    }
}

fn file_dialog(
    app: &tauri::AppHandle,
    request: FileRequest,
) -> tauri_plugin_dialog::FileDialogBuilder<tauri::Wry> {
    let mut dialog = app.dialog().file();
    for (name, extensions) in &request.filters {
        let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(name, &extensions);
    }
    if let Some(name) = request.file_name {
        dialog = dialog.set_file_name(name);
    }
    dialog
}

/// Starts the core with Tauri's app data directory, so the phone keeps the
/// data it had before the backend moved to `azalea-core`.
fn start_core(app: &tauri::AppHandle) -> anyhow::Result<CoreApp> {
    let data_dir: Option<PathBuf> = app.path().app_data_dir().ok();
    let core = azalea_core::init_with(CoreApp::with_data_dir(
        azalea_core::APP_IDENTIFIER,
        data_dir,
    ))?;
    core.set_backend(Arc::new(TauriBackend { app: app.clone() }));
    Ok(core)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }

    let _ = dotenvy::dotenv();

    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    builder
        .plugin(
            tauri_plugin_prevent_default::Builder::new()
                .with_flags(Flags::CONTEXT_MENU)
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_updater::Builder::new()
                // Semver ignores `+build` metadata, so 0.1.1+66 == 0.1.1+67 by default.
                // Compare numeric build metadata when major.minor.patch match.
                .default_version_comparator(|current, release| {
                    azalea_core::version_with_build_is_newer(&current, &release.version)
                })
                .build(),
        )
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
            }
            let core = start_core(app.handle())?;
            app.manage(core);
            Ok(())
        })
        .invoke_handler(handler::handler())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
