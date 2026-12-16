//! The terminal toolbar's containers popover: Docker or Podman containers
//! on the server, with a shell or the logs in a new tab, and start, stop
//! and restart.

use gpui::{div, prelude::*, AnyElement, Context, ElementId};

use super::popovers::{header_with, panel};
use crate::api::{self, ContainerAction, ContainerEngine, ContainerListing};
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::style::{r, Tw};

#[derive(Default)]
pub struct ContainersUi {
    was_open: bool,
    /// Session the listing belongs to.
    sid: String,
    loading: bool,
    error: Option<String>,
    listing: Option<ContainerListing>,
    /// Container an action is running on.
    busy: Option<String>,
}

impl AppState {
    fn containers_refresh(&mut self, cx: &mut Context<Self>) {
        let sid = self.pages.popovers.containers.sid.clone();
        if sid.is_empty() {
            return;
        }
        self.pages.popovers.containers.loading = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let result = bridge::run(async move { api::containers_list(&core, s).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.popovers.containers;
                if ui.sid != sid {
                    return;
                }
                ui.loading = false;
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

    /// `sid` is the session the row was shown for: the active tab can change
    /// while the confirmation is open.
    fn container_run(
        &mut self,
        sid: String,
        engine: ContainerEngine,
        name: String,
        action: ContainerAction,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.popovers.containers;
        if ui.sid == sid {
            ui.busy = Some(name.clone());
            ui.error = None;
        }
        cx.notify();
        let core = bridge::core(cx);
        let failed = name.clone();
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let result =
                bridge::run(
                    async move { api::container_act(&core, s, engine, name, action).await },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.popovers.containers;
                if ui.sid != sid {
                    // Its list is gone from the screen, so say it in a dialog.
                    if let Err(e) = result {
                        let title = format!("\"{failed}\" was not changed");
                        this.confirm(Confirm::new(title, e).confirm_label("OK"), |_, _, _| {}, cx);
                    }
                    return;
                }
                ui.busy = None;
                match result {
                    Ok(()) => this.containers_refresh(cx),
                    // Kept on screen: a refresh would clear it.
                    Err(e) => {
                        ui.error = Some(e);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn container_confirm(
        &mut self,
        sid: String,
        engine: ContainerEngine,
        name: String,
        action: ContainerAction,
        cx: &mut Context<Self>,
    ) {
        let confirm = if action == ContainerAction::Stop {
            Confirm::new(
                "Stop container?",
                format!("Stop \"{name}\" on the server? What it serves goes down until it is started again."),
            )
            .confirm_label("Stop")
        } else {
            Confirm::new(
                "Restart container?",
                format!("Restart \"{name}\" on the server? What it serves goes down for a moment."),
            )
            .confirm_label("Restart")
        };
        self.confirm(
            confirm.danger(),
            move |this, _, cx| this.container_run(sid.clone(), engine, name.clone(), action, cx),
            cx,
        );
    }

    fn container_open(&mut self, line: String, cx: &mut Context<Self>) {
        self.containers_open = false;
        self.open_tab_with_line(line, cx);
        cx.notify();
    }

    pub(super) fn render_containers_popover(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self
            .active_tab()
            .cloned()
            .filter(|tab| !api::is_local_session(&tab.id) && self.tab_is_ssh(tab));
        let show = self.viewing_terminal && self.containers_open && active.is_some();
        if !show {
            self.pages.popovers.containers.was_open = false;
            return None;
        }
        let tab = active?;
        let ui = &mut self.pages.popovers.containers;
        if !ui.was_open || ui.sid != tab.id {
            *ui = ContainersUi {
                was_open: true,
                sid: tab.id.clone(),
                ..Default::default()
            };
            self.containers_refresh(cx);
        }
        let t = cx.az().clone();
        let ui = &self.pages.popovers.containers;
        let (loading, busy) = (ui.loading, ui.busy.clone());
        let (error, listing) = (ui.error.clone(), ui.listing.clone());
        let title = match &listing {
            Some(ContainerListing::Containers(ContainerEngine::Podman, _)) => "Podman containers",
            Some(ContainerListing::Containers(ContainerEngine::Docker, _)) => "Docker containers",
            _ => "Containers",
        };

        let mut p = panel("containers-popover", 24., cx).child(header_with(
            title,
            "Refresh",
            IconName::RefreshCw,
            |this, cx| this.containers_refresh(cx),
            |this, cx| {
                this.containers_open = false;
                cx.notify();
            },
            cx,
        ));
        let muted = |text: &'static str| {
            div()
                .px_2()
                .py_2()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(text)
        };
        let mut list = div()
            .id("containers-popover-list")
            .max_h(r(22.))
            .overflow_y_scroll()
            .p(r(0.375));
        let failed = error.is_some();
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
            None if failed => {}
            None => list = list.child(muted("Looking for containers…")),
            Some(ContainerListing::NotInstalled) => {
                list = list.child(muted(
                    "Neither Docker nor Podman is installed on this server.",
                ))
            }
            Some(ContainerListing::Containers(_, all)) if all.is_empty() => {
                list = list.child(muted("No containers on this server yet."))
            }
            Some(ContainerListing::Containers(engine, all)) => {
                for c in all {
                    let group: gpui::SharedString = format!("container-row-{}", c.name).into();
                    let busy_here = busy.as_deref() == Some(c.name.as_str());
                    let running = c.running();
                    let can_stop = c.can_stop();
                    let detail = if c.ports.is_empty() {
                        c.status.clone()
                    } else {
                        format!("{} · {}", c.status, c.ports)
                    };
                    let action = |id: &str, tip: &'static str, name: IconName| {
                        div()
                            .id(ElementId::Name(format!("container-{id}-{}", c.name).into()))
                            .flex_none()
                            .rounded(r(0.25))
                            .p_1()
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .hover(move |s| s.text_color(t.text))
                            .tooltip(crate::ui::tooltip::text(tip))
                            .child(icon(name).size(14.))
                    };
                    let (sid, name) = (tab.id.clone(), c.name.clone());
                    let act = move |action: ContainerAction| {
                        on_action(sid.clone(), engine, name.clone(), action)
                    };
                    let logs = azalea_core::sessions::containers::logs_line(engine, &c.name);
                    let shell = azalea_core::sessions::containers::shell_line(engine, &c.name);
                    list = list.child(
                        div()
                            .group(group.clone())
                            .relative()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded_md_tw()
                            .px_2()
                            .py(r(0.375))
                            .opacity(if busy_here { 0.5 } else { 1. })
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .child(div().flex_none().size(r(0.5)).rounded_full().bg(
                                if c.unhealthy() {
                                    t.danger
                                } else if running {
                                    t.host_green
                                } else {
                                    t.text_muted
                                },
                            ))
                            .child(
                                div()
                                    .id(ElementId::Name(
                                        format!("container-info-{}", c.name).into(),
                                    ))
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
                                    .tooltip(crate::ui::tooltip::text(format!(
                                        "{} · {}",
                                        c.name, c.image
                                    )))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs_tw()
                                            .medium()
                                            .mono()
                                            .text_color(t.text)
                                            .child(c.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs_tw()
                                            .text_color(t.text_muted)
                                            .child(detail),
                                    ),
                            )
                            // Over the text, so names and ports get the whole width
                            // until the row is pointed at.
                            .child(
                                div()
                                    .absolute()
                                    .right_1()
                                    .top_0()
                                    .bottom_0()
                                    .flex()
                                    .items_center()
                                    .pl_2()
                                    .bg(t.bg_card_hover)
                                    .opacity(0.)
                                    .group_hover(group.clone(), |s| s.opacity(1.))
                                    .when(running, |d| {
                                        d.child(
                                            action(
                                                "shell",
                                                "Open a shell in it, in a new tab",
                                                IconName::SquareTerminal,
                                            )
                                            .on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.container_open(shell.clone(), cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        action(
                                            "logs",
                                            "Follow its logs in a new tab",
                                            IconName::FileText,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.container_open(logs.clone(), cx)
                                            }),
                                        ),
                                    )
                                    .when(!busy_here, |d| {
                                        if can_stop {
                                            d.child(
                                                action("restart", "Restart", IconName::RefreshCw)
                                                    .on_click(
                                                        cx.listener(act(ContainerAction::Restart)),
                                                    ),
                                            )
                                            .child(
                                                action("stop", "Stop", IconName::Square).on_click(
                                                    cx.listener(act(ContainerAction::Stop)),
                                                ),
                                            )
                                        } else {
                                            d.child(
                                                action("start", "Start", IconName::Play).on_click(
                                                    cx.listener(act(ContainerAction::Start)),
                                                ),
                                            )
                                        }
                                    }),
                            ),
                    );
                }
            }
        }
        p = p.child(list);
        if loading || busy.is_some() {
            p = p.child(
                div()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .px_3()
                    .py_2()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("Working…"),
            );
        }
        Some(p.into_any_element())
    }
}

/// Start runs at once; stop and restart ask first.
fn on_action(
    sid: String,
    engine: ContainerEngine,
    name: String,
    action: ContainerAction,
) -> impl Fn(&mut AppState, &gpui::ClickEvent, &mut gpui::Window, &mut Context<AppState>) + 'static
{
    move |this, _, _, cx| match action {
        ContainerAction::Start => this.container_run(sid.clone(), engine, name.clone(), action, cx),
        _ => this.container_confirm(sid.clone(), engine, name.clone(), action, cx),
    }
}
