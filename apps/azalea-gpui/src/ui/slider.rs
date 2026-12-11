//! components/ui/Slider.tsx.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, App, Bounds, ElementId, IntoElement, MouseButton, MouseMoveEvent,
    Pixels, SharedString, Window,
};

use crate::theme::ActiveAz;
use crate::ui::style::{r, Tw};

type OnChange = Rc<dyn Fn(f32, &mut Window, &mut App)>;

#[derive(Default)]
struct Track {
    bounds: Cell<Option<Bounds<Pixels>>>,
    dragging: Cell<bool>,
}

#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    format: Box<dyn Fn(f32) -> String>,
    on_change: Option<OnChange>,
}

pub fn slider(id: impl Into<ElementId>, value: f32, min: f32, max: f32) -> Slider {
    Slider {
        id: id.into(),
        value,
        min,
        max,
        step: 1.,
        format: Box::new(|v| format!("{v}")),
        on_change: None,
    }
}

impl Slider {
    pub fn format(mut self, f: impl Fn(f32) -> String + 'static) -> Self {
        self.format = Box::new(f);
        self
    }
    pub fn on_change(mut self, f: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }
}

fn value_at(x: Pixels, bounds: Bounds<Pixels>, min: f32, max: f32, step: f32) -> Option<f32> {
    let width = f32::from(bounds.size.width);
    if width <= 0. {
        return None;
    }
    let ratio = (f32::from(x - bounds.origin.x) / width).clamp(0., 1.);
    let raw = min + ratio * (max - min);
    let stepped = (raw / step).round() * step;
    Some(stepped.clamp(min, max))
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.az().clone();
        let track = window
            .use_keyed_state(
                ElementId::Name(format!("{}-track", self.id).into()),
                cx,
                |_, _| Rc::new(Track::default()),
            )
            .read(cx)
            .clone();
        let (min, max, step) = (self.min, self.max, self.step);
        let pct = if max == min {
            0.
        } else {
            (self.value - min) / (max - min)
        };
        let label: SharedString = (self.format)(self.value).into();

        let record = track.clone();
        let down_track = track.clone();
        let move_track = track.clone();
        let on_down = self.on_change.clone();
        let on_move = self.on_change.clone();

        let bar = div()
            .id(self.id.clone())
            .relative()
            .flex()
            .h_7()
            .min_w_0()
            .flex_1()
            .cursor_pointer()
            .items_center()
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                down_track.dragging.set(true);
                if let (Some(b), Some(f)) = (down_track.bounds.get(), on_down.as_ref()) {
                    if let Some(v) = value_at(ev.position.x, b, min, max, step) {
                        f(v, window, cx);
                    }
                }
            })
            .child(
                div()
                    .h(r(0.375))
                    .w_full()
                    .rounded_full()
                    .bg(t.bg_card)
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(pct))
                            .rounded_full()
                            .bg(t.accent),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(pct))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .ml(px(-7.))
                            .size(r(0.875))
                            .rounded_full()
                            .bg(t.text)
                            .shadow(vec![gpui::BoxShadow {
                                color: t.accent,
                                offset: gpui::point(px(0.), px(0.)),
                                blur_radius: px(0.),
                                spread_radius: px(2.),
                                inset: false,
                            }]),
                    ),
            )
            .child(
                canvas(
                    move |bounds, _, _| record.bounds.set(Some(bounds)),
                    move |_, _, window, _| {
                        let tr = move_track.clone();
                        let f = on_move.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, _, window, cx| {
                            if !tr.dragging.get() {
                                return;
                            }
                            if !ev.dragging() {
                                tr.dragging.set(false);
                                return;
                            }
                            if let (Some(b), Some(f)) = (tr.bounds.get(), f.as_ref()) {
                                if let Some(v) = value_at(ev.position.x, b, min, max, step) {
                                    f(v, window, cx);
                                }
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );

        div().flex().max_w(r(28.)).flex_col().gap_2().child(
            div().flex().items_center().gap_3().child(bar).child(
                div()
                    .w_12()
                    .flex_none()
                    .text_right()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text)
                    .child(label),
            ),
        )
    }
}
