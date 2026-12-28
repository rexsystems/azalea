//! App-level sync and first-run prompts from App.tsx: PostConnectSyncDialog
//! (the vault dialog), AutoSyncPrompt, the startup SyncResolutionDialog, and
//! the telemetry and AI consent dialogs.

use std::time::Duration;

use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, Entity, IntoElement, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;

use crate::api;
use crate::app::AppState;
use crate::bridge;
use crate::components::sync_resolution;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, focus, input_slot, is_focused, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::backdrop;
use crate::ui::style::{r, Tw};

pub struct PostConnect {
    pub label: String,
    pub email: String,
    pub setup: bool,
    pub unlocked: bool,
}

#[derive(Default)]
pub struct SyncDialogs {
    pub post_connect: Option<PostConnect>,
    pub pending_copy_from_id: Option<String>,
    post_busy: bool,
    post_error: Option<String>,
    post_recovery: Option<String>,
    post_copied: bool,
    post_revealed: bool,
    copy_seq: u64,
    post_pass: Option<Entity<InputState>>,
    post_confirm: Option<Entity<InputState>>,
    post_reset: bool,
    post_focus: bool,
    auto_focus: bool,
    /// `autoSyncPrompt`: Some(email) while the startup unlock prompt shows.
    auto_prompt: Option<Option<String>>,
    auto_preview: Option<Value>,
    auto_busy: bool,
    auto_error: Option<String>,
    auto_pass: Option<Entity<InputState>>,
    auto_checked: bool,
    pub show_telemetry_consent: bool,
    pub show_ai_consent: bool,
    consent_checked: bool,
}

impl SyncDialogs {
    /// One of them is open, or about to be.
    pub fn asks(&self) -> bool {
        !self.consent_checked
            || self.show_telemetry_consent
            || self.show_ai_consent
            || self.post_connect.is_some()
            || self.auto_prompt.is_some()
            || self.auto_preview.is_some()
    }
}

fn clean(err: &str) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or_else(|| err.to_string())
}

impl AppState {
    /// openVaultDialog
    pub fn open_vault_dialog(
        &mut self,
        label: String,
        email: String,
        vault_exists: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let d = &mut self.sync_dialogs;
        d.post_error = None;
        d.post_recovery = None;
        d.post_reset = true;
        d.post_connect = Some(PostConnect {
            label,
            email,
            setup: vault_exists == Some(false),
            unlocked: false,
        });
        cx.notify();
    }

    fn close_post_connect(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.sync_dialogs;
        d.post_connect = None;
        d.post_error = None;
        d.post_recovery = None;
        d.post_revealed = false;
        cx.notify();
    }

    /// applySyncOutcome
    pub fn apply_sync_outcome(&mut self, outcome: &Value, cx: &mut Context<Self>) {
        let version = outcome["version"].as_i64().unwrap_or(0);
        match outcome["status"].as_str() {
            Some("pulled") => {
                self.refresh_sync_data(cx);
                let settings = outcome.get("settings").cloned().filter(|v| !v.is_null());
                crate::settings_export::apply_imported_settings(settings.as_ref(), cx);
                self.set_status(format!("Cloud vault downloaded (v{version})."), cx);
            }
            Some("pushed") => self.set_status(format!("Local changes uploaded (v{version})."), cx),
            Some("in_sync") => self.set_status(format!("Already in sync (v{version})."), cx),
            _ => {}
        }
    }

    /// showSyncPreviewIfNeeded
    fn show_sync_preview_if_needed(&mut self, next: Value, cx: &mut Context<Self>) {
        match next["status"].as_str() {
            Some("in_sync") => self.set_status(
                format!(
                    "Already in sync (v{}).",
                    next["version"].as_i64().unwrap_or(0)
                ),
                cx,
            ),
            Some("push" | "pull" | "conflict") => {
                self.sync_dialogs.auto_preview = Some(next);
                cx.notify();
            }
            _ => {}
        }
    }

