//! SnippetsPopover.tsx and ForwardsPopover.tsx, the terminal toolbar's
//! dropdowns.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    anchored, deferred, div, point, prelude::*, px, rems, Anchor, AnyElement, Bounds, Context,
    ElementId, Entity, IntoElement, Pixels, Window,
};
use gpui_component::input::InputState;

use crate::api::{
    self, CreatePortForwardInput, CreateSnippetInput, ForwardKind, PortForward, PortForwardStatus,
};
use crate::app::AppState;
use crate::bridge;
use crate::theme::{css, ActiveAz};
use crate::ui::field::{bare_input, is_focused, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::popover_in;
use crate::ui::style::{r, Tw};

/// What the two popovers keep while they are open.
#[derive(Default)]
pub struct PopoverUi {
    /// The pointer is over a toolbar button marked `data-azalea-popover-trigger`.
    pub trigger_hovered: bool,
    /// Where the button of the open popover is, as last drawn.
    pub trigger: Rc<Cell<Option<(IconName, Bounds<Pixels>)>>>,
    snippets_was_open: bool,
    snippets_adding: bool,
    snippet_name: Option<Entity<InputState>>,
    snippet_command: Option<Entity<InputState>>,
    forwards_was_open: bool,
    forwards_adding: bool,
    forwards: Vec<PortForward>,
    statuses: HashMap<String, PortForwardStatus>,
    busy_id: Option<String>,
    fw_label: Option<Entity<InputState>>,
    fw_local: Option<Entity<InputState>>,
    fw_remote_host: Option<Entity<InputState>>,
    fw_remote_port: Option<Entity<InputState>>,
    fw_reset: bool,
    /// `local` | `remote` | `dynamic`; empty means `local`.
    fw_kind: String,
    /// The kind the placeholders were last written for.
    fw_placeholders_for: String,
    snippet_reset: bool,
    poll_generation: u64,
    pub(super) tmux: super::tmux_ui::TmuxUi,
    pub(super) containers: super::containers_ui::ContainersUi,
    pub(super) services: super::services_ui::ServicesUi,
}

pub(super) fn small_input(
    state: &Entity<InputState>,
    mono: bool,
    window: &Window,
    cx: &mut Context<AppState>,
) -> gpui::Div {
    let t = cx.az().clone();
    let _ = is_focused(state, window, cx);
    div()
        .flex()
        .items_center()
        .rounded_md_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_base)
        .px_2()
        .py_1()
        .text_xs_tw()
        .text_color(t.text)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(rems(1.))
                .flex()
                .items_center()
                .child(bare_input(state, mono).text_xs_tw()),
        )
}

pub(super) fn header(
    title: &'static str,
    new_title: &'static str,
    on_new: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    on_close: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    cx: &mut Context<AppState>,
) -> AnyElement {
    header_with(title, new_title, IconName::Plus, on_new, on_close, cx)
}

/// `header` with another icon on its first button.
pub(super) fn header_with(
    title: &'static str,
    new_title: &'static str,
    new_icon: IconName,
    on_new: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    on_close: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let small = |id: &'static str, tip: &'static str| {
        div()
            .id(id)
            .rounded_md_tw()
            .p(r(0.375))
            .cursor_pointer()
            .text_color(t.text_muted)
            .hover(move |s| s.bg(t.bg_card_hover))
            .tooltip(crate::ui::tooltip::text(tip))
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(t.border_subtle)
        .px_3()
        .py_2()
        .child(
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .child(title),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(r(0.125))
                .child(
                    small("popover-new", new_title)
                        .on_click(cx.listener(move |this, _, _, cx| on_new(this, cx)))
                        .child(icon(new_icon).size(15.)),
                )
                .child(
                    small("popover-close", "Close")
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(icon(IconName::X).size(15.)),
                ),
        )
        .into_any_element()
}

pub(super) fn panel(
    id: &'static str,
    width: f32,
    cx: &mut Context<AppState>,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    div()
        .id(id)
        .occlude()
        .w(r(width))
        .flex()
        .flex_col()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel)
        .shadow(crate::ui::overlay::shadow_xl(cx))
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            // A press in a confirmation the popover opened isn't a press away
            // from it: it stays, and shows how the action went.
            if this.pages.popovers.trigger_hovered || this.pending_confirm.is_some() {
                return;
            }
            this.snippets_open = false;
            this.forwards_open = false;
            this.tmux_open = false;
            this.containers_open = false;
            this.services_open = false;
            this.share_ui.open = false;
            cx.notify();
        }))
}

