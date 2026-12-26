//! AccountSwitcher.tsx: the profile button and its menu.

use gpui::{div, prelude::*, px, AnyElement, App, IntoElement, SharedString};

use crate::api::{self, AccountKind, AccountRecord, SyncStatus};
use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::Tw;

pub fn email_initials(email: &str) -> String {
    let local = email.trim().split('@').next().unwrap_or("");
    let cleaned: String = local
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match cleaned.chars().count() {
        0 => "AZ".into(),
        1 => format!("{cleaned}{cleaned}").to_uppercase(),
        _ => cleaned.chars().take(2).collect::<String>().to_uppercase(),
    }
}

/// `<UserAvatar>`: the Gravatar picture when turned on in Settings, else initials.
pub fn user_avatar(email: Option<&str>, size: f32, cx: &App) -> AnyElement {
    let t = cx.az();
    let font = (size * 0.34).round().max(10.);
    let mut el = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded_full()
        .semibold()
        .size(px(size))
        .text_size(crate::ui::spx(font))
        .bg(t.accent_muted)
        .text_color(t.accent)
        .border_1()
        .border_color(t.border_subtle);
    let picture = email
        .map(str::trim)
        .filter(|e| !e.is_empty() && crate::prefs::gravatar_enabled())
        .and_then(|e| crate::components::gravatar::image(e, size, cx));
    el = match email.map(str::trim).filter(|e| !e.is_empty()) {
        Some(_) if picture.is_some() => el.child(
            gpui::img(picture.unwrap())
                .block()
                .size_full()
                .object_fit(gpui::ObjectFit::Cover),
        ),
        Some(email) => el.child(email_initials(email)),
        None => el.child(
            icon(IconName::User)
                .size((size * 0.48).round())
                .stroke(1.75),
        ),
    };
    el.into_any_element()
}

/// `<PlanBadge>`.
pub fn plan_badge(
    plan: &str,
    plan_name: Option<&str>,
    role: Option<&str>,
    md: bool,
    cx: &App,
) -> Option<AnyElement> {
    let t = cx.az();
    let is_admin = role.unwrap_or("").eq_ignore_ascii_case("admin");
    let normalized = plan.trim().to_lowercase();
    if normalized == "personal" {
        return None;
    }
    let is_pro = normalized == "pro";
    let label: String = if is_admin {
        "Admin".into()
    } else if let Some(name) = plan_name.map(str::trim).filter(|s| !s.is_empty()) {
        name.into()
    } else if is_pro {
        "Pro".into()
    } else if normalized == "free" {
        "Free".into()
    } else {
        plan.replace(['-', '_'], " ")
    };
    let color = if is_admin {
        t.danger
    } else if is_pro {
        t.accent
    } else {
        t.text_muted
    };
    Some(
        div()
            .flex_none()
            .text_px(if md { 12. } else { 11. })
            .font_weight(gpui::FontWeight(550.))
            .text_color(color)
            .child(label)
            .into_any_element(),
    )
}

pub struct SwitcherView<'a> {
    pub active: Option<&'a AccountRecord>,
    pub sync_status: Option<&'a SyncStatus>,
}

impl SwitcherView<'_> {
    pub fn logged_in(&self) -> bool {
        self.sync_status.is_some_and(|s| s.logged_in)
    }
    pub fn auth_disconnected(&self) -> bool {
        self.sync_status.is_some_and(|s| s.auth_disconnected)
    }
    pub fn needs_auth(&self) -> bool {
        self.active
            .is_some_and(|a| a.kind == AccountKind::Selfhost || a.kind.is_personal_cloud())
            && !self.logged_in()
    }
    pub fn display_email(&self) -> Option<String> {
        if self.logged_in() || self.auth_disconnected() {
            self.sync_status.and_then(|s| s.email.clone())
        } else {
            None
        }
    }
}

pub fn warning_color() -> gpui::Hsla {
    css("#d97706")
}

fn kind_label(kind: &AccountKind) -> &'static str {
    match kind {
        AccountKind::Selfhost => "Self-hosted",
        AccountKind::Gdrive => "Google Drive",
        AccountKind::Onedrive => "OneDrive",
        AccountKind::Dropbox => "Dropbox",
        _ => "Local",
    }
}

