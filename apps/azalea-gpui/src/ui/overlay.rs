//! Overlays: the dimmed backdrop used by every dialog, ConfirmDialog and the
//! right-hand Drawer.

use gpui::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, Bounds, BoxShadow,
    ElementId, Hsla, IntoElement, ParentElement, Pixels, Point, SharedString, Window,
};

use crate::theme::{rgba8, ActiveAz};
use crate::ui::controls::{button, Variant};
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::{dialog_in, menu_in, popover_in};
use crate::ui::style::Tw;

/// `shadow-2xl`.
pub fn shadow_2xl(color: Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(25.)),
        blur_radius: px(50.),
        spread_radius: px(-12.),
        inset: false,
    }]
}

/// `--shadow-xl` for drawers and popovers.
pub fn shadow_xl(cx: &App) -> Vec<BoxShadow> {
    let dark = !cx.az_theme().is_light();
    vec![BoxShadow {
        color: rgba8(0, 0, 0, if dark { 0.45 } else { 0.12 }),
        offset: point(px(0.), px(20.)),
        blur_radius: px(25.),
        spread_radius: px(-5.),
        inset: false,
    }]
}

/// `fixed inset-0 flex items-center justify-center p-4` with a clickable
/// `bg-black/{alpha}` backdrop behind `content`.
pub fn backdrop(
    id: impl Into<ElementId>,
    alpha: f32,
    on_dismiss: Option<Box<dyn Fn(&mut Window, &mut App)>>,
    content: impl IntoElement,
) -> AnyElement {
    let id = id.into();
    let layer = ElementId::NamedChild(std::sync::Arc::new(id.clone()), "in".into());
    let mut shade = div().id(id).absolute().inset_0().bg(rgba8(0, 0, 0, alpha));
    if let Some(f) = on_dismiss {
        shade = shade.on_click(move |_, window, cx| f(window, cx));
    }
    deferred(dialog_in(
        layer,
        super::rpx(1.),
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(shade)
            .child(content),
    ))
    .with_priority(2)
    .into_any_element()
}

/// The panel used by small dialogs (`max-w-sm rounded-xl border p-5`).
pub fn dialog_panel(max_w_rem: f32, cx: &App) -> gpui::Stateful<gpui::Div> {
    let t = cx.az();
    div()
        .id("dialog-panel")
        .relative()
        .w_full()
        .max_w(crate::ui::r(max_w_rem))
        .rounded_xl_tw()
        .border_1()
        .p_5()
        .bg(t.bg_panel)
        .border_color(t.border)
        .occlude()
        .on_click(|_, _, cx| cx.stop_propagation())
}

pub struct Confirm {
    pub title: SharedString,
    pub message: SharedString,
    pub confirm_label: SharedString,
    /// None where there is nothing to decide.
    pub cancel_label: Option<SharedString>,
    pub danger: bool,
    /// The button that asked: the question opens right under it, not in
    /// the middle of the window.
    pub near: Option<Bounds<Pixels>>,
}

impl Confirm {
    pub fn new(title: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            confirm_label: "Confirm".into(),
            cancel_label: Some("Cancel".into()),
            danger: false,
            near: None,
        }
    }
    /// Only says something.
    pub fn note(title: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self {
            confirm_label: "OK".into(),
            cancel_label: None,
            ..Self::new(title, message)
        }
    }
    pub fn confirm_label(mut self, l: impl Into<SharedString>) -> Self {
        self.confirm_label = l.into();
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn near(mut self, button: Option<Bounds<Pixels>>) -> Self {
        self.near = button;
        self
    }
}