pub(super) fn save_button(
    id: &'static str,
    label: &'static str,
    cx: &Context<AppState>,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    div()
        .id(id)
        .flex()
        .justify_center()
        .rounded_md_tw()
        .px_2()
        .py_1()
        .text_xs_tw()
        .medium()
        .cursor_pointer()
        .bg(t.accent)
        .text_color(t.accent_fg)
        .hover(move |s| {
            // `filter: brightness(1.06)`
            let mut c = t.accent;
            c.l = (c.l * 1.06).min(1.);
            s.bg(c)
        })
        .child(label)
}

impl AppState {
    fn snippet_popover_submit(&mut self, cx: &mut Context<Self>) {
        let p = &self.pages.popovers;
        let (Some(n), Some(c)) = (&p.snippet_name, &p.snippet_command) else {
            return;
        };
        let (name, command) = (
            value(n, cx).trim().to_string(),
            value(c, cx).trim().to_string(),
        );
        if name.is_empty() || command.is_empty() {
            return;
        }
        let core = bridge::core(cx);
        if api::create_snippet(&core, CreateSnippetInput { name, command }).is_ok() {
            self.pages.popovers.snippet_reset = true;
            self.pages.popovers.snippets_adding = false;
            self.refresh_snippets(cx);
        }
        cx.notify();
    }

