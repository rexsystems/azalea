// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// UI code passes many closures and view parameters around; these style lints
// would only push the same code into type aliases and builder structs.
#![allow(
    clippy::type_complexity,
    clippy::too_many_arguments,
    clippy::large_enum_variant,
    clippy::needless_range_loop,
    clippy::only_used_in_recursion,
    clippy::unnecessary_sort_by
)]

mod ai;
mod ai_command;
mod analytics;
mod api;
mod app;
mod assets;
mod bridge;
mod clipboard;
mod components;
mod custom_css;
mod integrations;
mod kv;
mod old_chats;
mod pages;
mod prefs;
mod selfhost_url;
mod settings_export;
mod telemetry;
mod terminal;
mod theme;
mod ui;
mod updater;
mod usage_count;
mod util;

use std::sync::Arc;

use azalea_core::host::async_runtime;
use gpui::{App, QuitMode};

use crate::bridge::ShellMsg;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--install-update") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        match updater::install_from_command_line(&args) {
            Ok(()) => {
                println!("Update installed.");
                return;
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }

    // Keep alive for the whole process so panics and events flush on exit.
    let _sentry = azalea_core::crash_report::init_sentry();
    // The backend runtime must exist before the backend starts.
    let _ = async_runtime::runtime();

    let core = match azalea_core::init() {
        Ok(core) => core,
        Err(error) => {
            eprintln!("Azalea could not start: {error:#}");
            std::process::exit(1);
        }
    };
    if !app::single_instance::acquire(&core) {
        // Another Azalea is running; it has been asked to show its window.
        return;
    }
    let data_dir = core
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir());
    kv::init(data_dir);
    telemetry::install_crash_reporting();
    usage_count::start();

    gpui_platform::application()
        .with_assets(assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            assets::load_fonts(cx);
            gpui_component::init(cx);
            theme::init(cx);
            ui::icon::init(cx);
            prefs::init(cx);
            app::keys::init(cx);

            bridge::install(&core, cx, Box::new(on_shell_message));
            if let Err(error) = azalea_core::start_background(&core) {
                eprintln!("Could not start background services: {error:#}");
            }
            app::single_instance::listen(cx);
            app::tray::init(cx);

            app::open_main_window(cx);
        });

    // The event loop has ended (Quit). Send what crash reporting still holds,
    // then leave without the C exit handlers, as `exit_process` explains.
    drop(_sentry);
    exit_process(0);
}

/// Ends the process. On Linux it skips the C library's exit handlers.
///
/// NVIDIA's proprietary driver installs an exit handler (in libnvidia-glcore)
/// that crashes with SIGSEGV when the process exits while a window's GPU
/// device and EGL display are still open. Azalea used to leave that way from
/// inside the event loop: the restart after an update, Quit from the tray and
/// the core's exit all called `std::process::exit` with the window still up,
/// and on NVIDIA every such exit left a core dump. Settings and tabs are written
/// to disk before this point and Rust's own destructors never ran on
/// `std::process::exit` either, so skipping the handlers loses nothing.
pub fn exit_process(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` ends the process at once; nothing runs after it.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::_exit(code);
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(code);
}

fn on_shell_message(msg: ShellMsg, cx: &mut App) {
    match msg {
        ShellMsg::Emit(..)
        | ShellMsg::TermDirty(..)
        | ShellMsg::TermEvent(..)
        | ShellMsg::AgentTerminal(..) => {}
        ShellMsg::ShowMain => app::show_main_window(cx),
        ShellMsg::Exit(code) => {
            app::before_quit(cx);
            cx.quit();
            exit_process(code);
        }
        ShellMsg::SetTray(visible, tooltip) => app::tray::set(visible, &tooltip, cx),
    }
}

pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    let bytes = assets::bytes("app-icon.png")?;
    image::load_from_memory(bytes)
        .ok()
        .map(|img| Arc::new(img.to_rgba8()))
}
