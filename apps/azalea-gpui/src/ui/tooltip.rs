//! The `title="…"` hover tooltips.

use gpui::{AnyView, App, SharedString, Window};

pub fn text(label: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label: SharedString = label.into();
    move |window, cx| gpui_component::tooltip::Tooltip::new(label.clone()).build(window, cx)
}
