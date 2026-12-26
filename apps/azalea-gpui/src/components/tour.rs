//! A look around for somebody new: a few cards that point at things, one at a
//! time. Once on the first page, and once beside the first terminal.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    canvas, div, point, prelude::*, px, size, Animation, AnimationExt as _, AnyElement, Bounds,
    Context, FocusHandle, IntoElement, KeyDownEvent, Pixels, Size, Window,
};

use crate::api;
use crate::app::{AppState, TabStatus};
use crate::kv;
use crate::pages::NavPage;
use crate::theme::{rgba8, ActiveAz};
use crate::ui::controls::button;
use crate::ui::style::{rpx, Tw};

/// Set for somebody who just started, and removed once it was shown.
const DUE_HOME: &str = "azalea-tour-home";
const DUE_TERMINAL: &str = "azalea-tour-terminal";
/// The shell has said hello by then.
const AFTER_CONNECT: Duration = Duration::from_millis(1500);

/// In rems. It is as tall as its text; this is about the most it gets.
const CARD: Size<f32> = Size {
    width: 21.,
    height: 13.,
};

/// Something a card can point at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    /// All of the app, without the shadow Linux windows have around it.
    App,
    Search,
    NewHost,
    Files,
    Commands,
    Server,
    Agent,
    Split,
}

thread_local! {
    static FRAME: Cell<u64> = const { Cell::new(0) };
    /// Where they were drawn, and in which frame.
    static PLACES: RefCell<HashMap<Mark, (u64, Bounds<Pixels>)>> = RefCell::default();
}