    fn post_connect_setup(&mut self, cx: &mut Context<Self>) {
        let Some(pass) = self.sync_dialogs.post_pass.as_ref().map(|e| value(e, cx)) else {
            return;
        };
        self.sync_dialogs.post_busy = true;
        self.sync_dialogs.post_error = None;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                if pass.chars().count() < 8 {
                    return Err("Error: Passphrase must be at least 8 characters.".to_string());
                }
                api::sync_setup_passphrase(&core, pass, settings).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(recovery) => {
                        this.refresh_sync_status(cx);
                        this.sync_dialogs.post_recovery = Some(recovery);
                        this.sync_dialogs.post_revealed = false;
                        if let Some(p) = this.sync_dialogs.post_connect.as_mut() {
                            p.unlocked = true;
                        }
                    }
                    Err(e) => this.sync_dialogs.post_error = Some(e),
                }
                this.sync_dialogs.post_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn post_connect_unlock(&mut self, cx: &mut Context<Self>) {
        let Some(pass) = self.sync_dialogs.post_pass.as_ref().map(|e| value(e, cx)) else {
            return;
        };
        self.sync_dialogs.post_busy = true;
        self.sync_dialogs.post_error = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result =
                bridge::run(async move { api::sync_unlock(&core, Some(pass), None).await }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.refresh_sync_status(cx);
                        if let Some(p) = this.sync_dialogs.post_connect.as_mut() {
                            p.unlocked = true;
                        }
                    }
                    Err(e) => this.sync_dialogs.post_error = Some(e),
                }
                this.sync_dialogs.post_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// handlePostConnectSync
    fn post_connect_sync(&mut self, from_vault: bool, cx: &mut Context<Self>) {
        self.sync_dialogs.post_busy = true;
        self.sync_dialogs.post_error = None;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        let resolution = if from_vault {
            "keep_cloud"
        } else {
            "keep_local"
        };
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::sync_now(&core, settings, Some(resolution.to_string())).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(outcome) => {
                        this.close_post_connect(cx);
                        this.apply_sync_outcome(&outcome, cx);
                    }
                    Err(e) => this.sync_dialogs.post_error = Some(e),
                }
                this.sync_dialogs.post_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// The startup auto-sync check (runs once).
    pub fn auto_sync_check(&mut self, cx: &mut Context<Self>) {
        if self.sync_dialogs.auto_checked {
            return;
        }
        self.sync_dialogs.auto_checked = true;
        if !crate::prefs::auto_sync() {
            return;
        }
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let core2 = core.clone();
            let Ok(status) = bridge::run(async move { api::sync_status(&core2).await }).await
            else {
                return;
            };
            let next = this.update(cx, |this, cx| {
                this.set_sync_status(status.clone(), cx);
                if !status.configured || !status.logged_in || status.vault_exists == Some(false) {
                    return None;
                }
                if this.sync_dialogs.post_connect.is_some() {
                    return None;
                }
                if status.unlocked {
                    return Some(crate::settings_export::collect_app_settings(cx));
                }
                this.sync_dialogs.auto_prompt = Some(status.email.clone());
                cx.notify();
                None
            });
            if let Ok(Some(settings)) = next {
                if let Ok(preview) =
                    bridge::run(async move { api::sync_preview(&core, settings).await }).await
                {
                    let _ =
                        this.update(cx, |this, cx| this.show_sync_preview_if_needed(preview, cx));
                }
            }
        })
        .detach();
    }

    fn auto_sync_unlock(&mut self, cx: &mut Context<Self>) {
        let Some(pass) = self.sync_dialogs.auto_pass.as_ref().map(|e| value(e, cx)) else {
            return;
        };
        if pass.is_empty() || self.sync_dialogs.auto_busy {
            return;
        }
        self.sync_dialogs.auto_busy = true;
        self.sync_dialogs.auto_error = None;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::sync_unlock(&core, Some(pass), None).await?;
                api::sync_preview(&core, settings).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(preview) => {
                        this.sync_dialogs.auto_prompt = None;
                        this.show_sync_preview_if_needed(preview, cx);
                    }
                    Err(e) => this.sync_dialogs.auto_error = Some(e),
                }
                this.sync_dialogs.auto_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn auto_sync_apply(&mut self, resolution: Option<&'static str>, cx: &mut Context<Self>) {
        self.sync_dialogs.auto_busy = true;
        self.sync_dialogs.auto_error = None;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::sync_now(&core, settings, resolution.map(String::from)).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(outcome) => {
                        this.sync_dialogs.auto_preview = None;
                        this.apply_sync_outcome(&outcome, cx);
                    }
                    Err(e) => this.sync_dialogs.auto_error = Some(e),
                }
                this.sync_dialogs.auto_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// The `onboarded` effect: ask about telemetry, then AI, once.
    fn consent_check(&mut self) {
        if self.onboarded != Some(true) || self.sync_dialogs.consent_checked {
            return;
        }
        self.sync_dialogs.consent_checked = true;
        if crate::telemetry::should_ask() {
            self.sync_dialogs.show_telemetry_consent = true;
            return;
        }
        self.report_opened();
        if !crate::ai::asked() {
            self.sync_dialogs.show_ai_consent = true;
        }
    }

    /// Does nothing unless the user agreed to share usage data.
    fn report_opened(&self) {
        crate::telemetry::maybe_ping();
        crate::analytics::app_opened();
        crate::analytics::page_viewed(self.nav_page);
    }

    fn copy_post_recovery(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.sync_dialogs.post_recovery.clone() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(key));
        let d = &mut self.sync_dialogs;
        d.post_copied = true;
        d.copy_seq += 1;
        let seq = d.copy_seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sync_dialogs.copy_seq == seq {
                    this.sync_dialogs.post_copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// `inputClass` (bg-base, no focus ring).
fn field(input: &Entity<InputState>, cx: &gpui::App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .items_center()
        .w_full()
        .rounded_lg_tw()
        .border_1()
        .bg(t.bg_base)
        .border_color(t.border_subtle)
        .text_color(t.text)
        .text_sm_tw()
        .px_3()
        .py_2()
        .child(input_slot(bare_input(input, false)))
}

fn masked_input(
    slot: &mut Option<Entity<InputState>>,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> (Entity<InputState>, bool) {
    match slot {
        Some(e) => (e.clone(), false),
        None => {
            let e = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(true)
            });
            *slot = Some(e.clone());
            (e, true)
        }
    }
}

