//! The terminal toolbar's tmux popover: the server's tmux sessions, one
//! click to switch the terminal to one, open it in a new tab, detach
//! everyone from it, or end it. "+" makes a new one and moves there.

use gpui::{div, prelude::*, AnyElement, Context, ElementId, Entity, Window};
use gpui_component::input::InputState;

use super::popovers::{header, panel, save_button, small_input};
use crate::api::{self, TmuxListing};
use crate::app::state::TabSession;
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::field::{set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

#[derive(Default)]
pub struct TmuxUi {
    was_open: bool,
    /// Session the listing belongs to.
    sid: String,
    loading: bool,
    error: Option<String>,
    listing: Option<TmuxListing>,
    adding: bool,
    new_name: Option<Entity<InputState>>,
    reset: bool,
    busy: Option<String>,
}

fn ago(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let secs = (chrono::Utc::now().timestamp() - ts).max(0);
    match secs {
        0..=59 => "active now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

impl AppState {
    /// SSH tabs (not Telnet or serial lines) can run tmux.
    pub fn tab_is_ssh(&self, tab: &TabSession) -> bool {
        self.hosts
            .iter()
            .find(|h| h.id == tab.host_id)
            .is_some_and(|h| !h.options.telnet && h.options.serial.is_none())
    }

    pub fn tmux_refresh(&mut self, cx: &mut Context<Self>) {
        let sid = self.pages.popovers.tmux.sid.clone();
        if sid.is_empty() {
            return;
        }
        self.pages.popovers.tmux.loading = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let result = bridge::run(async move { api::tmux_list(&core, s).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.popovers.tmux;
                if ui.sid != sid {
                    return;
                }
                ui.loading = false;
                ui.busy = None;
                match result {
                    Ok(l) => {
                        ui.listing = Some(l);
                        ui.error = None;
                    }
                    Err(e) => ui.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves the terminal to the session (switches inside tmux, attaches
    /// from a plain shell).
    fn tmux_switch_here(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_id.clone() else {
            return;
        };
        let line = azalea_core::sessions::tmux::switch_line(name);
        crate::terminal::write_raw(&tab, format!("{line}\r").as_bytes(), cx);
        self.tmux_open = false;
        self.focus_active_terminal(cx);
        cx.notify();
    }

    /// Another connection to the same host, attached to the session.
    fn tmux_open_in_tab(&mut self, name: &str, cx: &mut Context<Self>) {
        self.tmux_open = false;
        self.open_tab_with_line(azalea_core::sessions::tmux::switch_line(name), cx);
    }

    /// Another connection to the active tab's host that types `line` once
    /// its shell is up.
    pub(super) fn open_tab_with_line(&mut self, line: String, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        let Some(host) = self.hosts.iter().find(|h| h.id == tab.host_id).cloned() else {
            return;
        };
        let task = self.connect_to_host(host, cx);
        cx.spawn(async move |this, cx| {
            if let Some(sid) = task.await {
                let _ = this.update(cx, |this, cx| {
                    let connected = this.tabs.iter().any(|t| {
                        t.id == sid && t.status == crate::app::state::TabStatus::Connected
                    });
                    if connected {
                        crate::terminal::write_raw(&sid, format!("{line}\r").as_bytes(), cx);
                    } else {
                        this.pending_line.insert(sid, line);
                    }
                });
            }
        })
        .detach();
    }

    /// `sid` is the session the row was shown for: the active tab can change
    /// while the confirmation is open.
    fn tmux_act(&mut self, sid: String, name: String, kind: &'static str, cx: &mut Context<Self>) {
        if self.pages.popovers.tmux.sid == sid {
            self.pages.popovers.tmux.busy = Some(name.clone());
        }
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (c, s, n) = (core.clone(), sid.clone(), name.clone());
            let result = bridge::run(async move {
                match kind {
                    "kill" => api::tmux_kill(&c, s, n).await,
                    _ => api::tmux_detach(&c, s, n).await,
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.pages.popovers.tmux.sid != sid {
                    return;
                }
                if let Err(e) = result {
                    this.pages.popovers.tmux.error = Some(e);
                }
                this.tmux_refresh(cx);
            });
        })
        .detach();
    }

    fn tmux_create_submit(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.pages.popovers.tmux.new_name.clone() else {
            return;
        };
        let name = value(&input, cx);
        let sid = self.pages.popovers.tmux.sid.clone();
        let core = bridge::core(cx);
        self.pages.popovers.tmux.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::tmux_create(&core, sid, name).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.pages.popovers.tmux.loading = false;
                match result {
                    Ok(name) => {
                        this.pages.popovers.tmux.adding = false;
                        this.pages.popovers.tmux.reset = true;
                        this.tmux_switch_here(&name, cx);
                    }
                    Err(e) => {
                        this.pages.popovers.tmux.error = Some(e);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn render_tmux_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self.active_tab().cloned();
        let show = self.viewing_terminal && self.tmux_open && active.is_some();
        if !show {
            self.pages.popovers.tmux.was_open = false;
            return None;
        }
        let tab = active?;
        if !self.pages.popovers.tmux.was_open || self.pages.popovers.tmux.sid != tab.id {
            let ui = &mut self.pages.popovers.tmux;
            ui.was_open = true;
            ui.sid = tab.id.clone();
            ui.listing = None;
            ui.error = None;
            ui.adding = false;
            ui.reset = true;
            self.tmux_refresh(cx);
        }
        let t = cx.az().clone();
        let input = self
            .pages
            .popovers
            .tmux
            .new_name
            .get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("Session name, e.g. deploy"))
            })
            .clone();
        if std::mem::take(&mut self.pages.popovers.tmux.reset) {
            set_value(&input, "", window, cx);
        }
        let ui = &self.pages.popovers.tmux;
        let (adding, loading, busy) = (ui.adding, ui.loading, ui.busy.clone());
        let error = ui.error.clone();
        let listing = ui.listing.clone();

        let mut p = panel("tmux-popover", 21., cx).child(header(
            "tmux sessions",
            "New session",
            |this, cx| {
                let ui = &mut this.pages.popovers.tmux;
                ui.adding = !ui.adding;
                cx.notify();
            },
            |this, cx| {
                this.tmux_open = false;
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
                    .child(
                        div()
                            .capture_key_down(cx.listener(
                                |this, ev: &gpui::KeyDownEvent, _, cx| {
                                    if ev.keystroke.key == "enter" {
                                        this.tmux_create_submit(cx);
                                    }
                                },
                            ))
                            .child(small_input(&input, true, window, cx)),
                    )
                    .child(
                        save_button("tmux-create", "Create and switch to it", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.tmux_create_submit(cx))),
                    ),
            );
        }
        let muted = |text: String| {
            div()
                .px_2()
                .py_2()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(text)
        };
        let mut list = div()
            .id("tmux-popover-list")
            .max_h(r(18.))
            .overflow_y_scroll()
            .p(r(0.375));
        if let Some(err) = error {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs_tw()
                    .text_color(t.danger)
                    .child(err),
            );
        }
        match listing {
            None => list = list.child(muted("Looking for tmux sessions…".into())),
            Some(TmuxListing::NotInstalled) => {
                list = list.child(muted(
                    "tmux isn't installed on this server. Install it (apt install tmux, dnf install tmux) to keep sessions running when you disconnect."
                        .into(),
                ))
            }
            Some(TmuxListing::Sessions(sessions)) if sessions.is_empty() => {
                list = list.child(muted(
                    "No tmux sessions yet. Use + to start one: it keeps running when you disconnect, and you can come back to it from any computer."
                        .into(),
                ))
            }
            Some(TmuxListing::Sessions(sessions)) => {
                for s in sessions {
                    let group: gpui::SharedString = format!("tmux-row-{}", s.name).into();
                    let busy_here = busy.as_deref() == Some(s.name.as_str());
                    let detail = {
                        let mut parts = vec![format!(
                            "{} window{}",
                            s.windows,
                            if s.windows == 1 { "" } else { "s" }
                        )];
                        if s.attached > 0 {
                            parts.push(if s.attached == 1 {
                                "attached".into()
                            } else {
                                format!("attached ×{}", s.attached)
                            });
                        }
                        let a = ago(s.activity);
                        if !a.is_empty() {
                            parts.push(a);
                        }
                        parts.join(" · ")
                    };
                    let (n1, n2, n3, n4) = (s.name.clone(), s.name.clone(), s.name.clone(), s.name.clone());
                    let (sid3, sid4) = (tab.id.clone(), tab.id.clone());
                    let action = |id: String, tip: &'static str, name: IconName| {
                        div()
                            .id(ElementId::Name(id.into()))
                            .flex_none()
                            .rounded(r(0.25))
                            .p_1()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(group.clone(), |s| s.opacity(1.))
                            .tooltip(crate::ui::tooltip::text(tip))
                            .child(icon(name).size(14.))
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
                            .opacity(if busy_here { 0.5 } else { 1. })
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .child(
                                div()
                                    .flex_none()
                                    .size(r(0.5))
                                    .rounded_full()
                                    .bg(if s.attached > 0 { t.host_green } else { t.text_muted }),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(format!("tmux-go-{}", s.name).into()))
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
                                    .cursor_pointer()
                                    .tooltip(crate::ui::tooltip::text("Switch this terminal to it"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.tmux_switch_here(&n1, cx)
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs_tw()
                                            .medium()
                                            .mono()
                                            .text_color(t.text)
                                            .child(s.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs_tw()
                                            .text_color(t.text_muted)
                                            .child(detail),
                                    ),
                            )
                            .child(
                                action(format!("tmux-tab-{}", s.name), "Open in a new tab", IconName::ExternalLink)
                                    .text_color(t.accent)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.tmux_open_in_tab(&n2, cx)
                                    })),
                            )
                            .when(s.attached > 0, |d| {
                                d.child(
                                    action(format!("tmux-detach-{}", s.name), "Detach everyone (it keeps running)", IconName::LogOut)
                                        .text_color(t.text_muted)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.tmux_act(sid3.clone(), n3.clone(), "detach", cx)
                                        })),
                                )
                            })
                            .child(
                                action(format!("tmux-kill-{}", s.name), "End session (stops what runs in it)", IconName::Trash2)
                                    .text_color(t.danger)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let (sid, name) = (sid4.clone(), n4.clone());
                                        this.confirm(
                                            crate::ui::overlay::Confirm::new(
                                                "End tmux session?",
                                                format!("End \"{name}\" on the server? Everything running in it stops."),
                                            )
                                            .confirm_label("End session")
                                            .danger(),
                                            move |this, _, cx| this.tmux_act(sid.clone(), name.clone(), "kill", cx),
                                            cx,
                                        );
                                    })),
                            ),
                    );
                }
            }
        }
        p = p.child(list).child(
            div()
                .border_t_1()
                .border_color(t.border_subtle)
                .px_3()
                .py_2()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(if loading {
                    "Working…"
                } else {
                    "Turn on \"Keep a tmux session\" in the host's settings to land in tmux on every connect."
                }),
        );
        Some(p.into_any_element())
    }
}