impl crate::app::AppState {
    /// The `<AccountSwitcher>` trigger button.
    pub fn render_account_switcher(
        &mut self,
        compact: bool,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let view = SwitcherView {
            active: self.active_account.as_ref(),
            sync_status: self.sync_status.as_ref(),
        };
        let needs_auth = view.needs_auth();
        let disconnected = view.auth_disconnected();
        let logged_in = view.logged_in();
        let email = view.display_email();
        let title: SharedString = match &email {
            Some(e) => crate::util::mask_email(e).into(),
            None => self
                .active_account
                .as_ref()
                .map(|a| a.label.clone())
                .unwrap_or_else(|| "Local".into())
                .into(),
        };
        let subtitle: SharedString = if disconnected {
            "Disconnected".into()
        } else if needs_auth {
            "Sign in".into()
        } else if let Some(a) = &self.active_account {
            kind_label(&a.kind).into()
        } else {
            "Account".into()
        };
        let warning = needs_auth.then(|| {
            div()
                .id("acct-warning")
                .text_color(warning_color())
                .tooltip(crate::ui::tooltip::text(if disconnected {
                    "Account disconnected"
                } else {
                    "Not signed in"
                }))
                .child(icon(IconName::AlertTriangle).size(if compact { 14. } else { 15. }))
        });
        let badge = if logged_in {
            self.sync_status
                .as_ref()
                .and_then(|s| plan_badge(&s.plan, Some(&s.plan_name), Some(&s.role), false, cx))
        } else {
            None
        };
        let open = self.account_panel_open;
        let toggle = cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.acct_toggle(cx));
        let bounds_cell = self.account_panel.trigger_bounds.clone();
        let measure = gpui::canvas(move |b, _, _| bounds_cell.set(Some(b)), |_, _, _, _| {})
            .absolute()
            .inset_0();
        let panel = self.render_account_panel(compact, _window, cx);
        if compact {
            div()
                .id("account-switcher")
                .relative()
                .child(measure)
                .children(panel)
                .flex()
                .items_center()
                .gap_2()
                .rounded_full()
                .py_0p5()
                .pl_0p5()
                .pr_2()
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(toggle)
                .child(user_avatar(email.as_deref(), 28., cx))
                .children(warning)
                .child(match badge {
                    Some(b) => b,
                    None => div()
                        .text_px(11.)
                        .medium()
                        .text_color(if needs_auth {
                            warning_color()
                        } else {
                            t.text_secondary
                        })
                        .child(if needs_auth {
                            subtitle.clone()
                        } else {
                            "Accounts".into()
                        })
                        .into_any_element(),
                })
                .into_any_element()
        } else {
            div()
                .id("account-switcher")
                .relative()
                .child(measure)
                .children(panel)
                .mb_2()
                .flex()
                .w_full()
                .items_center()
                .gap_2p5()
                .rounded_xl_tw()
                .px_1p5()
                .py_1p5()
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(toggle)
                .child(user_avatar(email.as_deref(), 34., cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs_tw()
                                        .medium()
                                        .text_color(t.text)
                                        .child(title),
                                )
                                .children(warning),
                        )
                        .child(
                            div()
                                .mt_1()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(match badge {
                                    Some(b) => b,
                                    None => div()
                                        .truncate()
                                        .text_px(10.)
                                        .semibold()
                                        .text_color(if needs_auth {
                                            warning_color()
                                        } else {
                                            t.text_muted
                                        })
                                        .child(subtitle)
                                        .into_any_element(),
                                }),
                        ),
                )
                .child(
                    div().text_color(t.text_muted).child(
                        icon(if open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(14.),
                    ),
                )
                .into_any_element()
        }
    }
}

// ---------------------------------------------------------------------------
// The panel that opens from the trigger (menu and add-account steps).
// ---------------------------------------------------------------------------

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{anchored, deferred, point, Anchor, Bounds, Context, Entity, Pixels, Window};
use gpui_component::input::{InputEvent, InputState};

use crate::app::account_flows::CLOUD_DRIVES;
use crate::app::AppState;
use crate::bridge;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, field_frame, focus, input_slot, is_focused, set_value, value};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AddStep {
    #[default]
    Menu,
    Choose,
    Selfhost,
    SelfhostLogin,
    Reauth,
    CopyFrom,
}

#[derive(Default)]
pub struct AccountPanelUi {
    step: AddStep,
    busy: bool,
    error: Option<String>,
    server_url: Option<Entity<InputState>>,
    email: Option<Entity<InputState>>,
    password: Option<Entity<InputState>>,
    browser_code: Option<Entity<InputState>>,
    instance_name: Option<String>,
    resolved_base: Option<String>,
    resolved_web: Option<String>,
    autofocus: bool,
    /// Field updates that need the window, done on the next render.
    clear_password: bool,
    clear_form: bool,
    set_email: Option<String>,
    set_server: Option<String>,
    browser_waiting: bool,
    /// The trigger's bounds, for placing the panel (`placePanel`).
    pub trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// When an outside mousedown closed the panel; the trigger's own click
    /// right after it must not reopen it (the web ignores clicks on the root).
    closed_at: Option<Instant>,
}

fn clean(err: &str) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or_else(|| err.to_string())
}

fn kind_icon(kind: &AccountKind) -> AnyElement {
    let file = match kind {
        AccountKind::Selfhost => return icon(IconName::Server).size(14.).into_any_element(),
        AccountKind::Gdrive => "google-drive",
        AccountKind::Onedrive => "onedrive",
        AccountKind::Dropbox => "dropbox",
        _ => return icon(IconName::SquareTerminal).size(14.).into_any_element(),
    };
    gpui::img(SharedString::from(format!("provider-icons/{file}.svg")))
        .size(px(14.))
        .flex_none()
        .into_any_element()
}

fn account_detail(account: &AccountRecord) -> String {
    if let Some(email) = account.email.as_deref().filter(|e| !e.is_empty()) {
        crate::util::mask_email(email)
    } else if let Some(base) = account.base_url.as_deref().filter(|b| !b.is_empty()) {
        base.trim_start_matches("https://")
            .trim_start_matches("http://")
            .to_string()
    } else {
        kind_label(&account.kind).to_string()
    }
}

impl AppState {
    fn acct_form_email(&self) -> Option<String> {
        let view = SwitcherView {
            active: self.active_account.as_ref(),
            sync_status: self.sync_status.as_ref(),
        };
        view.display_email()
            .or_else(|| self.active_account.as_ref().and_then(|a| a.email.clone()))
    }