/// The panel: max-w-md, rounded-xl, p-5, with a title row and an optional X.
fn panel(
    id: &'static str,
    title: String,
    subtitle: String,
    close: Option<(bool, Box<dyn Fn(&mut Window, &mut gpui::App)>)>,
    body: Vec<AnyElement>,
    cx: &gpui::App,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    let close_btn = close.map(|(disabled, f)| {
        div()
            .id((id, 1usize))
            .rounded_md_tw()
            .p_1()
            .text_color(t.text_muted)
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .on_click(move |_, window, cx| f(window, cx))
            })
            .child(icon(IconName::X).size(16.))
    });
    div()
        .id(id)
        .w_full()
        .max_w(r(28.))
        .rounded_xl_tw()
        .border_1()
        .p_5()
        .bg(t.bg_panel)
        .border_color(t.border_subtle)
        .occlude()
        .child(
            div()
                .mb_4()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm_tw()
                                .semibold()
                                .text_color(t.text)
                                .child(title),
                        )
                        .child(
                            div()
                                .mt_1()
                                .text_xs_tw()
                                .line_height(r(0.75 * 1.625))
                                .text_color(t.text_muted)
                                .child(subtitle),
                        ),
                )
                .children(close_btn),
        )
        .children(body)
}

fn link_button(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    f: impl Fn(&mut Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id(id)
        .mt_4()
        .w_full()
        .flex()
        .justify_center()
        .text_xs_tw()
        .text_color(t.text_muted)
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.underline())
                .on_click(move |_, window, cx| f(window, cx))
        })
        .child(label)
        .into_any_element()
}

fn spinner() -> AnyElement {
    icon(IconName::Loader2).size(14.).spin().into_any_element()
}

fn error_line(error: &Option<String>, mb: bool, cx: &gpui::App) -> Option<AnyElement> {
    let t = cx.az();
    error.as_ref().map(|e| {
        div()
            .when(mb, |d| d.mb_3())
            .when(!mb, |d| d.mt_3())
            .text_xs_tw()
            .text_color(t.danger)
            .child(clean(e))
            .into_any_element()
    })
}

