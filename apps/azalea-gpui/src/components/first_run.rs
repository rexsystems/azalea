//! FirstRunWizard.tsx: pick where encrypted sync lives, or stay local.

use gpui::{div, img, prelude::*, AnyElement, Context, Entity, SharedString, Window};
use gpui_component::input::{InputEvent, InputState};

use crate::api;
use crate::app::account_flows::CLOUD_DRIVES;
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{focus, is_focused, set_value, text_field, value};
use crate::ui::icon::{icon, mask, IconName};
use crate::ui::style::{r, Tw};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Step {
    #[default]
    Choose,
    Selfhost,
    SelfhostLogin,
}

#[derive(Default)]
pub struct FirstRunUi {
    step: Step,
    server_url: Option<Entity<InputState>>,
    email: Option<Entity<InputState>>,
    password: Option<Entity<InputState>>,
    instance_name: Option<String>,
    resolved_base: Option<String>,
    resolved_web: Option<String>,
    busy: bool,
    error: Option<String>,
    autofocus: bool,
    /// A server address to put in the field on the next render.
    set_server: Option<String>,
}

fn clean(err: &str) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or_else(|| err.to_string())
}

impl AppState {
    fn first_run_set_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let ui = &mut self.pages.first_run;
        ui.step = step;
        ui.error = None;
        ui.autofocus = true;
        cx.notify();
    }

    /// onDone
    fn first_run_done(&mut self, cx: &mut Context<Self>) {
        self.onboarded = Some(true);
        self.tour_due();
        self.refresh_profile_data(cx);
        cx.notify();
    }

    fn first_run_fail(&mut self, err: String, cx: &mut Context<Self>) {
        let ui = &mut self.pages.first_run;
        ui.error = Some(clean(&err));
        ui.busy = false;
        cx.notify();
    }

    /// finishOffline
    fn first_run_offline(&mut self, cx: &mut Context<Self>) {
        self.pages.first_run.busy = true;
        self.pages.first_run.error = None;
        let core = bridge::core(cx);
        match api::set_accounts_onboarded(&core, true) {
            Ok(()) => self.first_run_done(cx),
            Err(e) => self.first_run_fail(e, cx),
        }
    }

    /// finishPersonal
    fn first_run_personal(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        self.pages.first_run.busy = true;
        self.pages.first_run.error = None;
        cx.notify();
        let task = self.connect_personal_cloud(provider, cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(()) => api::set_accounts_onboarded(&core, true),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.first_run_done(cx),
                Err(e) => this.first_run_fail(e, cx),
            });
        })
        .detach();
    }

    /// continueSelfhost
    fn first_run_continue_selfhost(&mut self, cx: &mut Context<Self>) {
        let url = self
            .pages
            .first_run
            .server_url
            .as_ref()
            .map(|e| value(e, cx))
            .unwrap_or_default();
        self.first_run_connect_selfhost(url, cx);
    }

    /// RexSystems Cloud: the self-hosted flow with the server address filled in.
    fn first_run_rexsystems_cloud(&mut self, cx: &mut Context<Self>) {
        let url = crate::selfhost_url::REXSYSTEMS_CLOUD_URL.to_string();
        self.pages.first_run.set_server = Some(url.clone());
        self.first_run_set_step(Step::Selfhost, cx);
        self.first_run_connect_selfhost(url, cx);
    }

    fn first_run_connect_selfhost(&mut self, url: String, cx: &mut Context<Self>) {
        if self.pages.first_run.busy || url.trim().is_empty() {
            return;
        }
        self.pages.first_run.busy = true;
        self.pages.first_run.error = None;
        cx.notify();
        let core = bridge::core(cx);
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
                    let _ = this.update(cx, |this, cx| this.first_run_fail(e, cx));
                    return;
                }
            };
            let web = if probe.has_web_ui {
                probe.web_url.clone().or(urls.web_url.clone())
            } else {
                None
            };
            let _ = this.update(cx, |this, _| {
                let ui = &mut this.pages.first_run;
                ui.resolved_base = Some(urls.base_url.clone());
                ui.resolved_web = web.clone();
                ui.instance_name = Some(probe.instance_name.clone());
            });
            if probe.has_web_ui {
                let Some(web) = web else {
                    let _ = this.update(cx, |this, cx| {
                        this.first_run_fail("Web UI URL missing.".into(), cx)
                    });
                    return;
                };
                let task = this.update(cx, |this, cx| {
                    this.connect_selfhost_browser(
                        probe.instance_name.clone(),
                        urls.base_url.clone(),
                        web,
                        cx,
                    )
                });
                let Ok(task) = task else { return };
                let result = match task.await {
                    Ok(()) => api::set_accounts_onboarded(&core, true),
                    Err(e) => Err(e),
                };
                let _ = this.update(cx, |this, cx| {
                    this.pages.first_run.busy = false;
                    match result {
                        Ok(()) => this.first_run_done(cx),
                        Err(e) => this.first_run_fail(e, cx),
                    }
                });
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.pages.first_run.busy = false;
                this.first_run_set_step(Step::SelfhostLogin, cx);
            });
        })
        .detach();
    }

    /// finishSelfhost
    fn first_run_finish_selfhost(&mut self, cx: &mut Context<Self>) {
        let ui = &self.pages.first_run;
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
        self.pages.first_run.busy = true;
        self.pages.first_run.error = None;
        cx.notify();
        let task = self.connect_selfhost(name, base, web, email.trim().to_string(), password, cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(()) => api::set_accounts_onboarded(&core, true),
                Err(e) => Err(e),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.first_run_done(cx),
                Err(e) => this.first_run_fail(e, cx),
            });
        })
        .detach();
    }
}

