//! SyncSection.tsx (the Account tab).

use std::time::Duration;

use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, Entity, IntoElement, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::Value;

use crate::api::{self, AccountKind, SyncStatus};
use crate::app::AppState;
use crate::bridge;
use crate::components::account_switcher::plan_badge;
use crate::components::sync_resolution;
use crate::theme::{self, rgba8, ActiveAz};
use crate::ui::controls::{button, setting_toggle};
use crate::ui::field::{bare_input, input_slot, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::backdrop;
use crate::ui::style::{r, Tw};
use crate::util::mask_email;
use azalea_core::host::AppHandle;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Status,
    Auth,
    Setup,
    Unlock,
    Sync,
}

#[derive(Default)]
pub struct SyncUi {
    busy: Option<Busy>,
    error: Option<String>,
    notice: Option<String>,
    login_email: Option<Entity<InputState>>,
    login_password: Option<Entity<InputState>>,
    seen_email: Option<String>,
    passphrase: Option<Entity<InputState>>,
    passphrase_confirm: Option<Entity<InputState>>,
    use_recovery: bool,
    recovery_key: Option<String>,
    recovery_copied: bool,
    recovery_revealed: bool,
    copy_seq: u64,
    preview: Option<Value>,
    clear_inputs: bool,
}

/// What a finished action leaves behind (the web's setState calls inside `run`).
#[derive(Default)]
struct After {
    notice: Option<String>,
    error: Option<String>,
    preview: Option<Value>,
    recovery: Option<String>,
    clear: bool,
    /// The server wants a two-factor code: (email, password, retry) to sign
    /// in again with one.
    two_factor: Option<(String, String, bool)>,
}

fn fmt_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".into();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.);
    }
    format!("{:.2} MB", bytes as f64 / (1024. * 1024.))
}

fn sync_state_label(s: &SyncStatus) -> &'static str {
    if s.storage_blocked {
        return "Storage full - upload blocked";
    }
    if !s.unlocked {
        return if s.vault_exists == Some(false) {
            "No remote vault"
        } else {
            "Locked"
        };
    }
    if s.remote_version.is_some_and(|v| v > s.last_synced_version) {
        return "Remote has newer changes";
    }
    if s.local_estimated_bytes
        .is_some_and(|b| b != s.cloud_used_bytes)
    {
        return "Local changes pending";
    }
    "In sync"
}

fn clean(err: &str) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or_else(|| err.to_string())
}

/// runPreview: the preview, or the notice/error it ends with.
async fn preview_step(
    core: &AppHandle,
    settings: Value,
    storage_blocked: bool,
    after: &mut After,
) -> Result<(), String> {
    if storage_blocked {
        after.error =
            Some("Vault is full. Remove hosts or keys on this device, then try again.".into());
        return Ok(());
    }
    let next = api::sync_preview(core, settings).await?;
    match next["status"].as_str() {
        Some("in_sync") => {
            after.notice = Some(format!(
                "Already in sync (v{}).",
                next["version"].as_i64().unwrap_or(0)
            ))
        }
        Some("push" | "pull" | "conflict") => after.preview = Some(next),
        _ => {}
    }
    Ok(())
}