fn post_connect(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let p = state.sync_dialogs.post_connect.as_ref()?;
    let (label, email, setup, unlocked) = (p.label.clone(), p.email.clone(), p.setup, p.unlocked);
    let (pass, new_pass) = masked_input(
        &mut state.sync_dialogs.post_pass,
        "Master password",
        window,
        cx,
    );
    if new_pass {
        cx.subscribe(&pass, |this: &mut AppState, s, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let Some(p) = this.sync_dialogs.post_connect.as_ref() else {
                    return;
                };
                if this.sync_dialogs.post_busy
                    || p.setup
                    || p.unlocked
                    || s.read(cx).value().is_empty()
                {
                    return;
                }
                this.post_connect_unlock(cx);
            }
        })
        .detach();
    }
    let (confirm, new_confirm) = masked_input(
        &mut state.sync_dialogs.post_confirm,
        "Confirm master password",
        window,
        cx,
    );
    if new_confirm {
        cx.subscribe(&confirm, |this: &mut AppState, s, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let d = &this.sync_dialogs;
                let pass = d
                    .post_pass
                    .as_ref()
                    .map(|e| e.read(cx).value().to_string())
                    .unwrap_or_default();
                if !d.post_busy && pass.chars().count() >= 8 && pass == s.read(cx).value().as_ref()
                {
                    this.post_connect_setup(cx);
                }
            }
        })
        .detach();
    }
    if std::mem::take(&mut state.sync_dialogs.post_reset) {
        set_value(&pass, "", window, cx);
        set_value(&confirm, "", window, cx);
        pass.update(cx, |s, cx| {
            s.set_placeholder(
                if setup {
                    "Master password (min. 8 characters)"
                } else {
                    "Master password"
                },
                window,
                cx,
            );
        });
        state.sync_dialogs.post_focus = true;
    }
    // autoFocus: keep asking until the field has focus (the window takes focus after its first frame).
    if state.sync_dialogs.post_focus {
        if is_focused(&pass, window, cx) {
            state.sync_dialogs.post_focus = false;
        } else {
            focus(&pass, window, cx);
            cx.notify();
        }
    }
    let d = &state.sync_dialogs;
    let busy = d.post_busy;
    let recovery = d.post_recovery.clone();
    let title = if setup {
        if recovery.is_some() {
            "Save your recovery key".to_string()
        } else {
            "Set a master password".to_string()
        }
    } else {
        format!("Sync with {label}")
    };
    let as_email = if email.is_empty() {
        String::new()
    } else {
        format!(" as {email}")
    };
    let subtitle = if setup && recovery.is_some() {
        "This is the only way to recover the vault if you forget the master password. Shown once."
            .to_string()
    } else if setup {
        format!("Signed in{as_email} on {label}. Hosts and keys are encrypted before they leave this device.")
    } else {
        format!(
            "Signed in{as_email}. This server already has a vault. Unlock it, then pull or push."
        )
    };
    let view = cx.entity().downgrade();
    let close: Option<(bool, Box<dyn Fn(&mut Window, &mut gpui::App)>)> =
        if setup && recovery.is_none() {
            None
        } else {
            Some((
                busy,
                Box::new(move |_, cx| {
                    let _ = view.update(cx, |this, cx| this.close_post_connect(cx));
                }),
            ))
        };
    let mut body: Vec<AnyElement> = Vec::new();
    if let (true, Some(key)) = (setup, recovery.clone()) {
        let copied = d.post_copied;
        let toggle = cx.entity().downgrade();
        body.push(sync_resolution::recovery_key_display(
            "post-connect-reveal",
            &key,
            d.post_revealed,
            move |_, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.sync_dialogs.post_revealed = !this.sync_dialogs.post_revealed;
                    cx.notify();
                });
            },
            cx,
        ));
        body.push(
            div()
                .flex()
                .gap_2()
                .child(
                    div().flex_1().min_w_0().child(
                        button("post-connect-copy")
                            .secondary()
                            .w_full()
                            .icon(
                                if copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                },
                                14.,
                            )
                            .label(if copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(|this, _, _, cx| this.copy_post_recovery(cx))),
                    ),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        button("post-connect-saved")
                            .w_full()
                            .label("I saved it")
                            .on_click(cx.listener(|this, _, _, cx| this.close_post_connect(cx))),
                    ),
                )
                .into_any_element(),
        );
    } else if setup {
        let pv = value(&pass, cx);
        let cv = value(&confirm, cx);
        let mut btn = button("post-connect-create")
            .w_full()
            .disabled(busy || pv.chars().count() < 8 || pv != cv);
        btn = if busy {
            btn.child(spinner())
        } else {
            btn.icon(IconName::Lock, 16.)
        };
        body.push(field(&pass, cx).mb_2().into_any_element());
        body.push(field(&confirm, cx).mb_3().into_any_element());
        body.extend(error_line(&d.post_error, true, cx));
        body.push(
            btn.label("Create encrypted vault")
                .on_click(cx.listener(|this, _, _, cx| this.post_connect_setup(cx)))
                .into_any_element(),
        );
    } else {
        if !unlocked {
            body.push(field(&pass, cx).mb_3().into_any_element());
        }
        body.extend(error_line(&d.post_error, true, cx));
        if !unlocked {
            let mut btn = button("post-connect-unlock")
                .w_full()
                .disabled(busy || value(&pass, cx).is_empty());
            if busy {
                btn = btn.child(spinner());
            }
            body.push(
                btn.label("Unlock vault")
                    .on_click(cx.listener(|this, _, _, cx| this.post_connect_unlock(cx)))
                    .into_any_element(),
            );
        } else {
            let mut from = button("post-connect-from").w_full().disabled(busy);
            if busy {
                from = from.child(spinner());
            }
            body.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        from.label("Sync from vault").on_click(
                            cx.listener(|this, _, _, cx| this.post_connect_sync(true, cx)),
                        ),
                    )
                    .child(
                        button("post-connect-to")
                            .secondary()
                            .w_full()
                            .disabled(busy)
                            .label("Sync to vault")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.post_connect_sync(false, cx)),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let view = cx.entity().downgrade();
        body.push(link_button(
            "post-connect-skip",
            "Skip for now",
            busy,
            move |_, cx| {
                let _ = view.update(cx, |this, cx| this.close_post_connect(cx));
            },
            cx,
        ));
    }
    Some(backdrop(
        "post-connect-backdrop",
        0.65,
        None,
        panel("post-connect", title, subtitle, close, body, cx).p_5(),
    ))
}

