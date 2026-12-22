//! The dialogs App.tsx renders over everything.

use gpui::{div, prelude::*, AnyElement, Context, Window};

use crate::app::{AppState, SignIn};
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, field_frame, keyed_input, value};
use crate::ui::overlay::{backdrop, confirm_dialog, dialog_panel};
use crate::ui::style::Tw;

pub fn render_dialogs(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    // BatchCommandDialog comes first in the web tree, so later dialogs sit above it.
    if let Some(el) = crate::components::batch_command::render(state, window, cx) {
        out.push(el);
    }
    // Page dialogs (`fixed inset-0` in the web app), only while their page shows.
    if state.nav_page == crate::pages::NavPage::Keys {
        out.extend(crate::pages::keys::dialogs(state, window, cx));
    }
    let hosts_shown = state.nav_page == crate::pages::NavPage::Hosts
        || (state.nav_page == crate::pages::NavPage::Home
            && crate::prefs::layout() == crate::prefs::LayoutId::Columns);
    if state.nav_page != crate::pages::NavPage::Logs && state.pages.logs.is_loaded() {
        state.pages.logs.reset();
    }
    if state.nav_page != crate::pages::NavPage::Snippets {
        state.pages.snippets.reset();
    }
    if !hosts_shown {
        state.pages.hosts.close_transient();
    } else if let Some(el) = crate::pages::hosts::render_select_group(state, cx) {
        out.push(el);
    }
    out.extend(state.settings_dialogs(window, cx));
    out.extend(state.render_recordings(window, cx));
    if let Some(el) = crate::components::command_palette::render(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_prompt(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = crate::app::split::render_split_picker(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_select_key(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_connection_error(state, cx) {
        out.push(el);
    }
    if let Some(el) = render_key_mismatch(state, cx) {
        out.push(el);
    }
    if let Some(el) = render_auth_prompt(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_unknown_host_key(state, cx) {
        out.push(el);
    }
    if let Some(el) = crate::app::snippet_vars::render(state, window, cx) {
        out.push(el);
    }
    if let Some(pending) = &state.pending_confirm {
        let weak = cx.entity().downgrade();
        let weak2 = weak.clone();
        out.push(confirm_dialog(
            &pending.confirm,
            move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(p) = this.pending_confirm.take() {
                        (p.on_confirm)(this, window, cx);
                        cx.notify();
                    }
                });
            },
            move |_, cx| {
                let _ = weak2.update(cx, |this, cx| {
                    this.pending_confirm = None;
                    cx.notify();
                });
            },
            cx,
        ));
    }
    // PostConnectSyncDialog (z-70), AutoSyncPrompt, SyncResolutionDialog and the consent dialogs (z-120).
    out.extend(crate::app::sync_dialogs::render(state, window, cx));
    out
}

/// `<PromptDialog>`.
fn render_prompt(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let prompt = state.pending_prompt.as_ref()?;
    let t = cx.az().clone();
    let default = prompt.default_value.clone();
    let placeholder = prompt.placeholder.clone().unwrap_or_default();
    let password = prompt.password;
    let input_id = ("prompt-input", state.pages.prompt_seq);
    let input = keyed_input(input_id, window, cx, move |s| {
        let s = s.placeholder(placeholder).default_value(default);
        if password {
            s.masked(true)
        } else {
            s
        }
    });
    if std::mem::take(&mut state.pages.prompt_opened) {
        crate::ui::field::focus(&input, window, cx);
    }
    let current = value(&input, cx);
    let enabled = !current.trim().is_empty();
    let title = prompt.title.clone();
    let message = prompt.message.clone();
    let confirm_label = prompt
        .confirm_label
        .clone()
        .unwrap_or_else(|| "Save".into());
    let submit_input = input.clone();
    let submit = move |this: &mut AppState, window: &mut Window, cx: &mut Context<AppState>| {
        let v = value(&submit_input, cx).trim().to_string();
        if let Some(p) = this.pending_prompt.take() {
            if !v.is_empty() {
                (p.on_confirm)(v, this, window, cx);
            }
        }
        cx.notify();
    };
    let submit = std::rc::Rc::new(submit);
    let s1 = submit.clone();
    let s2 = submit.clone();
    let panel = dialog_panel(24., cx)
        .capture_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "enter" => {
                        cx.stop_propagation();
                        s1(this, window, cx);
                    }
                    "escape" => {
                        cx.stop_propagation();
                        this.pending_prompt = None;
                        cx.notify();
                    }
                    _ => {}
                }
            }),
        )
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(title),
        )
        .children(message.map(|m| div().mt_1().text_sm_tw().text_color(t.text_muted).child(m)))
        .child(
            div().mt_4().child(
                field_frame(&input, window, cx)
                    .px_3p5()
                    .py_3()
                    .child(bare_input(&input, false).text_sm_tw()),
            ),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("prompt-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_prompt = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("prompt-ok")
                        .primary()
                        .disabled(!enabled)
                        .label(confirm_label)
                        .on_click(cx.listener(move |this, _, window, cx| s2(this, window, cx))),
                ),
        );
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "prompt-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.pending_prompt = None;
                cx.notify();
            });
        })),
        panel,
    ))
}