/// `<ConfirmDialog>`: confirm runs `on_confirm` then `on_cancel`, as the web one did.
pub fn confirm_dialog(
    c: &Confirm,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let t = cx.az().clone();
    let cancel_a = on_cancel.clone();
    let cancel_b = on_cancel.clone();
    let cancel_c = on_cancel.clone();
    let content = |panel: gpui::Stateful<gpui::Div>| {
        panel
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(c.title.clone()),
            )
            .child(
                div()
                    .mt_2()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child(c.message.clone()),
            )
            .child(
                div()
                    .mt_5()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .children(c.cancel_label.clone().map(|label| {
                        button("confirm-cancel")
                            .secondary()
                            .label(label)
                            .on_click(move |_, w, cx| cancel_a(w, cx))
                    }))
                    .child(
                        button("confirm-ok")
                            .variant(if c.danger {
                                Variant::Danger
                            } else {
                                Variant::Primary
                            })
                            .label(c.confirm_label.clone())
                            .on_click(move |_, w, cx| {
                                on_confirm(w, cx);
                                cancel_b(w, cx);
                            }),
                    ),
            )
    };
    if let Some(button) = c.near {
        let panel = content(
            dialog_panel(22., cx)
                .w(crate::ui::r(22.))
                .p_4()
                .shadow(shadow_xl(cx)),
        );
        return near_button(button, move |w, cx| cancel_c(w, cx), panel);
    }
    backdrop(
        "confirm-backdrop",
        0.5,
        Some(Box::new(move |w, cx| cancel_c(w, cx))),
        content(dialog_panel(24., cx)),
    )
}

/// Where an element was last drawn, in window coordinates.
pub type Spot = std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>;

/// Fills its parent and keeps the parent's bounds in `spot`.
pub fn spot(spot: &Spot) -> impl IntoElement {
    let spot = spot.clone();
    gpui::canvas(move |b, _, _| spot.set(Some(b)), |_, _, _, _| {})
        .absolute()
        .inset_0()
}

/// A question under the button that asked it. The window stays as it is;
/// a click anywhere else is a no.
fn near_button(
    button: Bounds<Pixels>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    panel: impl IntoElement,
) -> AnyElement {
    deferred(
        div()
            .absolute()
            .inset_0()
            .occlude()
            .child(
                div()
                    .id("confirm-outside")
                    .absolute()
                    .inset_0()
                    .on_click(move |_, w, cx| on_dismiss(w, cx)),
            )
            .child(
                anchored()
                    .anchor(Anchor::TopCenter)
                    .position(point(button.center().x, button.bottom() + px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(popover_in("confirm-near", panel.into_any_element())),
            ),
    )
    .with_priority(2)
    .into_any_element()
}

/// `<Drawer title subtitle footer>`: a 28rem panel docked to the right edge
/// of its relative parent.
pub fn drawer(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    body: impl IntoElement,
    footer: Option<AnyElement>,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    let mut header_text = div().child(
        div()
            .text_base_tw()
            .semibold()
            .text_color(t.text)
            .child(title.into()),
    );
    if let Some(sub) = subtitle {
        header_text = header_text.child(
            div()
                .mt_0p5()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(sub),
        );
    }
    let mut panel = div()
        .id("drawer")
        .absolute()
        .right_0()
        .top_0()
        .h_full()
        .w(crate::ui::r(28.))
        .max_w_full()
        .flex()
        .flex_col()
        .border_l_1()
        .bg(t.bg_panel)
        .border_color(t.border_subtle)
        .shadow(shadow_xl(cx))
        .occlude()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .border_b_1()
                .border_color(t.border_subtle)
                .px_5()
                .py_4()
                .child(header_text)
                .child(
                    div()
                        .id("drawer-close")
                        .rounded_md_tw()
                        .p_1p5()
                        .text_color(t.text_muted)
                        .hover(|s| s.bg(t.bg_card_hover))
                        .on_click(move |_, w, cx| on_close(w, cx))
                        .child(icon(IconName::X).size(18.)),
                ),
        )
        .child(
            div()
                .id("drawer-body")
                .flex_1()
                .overflow_y_scroll()
                .px_5()
                .py_4()
                .child(body),
        );
    if let Some(footer) = footer {
        panel = panel.child(
            div()
                .flex()
                .gap_2()
                .border_t_1()
                .border_color(t.border_subtle)
                .px_5()
                .py_3()
                .child(footer),
        );
    }
    panel
}

/// A popover/menu anchored at a window position (ContextMenu, dropdowns).
pub fn anchored_at(position: Point<Pixels>, content: impl IntoElement) -> AnyElement {
    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(menu_in(content)),
    )
    .with_priority(3)
    .into_any_element()
}