impl AppState {
    fn sync_ui_refresh_status(&mut self, cx: &mut Context<Self>) {
        self.pages.settings.sync.busy = Some(Busy::Status);
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let status = bridge::run(async move { api::sync_status(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                match status {
                    Ok(s) => this.set_sync_status(s, cx),
                    Err(e) => this.pages.settings.sync.error = Some(e),
                }
                this.pages.settings.sync.busy = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// The web's `run(kind, action)`: busy, clear messages, act, then reload the status.
    fn sync_ui_run<F, Fut>(
        &mut self,
        kind: Busy,
        first_notice: Option<&str>,
        action: F,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(AppHandle, Value, bool) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<After, String>> + Send + 'static,
    {
        let ui = &mut self.pages.settings.sync;
        ui.busy = Some(kind);
        ui.error = None;
        ui.notice = first_notice.map(String::from);
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        let blocked = self.sync_status.as_ref().is_some_and(|s| s.storage_blocked);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let after = action(core.clone(), settings, blocked).await?;
                let status = api::sync_status(&core).await?;
                Ok::<_, String>((after, status))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.sync;
                match result {
                    Ok((after, status)) => {
                        if after.notice.is_some() {
                            ui.notice = after.notice;
                        }
                        if after.error.is_some() {
                            ui.error = after.error;
                        }
                        if after.preview.is_some() {
                            ui.preview = after.preview;
                        }
                        if after.recovery.is_some() {
                            ui.recovery_key = after.recovery;
                            ui.recovery_revealed = false;
                        }
                        if after.clear {
                            ui.clear_inputs = true;
                        }
                        let two_factor = after.two_factor;
                        this.set_sync_status(status, cx);
                        if let Some((email, password, retry)) = two_factor {
                            this.sync_ui_ask_two_factor(email, password, retry, cx);
                        }
                    }
                    Err(e) => ui.error = Some(e),
                }
                this.pages.settings.sync.busy = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_ui_browser_login(&mut self, cx: &mut Context<Self>) {
        let personal = self
            .active_account
            .as_ref()
            .is_some_and(|a| a.kind.is_personal_cloud());
        self.sync_ui_run(
            Busy::Auth,
            Some("Opening your browser… complete the sign-in there, then return here."),
            move |core, _, _| async move {
                if personal {
                    api::reauth_personal_cloud(&core).await?;
                } else {
                    api::sync_browser_login(&core).await?;
                }
                Ok(After {
                    notice: Some("Signed in.".into()),
                    ..Default::default()
                })
            },
            cx,
        );
    }

    fn sync_ui_password_login(&mut self, cx: &mut Context<Self>) {
        let ui = &self.pages.settings.sync;
        let typed = ui
            .login_email
            .as_ref()
            .map(|e| value(e, cx).trim().to_string())
            .unwrap_or_default();
        let email = if typed.is_empty() {
            self.sync_status
                .as_ref()
                .and_then(|s| s.email.clone())
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            typed
        };
        let password = ui
            .login_password
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        self.sync_ui_password_login_with(email, password, None, cx);
    }

    fn sync_ui_password_login_with(
        &mut self,
        email: String,
        password: String,
        code: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.sync_ui_run(
            Busy::Auth,
            None,
            move |core, _, _| async move {
                if email.is_empty() || password.is_empty() {
                    return Err("Error: Email and password are required.".into());
                }
                let had_code = code.is_some();
                match api::sync_password_login(&core, email.clone(), password.clone(), code).await {
                    Ok(()) => Ok(After {
                        notice: Some("Signed in.".into()),
                        clear: true,
                        ..Default::default()
                    }),
                    Err(err)
                        if crate::app::account_flows::needs_two_factor(&err)
                            || (had_code && crate::app::account_flows::wrong_two_factor(&err)) =>
                    {
                        Ok(After {
                            two_factor: Some((email, password, had_code)),
                            ..Default::default()
                        })
                    }
                    Err(err) => Err(err),
                }
            },
            cx,
        );
    }

    fn sync_ui_ask_two_factor(
        &mut self,
        email: String,
        password: String,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        let message = if retry {
            "That code did not work. Try the current code from your authenticator app, or a recovery code."
        } else {
            "This account has two-factor sign-in. Enter the 6-digit code from your authenticator app, or one of your recovery codes."
        };
        self.prompt(
            crate::app::PendingPrompt::new("Two-factor code", move |code, this, _, cx| {
                this.sync_ui_password_login_with(email.clone(), password.clone(), Some(code), cx);
            })
            .message(message)
            .placeholder("123456")
            .confirm_label("Sign in"),
            cx,
        );
    }

    fn sync_ui_setup(&mut self, cx: &mut Context<Self>) {
        let ui = &self.pages.settings.sync;
        let pass = ui
            .passphrase
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        let confirm = ui
            .passphrase_confirm
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        self.sync_ui_run(
            Busy::Setup,
            None,
            move |core, settings, _| async move {
                if pass.chars().count() < 8 {
                    return Err("Error: Passphrase must be at least 8 characters.".into());
                }
                if pass != confirm {
                    return Err("Error: Passphrases do not match.".into());
                }
                let recovery = api::sync_setup_passphrase(&core, pass, settings).await?;
                Ok(After {
                    recovery: Some(recovery),
                    clear: true,
                    notice: Some("Vault created and pushed to remote storage.".into()),
                    ..Default::default()
                })
            },
            cx,
        );
    }

    fn sync_ui_unlock(&mut self, cx: &mut Context<Self>) {
        let ui = &self.pages.settings.sync;
        let secret = ui
            .passphrase
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        let recovery = ui.use_recovery;
        self.sync_ui_run(
            Busy::Unlock,
            None,
            move |core, settings, blocked| async move {
                if recovery {
                    api::sync_unlock(&core, None, Some(secret)).await?;
                } else {
                    api::sync_unlock(&core, Some(secret), None).await?;
                }
                let mut after = After {
                    notice: Some("Vault unlocked.".into()),
                    clear: true,
                    ..Default::default()
                };
                preview_step(&core, settings, blocked, &mut after).await?;
                Ok(after)
            },
            cx,
        );
    }

    fn sync_ui_sync_now(&mut self, cx: &mut Context<Self>) {
        self.sync_ui_run(
            Busy::Sync,
            None,
            move |core, settings, blocked| async move {
                let mut after = After::default();
                preview_step(&core, settings, blocked, &mut after).await?;
                Ok(after)
            },
            cx,
        );
    }

    fn sync_ui_logout(&mut self, cx: &mut Context<Self>) {
        self.pages.settings.sync.preview = None;
        self.sync_ui_run(
            Busy::Auth,
            None,
            move |core, _, _| async move {
                api::sync_logout(&core).await?;
                Ok(After::default())
            },
            cx,
        );
    }

    /// handleApplyPreview
    fn sync_ui_apply_preview(&mut self, resolution: Option<&'static str>, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.sync;
        ui.busy = Some(Busy::Sync);
        ui.error = None;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let outcome = api::sync_now(&core, settings, resolution.map(String::from)).await?;
                let status = api::sync_status(&core).await?;
                Ok::<_, String>((outcome, status))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((outcome, status)) => {
                        this.pages.settings.sync.preview = None;
                        let version = outcome["version"].as_i64().unwrap_or(0);
                        match outcome["status"].as_str() {
                            Some("in_sync") => {
                                this.pages.settings.sync.notice =
                                    Some(format!("Already in sync (v{version})."))
                            }
                            Some("pushed") => {
                                this.pages.settings.sync.notice =
                                    Some(format!("Local changes uploaded (v{version})."))
                            }
                            Some("pulled") => {
                                // onVaultApplied, then onDataRefresh.
                                this.refresh_sync_data(cx);
                                let settings =
                                    outcome.get("settings").cloned().filter(|v| !v.is_null());
                                crate::settings_export::apply_imported_settings(
                                    settings.as_ref(),
                                    cx,
                                );
                                this.refresh_sync_data(cx);
                                this.pages.settings.sync.notice =
                                    Some(format!("Cloud vault downloaded (v{version})."));
                            }
                            Some("conflict") => {
                                this.pages.settings.sync.error =
                                    Some("Sync conflict - choose which version to keep.".into())
                            }
                            _ => {}
                        }
                        this.set_sync_status(status, cx);
                    }
                    Err(e) => this.pages.settings.sync.error = Some(e),
                }
                this.pages.settings.sync.busy = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// refreshSyncData
    pub fn refresh_sync_data(&mut self, cx: &mut Context<Self>) {
        self.refresh_hosts(cx);
        self.refresh_groups(cx);
        self.refresh_keys(cx);
        self.refresh_sync_status(cx);
    }

    fn sync_ui_copy_recovery(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.pages.settings.sync.recovery_key.clone() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(key));
        let ui = &mut self.pages.settings.sync;
        ui.recovery_copied = true;
        ui.copy_seq += 1;
        let seq = ui.copy_seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pages.settings.sync.copy_seq == seq {
                    this.pages.settings.sync.recovery_copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// `inputClass` with `bg-base`.
fn field(input: &Entity<InputState>, mono: bool, cx: &gpui::App) -> gpui::Div {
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
        .child(input_slot(bare_input(input, mono)))
}

fn on_enter(
    input: &Entity<InputState>,
    f: fn(&mut AppState, &mut Context<AppState>),
    cx: &mut Context<AppState>,
) {
    cx.subscribe(input, move |this, _, ev: &InputEvent, cx| {
        if let InputEvent::PressEnter { .. } = ev {
            f(this, cx);
        }
    })
    .detach();
}

fn spinner() -> AnyElement {
    icon(IconName::Loader2).size(14.).spin().into_any_element()
}

fn storage_panel(status: &SyncStatus, kind: Option<&AccountKind>, cx: &gpui::App) -> AnyElement {
    let t = cx.az().clone();
    let frame = div()
        .flex()
        .flex_col()
        .gap_2()
        .rounded_lg_tw()
        .border_1()
        .p_3()
        .border_color(t.border_subtle)
        .bg(t.bg_base);
    let device = (status.unlocked)
        .then_some(status.local_estimated_bytes)
        .flatten()
        .map(|b| {
            div()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(format!("This device (estimated): {}", fmt_bytes(b)))
        });
    if kind.is_some_and(|k| k.is_personal_cloud()) || status.plan == "personal" {
        return frame
            .child(
                div()
                    .text_xs_tw()
                    .medium()
                    .text_color(t.text)
                    .child("Personal cloud storage"),
            )
            .child(div().text_xs_tw().text_color(t.text_muted).child(
                "Encrypted vault in your own Drive / OneDrive / Dropbox. No Azalea plan limit.",
            ))
            .children(device)
            .into_any_element();
    }
    let used = status.cloud_used_bytes;
    let limit = status.storage_limit_bytes;
    let pct = if limit > 0 {
        ((used as f64 / limit as f64) * 100.).round().min(100.) as f32
    } else {
        0.
    };
    let amber = theme::css("#fbbf24");
    let mut out = frame
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs_tw()
                        .medium()
                        .text_color(t.text)
                        .child("Vault storage"),
                )
                .children(plan_badge(
                    &status.plan,
                    Some(&status.plan_name),
                    Some(&status.role),
                    false,
                    cx,
                )),
        )
        .child(
            div()
                .mt_2()
                .h(r(0.375))
                .w_full()
                .rounded_full()
                .bg(rgba8(255, 255, 255, 0.08))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(gpui::relative(pct / 100.))
                        .bg(if status.storage_blocked {
                            amber
                        } else {
                            t.accent
                        }),
                ),
        )
        .child(div().text_xs_tw().text_color(t.text_muted).child(format!(
            "{} / {} on this instance",
            fmt_bytes(used),
            fmt_bytes(limit)
        )))
        .children(device);
    if status.storage_blocked {
        let plan = if status.plan_name.is_empty() {
            status.plan.clone()
        } else {
            status.plan_name.clone()
        };
        out = out.child(div().text_xs_tw().text_color(amber).child(format!(
            "Your vault is too large for the {plan} plan. Remove hosts or keys locally, then sync again."
        )));
    }
    out.into_any_element()
}

pub(super) fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    if state.sync_status.is_none()
        && state.pages.settings.sync.busy.is_none()
        && state.pages.settings.sync.error.is_none()
    {
        state.sync_ui_refresh_status(cx);
    }
    let auto_sync = crate::prefs::auto_sync();

    // Inputs live as long as the page.
    let ui = &mut state.pages.settings.sync;
    let email_input = ui
        .login_email
        .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("Email")))
        .clone();
    let password_input = match ui.login_password.clone() {
        Some(p) => p,
        None => {
            let p = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Password")
                    .masked(true)
            });
            on_enter(&p, |this, cx| this.sync_ui_password_login(cx), cx);
            state.pages.settings.sync.login_password = Some(p.clone());
            p
        }
    };
    let ui = &mut state.pages.settings.sync;
    let pass_input = match ui.passphrase.clone() {
        Some(p) => p,
        None => {
            let p = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Master passphrase")
                    .masked(true)
            });
            cx.subscribe(&p, |this: &mut AppState, s, ev: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    // Only the unlock field submits on Enter, and only with a value.
                    let unlocking = this.sync_status.as_ref().is_some_and(|st| {
                        st.logged_in && st.vault_exists != Some(false) && !st.unlocked
                    });
                    if unlocking && !s.read(cx).value().is_empty() {
                        this.sync_ui_unlock(cx);
                    }
                }
            })
            .detach();
            state.pages.settings.sync.passphrase = Some(p.clone());
            p
        }
    };
    let ui = &mut state.pages.settings.sync;
    let confirm_input = ui
        .passphrase_confirm
        .get_or_insert_with(|| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Confirm passphrase")
                    .masked(true)
            })
        })
        .clone();

    if std::mem::take(&mut state.pages.settings.sync.clear_inputs) {
        for input in [&password_input, &pass_input, &confirm_input] {
            set_value(input, "", window, cx);
        }
    }

    // Seed the email field from the server once it is known.
    let server_email = state.sync_status.as_ref().and_then(|s| s.email.clone());
    if server_email.is_some() && state.pages.settings.sync.seen_email != server_email {
        state.pages.settings.sync.seen_email = server_email.clone();
        if value(&email_input, cx).is_empty() {
            set_value(
                &email_input,
                server_email.clone().unwrap_or_default(),
                window,
                cx,
            );
        }
    }

    let ui = &state.pages.settings.sync;
    let busy = ui.busy;
    let any_busy = busy.is_some();
    let status = state.sync_status.clone();
    let account = state.active_account.clone();
    let kind = account.as_ref().map(|a| a.kind.clone());

    let kind_title = match kind {
        Some(AccountKind::Selfhost) => "Self-hosted",
        Some(AccountKind::Gdrive) => "Google Drive",
        Some(AccountKind::Onedrive) => "OneDrive",
        Some(AccountKind::Dropbox) => "Dropbox",
        _ => "Local",
    };
    let profile_card = |cx: &gpui::App| {
        let email = account
            .as_ref()
            .and_then(|a| a.email.clone())
            .or_else(|| status.as_ref().and_then(|s| s.email.clone()));
        let mut sub = kind_title.to_string();
        if let Some(e) = email.filter(|e| !e.is_empty()) {
            sub.push_str(&format!(" · {}", mask_email(&e)));
        }
        let mut left = div()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text)
                    .child(
                        account
                            .as_ref()
                            .map(|a| a.label.clone())
                            .unwrap_or_else(|| kind_title.to_string()),
                    ),
            )
            .child(
                div()
                    .mt(r(0.125))
                    .truncate()
                    .text_px(11.)
                    .text_color(t.text_muted)
                    .child(sub),
            );
        if kind == Some(AccountKind::Selfhost) {
            if let Some(base) = account
                .as_ref()
                .and_then(|a| a.base_url.clone())
                .filter(|b| !b.is_empty())
            {
                let shown = base
                    .strip_prefix("https://")
                    .or_else(|| base.strip_prefix("http://"))
                    .unwrap_or(&base)
                    .to_string();
                left = left.child(
                    div()
                        .mt(r(0.125))
                        .truncate()
                        .text_px(11.)
                        .text_color(t.text_muted)
                        .child(shown),
                );
            }
        }
        let badge = status
            .as_ref()
            .filter(|s| s.logged_in && s.plan != "personal")
            .and_then(|s| plan_badge(&s.plan, Some(&s.plan_name), Some(&s.role), true, cx));
        div()
            .rounded_lg_tw()
            .border_1()
            .px_3()
            .py(r(0.625))
            .border_color(t.border_subtle)
            .bg(t.bg_base)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(left)
                    .children(badge),
            )
    };
    let muted_sm = |s: &'static str| div().text_sm_tw().text_color(t.text_muted).child(s);
    let muted_xs = |s: &'static str| div().text_xs_tw().text_color(t.text_muted).child(s);
    let stack = || div().flex().flex_col().gap_3();

    let body: AnyElement = match &status {
        None => div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child(spinner())
            .child("Checking sync status...")
            .into_any_element(),
        Some(s) if !s.configured && kind != Some(AccountKind::Offline) => {
            muted_sm("Sync is not available for this profile.").into_any_element()
        }
        Some(_) if kind == Some(AccountKind::Gdrive) => stack()
            .child(profile_card(cx))
            .child(muted_sm("Google Drive is temporarily disabled. Local hosts and keys remain available."))
            .into_any_element(),
        Some(_) if kind == Some(AccountKind::Offline) => stack()
            .child(profile_card(cx))
            .child(muted_sm(
                "This profile is local only. Hosts and keys stay on this device. Add OneDrive, Dropbox, or Self-hosted from the switcher if you want sync.",
            ))
            .into_any_element(),
        Some(s) if !s.logged_in => {
            let mut out = stack().child(profile_card(cx));
            if s.auth_disconnected {
                out = out.child(
                    div()
                        .text_xs_tw()
                        .line_height(r(0.75 * 1.625))
                        .text_color(theme::css("#d97706"))
                        .child("Account on this profile was disconnected. Reconnect again."),
                );
            }
            if kind == Some(AccountKind::Selfhost) {
                let mut btn = button("sync-password-login").w_full().disabled(any_busy);
                btn = if busy == Some(Busy::Auth) { btn.child(spinner()) } else { btn.icon(IconName::KeyRound, 16.) };
                out = out
                    .child(muted_xs("Sign in with your self-hosted account email and password."))
                    .child(field(&email_input, false, cx))
                    .child(field(&password_input, false, cx))
                    .child(
                        btn.label(if s.auth_disconnected { "Reconnect" } else { "Sign in" })
                            .on_click(cx.listener(|this, _, _, cx| this.sync_ui_password_login(cx))),
                    );
            } else {
                let personal = kind.as_ref().is_some_and(|k| k.is_personal_cloud());
                let mut btn = button("sync-browser-login").w_full().disabled(any_busy);
                btn = if busy == Some(Busy::Auth) { btn.child(spinner()) } else { btn.icon(IconName::Globe, 16.) };
                out = out
                    .child(muted_xs(if personal {
                        "Sign in with your cloud provider to unlock encrypted sync on this device."
                    } else {
                        "Sign in through your browser to link this device."
                    }))
                    .child(
                        btn.label("Sign in with browser")
                            .on_click(cx.listener(|this, _, _, cx| this.sync_ui_browser_login(cx))),
                    );
            }
            out.into_any_element()
        }
        Some(s) => {
            let mut versions = String::new();
            if let Some(v) = s.remote_version {
                versions.push_str(&format!(" · vault v{v}"));
                if s.last_synced_version > 0 {
                    versions.push_str(&format!(" · synced v{}", s.last_synced_version));
                }
            }
            let account_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(div().truncate().text_sm_tw().medium().text_color(t.text).child(
                                    s.email.as_deref().map(mask_email).unwrap_or_else(|| "Signed in".into()),
                                ))
                                .children(if s.plan != "personal" {
                                    plan_badge(&s.plan, Some(&s.plan_name), Some(&s.role), true, cx)
                                } else {
                                    None
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(sync_state_label(s))
                                .child(div().opacity(0.7).child(versions)),
                        ),
                )
                .child(
                    button("sync-logout")
                        .secondary()
                        .disabled(any_busy)
                        .icon(IconName::LogOut, 14.)
                        .label("Log out")
                        .on_click(cx.listener(|this, _, _, cx| this.sync_ui_logout(cx))),
                );
            if s.vault_exists == Some(false) {
                let pass_empty = value(&pass_input, cx).is_empty();
                let confirm_empty = value(&confirm_input, cx).is_empty();
                set_placeholder_masked(&pass_input, "Master passphrase (min. 8 characters)", true, window, cx);
                let mut btn = button("sync-setup").w_full().disabled(any_busy || pass_empty || confirm_empty);
                btn = if busy == Some(Busy::Setup) { btn.child(spinner()) } else { btn.icon(IconName::Lock, 16.) };
                stack()
                    .child(profile_card(cx))
                    .child(account_row)
                    .child(muted_xs(
                        "Set a master password now. It encrypts hosts and keys before upload and never leaves this device. You will get a one-time recovery key.",
                    ))
                    .child(field(&pass_input, false, cx))
                    .child(field(&confirm_input, false, cx))
                    .child(
                        btn.label("Create encrypted vault")
                            .on_click(cx.listener(|this, _, _, cx| this.sync_ui_setup(cx))),
                    )
                    .into_any_element()
            } else if !s.unlocked {
                let use_recovery = state.pages.settings.sync.use_recovery;
                set_placeholder_masked(
                    &pass_input,
                    if use_recovery { "Recovery key (AZLA-...)" } else { "Master passphrase" },
                    !use_recovery,
                    window,
                    cx,
                );
                let pass_empty = value(&pass_input, cx).is_empty();
                let mut unlock = button("sync-unlock").w_full().disabled(any_busy || pass_empty);
                unlock = if busy == Some(Busy::Unlock) { unlock.child(spinner()) } else { unlock.icon(IconName::KeyRound, 16.) };
                let input = pass_input.clone();
                stack()
                    .child(profile_card(cx))
                    .child(account_row)
                    .child(storage_panel(s, kind.as_ref(), cx))
                    .child(field(&pass_input, false, cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(
                                unlock.label("Unlock vault").on_click(cx.listener(|this, _, _, cx| this.sync_ui_unlock(cx))),
                            ))
                            .child(
                                div().flex_1().min_w_0().child(
                                    button("sync-use-recovery")
                                        .secondary()
                                        .w_full()
                                        .disabled(any_busy)
                                        .label(if use_recovery { "Use passphrase" } else { "Use recovery key" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let ui = &mut this.pages.settings.sync;
                                            ui.use_recovery = !ui.use_recovery;
                                            set_value(&input, "", window, cx);
                                            cx.notify();
                                        })),
                                ),
                            ),
                    )
                    .into_any_element()
            } else {
                let mut sync_btn = button("sync-now").w_full().disabled(any_busy || s.storage_blocked);
                sync_btn = if busy == Some(Busy::Sync) { sync_btn.child(spinner()) } else { sync_btn.icon(IconName::RefreshCw, 16.) };
                let mut refresh = button("sync-refresh").secondary().w_full().disabled(any_busy);
                refresh =
                    if busy == Some(Busy::Status) { refresh.child(spinner()) } else { refresh.icon(IconName::RefreshCw, 16.) };
                stack()
                    .child(profile_card(cx))
                    .child(account_row)
                    .child(storage_panel(s, kind.as_ref(), cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(
                                sync_btn.label("Sync now").on_click(cx.listener(|this, _, _, cx| this.sync_ui_sync_now(cx))),
                            ))
                            .child(div().flex_1().min_w_0().child(
                                refresh
                                    .label("Refresh status")
                                    .on_click(cx.listener(|this, _, _, cx| this.sync_ui_refresh_status(cx))),
                            )),
                    )
                    .child(muted_xs("Sync previews changes before upload or download."))
                    .into_any_element()
            }
        }
    };

    let ui = &state.pages.settings.sync;
    let mut card = div()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .p_3();
    if window.viewport_size().width >= gpui::px(640.) {
        card = card.p_4();
    }
    if status.as_ref().is_some_and(|s| s.configured && s.logged_in) {
        card = card.child(
            setting_toggle("sync-auto", "Prompt for passphrase on startup", auto_sync)
                .description("When signed in, ask for the master passphrase at launch and show pending sync changes.")
                .on_change({
                    let view = cx.entity();
                    move |on, _, cx| {
                        crate::prefs::set_auto_sync(on);
                        view.update(cx, |_, cx| cx.notify());
                    }
                }),
        );
    }
    card = card.child(body);
    if let Some(e) = &ui.error {
        card = card.child(div().text_xs_tw().text_color(t.danger).child(clean(e)));
    } else if let Some(n) = &ui.notice {
        card = card.child(div().text_xs_tw().text_color(t.text_muted).child(n.clone()));
    }
    card.into_any_element()
}