impl AppState {
    fn resolve_key_picker(&mut self, answer: Option<SignIn>, cx: &mut Context<Self>) {
        if let Some(p) = self.key_picker.take() {
            let _ = p.resolve.send(answer);
        }
        cx.notify();
    }
}

/// Asks for a password or a key when a host has neither.
fn render_select_key(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    use crate::ui::icon::{icon, IconName};
    let picker = state.key_picker.as_mut()?;
    let t = cx.az().clone();
    let host = picker.host.clone();
    let focus_password = std::mem::take(&mut picker.focus_password);
    let password = keyed_input(
        gpui::ElementId::Name(format!("sign-in-password-{}", host.id).into()),
        window,
        cx,
        |s| s.masked(true).placeholder("Password"),
    );
    if focus_password {
        crate::ui::field::focus(&password, window, cx);
    }
    let keys = state.keys.clone();
    let list = (!keys.is_empty()).then(|| {
        let list = div()
            .id("select-key-list")
            .flex()
            .flex_col()
            .gap_2()
            .children(keys.iter().map(|key| {
                let id = key.id.clone();
                div()
                    .id(gpui::ElementId::Name(
                        format!("select-key-{}", key.id).into(),
                    ))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded_xl_tw()
                    .border_1()
                    .px_4()
                    .py_3()
                    .border_color(t.border_subtle)
                    .bg(t.bg_card)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resolve_key_picker(Some(SignIn::Key(id.clone())), cx)
                    }))
                    .child(icon(IconName::KeyRound).size(18.).color(t.accent))
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(key.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(key.fingerprint.clone()),
                            ),
                    )
            }));
        div()
            .mt_4()
            .child(
                div()
                    .mb_2()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child("Or use a key"),
            )
            .child(div().max_h(crate::ui::r(16.)).flex().flex_col().child(
                crate::ui::scroll::vscroll("select-key-scroll", list, window, cx),
            ))
    });
    let use_password = {
        let password = password.clone();
        move |this: &mut AppState, cx: &mut Context<AppState>| {
            let typed = value(&password, cx);
            if !typed.is_empty() {
                this.resolve_key_picker(Some(SignIn::Password(typed)), cx);
            }
        }
    };
    let on_enter = use_password.clone();
    let password_row = field_frame(&password, window, cx)
        .mt_4()
        .px_3p5()
        .py_2p5()
        .child(crate::ui::field::input_slot(
            bare_input(&password, false).text_sm_tw(),
        ));
    let panel = dialog_panel(28., cx)
        .rounded_2xl_tw()
        .border_color(t.border_subtle)
        .shadow(crate::ui::overlay::shadow_2xl(gpui::black().opacity(0.25)))
        .capture_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            match ev.keystroke.key.as_str() {
                "enter" => {
                    cx.stop_propagation();
                    on_enter(this, cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.resolve_key_picker(None, cx);
                }
                _ => {}
            }
        }))
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(format!("Sign in to {}", host.name)),
        )
        .child(
            div()
                .mt_1()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(format!(
                    "How does {} sign in? It is saved on this host, so you're asked once.",
                    host.username
                )),
        )
        .child(password_row)
        .children(list)
        .child(
            div()
                .mt_5()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("select-key-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.resolve_key_picker(None, cx))),
                )
                .child(
                    button("sign-in-connect")
                        .primary()
                        .label("Connect")
                        .on_click(cx.listener(move |this, _, _, cx| use_password(this, cx))),
                ),
        );
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "select-key-backdrop",
        0.6,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.resolve_key_picker(None, cx));
        })),
        panel,
    ))
}

fn is_auth_failure_message(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("public key authentication failed")
        || m.contains("password authentication failed")
        || m.contains("no credentials configured")
        || m.contains("could not load ssh key")
}

impl AppState {
    /// dismissConnectionError
    pub fn dismiss_connection_error(&mut self, cx: &mut Context<Self>) {
        let err = self.connection_error.take();
        self.wake_busy = false;
        if let Some(err) = err {
            if !err.session_id.is_empty() {
                self.close_tab(err.session_id, cx);
            }
        }
        cx.notify();
    }

