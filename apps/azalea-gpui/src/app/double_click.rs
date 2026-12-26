//! A double click is meant for one thing. When its first half already brought
//! up another (a click connects, and the server's question is there at once),
//! the second half would press what came up under the pointer: cancel the
//! question, or say yes to it.

use std::cell::Cell;

use gpui::{canvas, prelude::*, IntoElement, MouseDownEvent};

/// Open dialogs, and whether the tab on screen is still connecting.
type Screen = (usize, bool);

thread_local! {
    static SCREEN: Cell<Screen> = const { Cell::new((0, false)) };
    /// What the first half of the click was for.
    static FIRST: Cell<Screen> = const { Cell::new((0, false)) };
}

/// What is about to be drawn.
pub fn shows(dialogs: usize, connecting: bool) {
    SCREEN.set((dialogs, connecting));
}

/// Goes first into the window, before anything that can be pressed.
pub fn guard() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|ev: &MouseDownEvent, phase, _, cx| {
                if !phase.capture() {
                    return;
                }
                if ev.click_count < 2 {
                    FIRST.set(SCREEN.get());
                } else if FIRST.get() != SCREEN.get() {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
}
