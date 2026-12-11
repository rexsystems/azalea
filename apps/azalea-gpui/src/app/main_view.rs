//! renderMain in App.tsx: the terminal area or the current page.

use gpui::{div, prelude::*, AnyElement, Context, Window};

use crate::app::AppState;
use crate::pages::{self, NavPage};

pub fn render_main(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    if state.viewing_terminal && state.active_tab().is_some() {
        return div().size_full().into_any_element();
    }
    let page = pages::render_nav_page(state, window, cx);
    let _ = NavPage::Settings;
    div().flex().flex_col().size_full().min_h_0().child(page).into_any_element()
}

impl AppState {
    pub fn render_side_panel(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<AnyElement> {
        None
    }
}