    /// retryConnection
    pub fn retry_connection(&mut self, cx: &mut Context<Self>) {
        let Some(err) = self.connection_error.take() else {
            return;
        };
        let host = self.hosts.iter().find(|h| h.id == err.host_id).cloned();
        self.wake_busy = false;
        if !err.session_id.is_empty() {
            self.close_tab(err.session_id, cx);
        }
        if let Some(host) = host {
            self.connect_host(host, cx);
        }
        cx.notify();
    }

    /// tryPasswordAfterAuthFailure
    pub fn try_password_after_auth_failure(&mut self, cx: &mut Context<Self>) {
        let Some(err) = self.connection_error.clone() else {
            return;
        };
        if err.host_id.is_empty() {
            return;
        }
        let Some(host) = self.hosts.iter().find(|h| h.id == err.host_id).cloned() else {
            return;
        };
        let mut prompt = crate::app::state::PendingPrompt::new(
            format!("Password for {}", host.name),
            move |password, this, _, cx| {
                let core = crate::bridge::core(cx);
                let res = crate::api::update_host(
                    &core,
                    host.id.clone(),
                    crate::api::UpdateHostInput {
                        password: Some(password),
                        auth_type: Some("password".into()),
                        ..Default::default()
                    },
                );
                match res {
                    Ok(updated) => {
                        this.connection_error = None;
                        this.wake_busy = false;
                        if !err.session_id.is_empty() {
                            this.close_tab(err.session_id.clone(), cx);
                        }
                        this.refresh_hosts(cx);
                        this.connect_host(updated, cx);
                    }
                    Err(e) => this.set_status(crate::bridge::clean_err(e), cx),
                }
            },
        );
        prompt.message = Some(
            "Key auth failed or no password is saved. Enter the SSH password to store it and retry. The key stays as a fallback.".into(),
        );
        prompt.placeholder = Some("SSH password".into());
        prompt.confirm_label = Some("Save & connect".into());
        prompt.password = true;
        self.prompt(prompt, cx);
    }

    /// wakeAndRetry
    pub fn wake_and_retry(&mut self, cx: &mut Context<Self>) {
        let Some(err) = self.connection_error.clone() else {
            return;
        };
        if self.wake_busy {
            return;
        }
        let Some(host) = self.hosts.iter().find(|h| h.id == err.host_id).cloned() else {
            return;
        };
        let Some(mac) = host.mac_address.clone().filter(|m| !m.is_empty()) else {
            return;
        };
        self.wake_busy = true;
        self.set_status(format!("Sending wake packet to {}…", host.name), cx);
        let broadcast = crate::util::wol_broadcast_for_host(&host.hostname);
        match crate::api::wake_on_lan(mac, broadcast) {
            Err(e) => {
                self.set_status(format!("Wake failed: {e}"), cx);
                self.wake_busy = false;
            }
            Ok(()) => {
                self.set_status(
                    format!("Wake sent. Waiting for {} to come up…", host.name),
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(4500))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.connection_error = None;
                        if !err.session_id.is_empty() {
                            this.close_tab(err.session_id.clone(), cx);
                        }
                        this.connect_host(host, cx);
                        this.wake_busy = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn can_wake_failed_host(&self) -> bool {
        let Some(err) = &self.connection_error else {
            return false;
        };
        let has_mac = self
            .hosts
            .iter()
            .find(|h| h.id == err.host_id)
            .and_then(|h| h.mac_address.as_ref())
            .is_some_and(|m| !m.is_empty());
        has_mac && crate::util::looks_like_unreachable_error(&err.message)
    }
}

/// `<ConnectionErrorDialog>`.
fn render_connection_error(state: &mut AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let err = state.connection_error.clone()?;
    let open = state.viewing_terminal
        && state.active_tab_id.as_deref() == Some(err.session_id.as_str())
        && !state
            .tabs
            .iter()
            .find(|t| t.id == err.session_id)
            .is_some_and(|t| t.had_connected);
    if !open {
        return None;
    }
    let t = cx.az().clone();
    let can_wake = state.can_wake_failed_host();
    let wake_busy = state.wake_busy;
    let mut head = div()
        .border_b_1()
        .border_color(t.border_subtle)
        .px_5()
        .py_4()
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.danger)
                .child("Connection failed"),
        )
        .child(
            div()
                .mt_1()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child(err.host_name.clone()),
        )
        .child(
            div()
                .mt_2()
                .text_sm_tw()
                .text_color(t.text_secondary)
                .child(err.message.clone()),
        );
    if can_wake {
        head = head.child(div().mt_3().text_sm_tw().text_color(t.text_muted).child(
            "The machine may be offline. Send a Wake-on-LAN packet if WoL is enabled on the NIC.",
        ));
    }
    let mut panel = div()
        .id("connection-error")
        .relative()
        .flex()
        .flex_col()
        .max_h(gpui::relative(0.85))
        .w_full()
        .max_w(crate::ui::r(28.))
        .rounded_xl_tw()
        .border_1()
        .bg(t.bg_panel)
        .border_color(t.border)
        .occlude()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(head);
    if !err.logs.is_empty() {
        panel = panel.child(
            div()
                .id("connection-error-logs")
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .px_5()
                .py_3()
                .child(
                    div()
                        .mb_2()
                        .text_xs_tw()
                        .medium()
                        .text_color(t.text_muted)
                        .child("Log"),
                )
                .child(
                    div()
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.bg_base)
                        .p_3()
                        .mono()
                        .text_px(11.)
                        .line_height(gpui::px(11. * 1.625))
                        .text_color(t.text_secondary)
                        .child(err.logs.join("\n")),
                ),
        );
    }
    let mut actions = div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap_2()
        .border_t_1()
        .border_color(t.border_subtle)
        .px_5()
        .py_3()
        .child(
            button("connection-error-close")
                .secondary()
                .label("Close")
                .on_click(cx.listener(|this, _, _, cx| this.dismiss_connection_error(cx))),
        );
    if can_wake {
        actions = actions.child(
            button("connection-error-wake")
                .secondary()
                .disabled(wake_busy)
                .label(if wake_busy { "Waking…" } else { "Wake up" })
                .on_click(cx.listener(|this, _, _, cx| this.wake_and_retry(cx))),
        );
    }
    if !err.host_id.is_empty() && is_auth_failure_message(&err.message) {
        actions = actions.child(
            button("connection-error-password")
                .secondary()
                .label("Try password…")
                .on_click(cx.listener(|this, _, _, cx| this.try_password_after_auth_failure(cx))),
        );
    }
    if !err.host_id.is_empty() {
        actions = actions.child(
            button("connection-error-retry")
                .primary()
                .label("Retry")
                .on_click(cx.listener(|this, _, _, cx| this.retry_connection(cx))),
        );
    }
    panel = panel.child(actions);
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "connection-error-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.dismiss_connection_error(cx));
        })),
        panel,
    ))
}