/// Placeholder and masking that change with the step (setup / unlock / recovery key).
fn set_placeholder_masked(
    input: &Entity<InputState>,
    placeholder: &'static str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<AppState>,
) {
    thread_local! {
        static LAST: std::cell::RefCell<std::collections::HashMap<gpui::EntityId, (&'static str, bool)>> = Default::default();
    }
    let id = input.entity_id();
    let changed = LAST.with(|l| {
        let mut l = l.borrow_mut();
        let prev = l.insert(id, (placeholder, masked));
        prev != Some((placeholder, masked))
    });
    if changed {
        input.update(cx, |s, cx| {
            s.set_placeholder(placeholder, window, cx);
            s.set_masked(masked, window, cx);
        });
    }
}

/// The section's dialogs: the sync preview and the one-time recovery key.
pub(super) fn dialogs(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let t = cx.az().clone();
    let ui = &state.pages.settings.sync;
    if let Some(preview) = ui.preview.clone() {
        let busy = ui.busy == Some(Busy::Sync);
        let apply = cx.entity().downgrade();
        let skip = cx.entity().downgrade();
        if let Some(el) = sync_resolution::render(
            "settings-sync-preview",
            &preview,
            busy,
            move |res, _, cx| {
                let _ = apply.update(cx, |this, cx| this.sync_ui_apply_preview(res, cx));
            },
            move |_, cx| {
                let _ = skip.update(cx, |this, cx| {
                    this.pages.settings.sync.preview = None;
                    cx.notify();
                });
            },
            window,
            cx,
        ) {
            out.push(el);
        }
    }
    let ui = &state.pages.settings.sync;
    if let Some(key) = ui.recovery_key.clone() {
        let revealed = ui.recovery_revealed;
        let copied = ui.recovery_copied;
        let toggle = cx.entity().downgrade();
        let panel = div()
            .id("sync-recovery-panel")
            .relative()
            .w_full()
            .max_w(r(28.))
            .rounded_xl_tw()
            .border_1()
            .p_5()
            .bg(t.bg_panel)
            .border_color(t.border_subtle)
            .occlude()
            .child(div().mb_2().text_sm_tw().semibold().text_color(t.text).child("Save your recovery key"))
            .child(div().mb_3().text_xs_tw().text_color(t.text_muted).child(
                "This is the only way to recover your vault if you forget the master passphrase. Shown once; store it somewhere safe.",
            ))
            .child(sync_resolution::recovery_key_display(
                "sync-recovery-reveal",
                &key,
                revealed,
                move |_, cx| {
                    let _ = toggle.update(cx, |this, cx| {
                        this.pages.settings.sync.recovery_revealed = !this.pages.settings.sync.recovery_revealed;
                        cx.notify();
                    });
                },
                cx,
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            button("sync-recovery-copy")
                                .secondary()
                                .w_full()
                                .icon(if copied { IconName::Check } else { IconName::Copy }, 14.)
                                .label(if copied { "Copied" } else { "Copy" })
                                .on_click(cx.listener(|this, _, _, cx| this.sync_ui_copy_recovery(cx))),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            button("sync-recovery-done").w_full().label("I saved it").on_click(cx.listener(|this, _, _, cx| {
                                let ui = &mut this.pages.settings.sync;
                                ui.recovery_key = None;
                                ui.recovery_revealed = false;
                                cx.notify();
                            })),
                        ),
                    ),
            );
        out.push(backdrop("sync-recovery-backdrop", 0.6, None, panel));
    }
    out
}
