//! The pages behind the main navigation.

use gpui::{div, prelude::*, AnyElement, Context, IntoElement, WeakEntity, Window};

use crate::app::AppState;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavPage {
    Home,
    Hosts,
    Keys,
    Snippets,
    Logs,
    Settings,
}

pub struct Pages {
    pub app: WeakEntity<AppState>,
}

impl Pages {
    pub fn new(app: WeakEntity<AppState>, _window: &mut Window, _cx: &mut Context<AppState>) -> Self {
        Self { app }
    }

    pub fn render_page(
        &mut self,
        page: NavPage,
        _window: &mut Window,
        _cx: &mut Context<AppState>,
    ) -> AnyElement {
        div().p_6().child(format!("{page:?}")).into_any_element()
    }
}