fn auto_prompt(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let email = state.sync_dialogs.auto_prompt.clone()?;
    let (pass, created) = masked_input(
        &mut state.sync_dialogs.auto_pass,
        "Master passphrase",
        window,
        cx,
    );
    if created {
        cx.subscribe(&pass, |this: &mut AppState, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.auto_sync_unlock(cx);
            }
        })
        .detach();
        state.sync_dialogs.auto_focus = true;
    }
    if state.sync_dialogs.auto_focus {
        if is_focused(&pass, window, cx) {
            state.sync_dialogs.auto_focus = false;
        } else {
            focus(&pass, window, cx);
            cx.notify();
        }
    }
    let d = &state.sync_dialogs;
    let busy = d.auto_busy;
    let for_email = email
        .map(|e| format!(" for {}", crate::util::mask_email(&e)))
        .unwrap_or_default();
    let skip = || {
        |this: &mut AppState, cx: &mut Context<AppState>| {
            this.sync_dialogs.auto_prompt = None;
            this.sync_dialogs.auto_error = None;
            cx.notify();
        }
    };
    let view = cx.entity().downgrade();
    let close: Box<dyn Fn(&mut Window, &mut gpui::App)> = Box::new(move |_, cx| {
        let _ = view.update(cx, |this, cx| skip()(this, cx));
    });
    let mut unlock = button("auto-sync-unlock")
        .w_full()
        .disabled(busy || value(&pass, cx).is_empty());
    unlock = if busy {
        unlock.child(spinner())
    } else {
        unlock.icon(IconName::KeyRound, 16.)
    };
    let mut body = vec![field(&pass, cx).into_any_element()];
    body.extend(error_line(&d.auto_error, false, cx));
    body.push(
        div()
            .mt_4()
            .flex()
            .gap_2()
            .child(
                div().flex_1().min_w_0().child(
                    unlock
                        .label("Unlock vault")
                        .on_click(cx.listener(|this, _, _, cx| this.auto_sync_unlock(cx))),
                ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    button("auto-sync-skip")
                        .secondary()
                        .w_full()
                        .disabled(busy)
                        .label("Skip for now")
                        .on_click(cx.listener(move |this, _, _, cx| skip()(this, cx))),
                ),
            )
            .into_any_element(),
    );
    let view = cx.entity().downgrade();
    body.push(link_button(
        "auto-sync-off",
        "Turn off auto-sync",
        busy,
        move |_, cx| {
            crate::prefs::set_auto_sync(false);
            let _ = view.update(cx, |this, cx| {
                this.sync_dialogs.auto_prompt = None;
                this.sync_dialogs.auto_error = None;
                cx.notify();
            });
        },
        cx,
    ));
    Some(backdrop(
        "auto-sync-backdrop",
        0.65,
        None,
        panel(
            "auto-sync",
            "Unlock vault to sync".into(),
            format!(
                "Auto-sync is on{for_email}. Enter your master passphrase to unlock the vault and review pending sync changes."
            ),
            Some((false, close)),
            body,
            cx,
        ),
    ))
}

