//! ConnectionScreen.tsx and ReconnectOverlay.tsx.

use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, relative, Animation, AnimationExt, AnyElement, BoxShadow, Context, Hsla,
    SharedString, Task, Window,
};

use crate::app::{AppState, ReconnectInfo, ReconnectPhase, TabStatus};
use crate::components::host_status::host_os_icon;
use crate::theme::{css, mix, ActiveAz};
use crate::ui::{icon, r, rpx, IconName, Tw};

/// The connect screen's own state (entered/exiting, shownDone and timers).
pub struct ConnectAnim {
    tab_id: String,
    opened: Instant,
    shown_done: usize,
    fill_at: [Option<Instant>; 3],
    step_timer: Option<Task<()>>,
    exit_at: Option<Instant>,
    exit_task: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepState {
    Pending,
    Active,
    Done,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Connecting,
    Connected,
    Error,
}

struct Step {
    label: &'static str,
    description: &'static str,
    icon: IconName,
    state: StepState,
}

const STEP_MS: u64 = 260;
const ENTER_MS: f32 = 320.;
const EXIT_HOLD_MS: u64 = 320;
const EXIT_MS: f32 = 360.;
const FILL_MS: f32 = 520.;
const NODE: f32 = 2.75; // --connect-node-size, rem

fn build_steps(logs: &[String], status: Status) -> Vec<Step> {
    let mk = |label, description, icon, state| Step {
        label,
        description,
        icon,
        state,
    };
    if status == Status::Connected {
        return vec![
            mk("Reach", "TCP open", IconName::Network, StepState::Done),
            mk("Auth", "Credentials", IconName::KeyRound, StepState::Done),
            mk(
                "Shell",
                "Session",
                IconName::SquareTerminal,
                StepState::Done,
            ),
        ];
    }
    let joined = logs.join("\n").to_lowercase();
    let has = |n: &str| joined.contains(n);
    let tcp = has("tcp connection established") || has("authenticating");
    let auth_started = has("authenticating");
    let auth_ok = has("authentication successful") || has("opening shell") || has("shell ready");
    let shell_started = has("opening shell") || has("shell ready");
    let shell_ok = has("shell ready");
    let failed = status == Status::Error;
    let mark = |done: bool, active_when: bool, fail_here: bool| {
        if done {
            StepState::Done
        } else if failed && fail_here {
            StepState::Failed
        } else if active_when && !failed {
            StepState::Active
        } else {
            StepState::Pending
        }
    };
    vec![
        mk(
            "Reach",
            "TCP open",
            IconName::Network,
            mark(tcp, true, !tcp),
        ),
        mk(
            "Auth",
            "Credentials",
            IconName::KeyRound,
            mark(auth_ok, auth_started || tcp, auth_started && !auth_ok),
        ),
        mk(
            "Shell",
            "Session",
            IconName::SquareTerminal,
            mark(
                shell_ok,
                shell_started || auth_ok,
                shell_started && !shell_ok,
            ),
        ),
    ]
}

fn ease_out(t: f32) -> f32 {
    // cubic-bezier(0.22, 1, 0.36, 1) is close to an ease-out quint.
    1. - (1. - t.clamp(0., 1.)).powi(5)
}

fn grow(mut d: gpui::Div, w: f32) -> gpui::Div {
    d.style().flex_grow = Some(w);
    d
}

fn ms_since(i: Instant) -> f32 {
    i.elapsed().as_secs_f32() * 1000.
}

fn ring(spread: f32, color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(spread),
        inset: false,
    }
}

