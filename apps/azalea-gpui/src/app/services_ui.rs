//! The terminal toolbar's services popover: systemd services on the server,
//! failed ones first, with their logs beside the terminal, and start, stop and
//! restart.

use gpui::{div, prelude::*, AnyElement, Context, ElementId, Entity, Window};
use gpui_component::input::InputState;

use super::popovers::{header_with, panel, small_input};
use crate::api::{self, Service, ServiceActed, ServiceAction, ServiceListing};
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::field::{set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::style::{r, Tw};

/// Rows shown before typing narrows the list.
const SHOWN: usize = 80;

#[derive(Default)]
pub struct ServicesUi {
    was_open: bool,
    /// Session the listing belongs to.
    sid: String,
    loading: bool,
    error: Option<String>,
    listing: Option<ServiceListing>,
    /// Service an action is running on.
    busy: Option<String>,
    filter: Option<Entity<InputState>>,
    reset_filter: bool,
}

fn matches(s: &Service, query: &str) -> bool {
    query.is_empty()
        || s.name.to_lowercase().contains(query)
        || s.description.to_lowercase().contains(query)
}

fn state_text(s: &Service) -> String {
    let state = match (s.active.as_str(), s.sub.as_str()) {
        ("active", "running") => "Running",
        ("active", "exited") => "Ran once",
        ("active", _) => "Active",
        ("failed", _) => "Failed",
        (_, "auto-restart") => "Keeps crashing",
        ("activating", _) => "Starting",
        ("deactivating", _) => "Stopping",
        _ => "Stopped",
    };
    let mut parts = vec![state.to_string()];
    match s.at_boot.as_str() {
        "enabled" => parts.push("starts at boot".into()),
        "disabled" => parts.push("not at boot".into()),
        _ => {}
    }
    if !s.description.is_empty() && s.description != s.name {
        parts.push(s.description.clone());
    }
    parts.join(" · ")
}

impl AppState {
    fn services_refresh(&mut self, cx: &mut Context<Self>) {
        let sid = self.pages.popovers.services.sid.clone();
        if sid.is_empty() {
            return;
        }
        self.pages.popovers.services.loading = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let result = bridge::run(async move { api::services_list(&core, s).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.popovers.services;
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
    /// while the confirmation is open. `as_sid` is who does it: the user, or
    /// root on the same server.
    fn service_run(
        &mut self,
        sid: String,
        as_sid: String,
        name: String,
        action: ServiceAction,
        cx: &mut Context<Self>,
    ) {
        let ui = &mut self.pages.popovers.services;
        if ui.sid == sid {
            ui.busy = Some(name.clone());
            ui.error = None;
        }
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let n = name.clone();
            let result =
                bridge::run(async move { api::service_act(&core, as_sid, n, action).await }).await;
            let _ = this.update(cx, |this, cx| {
                let here = this.pages.popovers.services.sid == sid;
                if here {
                    this.pages.popovers.services.busy = None;
                }
                match result {
                    Ok(ServiceActed::Done) if here => this.services_refresh(cx),
                    Ok(ServiceActed::Done) => {}
                    Ok(ServiceActed::NeedsPassword) => {
                        let (s, name) = (sid.clone(), name.clone());
                        this.server_as_root(
                            &sid,
                            move |this, root, cx| {
                                this.service_run(s.clone(), root, name.clone(), action, cx)
                            },
                            cx,
                        );
                    }
                    // Kept on screen: a refresh would clear it.
                    Err(e) if here => this.pages.popovers.services.error = Some(e),
                    Err(e) => this.confirm(
                        Confirm::new(format!("\"{name}\" was not changed"), e).confirm_label("OK"),
                        |_, _, _| {},
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn service_ask(
        &mut self,
        sid: String,
        name: String,
        action: ServiceAction,
        cx: &mut Context<Self>,
    ) {
        // Without sshd the way back in is gone.
        let ssh = matches!(name.as_str(), "ssh" | "sshd");
        let confirm = match action {
            ServiceAction::Start => return self.service_run(sid.clone(), sid, name, action, cx),
            ServiceAction::Stop => Confirm::new(
                format!("Stop {name}?"),
                if ssh {
                    "This is the SSH server. Once it stops, nobody can connect to this server over SSH until it is started from its console."
                } else {
                    "What it serves goes down until it is started again."
                },
            )
            .confirm_label("Stop"),
            ServiceAction::Restart => Confirm::new(
                format!("Restart {name}?"),
                "What it serves goes down for a moment.",
            )
            .confirm_label("Restart"),
        };
        self.confirm(
            confirm.danger(),
            move |this, _, cx| this.service_run(sid.clone(), sid.clone(), name.clone(), action, cx),
            cx,
        );
    }

    pub(super) fn render_services_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let active = self
            .active_tab()
            .cloned()
            .filter(|tab| !api::is_local_session(&tab.id) && self.tab_is_ssh(tab));
        let show = self.viewing_terminal && self.services_open && active.is_some();
        if !show {
            self.pages.popovers.services.was_open = false;
            return None;
        }
        let tab = active?;
        let ui = &mut self.pages.popovers.services;
        if !ui.was_open || ui.sid != tab.id {
            *ui = ServicesUi {
                was_open: true,
                sid: tab.id.clone(),
                filter: ui.filter.take(),
                reset_filter: true,
                ..Default::default()
            };
            self.services_refresh(cx);
        }
        let ui = &mut self.pages.popovers.services;
        let filter = ui
            .filter
            .get_or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter services"));
                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                input
            })
            .clone();
        if std::mem::take(&mut ui.reset_filter) {
            set_value(&filter, "", window, cx);
        }
        let t = cx.az().clone();
        let ui = &self.pages.popovers.services;
        let (loading, busy) = (ui.loading, ui.busy.clone());
        let (error, listing) = (ui.error.clone(), ui.listing.clone());
        let query = value(&filter, cx).trim().to_lowercase();

        let mut p = panel("services-popover", 26., cx).child(header_with(
            "Services",
            "Refresh",
            IconName::RefreshCw,
            |this, cx| this.services_refresh(cx),
            |this, cx| {
                this.services_open = false;
                cx.notify();
            },
            cx,
        ));
        let muted = |text: String| {
            div()
                .px_2()
                .py_2()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(text)
        };
        let mut list = div()
            .id("services-popover-list")
            .max_h(r(24.))
            .overflow_y_scroll()
            .p(r(0.375));
        let had_error = error.is_some();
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
            None if had_error => {}
            None => list = list.child(muted("Looking for services…".into())),
            Some(ServiceListing::NotSystemd) => {
                list = list.child(muted("This server doesn't use systemd.".into()))
            }
            Some(ServiceListing::Services(all)) => {
                p = p.child(
                    div()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(small_input(&filter, false, window, cx)),
                );
                let found: Vec<&Service> = all.iter().filter(|s| matches(s, &query)).collect();
                if found.is_empty() {
                    list = list.child(muted("No service matches.".into()));
                }
                for s in found.iter().take(SHOWN) {
                    list = list.child(service_row(s, &tab.id, busy.as_deref(), cx));
                }
                if found.len() > SHOWN {
                    list = list.child(muted(format!(
                        "{} more. Type to find one.",
                        found.len() - SHOWN
                    )));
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

fn service_row(
    s: &Service,
    sid: &str,
    busy: Option<&str>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let group: gpui::SharedString = format!("service-row-{}", s.name).into();
    let busy_here = busy == Some(s.name.as_str());
    let action = |id: &str, tip: &'static str, name: IconName| {
        div()
            .id(ElementId::Name(format!("service-{id}-{}", s.name).into()))
            .flex_none()
            .rounded(r(0.25))
            .p_1()
            .cursor_pointer()
            .text_color(t.text_muted)
            .hover(move |s| s.text_color(t.text))
            .tooltip(crate::ui::tooltip::text(tip))
            .child(icon(name).size(14.))
    };
    let ask = |action: ServiceAction| {
        let (sid, name) = (sid.to_string(), s.name.clone());
        move |this: &mut AppState,
              _: &gpui::ClickEvent,
              _: &mut Window,
              cx: &mut Context<AppState>| {
            this.service_ask(sid.clone(), name.clone(), action, cx)
        }
    };
    let logs = s.name.clone();
    let text = state_text(s);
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
        .child(
            div()
                .flex_none()
                .size(r(0.5))
                .rounded_full()
                .bg(if s.failed() {
                    t.danger
                } else if s.running() {
                    t.host_green
                } else {
                    t.text_muted
                }),
        )
        .child(
            div()
                .id(ElementId::Name(format!("service-info-{}", s.name).into()))
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .tooltip(crate::ui::tooltip::text(text.clone()))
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
                        .text_color(if s.failed() { t.danger } else { t.text_muted })
                        .child(text),
                ),
        )
        // Over the text, so it gets the whole width until the row is pointed at.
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
                .group_hover(group, |s| s.opacity(1.))
                .child(
                    action("logs", "Follow its log", IconName::Logs).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.services_open = false;
                            this.open_server_log(api::LogSource::Service(logs.clone()), cx);
                        },
                    )),
                )
                .when(!busy_here, |d| {
                    if s.can_stop() {
                        d.child(
                            action("restart", "Restart", IconName::RefreshCw)
                                .on_click(cx.listener(ask(ServiceAction::Restart))),
                        )
                        .child(
                            action("stop", "Stop", IconName::Square)
                                .on_click(cx.listener(ask(ServiceAction::Stop))),
                        )
                    } else {
                        d.child(
                            action("start", "Start", IconName::Play)
                                .on_click(cx.listener(ask(ServiceAction::Start))),
                        )
                    }
                }),
        )
        .into_any_element()
}
