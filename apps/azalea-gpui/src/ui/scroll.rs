//! The app's 5px overlay scrollbars (`::-webkit-scrollbar` in globals.css).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, App, Bounds, Div, ElementId, MouseButton, MouseMoveEvent, Pixels,
    Point, ScrollHandle, Stateful, Window,
};

use crate::theme::ActiveAz;

#[derive(Default)]
struct Drag {
    /// Pointer y and scroll offset when the drag started.
    start: Cell<Option<(Pixels, Pixels)>>,
}

/// Wraps `inner` (a stateful div) so it scrolls vertically with the app's thin
/// scrollbar. Returns the outer box; give it the flex sizing of the area.
pub fn vscroll(
    id: impl Into<ElementId>,
    inner: Stateful<Div>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let id: ElementId = id.into();
    let handle = window
        .use_keyed_state(id.clone(), cx, |_, _| ScrollHandle::new())
        .read(cx)
        .clone();
    let drag = window
        .use_keyed_state(ElementId::Name(format!("{id}-drag").into()), cx, |_, _| {
            Rc::new(Drag::default())
        })
        .read(cx)
        .clone();
    let t = cx.az();
    let bounds = handle.bounds();
    let max = handle.max_offset().y;
    let view_h = bounds.size.height;
    let mut out = div()
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .overflow_hidden()
        .child(
            inner
                .overflow_y_scroll()
                .track_scroll(&handle)
                .flex_1()
                .min_h_0(),
        );
    // The thumb is drawn from the last frame's layout. When this frame's
    // layout changes whether or how far the content overflows, draw again so
    // a stale thumb does not linger until the next input event.
    {
        let h = handle.clone();
        let (max0, view0) = (max, view_h);
        out = out.child(
            canvas(
                move |_: Bounds<Pixels>, window, _| {
                    let shown = max0 > px(0.5) && view0 > px(0.);
                    let now = h.max_offset().y > px(0.5) && h.bounds().size.height > px(0.);
                    if shown != now
                        || (now
                            && ((h.max_offset().y - max0).abs() > px(0.5)
                                || (h.bounds().size.height - view0).abs() > px(0.5)))
                    {
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0(),
        );
    }
    if max > px(0.5) && view_h > px(0.) {
        let content_h = view_h + max;
        let thumb_h = (view_h * (view_h / content_h)).max(px(20.));
        let offset = -handle.offset().y;
        let top = (view_h - thumb_h) * (offset / max).clamp(0., 1.);
        let h2 = handle.clone();
        let h3 = handle.clone();
        let d2 = drag.clone();
        let d3 = drag.clone();
        let track_h = view_h - thumb_h;
        out = out.child(
            div()
                .id(ElementId::Name(format!("{id}-thumb").into()))
                .absolute()
                .right_0()
                .top(top)
                .w(px(5.))
                .h(thumb_h)
                .rounded_full()
                .bg(t.border)
                .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                    d2.start.set(Some((ev.position.y, -h2.offset().y)));
                    cx.stop_propagation();
                }),
        );
        // Follow the pointer while the thumb is held, even outside it.
        out = out.child(
            canvas(
                |_, _, _| (),
                move |_: Bounds<Pixels>, _, window, _| {
                    let d = d3.clone();
                    let h = h3.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, _, window, _| {
                        let Some((y0, off0)) = d.start.get() else {
                            return;
                        };
                        if !ev.dragging() {
                            d.start.set(None);
                            return;
                        }
                        if track_h <= px(0.) {
                            return;
                        }
                        let ratio = (ev.position.y - y0) / track_h;
                        let next = (off0 + max * ratio).clamp(px(0.), max);
                        h.set_offset(Point::new(h.offset().x, -next));
                        window.refresh();
                    });
                },
            )
            .absolute()
            .size_0(),
        );
    }
    out
}

/// The scroll handle `vscroll` keeps for `id`, to scroll it from code.
pub fn vscroll_handle(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> ScrollHandle {
    window
        .use_keyed_state(id.into(), cx, |_, _| ScrollHandle::new())
        .read(cx)
        .clone()
}