/// The "Server key changed" confirm.
fn render_key_mismatch(state: &mut AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let m = state.key_mismatch.clone()?;
    let confirm = crate::ui::overlay::Confirm::new(
        "Server key changed",
        format!(
            "The host key for {}:{} has changed.\n\nOld: {}\nNew: {}\n\nThis can mean the server was reinstalled, or that someone is intercepting the connection. Replace the saved key and connect?",
            m.hostname, m.port, m.old_fingerprint, m.new_fingerprint
        ),
    )
    .confirm_label("Replace & connect")
    .danger();
    let weak = cx.entity().downgrade();
    let weak2 = weak.clone();
    Some(confirm_dialog(
        &confirm,
        move |_, cx| {
            let session_id = m.session_id.clone();
            let _ = weak.update(cx, |this, cx| {
                this.key_mismatch = None;
                let core = crate::bridge::core(cx);
                if let Err(e) = crate::api::trust_host_key(&core, session_id.clone()) {
                    this.set_status(e, cx);
                    return;
                }
                for tab in this.tabs.iter_mut() {
                    if tab.id == session_id {
                        tab.status = crate::app::state::TabStatus::Connecting;
                        tab.error = None;
                    }
                }
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let res = crate::bridge::run(async move {
                        crate::api::reconnect_ssh(
                            &core,
                            session_id,
                            crate::app::sessions::DEFAULT_COLS,
                            crate::app::sessions::DEFAULT_ROWS,
                        )
                        .await
                    })
                    .await;
                    if let Err(e) = res {
                        let _ = this.update(cx, |this, cx| this.set_status(e, cx));
                    }
                })
                .detach();
            });
        },
        move |_, cx| {
            let _ = weak2.update(cx, |this, cx| {
                this.key_mismatch = None;
                cx.notify();
            });
        },
        cx,
    ))
}

