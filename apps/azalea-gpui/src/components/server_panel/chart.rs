//! Small charts: the last minutes of a number, and how full something is.

use gpui::{canvas, div, point, prelude::*, px, Bounds, Hsla, IntoElement, PathBuilder, Pixels};

/// Values kept for a chart: two minutes with a look every two seconds.
pub const POINTS: usize = 60;

/// Lines over the last minutes, the newest at the right edge. `top` is the
/// value at the upper edge.
pub fn lines(series: Vec<(Vec<f32>, Hsla)>, top: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            for (values, color) in &series {
                let at = places(values, top, bounds);
                let [first, .., last] = at.as_slice() else {
                    continue;
                };
                let mut area = PathBuilder::fill();
                area.move_to(point(first.x, bounds.bottom()));
                for p in &at {
                    area.line_to(*p);
                }
                area.line_to(point(last.x, bounds.bottom()));
                area.close();
                if let Ok(path) = area.build() {
                    window.paint_path(path, color.opacity(0.14));
                }
                let mut line = PathBuilder::stroke(px(1.5));
                line.move_to(*first);
                for p in &at[1..] {
                    line.line_to(*p);
                }
                if let Ok(path) = line.build() {
                    window.paint_path(path, *color);
                }
            }
        },
    )
    .w_full()
    .h_full()
}

fn places(values: &[f32], top: f32, bounds: Bounds<Pixels>) -> Vec<gpui::Point<Pixels>> {
    let step = bounds.size.width / (POINTS - 1) as f32;
    // The line is 1.5 px thick and stays inside.
    let height = bounds.size.height - px(2.);
    let skip = values.len().saturating_sub(POINTS);
    let values = &values[skip..];
    let empty = POINTS - values.len();
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let share = (v / top.max(f32::EPSILON)).clamp(0., 1.);
            point(
                bounds.left() + step * (empty + i) as f32,
                bounds.bottom() - px(1.) - height * share,
            )
        })
        .collect()
}

/// A bar filled to `percent`.
pub fn bar(percent: f32, color: Hsla, track: Hsla) -> gpui::Div {
    div()
        .w_full()
        .h(px(5.))
        .rounded_full()
        .bg(track)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(gpui::relative((percent / 100.).clamp(0., 1.)))
                .bg(color),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn the_newest_value_is_at_the_right_edge() {
        let bounds = Bounds::new(point(px(10.), px(0.)), size(px(118.), px(22.)));
        let at = places(&[0., 50., 200.], 100., bounds);
        assert_eq!(at.len(), 3);
        assert_eq!(at[2], point(px(128.), px(1.)), "and none leaves the chart");
        assert_eq!(at[1].y, px(11.));
        assert_eq!(at[0], point(px(124.), px(21.)));
        assert_eq!(places(&[1.; 200], 1., bounds).len(), POINTS);
    }
}
