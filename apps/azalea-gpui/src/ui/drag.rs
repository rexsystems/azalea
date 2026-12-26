//! The label that goes along with the pointer while something is dragged.

use gpui::{div, px, App, AppContext, Context, Entity, IntoElement, Pixels, Point, Render};
use gpui::{ParentElement, SharedString, Styled, Window};

use super::style::Tw;
use crate::theme::ActiveAz;

pub struct DragLabel {
    text: SharedString,
    /// Where in the thing the pointer took hold.
    grabbed: Point<Pixels>,
}

pub fn drag_label(
    text: impl Into<SharedString>,
    grabbed: Point<Pixels>,
    cx: &mut App,
) -> Entity<DragLabel> {
    let text = text.into();
    cx.new(|_| DragLabel { text, grabbed })
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.az().clone();
        // It is laid where the dragged thing was. A wide row or pane taken at
        // its right end would leave the label far from the pointer.
        div()
            .flex()
            .pl(self.grabbed.x + px(14.))
            .pt(self.grabbed.y + px(10.))
            .child(
                div()
                    .rounded_md_tw()
                    .border_1()
                    .border_color(t.accent)
                    .bg(t.bg_panel)
                    .px(px(10.))
                    .py(px(4.))
                    .text_xs_tw()
                    .text_color(t.text)
                    .shadow(super::overlay::shadow_xl(cx))
                    .child(self.text.clone()),
            )
    }
}