/// Put into an element, so that a card finds it.
pub fn mark(what: Mark) -> impl IntoElement {
    canvas(
        move |bounds, _, _| {
            PLACES.with_borrow_mut(|places| places.insert(what, (FRAME.get(), bounds)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// Where it is, if it was on screen a moment ago.
fn place(what: Mark) -> Option<Bounds<Pixels>> {
    let (frame, bounds) = PLACES.with_borrow(|places| places.get(&what).copied())?;
    let seen = frame + 1 >= FRAME.get() && bounds.size.width > px(1.);
    seen.then_some(bounds)
}

struct Step {
    mark: Mark,
    title: &'static str,
    text: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Home,
    Terminal,
}

impl Part {
    fn steps(self) -> Vec<Step> {
        let step = |mark, title, text| Step { mark, title, text };
        match self {
            Part::Home => vec![
                step(
                    Mark::Search,
                    "Connect",
                    "Type ssh user@server here and press Enter. Once it is saved, a few letters of its name are enough.",
                ),
                step(
                    Mark::NewHost,
                    "Add your servers",
                    "Save one with its key or password. Coming from PuTTY, WinSCP, Termius or MobaXterm? Settings → Import brings them over.",
                ),
                step(
                    Mark::Files,
                    "Files",
                    "Browse, edit and move the files of your servers, no terminal needed.",
                ),
                step(
                    Mark::Commands,
                    "Everything by its name",
                    if cfg!(target_os = "macos") {
                        "⌘ / finds any server, page or action. Type a few letters of it."
                    } else {
                        "Ctrl / finds any server, page or action. Type a few letters of it."
                    },
                ),
            ],
            Part::Terminal => vec![
                step(
                    Mark::Server,
                    "This server",
                    "How it is doing right now, what is wrong with it, its logs and its websites. Nothing gets installed on it.",
                ),
                step(
                    Mark::Agent,
                    "Claude Code or Codex",
                    "The one you have on your computer works in this terminal, with your own account. It asks before it runs something.",
                ),
                step(
                    Mark::Split,
                    "Side by side",
                    "Puts another terminal next to this one. Dragging a tab onto a terminal does the same.",
                ),
            ],
        }
    }

    fn due(self) -> &'static str {
        match self {
            Part::Home => DUE_HOME,
            Part::Terminal => DUE_TERMINAL,
        }
    }
}

#[derive(Default)]
pub struct TourUi {
    running: Option<Running>,
    /// A terminal has been connected for a moment.
    terminal_ready: bool,
    focus: Option<FocusHandle>,
}

struct Running {
    part: Part,
    steps: Vec<Step>,
    at: usize,
}

/// Where a card goes. How tall it is only shows once it is drawn, so one that
/// is above something hangs from its bottom.
#[derive(Debug, PartialEq)]
struct Place {
    left: Pixels,
    top: Option<Pixels>,
    bottom: Option<Pixels>,
}

/// Next to what it points at, inside the window: below it, above it, or
/// beside it.
fn card_place(target: Bounds<Pixels>, card: Size<Pixels>, window: Size<Pixels>) -> Place {
    let (gap, edge) = (px(14.), px(12.));
    let fit = |at: Pixels, length: Pixels, all: Pixels| at.min(all - length - edge).max(edge);
    let below = |left, top| Place {
        left,
        top: Some(top),
        bottom: None,
    };
    let x = fit(target.left(), card.width, window.width);
    if target.bottom() + gap + card.height + edge <= window.height {
        return below(x, target.bottom() + gap);
    }
    if target.top() - gap - card.height >= edge {
        return Place {
            left: x,
            top: None,
            bottom: Some(window.height - target.top() + gap),
        };
    }
    let y = fit(target.top(), card.height, window.height);
    let right = target.right() + gap;
    if right + card.width + edge <= window.width {
        return below(right, y);
    }
    let left = target.left() - gap - card.width;
    below(fit(left, card.width, window.width), y)
}

impl AppState {
    /// Somebody new is here.
    pub fn tour_due(&mut self) {
        kv::set(DUE_HOME, "1");
        kv::set(DUE_TERMINAL, "1");
    }

    /// Shows what there is on this page, from the command palette.
    pub fn tour_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ssh = self.active_tab().is_some_and(|tab| self.tab_is_ssh(tab));
        if self.viewing_terminal && ssh {
            kv::set(DUE_TERMINAL, "1");
            self.tour.terminal_ready = true;
        } else {
            kv::set(DUE_HOME, "1");
            self.navigate(NavPage::Home, window, cx);
        }
        cx.notify();
    }

    /// A terminal connected: its part comes once the shell is there.
    pub fn tour_after_connect(&mut self, cx: &mut Context<Self>) {
        if self.tour.terminal_ready || kv::get(DUE_TERMINAL).is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AFTER_CONNECT).await;
            let _ = this.update(cx, |this, cx| {
                this.tour.terminal_ready = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// Something is open on top of the page.
    fn tour_covered(&self) -> bool {
        self.context_menu.is_some()
            || self.pending_confirm.is_some()
            || self.pending_prompt.is_some()
            || self.command_palette_open
            || self.account_panel_open
            || self.show_host_drawer()
            || !self.unknown_host_keys.is_empty()
            || !self.key_mismatches.is_empty()
            || !self.auth_prompts.is_empty()
            || self.sync_dialogs.asks()
    }

    /// Starts what is due, once what it points at is on screen.
    fn tour_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let part = if !self.viewing_terminal {
            let page = matches!(self.nav_page, NavPage::Home | NavPage::Hosts);
            Part::Home.some_if(page)
        } else {
            let tab = self.active_tab();
            let tab = tab.filter(|tab| tab.status == TabStatus::Connected);
            let ssh = tab.is_some_and(|t| self.tab_is_ssh(t) && !api::is_local_session(&t.id));
            Part::Terminal.some_if(ssh && self.tour.terminal_ready)
        };
        let part = part.filter(|part| kv::get(part.due()).is_some());
        let Some(part) = part.filter(|_| self.onboarded == Some(true) && !self.tour_covered())
        else {
            return;
        };
        let steps: Vec<Step> = part.steps();
        let steps: Vec<Step> = steps
            .into_iter()
            .filter(|s| place(s.mark).is_some())
            .collect();
        if steps.is_empty() {
            return;
        }
        self.tour.running = Some(Running { part, steps, at: 0 });
        let focus = self.tour.focus.get_or_insert_with(|| cx.focus_handle());
        window.focus(&focus.clone(), cx);
    }

    fn tour_go(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(running) = &mut self.tour.running else {
            return;
        };
        let to = running.at.saturating_add_signed(by);
        if to < running.steps.len() {
            running.at = to;
            cx.notify();
        } else {
            self.tour_end(false, window, cx);
        }
    }

    /// `all`: the other part won't come either.
    fn tour_end(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(running) = self.tour.running.take() else {
            return;
        };
        kv::remove(running.part.due());
        if all {
            kv::remove(DUE_HOME);
            kv::remove(DUE_TERMINAL);
        }
        if self.viewing_terminal {
            self.focus_active_terminal(cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub fn render_tour(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        FRAME.set(FRAME.get() + 1);
        if self.tour.running.is_none() {
            self.tour_check(window, cx);
        }
        let running = self.tour.running.as_ref()?;
        let (at, count) = (running.at, running.steps.len());
        let step = &running.steps[at];
        let (title, text) = (step.title, step.text);
        // The page changed under it.
        let Some((app, target)) = place(Mark::App).zip(place(step.mark)) else {
            self.tour_end(false, window, cx);
            return None;
        };
        let target = Bounds::new(target.origin - app.origin, target.size);
        let t = cx.az().clone();
        let all = app.size;
        let room = Bounds::new(point(px(0.), px(0.)), all).dilate(px(-2.));
        let hole = target.dilate(px(5.)).intersect(&room);
        let shade = |bounds: Bounds<Pixels>| {
            div()
                .absolute()
                .left(bounds.left())
                .top(bounds.top())
                .w(bounds.size.width.max(px(0.)))
                .h(bounds.size.height.max(px(0.)))
                .bg(rgba8(0, 0, 0, 0.62))
        };
        let shades = [
            Bounds::new(point(px(0.), px(0.)), size(all.width, hole.top())),
            Bounds::new(
                point(px(0.), hole.bottom()),
                size(all.width, all.height - hole.bottom()),
            ),
            Bounds::new(
                point(px(0.), hole.top()),
                size(hole.left(), hole.size.height),
            ),
            Bounds::new(
                point(hole.right(), hole.top()),
                size(all.width - hole.right(), hole.size.height),
            ),
        ]
        .map(shade);
        let dots = (0..count).map(|i| {
            let on = i == at;
            div()
                .size(px(6.))
                .rounded_full()
                .bg(if on { t.text } else { t.border })
        });
        let card = div()
            .id("tour-card")
            .flex()
            .flex_col()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border)
            .bg(t.bg_panel)
            .shadow(crate::ui::shadow_2xl(rgba8(0, 0, 0, 0.5)))
            .p_4()
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(title),
            )
            .child(
                div()
                    .mt_1()
                    .mb_4()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child(text),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex().flex_1().gap_1p5().children(dots))
                    .when(at + 1 < count, |d| {
                        d.child(button("tour-skip").ghost().bar().label("Skip").on_click(
                            cx.listener(|this, _, window, cx| this.tour_end(true, window, cx)),
                        ))
                    })
                    .child(
                        button("tour-next")
                            .primary()
                            .bar()
                            .label(if at + 1 < count { "Next" } else { "Got it" })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.tour_go(1, window, cx)),
                            ),
                    ),
            );
        let place = card_place(hole, CARD.map(rpx), all);
        let focus = self.tour.focus.clone()?;
        Some(
            div()
                .id("tour")
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&focus)
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    cx.stop_propagation();
                    match ev.keystroke.key.as_str() {
                        "enter" | "space" | "right" | "down" => this.tour_go(1, window, cx),
                        "left" | "up" => this.tour_go(-1, window, cx),
                        "escape" => this.tour_end(true, window, cx),
                        _ => {}
                    }
                }))
                .children(shades)
                .child(
                    div()
                        .absolute()
                        .left(hole.left())
                        .top(hole.top())
                        .w(hole.size.width)
                        .h(hole.size.height)
                        .rounded(px(10.))
                        .border_2()
                        .border_color(t.accent),
                )
                .child(
                    div()
                        .absolute()
                        .left(place.left)
                        .when_some(place.top, |d, top| d.top(top))
                        .when_some(place.bottom, |d, bottom| d.bottom(bottom))
                        .w(rpx(CARD.width))
                        .child(card)
                        .with_animation(
                            ("tour-step", at),
                            Animation::new(Duration::from_millis(180))
                                .with_easing(gpui::ease_out_quint()),
                            |card, delta| card.opacity(delta).mt(px(8. * (1. - delta))),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Part {
    fn some_if(self, yes: bool) -> Option<Self> {
        yes.then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_stays_in_the_window() {
        let window = size(px(1000.), px(700.));
        let card = size(px(330.), px(200.));
        let at = |x: f32, y: f32, w: f32, h: f32| {
            let target = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
            let place = card_place(target, card, window);
            let top = place.top.unwrap_or_else(|| {
                let bottom = place.bottom.expect("one of the two");
                window.height - bottom - card.height
            });
            let drawn = Bounds::new(point(place.left, top), card);
            assert!(!drawn.intersects(&target), "{x} {y}");
            assert!(drawn.left() >= px(0.) && drawn.right() <= window.width);
            assert!(drawn.top() >= px(0.) && drawn.bottom() <= window.height);
            place
        };
        // Below, lined up with it.
        let place = at(100., 100., 200., 40.);
        assert_eq!((place.left, place.top), (px(100.), Some(px(154.))));
        // At the right edge it moves in, at the bottom it goes above.
        assert_eq!(at(900., 10., 90., 30.).left, px(1000. - 330. - 12.));
        assert_eq!(at(20., 660., 90., 30.).bottom, Some(px(700. - 660. + 14.)));
        // Something as tall as the window has it beside.
        assert_eq!(at(0., 0., 200., 700.).left, px(214.));
        assert!(at(800., 0., 200., 700.).left < px(800.));
    }
}