    /// `close()`
    pub fn acct_close(&mut self, cx: &mut Context<Self>) {
        self.account_panel_open = false;
        let ui = &mut self.account_panel;
        ui.step = AddStep::Menu;
        ui.error = None;
        ui.clear_password = true;
        cx.notify();
    }

    pub fn acct_toggle(&mut self, cx: &mut Context<Self>) {
        if self
            .account_panel
            .closed_at
            .take()
            .is_some_and(|t| t.elapsed().as_millis() < 400)
        {
            return;
        }
        if self.account_panel_open {
            self.acct_close(cx);
        } else {
            self.account_panel_open = true;
            self.account_panel.step = AddStep::Menu;
            cx.notify();
        }
    }

    fn acct_step(&mut self, step: AddStep, cx: &mut Context<Self>) {
        let ui = &mut self.account_panel;
        ui.step = step;
        ui.error = None;
        ui.autofocus = true;
        cx.notify();
    }

    fn acct_open_reauth(&mut self, cx: &mut Context<Self>) {
        let email = self.acct_form_email().unwrap_or_default();
        let ui = &mut self.account_panel;
        ui.set_email = Some(email);
        ui.clear_password = true;
        self.acct_step(AddStep::Reauth, cx);
    }

    fn acct_fail(&mut self, err: String, cx: &mut Context<Self>) {
        let ui = &mut self.account_panel;
        ui.error = Some(clean(&err));
        ui.busy = false;
        cx.notify();
    }