/// The "Unknown server key" confirm.
fn render_unknown_host_key(state: &mut AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let k = state.unknown_host_key.clone()?;
    let confirm = crate::ui::overlay::Confirm::new(
        "Unknown server key",
        format!(
            "{}:{} has not been seen before.\n\n{} fingerprint:\n{}\n\nOnly continue if this fingerprint matches the server. Azalea will remember it for future connections.",
            k.hostname, k.port, k.key_type, k.fingerprint
        ),
    )
    .confirm_label("Trust & connect");
    let weak = cx.entity().downgrade();
    let weak2 = weak.clone();
    let sid = k.session_id.clone();
    // ConfirmDialog calls onConfirm and then onCancel; only answer once.
    let answered = std::rc::Rc::new(std::cell::Cell::new(false));
    let a2 = answered.clone();
    Some(confirm_dialog(
        &confirm,
        move |_, cx| {
            answered.set(true);
            let _ = weak.update(cx, |this, cx| {
                this.unknown_host_key = None;
                if let Err(e) = crate::api::respond_host_key(k.session_id.clone(), true) {
                    this.set_status(e, cx);
                }
                cx.notify();
            });
        },
        move |_, cx| {
            if a2.get() {
                return;
            }
            let _ = weak2.update(cx, |this, cx| {
                if this.unknown_host_key.take().is_some() {
                    let _ = crate::api::respond_host_key(sid.clone(), false);
                }
                cx.notify();
            });
        },
        cx,
    ))
}

impl AppState {
    fn answer_auth_prompt(&mut self, answers: Option<Vec<String>>, cx: &mut Context<Self>) {
        if self.auth_prompts.is_empty() {
            return;
        }
        let current = self.auth_prompts.remove(0);
        let _ = crate::api::respond_auth_prompt(current.session_id, answers);
        self.pages.auth_prompt_changed = true;
        cx.notify();
    }
}

/// `<AuthPromptDialog>`.
fn render_auth_prompt(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if state.unknown_host_key.is_some() {
        return None;
    }
    let prompt = state.auth_prompts.first()?.clone();
    let t = cx.az().clone();
    let title = if prompt.name.trim().is_empty() {
        format!("Sign in to {}", prompt.host_name)
    } else {
        prompt.name.trim().to_string()
    };
    let instructions = if prompt.instructions.trim().is_empty() {
        format!("{} asks for more before letting you in.", prompt.host_name)
    } else {
        prompt.instructions.trim().to_string()
    };
    let inputs: Vec<_> = prompt
        .prompts
        .iter()
        .enumerate()
        .map(|(i, field)| {
            let echo = field.echo;
            keyed_input(
                gpui::ElementId::Name(format!("auth-prompt-{}-{}", prompt.seq, i).into()),
                window,
                cx,
                move |s| if echo { s } else { s.masked(true) },
            )
        })
        .collect();
    if std::mem::take(&mut state.pages.auth_prompt_changed) {
        if let Some(first) = inputs.first() {
            crate::ui::field::focus(first, window, cx);
        }
    }
    let collect = {
        let inputs = inputs.clone();
        move |cx: &gpui::App| inputs.iter().map(|s| value(s, cx)).collect::<Vec<_>>()
    };
    let collect = std::rc::Rc::new(collect);
    let c1 = collect.clone();
    let c2 = collect.clone();
    let mut form = div().mt_4().flex().flex_col().gap_3();
    for (i, field) in prompt.prompts.iter().enumerate() {
        let label = field
            .prompt
            .trim()
            .trim_end_matches(|c: char| c == ':' || c.is_whitespace())
            .to_string();
        let label = if label.is_empty() {
            "Answer".to_string()
        } else {
            label
        };
        form = form.child(
            div()
                .flex()
                .flex_col()
                .gap(gpui::px(6.75))
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child(label),
                )
                .child(field_frame(&inputs[i], window, cx).px_3p5().py_2p5().child(
                    crate::ui::field::input_slot(bare_input(&inputs[i], false).text_sm_tw()),
                )),
        );
    }
    form = form.child(
        div()
            .flex()
            .justify_end()
            .gap_2()
            .pt_2()
            .child(
                button("auth-prompt-cancel")
                    .secondary()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.answer_auth_prompt(None, cx))),
            )
            .child(
                button("auth-prompt-ok")
                    .primary()
                    .label("Continue")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let answers = c2(cx);
                        this.answer_auth_prompt(Some(answers), cx)
                    })),
            ),
    );
    let panel = dialog_panel(24., cx)
        .capture_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            match ev.keystroke.key.as_str() {
                "enter" => {
                    cx.stop_propagation();
                    let answers = c1(cx);
                    this.answer_auth_prompt(Some(answers), cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.answer_auth_prompt(None, cx);
                }
                _ => {}
            }
        }))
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
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(instructions),
        )
        .child(form);
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "auth-prompt-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.answer_auth_prompt(None, cx));
        })),
        panel,
    ))
}