fn choice(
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
        .items_start()
        .gap_3()
        .rounded_xl_tw()
        .border_1()
        .px_4()
        .py_3()
        .border_color(t.border_subtle)
        .when(disabled, |d| d.opacity(0.5))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        })
        .child(
            div()
                .mt(r(0.125))
                .text_color(t.text_secondary)
                .child(icon_el),
        )
        .child(
            div()
                .child(div().text_sm_tw().medium().text_color(t.text).child(title))
                .child(
                    div()
                        .mt(r(0.125))
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(description),
                ),
        )
        .into_any_element()
}

fn provider(file: &'static str, size: f32) -> AnyElement {
    img(SharedString::from(format!("provider-icons/{file}.svg")))
        .size(gpui::px(size))
        .flex_none()
        .into_any_element()
}

fn error_line(error: &Option<String>, cx: &gpui::App) -> Option<AnyElement> {
    let t = cx.az();
    error.as_ref().map(|e| {
        div()
            .text_sm_tw()
            .text_color(t.danger)
            .child(e.clone())
            .into_any_element()
    })
}

fn input(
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
    cx.subscribe(&e, move |this, _, ev: &InputEvent, cx| {
        if let InputEvent::PressEnter { .. } = ev {
            on_enter(this, cx);
        }
    })
    .detach();
    *slot = Some(e.clone());
    e
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let ui = &mut state.pages.first_run;
    let server = input(
        &mut ui.server_url,
        false,
        "https://sync.example.com or http://IP:9482",
        window,
        cx,
        |this, cx| this.first_run_continue_selfhost(cx),
    );
    let ui = &mut state.pages.first_run;
    let email = input(&mut ui.email, false, "", window, cx, |this, cx| {
        this.first_run_finish_selfhost(cx)
    });
    let ui = &mut state.pages.first_run;
    let password = input(&mut ui.password, true, "", window, cx, |this, cx| {
        this.first_run_finish_selfhost(cx)
    });
    let ui = &mut state.pages.first_run;
    if let Some(v) = ui.set_server.take() {
        set_value(&server, v, window, cx);
    }
    let ui = &mut state.pages.first_run;
    let step = ui.step;
    let busy = ui.busy;
    // autoFocus on the first field of each step.
    if ui.autofocus {
        let target = match step {
            Step::Choose => None,
            Step::Selfhost => Some(server.clone()),
            Step::SelfhostLogin => Some(email.clone()),
        };
        match target {
            Some(f) if !is_focused(&f, window, cx) => {
                focus(&f, window, cx);
                cx.notify();
            }
            _ => state.pages.first_run.autofocus = false,
        }
    }
    let ui = &state.pages.first_run;
    let subtitle = match step {
        Step::Choose => "Choose where encrypted sync lives - or stay local.".to_string(),
        Step::Selfhost => "URL of your azalea-server.".to_string(),
        Step::SelfhostLogin => format!(
            "Sign in to {}.",
            ui.instance_name.as_deref().unwrap_or("your server")
        ),
    };
    let error = ui.error.clone();

    let body: AnyElement = match step {
        Step::Choose => div()
            .flex()
            .flex_col()
            .gap_2()
            .when(CLOUD_DRIVES, |d| {
                d.child(choice(
                    "fr-gdrive",
                    provider("google-drive", 20.),
                    "Google Drive",
                    "Temporarily unavailable",
                    true,
                    |_, _| {},
                    cx,
                ))
                .child(choice(
                    "fr-onedrive",
                    provider("onedrive", 20.),
                    "OneDrive",
                    "Sign in. Vault stays encrypted in your OneDrive.",
                    busy,
                    |this, cx| this.first_run_personal("onedrive", cx),
                    cx,
                ))
                .child(choice(
                    "fr-dropbox",
                    provider("dropbox", 20.),
                    "Dropbox",
                    "Sign in. Vault stays encrypted in your Dropbox.",
                    busy,
                    |this, cx| this.first_run_personal("dropbox", cx),
                    cx,
                ))
            })
            .child(choice(
                "fr-rexcloud",
                icon(IconName::HardDriveUpload).size(18.).into_any_element(),
                "RexSystems Cloud",
                "Encrypted backup at azalea-cloud.rexsystems.me.",
                busy,
                |this, cx| this.first_run_rexsystems_cloud(cx),
                cx,
            ))
            .child(choice(
                "fr-selfhost",
                icon(IconName::Server).size(18.).into_any_element(),
                "Self-hosted",
                "Your own azalea-server.",
                busy,
                |this, cx| this.first_run_set_step(Step::Selfhost, cx),
                cx,
            ))
            .child(choice(
                "fr-local",
                icon(IconName::SquareTerminal).size(18.).into_any_element(),
                "Local",
                "This device only. No sync.",
                busy,
                |this, cx| this.first_run_offline(cx),
                cx,
            ))
            .children(error_line(&error, cx))
            .into_any_element(),
        Step::Selfhost => {
            let empty = value(&server, cx).trim().is_empty();
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text_field(&server).label("Server URL"))
                .children(error_line(&error, cx))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("fr-back")
                                .ghost()
                                .disabled(busy)
                                .icon(IconName::ArrowLeft, 16.)
                                .label("Back")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.first_run_set_step(Step::Choose, cx)
                                })),
                        )
                        .child(
                            button("fr-continue")
                                .home_primary()
                                .flex_1()
                                .disabled(busy || empty)
                                .label(if busy { "Checking…" } else { "Continue" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.first_run_continue_selfhost(cx)
                                })),
                        ),
                )
                .into_any_element()
        }
        Step::SelfhostLogin => {
            let ready = !value(&email, cx).trim().is_empty() && !value(&password, cx).is_empty();
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text_field(&email).label("Email"))
                .child(text_field(&password).label("Password"))
                .children(error_line(&error, cx))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("fr-back-login")
                                .ghost()
                                .disabled(busy)
                                .icon(IconName::ArrowLeft, 16.)
                                .label("Back")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.first_run_set_step(Step::Selfhost, cx)
                                })),
                        )
                        .child(
                            button("fr-connect")
                                .home_primary()
                                .flex_1()
                                .disabled(busy || !ready)
                                .label(if busy { "Connecting…" } else { "Connect" })
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.first_run_finish_selfhost(cx)
                                    }),
                                ),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .bg(t.bg_base)
        .child(crate::app::shell::title_bar(None, None, window, cx))
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .px_6()
                .py_10()
                .child(
                    div()
                        .w_full()
                        .max_w(r(28.))
                        .flex()
                        .flex_col()
                        .gap_6()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(mask("icons/logo-mono.svg", 40.).text_color(t.text))
                                .child(
                                    div()
                                        .mt_4()
                                        .text_2xl()
                                        .semibold()
                                        .text_color(t.text)
                                        .child("Welcome to Azalea"),
                                )
                                .child(
                                    div()
                                        .mt_2()
                                        .text_sm_tw()
                                        .text_color(t.text_muted)
                                        .child(subtitle),
                                ),
                        )
                        .child(body),
                ),
        )
        .into_any_element()
}