    /// Runs a profile handler; closes the panel when it succeeds.
    fn acct_run(
        &mut self,
        task: gpui::Task<Result<(), String>>,
        reset_form: bool,
        cx: &mut Context<Self>,
    ) {
        self.account_panel.busy = true;
        self.account_panel.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.account_panel.busy = false;
                match result {
                    Ok(()) => {
                        if reset_form {
                            this.account_panel.clear_form = true;
                        }
                        this.acct_close(cx);
                    }
                    Err(e) => this.acct_fail(e, cx),
                }
            });
        })
        .detach();
    }

    fn acct_add_offline(&mut self, cx: &mut Context<Self>) {
        let task = self.add_account("offline", "Local".into(), None, None, cx);
        self.acct_run(task, false, cx);
    }

    fn acct_add_personal(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        let task = self.connect_personal_cloud(provider, cx);
        self.acct_run(task, false, cx);
    }

    /// continueSelfhost
    fn acct_continue_selfhost(&mut self, cx: &mut Context<Self>) {
        let url = self
            .account_panel
            .server_url
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        self.acct_connect_selfhost(url, cx);
    }

    /// RexSystems Cloud: the self-hosted flow with the server address filled in.
    fn acct_add_rexsystems_cloud(&mut self, cx: &mut Context<Self>) {
        let url = crate::selfhost_url::REXSYSTEMS_CLOUD_URL.to_string();
        // Fill the form now rather than through `clear_form`, which would run on
        // the next render and could wipe what the probe below finds.
        let ui = &mut self.account_panel;
        ui.set_server = Some(url.clone());
        ui.set_email = Some(String::new());
        ui.clear_password = true;
        ui.instance_name = None;
        ui.resolved_base = None;
        ui.resolved_web = None;
        self.acct_step(AddStep::Selfhost, cx);
        self.acct_connect_selfhost(url, cx);
    }

    fn acct_connect_selfhost(&mut self, url: String, cx: &mut Context<Self>) {
        if self.account_panel.busy || url.trim().is_empty() {
            return;
        }
        self.account_panel.busy = true;
        self.account_panel.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let probe = match crate::selfhost_url::resolve(&url) {
                Ok(urls) => {
                    let (b, w) = (urls.base_url.clone(), urls.web_url.clone());
                    bridge::run(async move { api::probe_selfhost(b, w).await })
                        .await
                        .map(|p| (urls, p))
                }
                Err(e) => Err(e),
            };
            let (urls, probe) = match probe {
                Ok(v) => v,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| this.acct_fail(e, cx));
                    return;
                }
            };
            let resolved = if probe.api_base_url.is_empty() {
                urls.base_url.clone()
            } else {
                probe.api_base_url.clone()
            };
            let web = if probe.has_web_ui {
                probe.web_url.clone().or(urls.web_url.clone())
            } else {
                None
            };
            let _ = this.update(cx, |this, _| {
                let ui = &mut this.account_panel;
                ui.resolved_base = Some(resolved.clone());
                ui.resolved_web = web.clone();
                ui.instance_name = Some(probe.instance_name.clone());
            });
            if probe.has_web_ui && (probe.web_url.is_some() || urls.web_url.is_some()) {
                let Some(web) = web else {
                    let _ = this.update(cx, |this, cx| {
                        this.acct_fail("Web UI URL missing.".into(), cx)
                    });
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    let task = this.connect_selfhost_browser(
                        probe.instance_name.clone(),
                        resolved,
                        web,
                        cx,
                    );
                    this.acct_run(task, true, cx);
                });
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.account_panel.busy = false;
                this.acct_step(AddStep::SelfhostLogin, cx);
            });
        })
        .detach();
    }

    /// finishSelfhost
    fn acct_finish_selfhost(&mut self, cx: &mut Context<Self>) {
        let ui = &self.account_panel;
        let (Some(base), Some(name)) = (ui.resolved_base.clone(), ui.instance_name.clone()) else {
            return;
        };
        let email = ui.email.as_ref().map(|e| value(e, cx)).unwrap_or_default();
        let password = ui
            .password
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        if ui.busy || email.trim().is_empty() || password.is_empty() {
            return;
        }
        let web = ui.resolved_web.clone();
        let task = self.connect_selfhost(name, base, web, email.trim().to_string(), password, cx);
        self.acct_run(task, true, cx);
    }

    /// finishReauth
    fn acct_finish_reauth(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.active_account.clone() else {
            return;
        };
        if self.account_panel.busy {
            return;
        }
        if active.kind == AccountKind::Selfhost {
            if active.web_url.is_some() {
                self.acct_close(cx);
                self.handle_sign_in_for_sync(cx);
                return;
            }
            let typed = self
                .account_panel
                .email
                .as_ref()
                .map(|e| value(e, cx).trim().to_string())
                .unwrap_or_default();
            let email = if typed.is_empty() {
                self.acct_form_email().unwrap_or_default()
            } else {
                typed
            };
            let password = self
                .account_panel
                .password
                .as_ref()
                .map(|e| value(e, cx))
                .unwrap_or_default();
            if email.is_empty() || password.is_empty() {
                return;
            }
            let task = self.password_login(email, password, cx);
            self.acct_run(task, false, cx);
        } else if active.kind.is_personal_cloud() {
            self.handle_sign_in_for_sync(cx);
            self.acct_close(cx);
        } else {
            self.acct_close(cx);
        }
    }

    fn acct_switch(&mut self, id: String, cx: &mut Context<Self>) {
        if self.active_account.as_ref().is_some_and(|a| a.id == id) {
            return;
        }
        self.switch_account(id, cx);
        self.acct_close(cx);
    }

    fn acct_remove(&mut self, id: String, cx: &mut Context<Self>) {
        let few = self.accounts.len() <= 2;
        let task = self.remove_account(id, cx);
        self.account_panel.busy = true;
        self.account_panel.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.account_panel.busy = false;
                match result {
                    Ok(()) if few => this.acct_close(cx),
                    Ok(()) => cx.notify(),
                    Err(e) => this.acct_fail(e, cx),
                }
            });
        })
        .detach();
    }

    fn acct_copy_from(&mut self, id: String, cx: &mut Context<Self>) {
        match self.copy_account_data(id, false, cx) {
            Ok(()) => self.acct_close(cx),
            Err(e) => self.acct_fail(e, cx),
        }
    }

    /// The `#azalea-account-switcher-panel` portal.
    pub fn render_account_panel(
        &mut self,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // `azalea-browser-login`: a change clears the one-time code.
        let waiting = api::is_browser_login_pending();
        if waiting != self.account_panel.browser_waiting {
            self.account_panel.browser_waiting = waiting;
            if let Some(code) = &self.account_panel.browser_code {
                set_value(code, "", window, cx);
            }
        }
        if !self.account_panel_open {
            return None;
        }
        let b = self.account_panel.trigger_bounds.get()?;
        let t = cx.az().clone();

        // Fields (created once, kept across steps like React state).
        let server = acct_input(
            &mut self.account_panel.server_url,
            false,
            "https://azalea.example.com",
            window,
            cx,
            |this, cx| this.acct_continue_selfhost(cx),
        );
        let email = acct_input(
            &mut self.account_panel.email,
            false,
            "admin@example.com",
            window,
            cx,
            |_, _| {},
        );
        let password = acct_input(
            &mut self.account_panel.password,
            true,
            "••••••••",
            window,
            cx,
            |this, cx| match this.account_panel.step {
                AddStep::SelfhostLogin => this.acct_finish_selfhost(cx),
                AddStep::Reauth => this.acct_finish_reauth(cx),
                _ => {}
            },
        );
        let code = acct_input(
            &mut self.account_panel.browser_code,
            false,
            "One-time sign-in code",
            window,
            cx,
            |_, _| {},
        );

        // Pending field updates.
        let ui = &mut self.account_panel;
        if std::mem::take(&mut ui.clear_form) {
            set_value(&server, "", window, cx);
            set_value(&email, "", window, cx);
            set_value(&password, "", window, cx);
            let ui = &mut self.account_panel;
            ui.instance_name = None;
            ui.resolved_base = None;
            ui.resolved_web = None;
        }
        let ui = &mut self.account_panel;
        if std::mem::take(&mut ui.clear_password) {
            set_value(&password, "", window, cx);
        }
        if let Some(v) = self.account_panel.set_email.take() {
            set_value(&email, v, window, cx);
        }
        if let Some(v) = self.account_panel.set_server.take() {
            set_value(&server, v, window, cx);
        }
        let step = self.account_panel.step;
        // The reauth fields have no placeholders in the web form.
        let reauth = step == AddStep::Reauth;
        email.update(cx, |s, cx| {
            s.set_placeholder(if reauth { "" } else { "admin@example.com" }, window, cx)
        });
        password.update(cx, |s, cx| {
            s.set_placeholder(
                if reauth {
                    ""
                } else {
                    "••••••••"
                },
                window,
                cx,
            )
        });
        if self.account_panel.autofocus {
            let target = match step {
                AddStep::Selfhost => Some(server.clone()),
                AddStep::SelfhostLogin | AddStep::Reauth => Some(email.clone()),
                _ => None,
            };
            match target {
                Some(f) if !is_focused(&f, window, cx) => {
                    focus(&f, window, cx);
                    cx.notify();
                }
                _ => self.account_panel.autofocus = false,
            }
        }

        let view = SwitcherView {
            active: self.active_account.as_ref(),
            sync_status: self.sync_status.as_ref(),
        };
        let needs_auth = view.needs_auth();
        let disconnected = view.auth_disconnected();
        let form_email = self.acct_form_email();
        let busy = self.account_panel.busy;
        let error = self.account_panel.error.clone();
        let active = self.active_account.clone();
        let active_label = active
            .as_ref()
            .map(|a| a.label.clone())
            .unwrap_or_else(|| "this profile".into());

        let field = |state: &Entity<InputState>, window: &Window, cx: &App| {
            field_frame(state, window, cx)
                .px_3()
                .py_2()
                .text_xs_tw()
                .child(input_slot(bare_input(state, false).text_xs_tw()))
        };
        let field_label = |text: &'static str| {
            div()
                .text_px(10.)
                .medium()
                .text_color(t.text_muted)
                .child(text)
        };
        let error_el = |pad: bool| {
            error.clone().map(|e| {
                div()
                    .when(pad, |d| d.mt_2().px_1p5())
                    .text_px(11.)
                    .text_color(t.danger)
                    .child(e)
                    .into_any_element()
            })
        };
        let back = |id: &'static str, to: AddStep, clear_pw: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .rounded_md_tw()
                .p_1()
                .text_color(t.text_muted)
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if clear_pw {
                        this.account_panel.clear_password = true;
                    }
                    this.acct_step(to, cx);
                }))
                .child(icon(IconName::ArrowLeft).size(14.))
        };
        let heading =
            |text: &'static str| div().text_xs_tw().medium().text_color(t.text).child(text);
        let primary = |id: &'static str, label: SharedString, disabled: bool| {
            button(id)
                .home_primary()
                .xs()
                .w_full()
                .disabled(disabled)
                .label(label)
        };

        let body: AnyElement = if waiting {
            let empty = value(&code, cx).trim().is_empty();
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_3()
                .child(div().text_xs_tw().medium().text_color(t.text).child("Waiting for browser sign-in…"))
                .child(
                    div()
                        .text_px(11.)
                        .text_color(t.text_muted)
                        .child("If the browser cannot connect to the app, paste the one-time code it shows here."),
                )
                .child(field(&code, window, cx))
                .children(error_el(false))
                .child(primary("acct-browser-complete", "Complete sign-in".into(), empty).on_click(cx.listener(
                    |this, _, _, cx| {
                        let code = this.account_panel.browser_code.as_ref().map(|e| value(e, cx)).unwrap_or_default();
                        let core = bridge::core(cx);
                        if let Err(e) = api::sync_submit_browser_login_code(&core, code) {
                            this.account_panel.error = Some(e);
                            cx.notify();
                        }
                    },
                )))
                .child(
                    div()
                        .id("acct-browser-cancel")
                        .w_full()
                        .flex()
                        .justify_center()
                        .rounded_lg_tw()
                        .px_3()
                        .py_2()
                        .text_xs_tw()
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(|_, _, _, cx| {
                            let core = bridge::core(cx);
                            api::sync_cancel_browser_login(&core);
                        }))
                        .child("Cancel sign-in"),
                )
                .into_any_element()
        } else {
            match step {
                AddStep::CopyFrom => {
                    let others: Vec<AccountRecord> = self
                        .accounts
                        .iter()
                        .filter(|a| Some(&a.id) != active.as_ref().map(|x| &x.id))
                        .cloned()
                        .collect();
                    div()
                        .p_2()
                        .child(
                            div()
                                .mb_1p5()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_1p5()
                                .pt_0p5()
                                .child(back("acct-copy-back", AddStep::Menu, false, cx))
                                .child(heading("Copy data from")),
                        )
                        .child(
                            div()
                                .mb_2()
                                .px_1p5()
                                .text_px(10.)
                                .text_color(t.text_muted)
                                .child(
                                "Import hosts and keys from another profile into the active one.",
                            ),
                        )
                        .child(
                            div()
                                .id("acct-copy-list")
                                .max_h(crate::ui::r(14.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(others.into_iter().map(|account| {
                                    let id = account.id.clone();
                                    div()
                                        .id(SharedString::from(format!("acct-copy-{}", account.id)))
                                        .flex()
                                        .w_full()
                                        .items_center()
                                        .gap_2p5()
                                        .rounded_lg_tw()
                                        .px_2()
                                        .py_2()
                                        .text_color(t.text_secondary)
                                        .when(busy, |d| d.opacity(0.5))
                                        .when(!busy, |d| {
                                            d.hover(move |s| s.bg(t.bg_card_hover)).on_click(
                                                cx.listener(move |this, _, _, cx| {
                                                    this.acct_copy_from(id.clone(), cx)
                                                }),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_color(t.text_muted)
                                                .child(kind_icon(&account.kind)),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_xs_tw()
                                                        .medium()
                                                        .text_color(t.text)
                                                        .child(account.label.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_px(10.)
                                                        .semibold()
                                                        .text_color(t.text_muted)
                                                        .child(account_detail(&account)),
                                                ),
                                        )
                                        .child(icon(IconName::Copy).size(13.).color(t.text_muted))
                                })),
                        )
                        .children(error_el(true))
                        .into_any_element()
                }
                AddStep::Choose => div()
                    .p_2()
                    .child(
                        div()
                            .mb_1p5()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .pt_0p5()
                            .child(back("acct-choose-back", AddStep::Menu, false, cx))
                            .child(heading("Add account")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(CLOUD_DRIVES, |d| {
                                d.child(choice_row(
                                    "acct-gdrive",
                                    provider_icon("google-drive"),
                                    "Google Drive",
                                    "Temporarily unavailable",
                                    true,
                                    |_, _| {},
                                    cx,
                                ))
                                .child(choice_row(
                                    "acct-onedrive",
                                    provider_icon("onedrive"),
                                    "OneDrive",
                                    "Encrypted vault in your OneDrive",
                                    busy,
                                    |this, cx| this.acct_add_personal("onedrive", cx),
                                    cx,
                                ))
                                .child(choice_row(
                                    "acct-dropbox",
                                    provider_icon("dropbox"),
                                    "Dropbox",
                                    "Encrypted vault in your Dropbox",
                                    busy,
                                    |this, cx| this.acct_add_personal("dropbox", cx),
                                    cx,
                                ))
                            })
                            .child(choice_row(
                                "acct-rexcloud",
                                icon(IconName::HardDriveUpload).size(15.).into_any_element(),
                                "RexSystems Cloud",
                                "Encrypted backup at azalea-cloud.rexsystems.me",
                                busy,
                                |this, cx| this.acct_add_rexsystems_cloud(cx),
                                cx,
                            ))
                            .child(choice_row(
                                "acct-selfhost",
                                icon(IconName::Server).size(15.).into_any_element(),
                                "Self-hosted",
                                "Your own azalea-server",
                                busy,
                                |this, cx| {
                                    this.account_panel.clear_form = true;
                                    this.acct_step(AddStep::Selfhost, cx);
                                },
                                cx,
                            ))
                            .child(choice_row(
                                "acct-local",
                                icon(IconName::SquareTerminal).size(15.).into_any_element(),
                                "Local",
                                "This device only",
                                busy,
                                |this, cx| this.acct_add_offline(cx),
                                cx,
                            )),
                    )
                    .children(error_el(true))
                    .into_any_element(),
                AddStep::Selfhost => {
                    let empty = value(&server, cx).trim().is_empty();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(back("acct-sh-back", AddStep::Choose, false, cx))
                                .child(heading("Self-hosted")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(field_label("Server URL"))
                                .child(field(&server, window, cx))
                                .child(
                                    div()
                                        .text_px(10.)
                                        .line_height(gpui::relative(1.625))
                                        .text_color(t.text_muted)
                                        .child("Public domain uses /api. Local :9482 or …/api stays as-is."),
                                ),
                        )
                        .children(error_el(false))
                        .child(
                            primary("acct-sh-continue", if busy { "Checking…" } else { "Continue" }.into(), busy || empty)
                                .on_click(cx.listener(|this, _, _, cx| this.acct_continue_selfhost(cx))),
                        )
                        .into_any_element()
                }
                AddStep::SelfhostLogin => {
                    let ready =
                        !value(&email, cx).trim().is_empty() && !value(&password, cx).is_empty();
                    let ui = &self.account_panel;
                    let name = ui.instance_name.clone().unwrap_or_default();
                    let base = ui.resolved_base.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(back("acct-login-back", AddStep::Selfhost, true, cx))
                                .child(heading("Sign in")),
                        )
                        .child(
                            div()
                                .text_px(11.)
                                .line_height(gpui::relative(1.625))
                                .text_color(t.text_muted)
                                .child("No web dashboard on this server. Sign in with email and password."),
                        )
                        .child(
                            div()
                                .rounded_lg_tw()
                                .border_1()
                                .border_color(t.border_subtle)
                                .bg(t.bg_input)
                                .px_2p5()
                                .py_2()
                                .child(div().text_px(10.).medium().text_color(t.text_muted).child("Server"))
                                .child(div().mt_0p5().truncate().text_xs_tw().medium().text_color(t.text).child(name))
                                .children(base.map(|b| {
                                    div()
                                        .mt_0p5()
                                        .truncate()
                                        .text_px(10.)
                                        .text_color(t.text_muted)
                                        .child(b.trim_start_matches("https://").trim_start_matches("http://").to_string())
                                })),
                        )
                        .child(div().flex().flex_col().gap_1().child(field_label("Email")).child(field(&email, window, cx)))
                        .child(div().flex().flex_col().gap_1().child(field_label("Password")).child(field(&password, window, cx)))
                        .children(error_el(false))
                        .child(
                            primary("acct-login", if busy { "Signing in…" } else { "Sign in" }.into(), busy || !ready)
                                .on_click(cx.listener(|this, _, _, cx| this.acct_finish_selfhost(cx))),
                        )
                        .into_any_element()
                }
                AddStep::Reauth => {
                    let kind = active.as_ref().map(|a| a.kind.clone());
                    let has_web = active.as_ref().is_some_and(|a| a.web_url.is_some());
                    let sign_in_browser = |id: &'static str, cx: &mut Context<Self>| {
                        primary(id, "Sign in with browser".into(), busy).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.acct_close(cx);
                                this.handle_sign_in_for_sync(cx);
                            },
                        ))
                    };
                    let mut col = div()
                        .flex()
                        .flex_col()
                        .gap_2p5()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(back("acct-reauth-back", AddStep::Menu, true, cx))
                                .child(heading("Reconnect")),
                        )
                        .child(
                            div()
                                .text_px(11.)
                                .line_height(gpui::relative(1.625))
                                .text_color(t.text_muted)
                                .child(format!(
                                    "Account on {active_label} was disconnected. Sign in again."
                                )),
                        );
                    col = match kind {
                        Some(AccountKind::Selfhost) if has_web => col.child(sign_in_browser("acct-reauth-browser", cx)),
                        Some(AccountKind::Selfhost) => {
                            let ready = (!value(&email, cx).trim().is_empty() || form_email.is_some())
                                && !value(&password, cx).is_empty();
                            col.child(div().flex().flex_col().gap_1().child(field_label("Email")).child(field(&email, window, cx)))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(field_label("Password"))
                                        .child(field(&password, window, cx)),
                                )
                                .children(error_el(false))
                                .child(
                                    primary(
                                        "acct-reauth",
                                        if busy { "Reconnecting…" } else { "Reconnect" }.into(),
                                        busy || !ready,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.acct_finish_reauth(cx))),
                                )
                        }
                        Some(k) if k.is_personal_cloud() => col.child(sign_in_browser("acct-reauth-browser", cx)),
                        _ => col.child(div().text_px(11.).text_color(t.text_muted).child(
                            "This profile is local only. Add RexSystems Cloud or Self-hosted to sync.",
                        )),
                    };
                    col.into_any_element()
                }
                AddStep::Menu => {
                    self.render_account_menu(needs_auth, disconnected, busy, error.clone(), cx)
                }
            }
        };

        let viewport = window.viewport_size();
        let width = b.size.width.max(px(if compact { 300. } else { 280. }));
        let (anchor, pos) = if compact {
            let left = (b.right() - width).min(viewport.width - width - px(8.));
            (Anchor::TopLeft, point(left, b.bottom() + px(8.)))
        } else {
            (Anchor::BottomLeft, point(b.left(), b.top() - px(8.)))
        };
        let panel = div()
            .id("azalea-account-switcher-panel")
            .occlude()
            .w(width)
            .overflow_hidden()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border)
            .bg(t.bg_panel)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                if this
                    .account_panel
                    .trigger_bounds
                    .get()
                    .is_some_and(|tb| tb.contains(&ev.position))
                {
                    return;
                }
                this.account_panel.closed_at = Some(Instant::now());
                this.acct_close(cx);
            }))
            .child(body);
        Some(
            deferred(
                anchored()
                    .anchor(anchor)
                    .position(pos)
                    .child(crate::ui::motion::menu_in(panel)),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    fn render_account_menu(
        &mut self,
        needs_auth: bool,
        disconnected: bool,
        busy: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let warn = warning_color();
        let active = self.active_account.clone();
        let active_label = active
            .as_ref()
            .map(|a| a.label.clone())
            .unwrap_or_else(|| "this profile".into());
        let accounts = self.accounts.clone();
        let offline_count = accounts
            .iter()
            .filter(|a| a.kind == AccountKind::Offline)
            .count();
        let total = accounts.len();

        let banner = needs_auth.then(|| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .border_b_1()
                .border_color(t.border_subtle)
                .bg(crate::theme::with_alpha(warn, 0.12))
                .px_3()
                .py_2p5()
                .child(div().mt(px(1.)).text_color(warn).child(icon(IconName::AlertTriangle).size(14.)))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(div().text_px(11.).line_height(gpui::relative(1.375)).text_color(t.text).child(
                            if disconnected {
                                format!("Account on {active_label} was disconnected. Reconnect again.")
                            } else {
                                format!("Sign in to {active_label} to sync.")
                            },
                        ))
                        .child(
                            div()
                                .id("acct-banner-action")
                                .mt_1()
                                .text_px(11.)
                                .medium()
                                .text_color(warn)
                                .hover(|s| s.underline())
                                .on_click(cx.listener(|this, _, _, cx| this.acct_open_reauth(cx)))
                                .child(if disconnected { "Reconnect" } else { "Sign in" }),
                        ),
                )
        });

        let rows = accounts.into_iter().map(|account| {
            let is_active = active.as_ref().is_some_and(|a| a.id == account.id);
            let can_remove =
                total > 1 && (account.kind != AccountKind::Offline || offline_count > 1);
            let show_warn = is_active && needs_auth;
            let id = account.id.clone();
            let id2 = account.id.clone();
            let detail = if show_warn {
                if disconnected {
                    "Disconnected".to_string()
                } else {
                    "Sign in".to_string()
                }
            } else {
                account_detail(&account)
            };
            div()
                .flex()
                .w_full()
                .items_center()
                .gap_1()
                .px_1p5()
                .child(
                    div()
                        .id(SharedString::from(format!("acct-row-{}", account.id)))
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap_2p5()
                        .rounded_lg_tw()
                        .px_1p5()
                        .py_2()
                        .text_color(t.text_secondary)
                        .when(!busy && !is_active, |d| {
                            d.hover(move |s| s.bg(t.bg_card_hover)).on_click(
                                cx.listener(move |this, _, _, cx| this.acct_switch(id.clone(), cx)),
                            )
                        })
                        .child(
                            div()
                                .text_color(t.text_muted)
                                .child(kind_icon(&account.kind)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs_tw()
                                        .medium()
                                        .text_color(t.text)
                                        .child(div().truncate().child(account.label.clone()))
                                        .when(show_warn, |d| {
                                            d.child(
                                                icon(IconName::AlertTriangle).size(12.).color(warn),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_px(10.)
                                        .semibold()
                                        .text_color(if show_warn { warn } else { t.text_muted })
                                        .child(detail),
                                ),
                        )
                        .when(is_active && !show_warn, |d| {
                            d.child(icon(IconName::Check).size(14.).color(t.accent))
                        }),
                )
                .when(can_remove, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("acct-remove-{}", account.id)))
                            .flex_none()
                            .rounded_md_tw()
                            .p_1p5()
                            .text_color(t.danger)
                            .opacity(if busy { 0.2 } else { 0.3 })
                            .tooltip(crate::ui::tooltip::text("Remove account"))
                            .when(!busy, |d| {
                                d.hover(move |s| s.bg(t.bg_card_hover).opacity(1.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.acct_remove(id2.clone(), cx);
                                    }))
                            })
                            .child(icon(IconName::Trash2).size(13.)),
                    )
                })
        });

        let footer_item =
            |id: &'static str, name: IconName, label: &'static str, color: gpui::Hsla| {
                div()
                    .id(id)
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_2p5()
                    .px_3()
                    .py_2()
                    .text_xs_tw()
                    .text_color(color)
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .child(icon(name).size(14.))
                    .child(label)
            };
        let selfhost_no_web = active
            .as_ref()
            .is_some_and(|a| a.kind == AccountKind::Selfhost && a.web_url.is_none());
        let not_offline = active
            .as_ref()
            .is_some_and(|a| a.kind != AccountKind::Offline);

        div()
            .children(banner)
            .child(
                div()
                    .id("acct-list")
                    .max_h(crate::ui::r(14.))
                    .overflow_y_scroll()
                    .py_1p5()
                    .children(rows)
                    .children(error.map(|e| {
                        div()
                            .px_3()
                            .pb_1()
                            .text_px(11.)
                            .text_color(t.danger)
                            .child(e)
                    })),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .py_1p5()
                    .child(
                        footer_item("acct-add", IconName::Plus, "Add account", t.text_secondary)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.acct_step(AddStep::Choose, cx)),
                            ),
                    )
                    .when(total > 1, |d| {
                        d.child(
                            footer_item(
                                "acct-copy",
                                IconName::Copy,
                                "Copy data from profile",
                                t.text_secondary,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.acct_step(AddStep::CopyFrom, cx)),
                            ),
                        )
                    })
                    .child(
                        footer_item(
                            "acct-manage",
                            IconName::User,
                            "Account settings",
                            t.text_secondary,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.acct_close(cx);
                            this.open_settings_focus("sync", cx);
                        })),
                    )
                    .when(disconnected && not_offline, |d| {
                        d.child(
                            footer_item(
                                "acct-reconnect",
                                IconName::AlertTriangle,
                                "Reconnect",
                                warn,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.acct_open_reauth(cx))),
                        )
                    })
                    .when(!disconnected && needs_auth, |d| {
                        d.child(
                            div().mx_1p5().mb_1().mt_0p5().child(
                                button("acct-signin")
                                    .home_primary()
                                    .xs()
                                    .w_full()
                                    .icon(
                                        if selfhost_no_web {
                                            IconName::Server
                                        } else {
                                            IconName::Globe
                                        },
                                        14.,
                                    )
                                    .label(if selfhost_no_web {
                                        "Connect account"
                                    } else {
                                        "Sign in with browser"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if selfhost_no_web {
                                            this.acct_open_reauth(cx);
                                            return;
                                        }
                                        this.acct_close(cx);
                                        this.handle_sign_in_for_sync(cx);
                                    })),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }
}

fn provider_icon(file: &'static str) -> AnyElement {
    gpui::img(SharedString::from(format!("provider-icons/{file}.svg")))
        .size(px(16.))
        .flex_none()
        .into_any_element()
}

/// `ChoiceRow`
fn choice_row(
    id: &'static str,
    icon_el: AnyElement,
    title: &'static str,
    description: &'static str,
    disabled: bool,
    on_click: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id(id)
        .flex()
        .w_full()
        .items_center()
        .gap_2p5()
        .rounded_lg_tw()
        .px_2p5()
        .py_2()
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| {
            d.hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        })
        .child(
            div()
                .flex()
                .flex_none()
                .size_7()
                .items_center()
                .justify_center()
                .rounded_md_tw()
                .bg(t.accent_muted)
                .text_color(t.accent)
                .child(icon_el),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(div().text_xs_tw().medium().text_color(t.text).child(title))
                .child(
                    div()
                        .text_px(10.)
                        .text_color(t.text_muted)
                        .child(description),
                ),
        )
        .into_any_element()
}

fn acct_input(
    slot: &mut Option<Entity<InputState>>,
    masked: bool,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<AppState>,
    on_enter: fn(&mut AppState, &mut Context<AppState>),
) -> Entity<InputState> {
    if let Some(e) = slot {
        return e.clone();
    }
    let e = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(masked)
    });
    cx.subscribe(&e, move |this, _, ev: &InputEvent, cx| match ev {
        InputEvent::PressEnter { .. } => on_enter(this, cx),
        InputEvent::Change => cx.notify(),
        _ => {}
    })
    .detach();
    *slot = Some(e.clone());
    e
}
