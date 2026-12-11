//! The system tray icon (voice assistant / close-to-tray), as Tauri's
//! `voice::setup_tray` built it: left click opens Azalea, and the menu has
//! Open Azalea, Disable voice assistant and Quit Azalea. Menu clicks go to the
//! backend's `handle_tray_action` with the same ids ("show", "pause", "quit").
//!
//! The backend decides when the icon shows and what its tooltip says, and
//! tells us through `set`. On Linux the icon is a StatusNotifierItem over
//! D-Bus (no GTK loop needed); on macOS and Windows it is the `tray-icon`
//! crate Tauri itself used.

use futures::channel::mpsc;
use futures::StreamExt;
use gpui::App;

const ID: &str = "azalea-voice";

/// Turns a tray click into the backend's tray action on the UI thread.
#[allow(dead_code)]
fn listen(cx: &mut App) -> mpsc::UnboundedSender<&'static str> {
    let (tx, mut rx) = mpsc::unbounded::<&'static str>();
    cx.spawn(async move |cx| {
        while let Some(action) = rx.next().await {
            cx.update(|cx| {
                let core = crate::bridge::core(cx);
                azalea_core::voice::handle_tray_action(&core, action);
            });
        }
    })
    .detach();
    tx
}

#[allow(dead_code)]
fn icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let img = crate::window_icon()?;
    Some((img.as_raw().clone(), img.width(), img.height()))
}

/// The app icon scaled to `size` px with a high-quality filter.
#[allow(dead_code)]
fn sized_rgba(size: u32) -> Option<(Vec<u8>, u32, u32)> {
    let img = crate::window_icon()?;
    let scaled = image::imageops::resize(
        img.as_ref(),
        size,
        size,
        image::imageops::FilterType::Lanczos3,
    );
    Some((scaled.into_raw(), size, size))
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use std::cell::RefCell;

    struct Tray {
        tooltip: String,
        icon: Vec<ksni::Icon>,
        tx: mpsc::UnboundedSender<&'static str>,
    }

    impl Tray {
        fn send(&self, action: &'static str) {
            let _ = self.tx.unbounded_send(action);
        }
    }

    impl ksni::Tray for Tray {
        fn id(&self) -> String {
            ID.into()
        }
        fn title(&self) -> String {
            "Azalea".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            self.icon.clone()
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: self.tooltip.clone(),
                ..Default::default()
            }
        }
        fn activate(&mut self, _x: i32, _y: i32) {
            self.send("show");
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            let item = |label: &str, action: &'static str| -> ksni::MenuItem<Self> {
                StandardItem {
                    label: label.into(),
                    activate: Box::new(move |tray: &mut Self| tray.send(action)),
                    ..Default::default()
                }
                .into()
            };
            vec![
                item("Open Azalea", "show"),
                item("Disable voice assistant", "pause"),
                item("Quit Azalea", "quit"),
            ]
        }
    }

    struct State {
        tx: mpsc::UnboundedSender<&'static str>,
        icon: Vec<ksni::Icon>,
        handle: Option<Handle<Tray>>,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    pub fn init(cx: &mut App) {
        let tx = listen(cx);
        // StatusNotifierItem wants ARGB32 in network byte order.
        // Several sizes, so the tray host picks a sharp one instead of
        // scaling the 256px image down.
        let icon = [16, 22, 24, 32, 48, 64, 256]
            .into_iter()
            .filter_map(sized_rgba)
            .map(|(rgba, width, height)| {
                let data = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[3], p[0], p[1], p[2]])
                    .collect();
                ksni::Icon {
                    width: width as i32,
                    height: height as i32,
                    data,
                }
            })
            .collect();
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                tx,
                icon,
                handle: None,
            })
        });
    }

    pub fn set(visible: bool, tooltip: &str, _cx: &mut App) {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            let Some(state) = s.as_mut() else { return };
            let live = state.handle.as_ref().is_some_and(|h| !h.is_closed());
            if visible && live {
                let tooltip = tooltip.to_string();
                if let Some(handle) = &state.handle {
                    handle.update(move |tray| tray.tooltip = tooltip);
                }
            } else if visible {
                let tray = Tray {
                    tooltip: tooltip.into(),
                    icon: state.icon.clone(),
                    tx: state.tx.clone(),
                };
                // Keep the item up even when no tray host is running yet, so it
                // shows once one starts (as libappindicator did for Tauri).
                match tray.assume_sni_available(true).spawn() {
                    Ok(handle) => state.handle = Some(handle),
                    Err(error) => eprintln!("Could not show the tray icon: {error}"),
                }
            } else if let Some(handle) = state.handle.take() {
                // Dropping the awaiter doesn't cancel the shutdown.
                drop(handle.shutdown());
            }
        });
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    thread_local! {
        static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    pub fn init(cx: &mut App) {
        let tx = listen(cx);
        let show = MenuItem::with_id("show", "Open Azalea", true, None);
        let pause = MenuItem::with_id("pause", "Disable voice assistant", true, None);
        let quit = MenuItem::with_id("quit", "Quit Azalea", true, None);
        let menu = Menu::new();
        if menu.append_items(&[&show, &pause, &quit]).is_err() {
            return;
        }
        let menu_tx = tx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = match event.id.as_ref() {
                "show" => "show",
                "pause" => "pause",
                "quit" => "quit",
                _ => return,
            };
            let _ = menu_tx.unbounded_send(action);
        }));
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                let _ = tx.unbounded_send("show");
            }
        }));
        let mut builder = TrayIconBuilder::new()
            .with_id(ID)
            .with_menu(Box::new(menu))
            .with_tooltip("Azalea voice assistant")
            .with_menu_on_left_click(false);
        if let Some(icon) = tray_image() {
            builder = builder.with_icon(icon);
        }
        match builder.build() {
            Ok(tray) => {
                // Hidden until the backend says otherwise.
                let _ = tray.set_visible(false);
                TRAY.with(|t| *t.borrow_mut() = Some(tray));
            }
            Err(error) => eprintln!("Could not initialize the system tray: {error}"),
        }
    }

    /// On Windows, the executable's icon resource at the system's small-icon
    /// size, so the tray gets the hand-drawn 16/24/32px images rather than a
    /// scaled-down 256px one.
    #[cfg(target_os = "windows")]
    fn tray_image() -> Option<tray_icon::Icon> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSMICON, SM_CYSMICON,
        };
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
        let size = (w > 0 && h > 0).then_some((w as u32, h as u32));
        tray_icon::Icon::from_resource(1, size).ok().or_else(|| {
            icon_rgba().and_then(|(rgba, w, h)| tray_icon::Icon::from_rgba(rgba, w, h).ok())
        })
    }

    /// macOS draws the status item at menu-bar height and scales the image.
    #[cfg(target_os = "macos")]
    fn tray_image() -> Option<tray_icon::Icon> {
        let (rgba, w, h) = sized_rgba(64)?;
        tray_icon::Icon::from_rgba(rgba, w, h).ok()
    }

    pub fn set(visible: bool, tooltip: &str, _cx: &mut App) {
        TRAY.with(|t| {
            if let Some(tray) = t.borrow().as_ref() {
                let _ = tray.set_visible(visible);
                let _ = tray.set_tooltip(Some(tooltip));
            }
        });
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod imp {
    use gpui::App;
    pub fn init(_cx: &mut App) {}
    pub fn set(_visible: bool, _tooltip: &str, _cx: &mut App) {}
}

pub use imp::{init, set};
