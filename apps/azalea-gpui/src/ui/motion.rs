//! Movements that show where something came from. All of them stand still
//! when animations are off (`App::reduce_motion`).

use std::time::Duration;

use gpui::{
    div, ease_out_quint, prelude::*, px, Animation, AnimationExt as _, AnyElement, ElementId,
    IntoElement, SpringAnimation, SpringConfig, Styled,
};

const LAYER: u64 = 300;
const MENU: u64 = 200;
/// Between one row of a list and the next.
const STEP: u64 = 32;
/// Rows past this one come together: a long list shouldn't keep you waiting.
const STEPS: usize = 10;

fn once(ms: u64) -> Animation {
    Animation::new(Duration::from_millis(ms))
}

/// Goes a little past its end and settles there.
fn settle(x: f32) -> f32 {
    let back = x - 1.;
    1. + 2.4 * back.powi(3) + 1.4 * back.powi(2)
}

fn ease(x: f32) -> f32 {
    ease_out_quint()(x)
}

/// Part of a time that starts after `delay`, both in milliseconds.
fn after(delay: u64, length: u64, x: f32) -> f32 {
    let now = x * (delay + length) as f32;
    ((now - delay as f32) / length as f32).clamp(0., 1.)
}

/// Appears in place.
pub fn fade_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    el.with_animation(id, once(LAYER).with_easing(ease_out_quint()), |el, x| {
        el.opacity(x)
    })
    .into_any_element()
}

/// Comes up into its place: a page, a tab, a message.
pub fn rise_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    row_in(id, 0, el)
}

/// Like [`rise_in`], for the row at `order` of a list: one after the other.
pub fn row_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    order: usize,
    el: E,
) -> AnyElement {
    let delay = STEP * order.min(STEPS) as u64;
    el.relative()
        .with_animation(id, once(delay + LAYER), move |el, x| {
            let x = ease(after(delay, LAYER, x));
            el.opacity(x).top(px(18. * (1. - x)))
        })
        .into_any_element()
}

/// Drops from where it was opened: menus and lists.
pub fn menu_in(content: impl IntoElement) -> AnyElement {
    div()
        .relative()
        .child(content)
        .with_animation("menu-in", once(MENU), |el, x| {
            el.opacity(ease(x)).top(px(-12. * (1. - settle(x))))
        })
        .into_any_element()
}

/// An entry of a menu, sliding in after the one above it.
pub fn entry_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    order: usize,
    el: E,
) -> AnyElement {
    let delay = 18 * order.min(STEPS) as u64;
    el.relative()
        .with_animation(id, once(delay + MENU), move |el, x| {
            let x = ease(after(delay, MENU, x));
            el.opacity(x).left(px(-10. * (1. - x)))
        })
        .into_any_element()
}

/// A dialog's whole layer. Its padding moves the dialog, not the shade.
pub fn dialog_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    padding: gpui::Pixels,
    layer: E,
) -> AnyElement {
    layer
        .with_animation(id, once(LAYER), move |el, x| {
            // Padding can't go below zero, so the overshoot stays inside it.
            let down = 56. * (1. - settle(x));
            el.opacity(ease(x)).pt((padding + px(down)).max(px(0.)))
        })
        .into_any_element()
}

/// Drops from the toolbar button it belongs to.
pub fn popover_in(id: impl Into<ElementId>, popover: AnyElement) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(popover)
        .with_animation(id, once(MENU), |el, x| {
            el.opacity(ease(x)).top(px(-16. * (1. - settle(x))))
        })
        .into_any_element()
}

/// Comes in from the right edge it is docked to.
pub fn drawer_in<E: Styled + IntoElement + 'static>(el: E) -> AnyElement {
    el.with_animation("drawer-in", once(LAYER), |el, x| {
        let x = ease(x);
        el.opacity(x).right(px(-90. * (1. - x)))
    })
    .into_any_element()
}

/// A panel beside the terminal. It has its full width from the start and only
/// its picture moves, so the terminal is resized once.
pub fn panel_in<E: Styled + IntoElement + 'static>(id: impl Into<ElementId>, el: E) -> AnyElement {
    el.relative()
        .with_animation(id, once(LAYER), |el, x| {
            let x = ease(x);
            el.opacity(x).left(px(64. * (1. - x)))
        })
        .into_any_element()
}

/// A tab opening in the bar: it grows to `width` and pushes the others.
pub fn tab_in<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    width: gpui::Pixels,
    el: E,
) -> AnyElement {
    el.with_animation(id, once(LAYER), move |el, x| {
        if x >= 1. {
            return el;
        }
        let x = ease(x);
        el.opacity(x).min_w_0().max_w(width * x)
    })
    .into_any_element()
}

/// Three dots taking turns, while something is being worked on.
pub fn working(color: gpui::Hsla) -> AnyElement {
    let dots = (0..3usize).map(|i| {
        div()
            .relative()
            .size(super::spx(5.))
            .rounded_full()
            .bg(color)
            .with_animation(("working", i), once(1100).repeat(), move |dot, x| {
                let turn = (x - i as f32 * 0.16).rem_euclid(1.);
                let up = (turn * 2. * std::f32::consts::PI).sin().max(0.);
                dot.opacity(0.35 + 0.65 * up).top(px(-3. * up))
            })
    });
    div()
        .flex()
        .items_center()
        .gap_1()
        .children(dots)
        .into_any_element()
}

/// Quick, and without going past its end.
pub fn slide_to(at: f32) -> SpringAnimation<f32> {
    SpringAnimation::new(SpringConfig::new(1600., 80., 1.)).to(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_ends_exactly_in_place() {
        assert_eq!((settle(1.), ease(1.)), (1., 1.));
        assert!(settle(0.).abs() < 1e-5 && settle(0.7) > 1.);
        assert_eq!(after(320, 300, 0.4), 0.);
        assert_eq!(after(320, 300, 1.), 1.);
    }
}