fn consent(
    id: &'static str,
    title: &'static str,
    text: &'static str,
    no: &'static str,
    yes: &'static str,
    on_choice: fn(&mut AppState, bool, &mut Context<AppState>),
    window: &Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let wide = window.viewport_size().width >= gpui::px(640.);
    let no_btn = button((id, 1usize))
        .secondary()
        .when(!wide, |b| b.w_full())
        .label(no)
        .on_click(cx.listener(move |this, _, _, cx| on_choice(this, false, cx)));
    let yes_btn = button((id, 2usize))
        .when(!wide, |b| b.w_full())
        .label(yes)
        .on_click(cx.listener(move |this, _, _, cx| on_choice(this, true, cx)));
    let panel = div()
        .id(id)
        .w_full()
        .max_w(r(28.))
        .rounded_2xl()
        .border_1()
        .p_5()
        .shadow_lg()
        .bg(t.bg_panel)
        .border_color(t.border)
        .occlude()
        .child(div().text_lg().semibold().text_color(t.text).child(title))
        .child(
            div()
                .mt_2()
                .text_sm_tw()
                .line_height(r(0.875 * 1.625))
                .text_color(t.text_secondary)
                .child(text),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .gap_2()
                .when(wide, |d| d.justify_end())
                .when(!wide, |d| d.flex_col())
                .child(no_btn)
                .child(yes_btn),
        );
    backdrop(
        (id, 0usize),
        0.55,
        None,
        div().p_4().w_full().flex().justify_center().child(panel),
    )
}

/// Dialogs in App.tsx order: post-connect, auto-sync prompt, preview, consent.
pub fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if state.onboarded == Some(true) {
        state.auto_sync_check(cx);
    }
    state.consent_check();
    state.offer_pending_copy(cx);
    let post = state.sync_dialogs.post_connect.is_some();
    if let Some(el) = post_connect(state, window, cx) {
        out.push(el);
    }
    let prompt = !post && state.sync_dialogs.auto_prompt.is_some();
    if prompt {
        out.extend(auto_prompt(state, window, cx));
    }
    let preview_shown = !post && !prompt && state.sync_dialogs.auto_preview.is_some();
    if preview_shown {
        let preview = state.sync_dialogs.auto_preview.clone().unwrap();
        let apply = cx.entity().downgrade();
        let skip = cx.entity().downgrade();
        out.extend(sync_resolution::render(
            "auto-sync-preview",
            &preview,
            state.sync_dialogs.auto_busy,
            move |res, _, cx| {
                let _ = apply.update(cx, |this, cx| this.auto_sync_apply(res, cx));
            },
            move |_, cx| {
                let _ = skip.update(cx, |this, cx| {
                    this.sync_dialogs.auto_preview = None;
                    this.sync_dialogs.auto_error = None;
                    cx.notify();
                });
            },
            window,
            cx,
        ));
    }
    let blocked = post
        || state.sync_dialogs.auto_prompt.is_some()
        || state.sync_dialogs.auto_preview.is_some()
        || state.pending_confirm.is_some()
        || state.pending_prompt.is_some()
        || state.onboarded != Some(true);
    if !blocked && state.sync_dialogs.show_telemetry_consent {
        out.push(consent(
            "telemetry-consent",
            "Share anonymous usage data?",
            "App version, OS, approximate location and which pages you open, plus crash reports. No hostnames, emails, keys, or commands. Change this later in Settings → Privacy. A separate anonymous daily count of how many people use Azalea is always sent.",
            "Do not share",
            "Share data",
            |this, enabled, cx| {
                crate::telemetry::set_enabled(enabled);
                this.sync_dialogs.show_telemetry_consent = false;
                if enabled {
                    this.report_opened();
                }
                if !crate::ai::asked() {
                    this.sync_dialogs.show_ai_consent = true;
                }
                cx.notify();
            },
            window,
            cx,
        ));
    } else if !blocked && state.sync_dialogs.show_ai_consent {
        out.push(consent(
            "ai-consent",
            "Use terminal AI?",
            "Claude Code or Codex, the one you have installed, works beside a terminal and asks before it runs something. You can change this later in Settings → AI.",
            "Keep off",
            "Turn on AI",
            |this, enabled, cx| {
                crate::ai::set_enabled(enabled, cx);
                if !enabled {
                    this.ai_panel_session_id = None;
                }
                this.sync_dialogs.show_ai_consent = false;
                cx.notify();
            },
            window,
            cx,
        ));
    }
    out
}
