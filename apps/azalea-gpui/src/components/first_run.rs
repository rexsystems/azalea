//! FirstRunWizard.tsx.

use gpui::{div, prelude::*, AnyElement, Context, Window};

use crate::app::AppState;

pub fn render(_state: &mut AppState, _window: &mut Window, _cx: &mut Context<AppState>) -> AnyElement {
    div().size_full().into_any_element()
}