impl AppState {
    /// ConnectionScreen for the overlay tab.
    pub fn render_connection_screen_impl(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.tabs.iter().find(|t| t.id == id)?.clone();
        let status = match tab.status {
            TabStatus::Error => Status::Error,
            TabStatus::Connected => Status::Connected,
            _ if tab.had_connected => Status::Connected,
            _ => Status::Connecting,
        };
        // key={overlayTab.id}: a new tab starts a new screen.
        if self.connect_anim.as_ref().is_none_or(|a| a.tab_id != id) {
            self.connect_anim = Some(ConnectAnim {
                tab_id: id.to_string(),
                opened: Instant::now(),
                shown_done: 0,
                fill_at: [None; 3],
                step_timer: None,
                exit_at: None,
                exit_task: None,
            });
        }

        let steps = build_steps(&tab.logs, status);
        let target_done = match status {
            Status::Connected => steps.len(),
            Status::Error => steps
                .iter()
                .position(|s| s.state == StepState::Failed)
                .unwrap_or_else(|| steps.iter().filter(|s| s.state == StepState::Done).count()),
            Status::Connecting => steps.iter().filter(|s| s.state == StepState::Done).count(),
        };

        let anim = self.connect_anim.as_mut()?;
        // Steps tick over one at a time, 260ms apart.
        if anim.shown_done < target_done && anim.step_timer.is_none() {
            anim.step_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(STEP_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(a) = this.connect_anim.as_mut() {
                        a.step_timer = None;
                        if a.shown_done < 3 {
                            a.fill_at[a.shown_done] = Some(Instant::now());
                        }
                        a.shown_done += 1;
                    }
                    cx.notify();
                });
            }));
        }
        if anim.shown_done > target_done {
            anim.shown_done = target_done;
        }
        // Connected: hold, fade out, then clear the overlay.
        if status == Status::Connected && anim.shown_done >= steps.len() && anim.exit_task.is_none()
        {
            let tab_id = anim.tab_id.clone();
            anim.exit_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(EXIT_HOLD_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(a) = this.connect_anim.as_mut() {
                        a.exit_at = Some(Instant::now());
                    }
                    cx.notify();
                });
                cx.background_executor()
                    .timer(Duration::from_millis(EXIT_MS as u64))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.connect_overlay_tab_id.as_deref() == Some(tab_id.as_str()) {
                        this.connect_overlay_tab_id = None;
                    }
                    this.connect_anim = None;
                    cx.notify();
                });
            }));
        }
        let shown_done = anim.shown_done;
        let fill_at = anim.fill_at;
        let entered = (ms_since(anim.opened) / ENTER_MS).min(1.);
        let exiting = anim.exit_at.map(|e| (ms_since(e) / EXIT_MS).min(1.));
        let animating = entered < 1.
            || exiting.is_some_and(|e| e < 1.)
            || fill_at.iter().flatten().any(|f| ms_since(*f) < FILL_MS);
        if animating {
            window.request_animation_frame();
        }

        let visual: Vec<StepState> = steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if status == Status::Error && s.state == StepState::Failed && i == target_done {
                    StepState::Failed
                } else if i < shown_done {
                    StepState::Done
                } else if i == shown_done
                    && shown_done < steps.len()
                    && !(status == Status::Error && i == target_done)
                {
                    StepState::Active
                } else {
                    StepState::Pending
                }
            })
            .collect();

        let t = cx.az().clone();
        let all_done = shown_done >= steps.len();
        let active_label = visual
            .iter()
            .position(|s| *s == StepState::Active)
            .map(|i| steps[i].label);
        let headline = if status == Status::Error {
            "Could not connect"
        } else if status == Status::Connected && all_done {
            "Connected"
        } else {
            match active_label {
                Some("Reach") => "Reaching host",
                Some("Auth") => "Authenticating",
                Some("Shell") => "Opening shell",
                _ => "Connecting",
            }
        };
        let headline_tone = if status == Status::Error {
            t.danger
        } else if status == Status::Connected && all_done {
            t.text
        } else {
            t.text_secondary
        };
        let headline_text: SharedString = if status == Status::Error {
            tab.error
                .clone()
                .unwrap_or_else(|| headline.to_string())
                .into()
        } else if status == Status::Connected && all_done {
            headline.into()
        } else {
            format!("{headline}…").into()
        };
        let port_suffix = if tab.port == 22 {
            String::new()
        } else {
            format!(":{}", tab.port)
        };
        let os_id = self
            .hosts
            .iter()
            .find(|h| h.id == tab.host_id)
            .and_then(|h| h.os_id.clone());

        let green = css("#86efac");
        let red = css("#fca5a5");
        let n = steps.len();

        // Columns with their nodes and labels.
        let columns = steps.iter().zip(visual.iter()).map(|(step, state)| {
            let node_px = r(NODE);
            let base = ring(4., t.bg_base);
            let (border, bg, fg, shadows, glyph): (Hsla, Hsla, Hsla, Vec<BoxShadow>, AnyElement) =
                match state {
                    StepState::Done => (
                        gpui::transparent_black(),
                        css("rgba(52, 211, 153, 0.2)"),
                        css("#34d399"),
                        vec![base],
                        icon(IconName::Check)
                            .size(18.)
                            .stroke(2.75)
                            .into_any_element(),
                    ),
                    StepState::Failed => (
                        gpui::transparent_black(),
                        css("rgba(248, 113, 113, 0.2)"),
                        css("#f87171"),
                        vec![base],
                        icon(IconName::X).size(18.).stroke(2.75).into_any_element(),
                    ),
                    StepState::Active => {
                        let mut halo = t.accent;
                        halo.a *= 0.22;
                        (
                            mix(t.accent, t.border_subtle, 0.65),
                            t.accent_muted,
                            t.accent,
                            vec![ring(7., halo), base],
                            icon(IconName::Loader2)
                                .size(18.)
                                .stroke(2.25)
                                .spin()
                                .into_any_element(),
                        )
                    }
                    StepState::Pending => (
                        t.border_subtle,
                        t.bg_card,
                        t.text_muted,
                        vec![base],
                        icon(step.icon).size(18.).stroke(2.).into_any_element(),
                    ),
                };
            let label_color = match state {
                StepState::Active => t.text,
                StepState::Done => green,
                StepState::Failed => red,
                StepState::Pending => t.text_muted,
            };
            let desc_color = match state {
                StepState::Active => t.text_secondary,
                StepState::Done => mix(green, t.text_muted, 0.7),
                _ => t.text_muted,
            };
            div()
                .relative()
                .flex()
                .flex_col()
                .items_center()
                .min_w_0()
                .flex_1()
                .flex_basis(px(0.))
                .opacity(entered)
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(node_px)
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(border)
                        .bg(bg)
                        .text_color(fg)
                        .shadow(shadows)
                        .child(glyph),
                )
                .child(
                    div()
                        .mt(r(0.75))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(r(0.125))
                        .px(r(0.25))
                        .child(
                            div()
                                .text_px(15.)
                                .semibold()
                                .text_color(label_color)
                                .child(step.label),
                        )
                        .child(
                            div()
                                .text_px(11.)
                                .text_color(desc_color)
                                .child(step.description),
                        ),
                )
        });

        // .connect-step-separator: from one node's edge to the next, 6px clear.
        // Gaps are a column wide: give each one twice the edge spacers' weight.
        let seps = {
            let mut row = div()
                .absolute()
                .top(rpx(NODE / 2.) - px(1.5))
                .left_0()
                .right_0()
                .h(px(3.))
                .flex();
            row = row.child(div().flex_basis(px(0.)).map(|d| grow(d, 1.)));
            for i in 0..n.saturating_sub(1) {
                let filled = visual[i] == StepState::Done;
                let frac = if filled {
                    fill_at[i]
                        .map(|f| ease_out(ms_since(f) / FILL_MS))
                        .unwrap_or(1.)
                } else {
                    0.
                };
                row = row.child(
                    div()
                        .relative()
                        .flex_basis(px(0.))
                        .map(|d| grow(d, 2.))
                        .h_full()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(rpx(NODE / 2.) + px(6.))
                                .right(rpx(NODE / 2.) + px(6.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(t.border_subtle)
                                .child(div().h_full().w(relative(frac)).rounded_full().bg(mix(
                                    css("#34d399"),
                                    t.accent,
                                    0.8,
                                ))),
                        ),
                );
            }
            row.child(div().flex_basis(px(0.)).map(|d| grow(d, 1.)))
        };

        // Session log.
        let live = status == Status::Connecting || (status == Status::Connected && !all_done);
        let visible_logs: Vec<String> = tab.logs.iter().rev().take(8).rev().cloned().collect();
        let log_body: AnyElement = if status == Status::Error && tab.error.is_some() {
            div()
                .text_color(red)
                .child(tab.error.clone().unwrap_or_default())
                .into_any_element()
        } else if status == Status::Connected && all_done {
            div()
                .text_color(t.text)
                .child("Shell ready")
                .into_any_element()
        } else if !visible_logs.is_empty() {
            let last = visible_logs.len() - 1;
            div()
                .flex()
                .flex_col()
                .children(visible_logs.into_iter().enumerate().map(|(i, line)| {
                    let is_last = i == last;
                    div()
                        .py(r(0.125))
                        .text_color(if is_last { t.text } else { t.text_muted })
                        .opacity(if is_last { 1. } else { 0.72 })
                        .child(line)
                }))
                .into_any_element()
        } else {
            div()
                .text_color(t.text_muted)
                .child("Waiting for handshake…")
                .into_any_element()
        };

        let inset = {
            let mut c = t.text;
            c.a *= 0.04;
            c
        };
        let screen_opacity = entered * (1. - exiting.unwrap_or(0.));
        let stage_opacity = if exiting.is_some() {
            1. - exiting.unwrap_or(0.)
        } else {
            1.
        };

        Some(
            div()
                .id("connect-screen")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px(r(2.))
                .py(r(2.))
                .overflow_hidden()
                .bg(t.bg_base)
                .opacity(screen_opacity)
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .w_full()
                        .max_w(r(36.))
                        .opacity(stage_opacity)
                        .child(div().mb(r(1.75)).opacity(entered).child(host_os_icon(
                            os_id.as_deref(),
                            88.,
                            22.,
                            cx,
                        )))
                        .child(
                            div()
                                .max_w_full()
                                .truncate()
                                .px(r(0.5))
                                .text_3xl_tw()
                                .semibold()
                                .text_color(t.text)
                                .child(tab.title.clone()),
                        )
                        .child(
                            div()
                                .mt(r(0.5))
                                .max_w_full()
                                .truncate()
                                .px(r(0.5))
                                .mono()
                                .text_px(15.)
                                .text_color(t.text_muted)
                                .child(format!("{}@{}{}", tab.username, tab.hostname, port_suffix)),
                        )
                        .child(
                            div()
                                .mt(r(1.5))
                                .text_lg_tw()
                                .medium()
                                .text_color(headline_tone)
                                .child(headline_text),
                        )
                        .child(
                            div().relative().mt(r(2.5)).w_full().px(r(0.5)).child(
                                div()
                                    .relative()
                                    .flex()
                                    .w_full()
                                    .items_start()
                                    .child(seps)
                                    .children(columns),
                            ),
                        )
                        .child(
                            div()
                                .mt(r(2.5))
                                .w_full()
                                .rounded_2xl_tw()
                                .border_1()
                                .border_color(t.border_subtle)
                                .bg(t.terminal_bg)
                                .px(r(1.25))
                                .py(r(1.25))
                                .shadow(vec![BoxShadow {
                                    color: inset,
                                    offset: gpui::point(px(0.), px(1.)),
                                    blur_radius: px(0.),
                                    spread_radius: px(0.),
                                    inset: true,
                                }])
                                .child(
                                    div()
                                        .mb(r(0.75))
                                        .flex()
                                        .items_center()
                                        .gap(r(0.625))
                                        .child(
                                            div()
                                                .text_xs_tw()
                                                .medium()
                                                .text_color(t.text_muted)
                                                .child("Session"),
                                        )
                                        .when(live, |d| {
                                            d.child(
                                                div()
                                                    .size(r(0.45))
                                                    .rounded_full()
                                                    .bg(t.accent)
                                                    .with_animation(
                                                        "connect-live",
                                                        Animation::new(Duration::from_millis(1400))
                                                            .repeat(),
                                                        |d, delta| {
                                                            // 0.35 → 1 → 0.35, ease-in-out.
                                                            let p = (delta * std::f32::consts::TAU)
                                                                .cos();
                                                            d.opacity(0.35 + 0.65 * (1. - p) / 2.)
                                                        },
                                                    ),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .min_h(r(8.5))
                                        .mono()
                                        .text_size(px(13.))
                                        .line_height(px(13. * 1.625))
                                        .text_color(t.text_secondary)
                                        .child(log_body),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// ReconnectOverlay over a pane that lost its connection.
    pub fn render_reconnect_overlay_impl(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.tabs.iter().find(|t| t.id == id)?.clone();
        let info = self
            .reconnect_ui
            .get(id)
            .cloned()
            .unwrap_or_else(|| ReconnectInfo {
                attempt: self.reconnect_attempts.get(id).copied().unwrap_or(1),
                next_retry_at: crate::util::now_ms(),
                phase: if matches!(tab.status, TabStatus::Connecting | TabStatus::Reconnecting) {
                    ReconnectPhase::Reconnecting
                } else {
                    ReconnectPhase::Disconnected
                },
                last_error: tab.error.clone(),
            });
        // The 250ms clock behind the countdown.
        if self.reconnect_tick.is_none() {
            self.reconnect_tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.reconnect_tick = None;
                    cx.notify();
                });
            }));
        }
        let (title, detail) = match info.phase {
            ReconnectPhase::Disconnected => (
                "Disconnected",
                "Session dropped. Waiting before the next check…",
            ),
            ReconnectPhase::Checking => (
                "Checking if host is up…",
                "Probing reachability before reconnecting.",
            ),
            ReconnectPhase::Reconnecting => ("Reconnecting…", "Opening a new SSH session."),
        };
        let remaining_ms = (info.next_retry_at - crate::util::now_ms()).max(0);
        let remaining_sec = (remaining_ms as f64 / 1000.).ceil() as i64;
        let show_countdown = info.phase != ReconnectPhase::Reconnecting && remaining_ms > 0;
        let t = cx.az().clone();
        let mut veil = t.terminal_bg;
        veil.a *= 0.78;
        let close_id = id.to_string();
        let retry_id = id.to_string();
        let view = cx.entity();
        let view2 = view.clone();

        Some(
            div()
                .id(SharedString::from(format!("reconnect-{id}")))
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(r(1.5))
                .bg(veil)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(r(1.))
                        .w_full()
                        .max_w(r(24.))
                        .rounded_2xl_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.bg_panel)
                        .px(r(1.5))
                        .py(r(1.75))
                        .shadow(crate::ui::overlay::shadow_xl(cx))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(r(2.75))
                                .rounded_full()
                                .bg(t.accent_muted)
                                .text_color(t.accent)
                                .child(icon(IconName::Loader2).size(22.).spin()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(r(0.375))
                                .text_center()
                                .child(
                                    div()
                                        .text_sm_tw()
                                        .semibold()
                                        .text_color(t.text)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child(tab.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs_tw()
                                        .leading(0.8125, 1.625)
                                        .text_color(t.text_secondary)
                                        .child(detail),
                                )
                                .when_some(info.last_error.clone(), |d, err| {
                                    d.child(
                                        div()
                                            .pt(r(0.25))
                                            .mono()
                                            .text_xs_tw()
                                            .leading(0.8125, 1.625)
                                            .text_color(t.text_muted)
                                            .child(err),
                                    )
                                }),
                        )
                        .child(div().text_xs_tw().text_color(t.text_muted).child(format!(
                            "Attempt {}{}",
                            info.attempt.max(1),
                            if show_countdown {
                                format!(" · next try in {remaining_sec}s")
                            } else {
                                String::new()
                            }
                        )))
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .gap(r(0.5))
                                .pt(r(0.25))
                                .child(
                                    div()
                                        .id("reconnect-close")
                                        .rounded_lg_tw()
                                        .px(r(0.75))
                                        .py(r(0.5))
                                        .text_xs_tw()
                                        .medium()
                                        .text_color(t.text_secondary)
                                        .hover(|s| s.bg(t.bg_card_hover))
                                        .child("Close session")
                                        .on_click(move |_, _, cx| {
                                            let id = close_id.clone();
                                            view.update(cx, |this, cx| this.close_tab(id, cx));
                                        }),
                                )
                                .child(
                                    div()
                                        .id("reconnect-retry")
                                        .rounded_lg_tw()
                                        .px(r(0.75))
                                        .py(r(0.5))
                                        .text_xs_tw()
                                        .medium()
                                        .bg(t.accent)
                                        .text_color(t.accent_fg)
                                        .child("Retry now")
                                        .on_click(move |_, _, cx| {
                                            let id = retry_id.clone();
                                            view2.update(cx, |this, cx| {
                                                this.retry_reconnect_now(&id, cx)
                                            });
                                        }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
