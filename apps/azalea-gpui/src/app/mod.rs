//! The main window: App.tsx's state and AppShell's chrome.

pub mod account_flows;
pub mod actions;
pub mod connect_screen;
pub mod containers_ui;
pub mod dialogs;
pub mod double_click;
pub mod failure;
pub mod host_drawer;
pub mod keys;
pub mod main_view;
pub mod popout;
pub mod popovers;
pub mod recordings;
pub mod root;
pub mod services_ui;
pub mod sessions;
pub mod share_ui;
pub mod shell;
pub mod shell_events;
pub mod single_instance;
pub mod snippet_vars;
pub mod split;
pub mod state;
pub mod sync_dialogs;
pub mod sync_flow;
pub mod tmux_ui;
pub mod tray;
pub mod update_toast;
pub mod workspaces;

pub use state::*;

use gpui::{
    px, size, App, AppContext, Bounds, Entity, Global, TitlebarOptions, Window, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions,
};
use gpui_component::Root;

/// The main window and its view. The view outlives the window: closing to the
/// tray drops the window and keeps every session, and "Show" opens a new
/// window on the same view.
pub struct MainWindow {
    pub handle: Option<WindowHandle<Root>>,
    pub view: Entity<AppState>,
}

impl Global for MainWindow {}

pub fn main_view(cx: &App) -> Option<Entity<AppState>> {
    cx.try_global::<MainWindow>().map(|m| m.view.clone())
}

fn main_window_options(cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1400.), px(860.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Azalea".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(1000.), px(680.))),
        window_decorations: Some(WindowDecorations::Client),
        app_owns_titlebar_drag: true,
        app_id: Some(azalea_core::APP_IDENTIFIER.to_string()),
        icon: crate::window_icon(),
        ..Default::default()
    }
}

pub fn open_main_window(cx: &mut App) {
    let options = main_window_options(cx);
    let existing = main_view(cx);
    let result = cx.open_window(options, move |window, cx| {
        window.set_rem_size(px(crate::ui::style::rem()));
        // Tauri's undecorated window has no client-side shadow frame.
        window.set_client_inset(px(0.));
        let view = existing.unwrap_or_else(|| cx.new(|cx| AppState::new(window, cx)));
        window.on_window_should_close(cx, |window, cx| {
            request_close(window, cx);
            false
        });
        let root_view = view.clone();
        cx.set_global(MainWindow { handle: None, view });
        cx.new(|cx| Root::new(root_view, window, cx))
    });
    cx.spawn(async move |cx| match result.await {
        Ok(handle) => {
            cx.update(|cx| {
                if cx.has_global::<MainWindow>() {
                    cx.global_mut::<MainWindow>().handle = Some(handle);
                }
                let _ = handle.update(cx, |_, window, cx| {
                    if let Some(view) = main_view(cx) {
                        // Leave an autofocused dialog field alone.
                        if window.focused(cx).is_none() {
                            let focus = view.read(cx).focus.clone();
                            window.focus(&focus, cx);
                        }
                    }
                });
            });
        }
        Err(err) => eprintln!("Could not open the Azalea window: {err:#}"),
    })
    .detach();
}

/// Bring the main window to the front (tray "Show", a second launch).
pub fn show_main_window(cx: &mut App) {
    let handle = cx.try_global::<MainWindow>().and_then(|m| m.handle);
    match handle {
        Some(handle) => {
            let shown = handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok();
            if !shown {
                open_main_window(cx);
            }
        }
        None => open_main_window(cx),
    }
    cx.activate(true);
}

/// The window's close button and the system close request: hide to the tray
/// when the voice assistant keeps running there, otherwise quit.
pub fn request_close(window: &mut Window, cx: &mut App) {
    let core = crate::bridge::core(cx);
    if azalea_core::should_close_to_tray(&core) {
        if cx.has_global::<MainWindow>() {
            cx.global_mut::<MainWindow>().handle = None;
        }
        window.remove_window();
    } else {
        quit(cx);
    }
}

pub fn quit(cx: &mut App) {
    before_quit(cx);
    cx.quit();
}

/// Work done before the process exits: close every session cleanly.
pub fn before_quit(cx: &mut App) {
    if let Some(view) = main_view(cx) {
        view.read(cx).keep_all_text();
    }
    let core = crate::bridge::core(cx);
    azalea_core::host::async_runtime::block_on(async move {
        let sessions = core.state::<azalea_core::sessions::manager::SharedSshSessionManager>();
        let _ = azalea_core::commands::ssh::disconnect_all_ssh(sessions).await;
        let locals = core.state::<azalea_core::sessions::local::SharedLocalTerminalManager>();
        let _ = azalea_core::commands::local_terminal::close_all_local_terminals(locals);
    });
}

/// Whether the main window is open (the web app's `document.visibilityState`).
pub fn window_visible(cx: &App) -> bool {
    cx.try_global::<MainWindow>()
        .is_some_and(|m| m.handle.is_some())
}
