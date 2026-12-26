//! Shared UI pieces: the Tailwind-equivalent style helpers, icons, and the
//! small components from `components/ui/` (Button, Input, Checkbox, …).

pub mod controls;
pub mod drag;
pub mod field;
pub mod icon;
pub mod motion;
pub mod overlay;
pub mod scroll;
pub mod select;
pub mod select_host;
pub mod slider;
pub mod style;
pub mod tooltip;

pub use controls::*;
pub use icon::{icon, IconName};
pub use overlay::*;
pub use select::{opt, select};
pub use style::{r, rpx, spx, Tw};

/// The app's own width: on Linux the window's shadow counts as window too.
pub fn app_width(window: &gpui::Window) -> gpui::Pixels {
    let shadow = gpui_component::window_paddings(window);
    window.viewport_size().width - shadow.left - shadow.right
}
