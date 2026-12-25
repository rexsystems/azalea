//! What a tab (or a pane of Files) shows when it couldn't connect: why, and
//! the ways out of it.

use azalea_core::sessions::trouble::Trouble;
use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, InteractiveElement, SharedString};

use super::sessions::{DEFAULT_COLS, DEFAULT_ROWS};
use crate::api::{self, Host};
use crate::app::{AppState, TabStatus};
use crate::bridge;
use crate::components::host_status::host_os_icon;
use crate::theme::{mix, ActiveAz};
use crate::ui::controls::button;
use crate::ui::{r, Tw};

/// A connection that didn't work out: a tab's, or one Files made.
struct Attempt {
    title: String,
    username: String,
    hostname: String,
    port: i64,
    error: String,
    trouble: Option<Trouble>,
    logs: Vec<String>,
    /// None when the host was deleted since.
    host: Option<Host>,
}

impl AppState {
    fn failed_attempt(&self, id: &str) -> Option<Attempt> {
        if let Some((host_id, _)) = api::files_host(id) {
            let host = self.hosts.iter().find(|h| h.id == host_id)?.clone();
            let (error, trouble, logs) = self.files_failure(host_id)?;
            return Some(Attempt {
                title: host.name.clone(),
                username: host.username.clone(),
                hostname: host.hostname.clone(),
                port: host.port,
                error,
                trouble,
                logs,
                host: Some(host),
            });
        }
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == id && t.status == TabStatus::Error)?;
        Some(Attempt {
            title: tab.title.clone(),
            username: tab.username.clone(),
            hostname: tab.hostname.clone(),
            port: tab.port,
            error: tab.error.clone()?,
            trouble: tab.trouble,
            logs: tab.logs.clone(),
            host: self.host_of(id),
        })
    }

    /// Shows where the attempt was made and tries again.
    pub fn resume_attempt(&mut self, id: &str, cx: &mut Context<Self>) {
        if api::files_host(id).is_some() {
            self.nav_page = crate::pages::NavPage::Files;
            self.viewing_terminal = false;
            self.after_view_change(cx);
        } else {
            self.select_tab(id, cx);
        }
        self.restart_session(id, cx);
    }

    /// Tries the same connection again, with the host as it is saved now.
    pub fn restart_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if let Some((host_id, _)) = api::files_host(session_id) {
            let host_id = host_id.to_string();
            self.files_reconnect(&host_id, cx);
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) else {
            return;
        };
        tab.status = if tab.had_connected {
            TabStatus::Reconnecting
        } else {
            TabStatus::Connecting
        };
        tab.error = None;
        tab.trouble = None;
        tab.logs = vec!["Starting session...".into()];
        let (host_id, title) = (tab.host_id.clone(), tab.title.clone());
        // The host may have been renamed or moved while this was on screen.
        if let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
                tab.title = host.name;
                tab.hostname = host.hostname;
                tab.port = host.port;
                tab.username = host.username;
            }
        }
        self.failure_log_open.remove(session_id);
        self.connect_anim = None;
        self.clear_reconnect_state(session_id, cx);
        self.set_status(format!("Connecting to {title}..."), cx);
        let core = bridge::core(cx);
        let id = session_id.to_string();
        cx.spawn(async move |this, cx| {
            let sid = id.clone();
            let started = bridge::run(async move {
                api::reconnect_ssh(&core, sid, DEFAULT_COLS, DEFAULT_ROWS).await
            })
            .await;
            if let Err(err) = started {
                let _ = this.update(cx, |this, cx| this.session_failed(&id, err, None, cx));
            }
        })
        .detach();
        cx.notify();
    }

    /// Marks a tab as failed for good: nothing is retried until the user asks.
    pub fn session_failed(
        &mut self,
        session_id: &str,
        error: String,
        trouble: Option<Trouble>,
        cx: &mut Context<Self>,
    ) {
        self.clear_reconnect_state(session_id, cx);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
            tab.status = TabStatus::Error;
            tab.error = Some(error.clone());
            tab.trouble = trouble;
        }
        self.set_status(error, cx);
        cx.notify();
    }

    fn host_of(&self, session_id: &str) -> Option<Host> {
        let host_id = match api::files_host(session_id) {
            Some((host_id, _)) => host_id,
            None => &self.tabs.iter().find(|t| t.id == session_id)?.host_id,
        };
        self.hosts.iter().find(|h| h.id == host_id).cloned()
    }

    /// Asks for a password or a key, saves it on the host and tries again.
    fn sign_in_another_way(&mut self, session_id: String, cx: &mut Context<Self>) {
        let Some(host) = self.host_of(&session_id) else {
            return;
        };
        let only_keys = self
            .failed_attempt(&session_id)
            .is_some_and(|a| a.trouble == Some(Trouble::NeedsKey));
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            if Self::ask_sign_in(&this, &core, host, only_keys, cx)
                .await
                .is_some()
            {
                let _ = this.update(cx, |this, cx| this.restart_session(&session_id, cx));
            }
        })
        .detach();
    }

    fn change_host_and_retry(
        &mut self,
        session_id: &str,
        host_id: &str,
        input: api::UpdateHostInput,
        cx: &mut Context<Self>,
    ) {
        match api::update_host(&bridge::core(cx), host_id.to_string(), input) {
            Ok(_) => {
                self.refresh_hosts(cx);
                self.restart_session(session_id, cx);
            }
            Err(err) => self.set_status(bridge::clean_err(err), cx),
        }
    }

    fn allow_old_algorithms(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.host_of(session_id) else {
            return;
        };
        let mut options = host.options.clone();
        options.legacy_algorithms = true;
        let input = api::UpdateHostInput {
            options: Some(options),
            ..Default::default()
        };
        self.change_host_and_retry(session_id, &host.id, input, cx);
    }

    /// Opens the host's settings; saving them tries the tab again.
    fn edit_and_retry(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(host) = self.host_of(session_id) else {
            return;
        };
        self.nav_page = crate::pages::NavPage::Hosts;
        self.viewing_terminal = false;
        self.after_view_change(cx);
        self.close_drawer(cx);
        self.open_edit_drawer(host, cx);
        self.retry_after_edit = Some(session_id.to_string());
    }

    /// Wakes the machine with a magic packet, then tries again.
    fn wake_and_retry(&mut self, session_id: String, cx: &mut Context<Self>) {
        let Some(host) = self.host_of(&session_id) else {
            return;
        };
        let Some(mac) = host.mac_address.clone().filter(|m| !m.is_empty()) else {
            return;
        };
        if self.waking.is_some() {
            return;
        }
        let broadcast = crate::util::wol_broadcast_for_host(&host.hostname);
        if let Err(err) = api::wake_on_lan(mac, broadcast) {
            self.set_status(format!("Wake failed: {err}"), cx);
            return;
        }
        self.waking = Some(session_id.clone());
        self.set_status(
            format!("Wake sent. Waiting for {} to come up…", host.name),
            cx,
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(4500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.waking = None;
                this.restart_session(&session_id, cx);
            });
        })
        .detach();
    }

    /// The failure of attempt `id`, or None when it didn't fail.
    /// `over_terminal` when the session had been up, so its text stays visible
    /// behind.
    pub fn render_failure(
        &mut self,
        id: &str,
        over_terminal: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Attempt {
            title,
            username,
            hostname,
            port,
            error,
            trouble,
            logs,
            host,
        } = self.failed_attempt(id)?;
        let for_files = api::files_host(id).is_some();
        let t = cx.az().clone();
        let waking = self.waking.as_deref() == Some(id);
        let log_open = self.failure_log_open.contains(id);

        let el = |name: &str| SharedString::from(format!("{name}-{id}"));
        let on = |f: fn(&mut AppState, String, &mut Context<AppState>)| {
            let id = id.to_string();
            cx.listener(move |this: &mut AppState, _: &gpui::ClickEvent, _, cx| {
                f(this, id.clone(), cx)
            })
        };

        let mut actions = div().flex().flex_wrap().justify_center().gap_2().child(
            button(el("failure-retry"))
                .primary()
                .label("Try again")
                .on_click(on(|this, id, cx| this.restart_session(&id, cx))),
        );
        let can_wake = host
            .as_ref()
            .and_then(|h| h.mac_address.as_ref())
            .is_some_and(|mac| !mac.is_empty());
        match trouble {
            Some(Trouble::NoTerminal) if !for_files => {
                let id = id.to_string();
                actions = actions.child(
                    button(el("failure-files"))
                        .secondary()
                        .label("Open its files")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_files_for(Some(id.clone()), None, window, cx)
                        })),
                );
            }
            Some(Trouble::Unreachable) if can_wake => {
                actions = actions.child(
                    button(el("failure-wake"))
                        .secondary()
                        .disabled(waking)
                        .label(if waking {
                            "Waking it up…"
                        } else {
                            "Wake it up"
                        })
                        .on_click(on(|this, id, cx| this.wake_and_retry(id, cx))),
                );
            }
            Some(kind @ (Trouble::SignIn | Trouble::NeedsKey)) if host.is_some() => {
                actions = actions.child(
                    button(el("failure-sign-in"))
                        .secondary()
                        .label(match kind {
                            Trouble::NeedsKey => "Choose a key…",
                            _ => "Sign in another way…",
                        })
                        .on_click(on(|this, id, cx| this.sign_in_another_way(id, cx))),
                );
            }
            Some(Trouble::OldAlgorithms) if host.is_some() => {
                actions = actions.child(
                    button(el("failure-old"))
                        .secondary()
                        .label("Allow old algorithms here")
                        .on_click(on(|this, id, cx| this.allow_old_algorithms(&id, cx))),
                );
            }
            _ => {}
        }
        if host.is_some() {
            actions = actions.child(
                button(el("failure-edit"))
                    .secondary()
                    .label("Edit host")
                    .on_click(on(|this, id, cx| this.edit_and_retry(&id, cx))),
            );
        }
        actions = actions.child(
            button(el("failure-close"))
                .secondary()
                .label(if for_files { "Cancel" } else { "Close" })
                .on_click(on(|this, id, cx| match api::files_host(&id) {
                    Some((host_id, _)) => this.files_leave(host_id, cx),
                    None => this.close_tab(id, cx),
                })),
        );

        let port = match port {
            22 => String::new(),
            port => format!(":{port}"),
        };
        let mut body = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .w_full()
            .max_w(r(31.))
            .child(host_os_icon(
                host.as_ref().and_then(|h| h.os_id.as_deref()),
                64.,
                16.,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .max_w_full()
                    .child(
                        div()
                            .text_xl_tw()
                            .semibold()
                            .text_center()
                            .text_color(t.text)
                            .child(match trouble {
                                Some(Trouble::NoTerminal) => format!("No terminal on {title}"),
                                _ if over_terminal => format!("Lost {title}"),
                                _ => format!("Couldn't connect to {title}"),
                            }),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .mono()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(format!("{username}@{hostname}{port}")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(mix(t.danger, gpui::transparent_black(), 0.35))
                    .bg(mix(t.danger, gpui::transparent_black(), 0.08))
                    .px_4()
                    .py_3()
                    .text_sm_tw()
                    .text_center()
                    .text_color(t.text)
                    .child(error),
            )
            .child(actions);

        if !logs.is_empty() {
            let log = logs.join("\n");
            let copied = log.clone();
            body = body.child(
                div()
                    .id(el("failure-log-toggle"))
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(t.text_secondary))
                    .on_click(on(|this, id, cx| {
                        if !this.failure_log_open.remove(&id) {
                            this.failure_log_open.insert(id);
                        }
                        cx.notify();
                    }))
                    .child(if log_open {
                        "Hide what happened"
                    } else {
                        "Show what happened"
                    }),
            );
            if log_open {
                body = body.child(
                    div()
                        .id(el("failure-log"))
                        .w_full()
                        .max_h(r(14.))
                        .overflow_y_scroll()
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.terminal_bg)
                        .p_3()
                        .mono()
                        .text_px(11.)
                        .line_height(gpui::px(11. * 1.625))
                        .text_color(t.text_secondary)
                        .child(log)
                        .child(
                            div()
                                .id(el("failure-log-copy"))
                                .mt_2()
                                .text_color(t.accent)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                                })
                                .child("Copy"),
                        ),
                );
            }
        }

        let mut back = if over_terminal {
            t.terminal_bg
        } else {
            t.bg_base
        };
        if over_terminal {
            back.a *= 0.94;
        }
        Some(
            div()
                .id(el("failure"))
                .occlude()
                .absolute()
                .inset_0()
                .overflow_y_scroll()
                .bg(back)
                .child(
                    div()
                        .min_h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(r(1.5))
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