    fn forwards_refresh(&mut self, host_id: &str, session_id: &str, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        self.pages.popovers.forwards =
            api::list_port_forwards(&core, host_id.to_string()).unwrap_or_default();
        let sid = session_id.to_string();
        cx.spawn(async move |this, cx| {
            let list = bridge::run(async move { api::list_active_forwards(&core, sid).await })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.forwards_apply_statuses(list);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn forwards_apply_statuses(&mut self, list: Vec<PortForwardStatus>) {
        self.pages.popovers.statuses = list
            .into_iter()
            .filter(|s| s.state != "stopped")
            .map(|s| (s.forward_id.clone(), s))
            .collect();
    }

    /// The 1.5 s poll of `listActiveForwards` while the popover is open.
    fn forwards_start_poll(&mut self, session_id: String, cx: &mut Context<Self>) {
        self.pages.popovers.poll_generation += 1;
        let generation = self.pages.popovers.poll_generation;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let alive = this
                .update(cx, |this, _| {
                    this.forwards_open && this.pages.popovers.poll_generation == generation
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
            let core = match this.update(cx, |_, cx| bridge::core(cx)) {
                Ok(c) => c,
                Err(_) => break,
            };
            let sid = session_id.clone();
            if let Ok(list) =
                bridge::run(async move { api::list_active_forwards(&core, sid).await }).await
            {
                let _ = this.update(cx, |this, cx| {
                    if this.pages.popovers.poll_generation == generation {
                        this.forwards_apply_statuses(list);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn forwards_submit(&mut self, host_id: String, session_id: String, cx: &mut Context<Self>) {
        let p = &self.pages.popovers;
        let (Some(l), Some(lp), Some(rh), Some(rp)) = (
            &p.fw_label,
            &p.fw_local,
            &p.fw_remote_host,
            &p.fw_remote_port,
        ) else {
            return;
        };
        let kind = ForwardKind::parse(&p.fw_kind);
        let lp: i64 = value(lp, cx).parse().unwrap_or(0);
        let rp: i64 = value(rp, cx).parse().unwrap_or(0);
        let remote_host = value(rh, cx).trim().to_string();
        let missing = match kind {
            ForwardKind::Dynamic => lp == 0,
            _ => lp == 0 || rp == 0 || remote_host.is_empty(),
        };
        if missing {
            return;
        }
        let core = bridge::core(cx);
        let input = CreatePortForwardInput {
            host_id: host_id.clone(),
            // An empty label gets the forward's own description from core.
            label: value(l, cx).trim().to_string(),
            local_port: lp,
            remote_host,
            remote_port: rp,
            kind: kind.as_str().to_string(),
        };
        match api::create_port_forward(&core, input) {
            Ok(_) => {
                self.pages.popovers.fw_reset = true;
                self.pages.popovers.forwards_adding = false;
                self.forwards_refresh(&host_id, &session_id, cx);
            }
            Err(err) => self.set_status(err.to_string(), cx),
        }
    }

    fn forwards_toggle(
        &mut self,
        forward: PortForward,
        host_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let running = self
            .pages
            .popovers
            .statuses
            .get(&forward.id)
            .is_some_and(|s| s.state == "listening" || s.state == "connected");
        self.pages.popovers.busy_id = Some(forward.id.clone());
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (sid, fid) = (session_id.clone(), forward.id.clone());
            let result: Result<Option<PortForwardStatus>, String> = if running {
                bridge::run(async move { api::stop_forward(&core, sid, fid).await })
                    .await
                    .map(|_| None)
            } else {
                bridge::run(async move { api::start_forward(&core, sid, fid).await })
                    .await
                    .map(Some)
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(None) => this.set_status(format!("Stopped forward {}", forward.label), cx),
                    Ok(Some(started)) => {
                        this.pages
                            .popovers
                            .statuses
                            .insert(forward.id.clone(), started);
                        let message = match forward.kind() {
                            ForwardKind::Local => format!("Listening on {}", forward.describe()),
                            ForwardKind::Remote => format!("Forwarding {}", forward.describe()),
                            ForwardKind::Dynamic => format!("{} is ready", forward.describe()),
                        };
                        this.set_status(message, cx);
                    }
                    Err(err) => {
                        let message = err
                            .strip_prefix("Error:")
                            .map(|s| s.trim_start())
                            .unwrap_or(&err)
                            .to_string();
                        this.pages.popovers.statuses.insert(
                            forward.id.clone(),
                            PortForwardStatus {
                                session_id: session_id.clone(),
                                forward_id: forward.id.clone(),
                                label: forward.label.clone(),
                                local_port: forward.local_port,
                                remote_host: forward.remote_host.clone(),
                                remote_port: forward.remote_port,
                                kind: forward.kind.clone(),
                                state: "failed".into(),
                                connections: 0,
                                error: Some(message.clone()),
                            },
                        );
                        this.set_status(message, cx);
                    }
                }
                this.pages.popovers.busy_id = None;
                this.forwards_refresh(&host_id, &session_id, cx);
            });
        })
        .detach();
    }

    fn forwards_delete(
        &mut self,
        forward_id: String,
        host_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let core = bridge::core(cx);
        let (sid, fid) = (session_id.clone(), forward_id.clone());
        let core2 = core.clone();
        cx.spawn(async move |this, cx| {
            let _ = bridge::run(async move { api::stop_forward(&core2, sid, fid).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.forwards_refresh(&host_id, &session_id, cx)
            });
        })
        .detach();
        let _ = api::delete_port_forward(&core, forward_id);
    }

    /// The button whose popover is open.
    pub fn open_popover(&self) -> Option<IconName> {
        [
            (self.forwards_open, IconName::ArrowLeftRight),
            (self.share_ui.open, IconName::Share),
            (self.tmux_open, IconName::Layers),
            (self.containers_open, IconName::Container),
            (self.services_open, IconName::Activity),
            (self.snippets_open, IconName::FileCode),
        ]
        .into_iter()
        .find_map(|(open, button)| open.then_some(button))
    }

    /// A popover under the button that opened it.
    fn under_trigger(&self, id: &'static str, popover: AnyElement) -> AnyElement {
        let at = self
            .pages
            .popovers
            .trigger
            .get()
            .filter(|(button, _)| Some(*button) == self.open_popover())
            .map(|(_, b)| point(b.center().x, b.bottom() + px(6.)));
        deferred(
            anchored()
                .anchor(Anchor::TopCenter)
                .position(at.unwrap_or_default())
                .snap_to_window_with_margin(px(8.))
                .child(
                    // One picked from "More" gets its button in the bar only
                    // now; the next frame knows where that is.
                    div()
                        .when(at.is_none(), |d| d.opacity(0.))
                        .child(popover_in(id, popover)),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// SnippetsPopover and ForwardsPopover.
    pub fn render_terminal_popovers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let active = self.active_tab().cloned();
        let show_snippets = self.viewing_terminal && self.snippets_open && active.is_some();
        let show_forwards = self.viewing_terminal && self.forwards_open && active.is_some();

        // Mount / unmount, as React does with the component's own state.
        if show_snippets && !self.pages.popovers.snippets_was_open {
            self.pages.popovers.snippets_adding = false;
            self.pages.popovers.snippet_reset = true;
            self.refresh_snippets(cx);
        }
        self.pages.popovers.snippets_was_open = show_snippets;
        if show_forwards && !self.pages.popovers.forwards_was_open {
            let tab = active.clone().unwrap();
            let p = &mut self.pages.popovers;
            p.forwards_adding = false;
            p.fw_reset = true;
            p.busy_id = None;
            p.statuses.clear();
            p.forwards.clear();
            self.forwards_refresh(&tab.host_id, &tab.id, cx);
            self.forwards_start_poll(tab.id.clone(), cx);
        }
        if !show_forwards && self.pages.popovers.forwards_was_open {
            self.pages.popovers.poll_generation += 1;
        }
        self.pages.popovers.forwards_was_open = show_forwards;

        if show_snippets {
            let el = self.render_snippets_popover(window, cx);
            out.push(self.under_trigger("snippets-in", el));
        }
        if let Some(el) = self.render_tmux_popover(window, cx) {
            out.push(self.under_trigger("tmux-in", el));
        }
        if let Some(el) = self.render_containers_popover(cx) {
            out.push(self.under_trigger("containers-in", el));
        }
        if let Some(el) = self.render_services_popover(window, cx) {
            out.push(self.under_trigger("services-in", el));
        }
        if let Some(el) = self.render_share_popover(window, cx) {
            out.push(self.under_trigger("share-in", el));
        }
        if show_forwards {
            if let Some(tab) = active {
                // `port-forward-status` events for this session.
                if let Some(live) = self.forward_statuses.get(&tab.id) {
                    for (id, s) in live {
                        self.pages.popovers.statuses.insert(id.clone(), s.clone());
                    }
                }
                let (host, id) = (tab.host_id.clone(), tab.id.clone());
                let el = self.render_forwards_popover(host, id, window, cx);
                out.push(self.under_trigger("forwards-in", el));
            }
        }
        out
    }

    fn render_snippets_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let name = self
            .pages
            .popovers
            .snippet_name
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("Name")))
            .clone();
        let command = self
            .pages
            .popovers
            .snippet_command
            .get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("e.g. docker logs {{name}}"))
            })
            .clone();
        if std::mem::take(&mut self.pages.popovers.snippet_reset) {
            set_value(&name, "", window, cx);
            set_value(&command, "", window, cx);
        }
        let adding = self.pages.popovers.snippets_adding;
        let snippets = self.snippets.clone();

        let mut p = panel("snippets-popover", 18., cx).child(header(
            "Snippets",
            "New snippet",
            |this, cx| {
                this.pages.popovers.snippets_adding = !this.pages.popovers.snippets_adding;
                cx.notify();
            },
            |this, cx| {
                this.snippets_open = false;
                cx.notify();
            },
            cx,
        ));
        if adding {
            p = p.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(r(0.375))
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .px_3()
                    .py_2()
                    .child(small_input(&name, false, window, cx))
                    .child(
                        div()
                            .capture_key_down(cx.listener(
                                |this, ev: &gpui::KeyDownEvent, _, cx| {
                                    if ev.keystroke.key == "enter" {
                                        this.snippet_popover_submit(cx);
                                    }
                                },
                            ))
                            .child(small_input(&command, true, window, cx)),
                    )
                    .child(
                        save_button("snippet-popover-save", "Save snippet", cx).on_click(
                            cx.listener(|this, _, _, cx| this.snippet_popover_submit(cx)),
                        ),
                    ),
            );
        }
        let mut list = div()
            .id("snippets-popover-list")
            .max_h(r(16.))
            .overflow_y_scroll()
            .p(r(0.375));
        if snippets.is_empty() && !adding {
            list = list.child(
                div()
                    .px_2()
                    .py_2()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("No snippets yet. Use + to add one."),
            );
        }
        for snippet in snippets {
            let group: gpui::SharedString = format!("snip-pop-{}", snippet.id).into();
            let cmd = snippet.command.clone();
            let cmd2 = cmd.clone();
            let id = snippet.id.clone();
            list = list.child(
                div()
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md_tw()
                    .px_2()
                    .py(r(0.375))
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("snip-pop-run-{}", snippet.id).into(),
                            ))
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .cursor_pointer()
                            .tooltip(crate::ui::tooltip::text(format!(
                                "Run: {}",
                                snippet.command
                            )))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run_from_popover(cmd.clone(), window, cx)
                            }))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(snippet.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .mono()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(snippet.command.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("snip-pop-play-{}", snippet.id).into(),
                            ))
                            .flex_none()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .text_color(t.accent)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.run_from_popover(cmd2.clone(), window, cx)
                            }))
                            .child(icon(IconName::Play).size(14.)),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(
                                format!("snip-pop-del-{}", snippet.id).into(),
                            ))
                            .flex_none()
                            .rounded(r(0.25))
                            .p_1()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .text_color(t.danger)
                            .tooltip(crate::ui::tooltip::text("Delete"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let core = bridge::core(cx);
                                let _ = api::delete_snippet(&core, id.clone());
                                this.refresh_snippets(cx);
                            }))
                            .child(icon(IconName::Trash2).size(14.)),
                    ),
            );
        }
        p.child(list).into_any_element()
    }

    fn run_from_popover(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        self.snippets_open = false;
        if let Some(tab) = self.active_tab().map(|t| t.id.clone()) {
            self.run_snippet_in(tab, command, window, cx);
        }
        cx.notify();
    }

    fn render_forwards_popover(
        &mut self,
        host_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let mk = |slot: &mut Option<Entity<InputState>>,
                  ph: &'static str,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
            slot.get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder(ph)))
                .clone()
        };
        let label = mk(
            &mut self.pages.popovers.fw_label,
            "Label (optional)",
            window,
            cx,
        );
        let local = mk(&mut self.pages.popovers.fw_local, "Local port", window, cx);
        let remote_host = mk(
            &mut self.pages.popovers.fw_remote_host,
            "Remote host",
            window,
            cx,
        );
        let remote_port = mk(&mut self.pages.popovers.fw_remote_port, "Port", window, cx);
        if std::mem::take(&mut self.pages.popovers.fw_reset) {
            set_value(&label, "", window, cx);
            set_value(&local, "", window, cx);
            set_value(&remote_host, "localhost", window, cx);
            set_value(&remote_port, "", window, cx);
        }
        let kind_now = ForwardKind::parse(&self.pages.popovers.fw_kind);
        if self.pages.popovers.fw_placeholders_for != kind_now.as_str() {
            self.pages.popovers.fw_placeholders_for = kind_now.as_str().to_string();
            let (lp, rh, rp) = match kind_now {
                ForwardKind::Local => ("Local port", "Remote host", "Port"),
                ForwardKind::Remote => ("Port", "Local host", "Port"),
                ForwardKind::Dynamic => ("1080", "", ""),
            };
            local.update(cx, |s, cx| s.set_placeholder(lp, window, cx));
            remote_host.update(cx, |s, cx| s.set_placeholder(rh, window, cx));
            remote_port.update(cx, |s, cx| s.set_placeholder(rp, window, cx));
        }
        // `replace(/\D/g, "")` on the two port fields.
        for port in [&local, &remote_port] {
            let v = value(port, cx);
            let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits != v {
                set_value(port, digits, window, cx);
            }
        }

        let p = &self.pages.popovers;
        let adding = p.forwards_adding;
        let forwards = p.forwards.clone();
        let statuses = p.statuses.clone();
        let busy_id = p.busy_id.clone();

        let mut panel_el = panel("forwards-popover", 20., cx).child(header(
            "Port forwarding",
            "New forward",
            |this, cx| {
                this.pages.popovers.forwards_adding = !this.pages.popovers.forwards_adding;
                cx.notify();
            },
            |this, cx| {
                this.forwards_open = false;
                cx.notify();
            },
            cx,
        ));
        if adding {
            let (h, s) = (host_id.clone(), session_id.clone());
            let kind = ForwardKind::parse(&self.pages.popovers.fw_kind);
            let mut chips = div().flex().items_center().gap(r(0.25));
            for (k, name, tip) in [
                (
                    ForwardKind::Local,
                    "Local",
                    "Open a port here that reaches a host from the server (ssh -L)",
                ),
                (
                    ForwardKind::Remote,
                    "Remote",
                    "Open a port on the server that reaches this computer (ssh -R)",
                ),
                (
                    ForwardKind::Dynamic,
                    "SOCKS",
                    "A SOCKS proxy here that sends traffic through the server (ssh -D)",
                ),
            ] {
                let on = k == kind;
                chips = chips.child(
                    div()
                        .id(ElementId::Name(format!("fw-kind-{}", k.as_str()).into()))
                        .rounded_md_tw()
                        .px_2()
                        .py(r(0.125))
                        .text_xs_tw()
                        .medium()
                        .cursor_pointer()
                        .border_1()
                        .border_color(if on { t.accent } else { t.border_subtle })
                        .text_color(if on { t.accent } else { t.text_muted })
                        .tooltip(crate::ui::tooltip::text(tip))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pages.popovers.fw_kind = k.as_str().to_string();
                            cx.notify();
                        }))
                        .child(name),
                );
            }
            let arrow = || div().text_xs_tw().text_color(t.text_muted).child("→");
            let tag = |s: &'static str| {
                div()
                    .flex_none()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(s)
            };
            let row = div().flex().items_center().gap(r(0.375));
            let fields = match kind {
                ForwardKind::Local => row
                    .child(small_input(&local, false, window, cx).w(r(5.)))
                    .child(arrow())
                    .child(
                        small_input(&remote_host, false, window, cx)
                            .min_w_0()
                            .flex_1(),
                    )
                    .child(small_input(&remote_port, false, window, cx).w(r(4.))),
                ForwardKind::Remote => row
                    .child(tag("Server"))
                    .child(small_input(&remote_port, false, window, cx).w(r(4.5)))
                    .child(arrow())
                    .child(
                        small_input(&remote_host, false, window, cx)
                            .min_w_0()
                            .flex_1(),
                    )
                    .child(small_input(&local, false, window, cx).w(r(4.))),
                ForwardKind::Dynamic => row
                    .child(tag("SOCKS port"))
                    .child(small_input(&local, false, window, cx).w(r(5.))),
            };
            let hint = match kind {
                ForwardKind::Local => {
                    "Port on this computer → host and port as the server sees them"
                }
                ForwardKind::Remote => {
                    "Port on the server (loopback) → host and port on this computer"
                }
                ForwardKind::Dynamic => "Point a browser or app at 127.0.0.1 and this port",
            };
            panel_el = panel_el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(r(0.375))
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .px_3()
                    .py_2()
                    .child(chips)
                    .child(small_input(&label, false, window, cx))
                    .child(fields)
                    .child(div().text_xs_tw().text_color(t.text_muted).child(hint))
                    .child(
                        save_button("forward-save", "Save forward", cx).on_click(cx.listener(
                            move |this, _, _, cx| this.forwards_submit(h.clone(), s.clone(), cx),
                        )),
                    ),
            );
        }

        let mut list = div()
            .id("forwards-popover-list")
            .max_h(r(16.))
            .overflow_y_scroll()
            .p(r(0.375));
        if forwards.is_empty() && !adding {
            list = list.child(
                div()
                    .px_2()
                    .py_2()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("No forwards for this host. Use + to add one."),
            );
        }
        for forward in forwards {
            let status = statuses.get(&forward.id).cloned();
            let state = status
                .as_ref()
                .map(|s| s.state.as_str())
                .unwrap_or("stopped");
            let running = state == "listening" || state == "connected";
            let failed = state == "failed";
            let busy = busy_id.as_deref() == Some(forward.id.as_str());
            let toggle_on =
                running || (failed && status.as_ref().is_some_and(|s| s.error.is_some()) && busy);
            let (badge, badge_color) = match state {
                "failed" => ("Failed".to_string(), t.danger),
                "connected" => {
                    let n = status.as_ref().map(|s| s.connections).unwrap_or(0);
                    (
                        if n == 1 {
                            "Connected · 1".into()
                        } else {
                            format!("Connected · {n}")
                        },
                        css("#86efac"),
                    )
                }
                "listening" => ("Listening".to_string(), t.accent),
                _ => ("Off".to_string(), t.text_muted),
            };
            let group: gpui::SharedString = format!("fw-pop-{}", forward.id).into();
            let (h1, s1, f1) = (host_id.clone(), session_id.clone(), forward.clone());
            let (h2, s2, fid) = (host_id.clone(), session_id.clone(), forward.id.clone());
            // The default label is the route itself, so show the kind under
            // it rather than the same text twice.
            let route = forward.describe();
            let detail = if forward.label.trim() == route {
                match forward.kind() {
                    ForwardKind::Local => "Local forward".to_string(),
                    ForwardKind::Remote => "Remote forward".to_string(),
                    ForwardKind::Dynamic => "SOCKS proxy".to_string(),
                }
            } else {
                route
            };
            let mut text = div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap(r(0.375))
                        .child(
                            div()
                                .truncate()
                                .text_xs_tw()
                                .medium()
                                .text_color(t.text)
                                .child(forward.label.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs_tw()
                                .medium()
                                .text_color(badge_color)
                                .child(badge),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .mono()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(detail),
                );
            if let Some(err) = status.as_ref().and_then(|s| s.error.clone()) {
                text = text.child(
                    div()
                        .id(ElementId::Name(format!("fw-err-{}", forward.id).into()))
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.danger)
                        .tooltip(crate::ui::tooltip::text(err.clone()))
                        .child(err),
                );
            }
            let track = if running {
                t.accent
            } else if failed {
                css("rgba(248,113,113,0.45)")
            } else {
                t.border_subtle
            };
            list = list.child(
                div()
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md_tw()
                    .px_2()
                    .py(r(0.375))
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .child(
                        div()
                            .id(ElementId::Name(format!("fw-toggle-{}", forward.id).into()))
                            .relative()
                            .flex_none()
                            .h_4()
                            .w_7()
                            .rounded_full()
                            .bg(track)
                            .when(busy, |d| d.opacity(0.5))
                            .when(!busy, |d| {
                                d.cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.forwards_toggle(f1.clone(), h1.clone(), s1.clone(), cx)
                                    }))
                            })
                            .tooltip(crate::ui::tooltip::text(if running {
                                "Stop"
                            } else {
                                "Start"
                            }))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(2.))
                                    .left(px(if toggle_on { 14. } else { 2. }))
                                    .size_3()
                                    .rounded_full()
                                    .bg(gpui::white()),
                            ),
                    )
                    .child(text)
                    .child(
                        div()
                            .id(ElementId::Name(format!("fw-del-{}", forward.id).into()))
                            .flex_none()
                            .rounded(r(0.25))
                            .p_1()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .text_color(t.danger)
                            .tooltip(crate::ui::tooltip::text("Delete"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.forwards_delete(fid.clone(), h2.clone(), s2.clone(), cx)
                            }))
                            .child(icon(IconName::Trash2).size(14.)),
                    ),
            );
        }
        panel_el.child(list).into_any_element()
    }
}
