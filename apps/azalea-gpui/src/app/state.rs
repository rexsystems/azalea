//! App.tsx: the data every page shares, navigation, sessions and dialogs.

use azalea_core::models::{Host, HostGroup, Snippet, SshKeyRecord};
use azalea_core::store::accounts::AccountRecord;
use gpui::{
    div, prelude::*, App, Context, Entity, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Window,
};

use crate::api;
use crate::pages::{self, NavPage};
use crate::prefs;
use crate::theme::ActiveAz;
use crate::ui::overlay::Confirm;

pub struct PendingConfirm {
    pub confirm: Confirm,
    pub on_confirm: Box<dyn Fn(&mut AppState, &mut Window, &mut Context<AppState>)>,
}

pub struct AppState {
    pub focus: FocusHandle,
    pub nav_page: NavPage,
    pub hosts: Vec<Host>,
    pub groups: Vec<HostGroup>,
    pub keys: Vec<SshKeyRecord>,
    pub snippets: Vec<Snippet>,
    pub accounts: Vec<AccountRecord>,
    pub active_account: Option<AccountRecord>,
    pub sync_status: Option<api::SyncStatus>,
    pub onboarded: Option<bool>,
    pub status_message: SharedString,
    pub pending_confirm: Option<PendingConfirm>,
    pub pages: pages::Pages,
}

impl AppState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = cx.entity().downgrade();
        let pages = pages::Pages::new(this, window, cx);
        let nav_page = if prefs::show_home() { NavPage::Home } else { NavPage::Hosts };
        let mut state = Self {
            focus: cx.focus_handle(),
            nav_page,
            hosts: Vec::new(),
            groups: Vec::new(),
            keys: Vec::new(),
            snippets: Vec::new(),
            accounts: Vec::new(),
            active_account: None,
            sync_status: None,
            onboarded: None,
            status_message: SharedString::default(),
            pending_confirm: None,
            pages,
        };
        state.refresh_all(cx);
        state
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        self.hosts = api::list_hosts(&core).unwrap_or_default();
        self.groups = api::list_groups(&core).unwrap_or_default();
        self.keys = api::list_keys(&core).unwrap_or_default();
        self.snippets = api::list_snippets(&core).unwrap_or_default();
        self.refresh_accounts(cx);
        self.refresh_sync_status(cx);
        cx.notify();
    }

    pub fn refresh_hosts(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        match api::list_hosts(&core) {
            Ok(hosts) => self.hosts = hosts,
            Err(err) => self.set_status(format!("Could not load hosts: {err}"), cx),
        }
        cx.notify();
    }

    pub fn refresh_groups(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(groups) = api::list_groups(&core) {
            self.groups = groups;
        }
        cx.notify();
    }

    pub fn refresh_keys(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(keys) = api::list_keys(&core) {
            self.keys = keys;
        }
        cx.notify();
    }

    pub fn refresh_snippets(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(snippets) = api::list_snippets(&core) {
            self.snippets = snippets;
        }
        cx.notify();
    }

    pub fn refresh_accounts(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        self.accounts = api::list_accounts(&core).unwrap_or_default();
        self.active_account = api::active_account(&core).ok().flatten();
        self.onboarded = api::accounts_onboarded(&core).ok();
        cx.notify();
    }

    pub fn refresh_sync_status(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let status = crate::bridge::run(async move { api::sync_status(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(status) = status {
                    this.sync_status = Some(status);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_status(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status_message = message.into();
        cx.notify();
    }

    pub fn navigate(&mut self, page: NavPage, _window: &mut Window, cx: &mut Context<Self>) {
        self.nav_page = page;
        cx.notify();
    }

    pub fn confirm(
        &mut self,
        confirm: Confirm,
        on_confirm: impl Fn(&mut AppState, &mut Window, &mut Context<AppState>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.pending_confirm = Some(PendingConfirm { confirm, on_confirm: Box::new(on_confirm) });
        cx.notify();
    }

    fn render_overlays(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        if let Some(pending) = &self.pending_confirm {
            let weak = cx.entity().downgrade();
            let weak2 = weak.clone();
            out.push(crate::ui::overlay::confirm_dialog(
                &pending.confirm,
                move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(p) = this.pending_confirm.take() {
                            (p.on_confirm)(this, window, cx);
                            this.pending_confirm = Some(p);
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
        out
    }
}

impl Focusable for AppState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AppState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.az().clone();
        let main = self.pages.render_page(self.nav_page, window, cx);
        let overlays = self.render_overlays(window, cx);
        let shell = crate::app::shell::render_shell(self, main.into_any_element(), window, cx);
        div()
                .id("app-root")
                .key_context("Azalea")
                .track_focus(&self.focus)
                .size_full()
                .relative()
                .font_family("Inter")
                .text_color(t.text)
                .bg(t.bg_base)
                .child(shell)
                .children(overlays)
    }
}

impl AppState {
    pub fn has_tabs(&self) -> bool {
        false
    }

    pub fn render_tab_bar(&mut self, _inline: bool, _window: &mut Window, _cx: &mut Context<Self>) -> gpui::AnyElement {
        div().into_any_element()
    }

    pub fn render_side_panel(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        None
    }

    pub fn render_account_switcher(
        &mut self,
        compact: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::components::account_switcher::*;
        use crate::ui::icon::{icon, IconName};
        use crate::ui::style::Tw;
        let t = cx.az().clone();
        let view = SwitcherView { active: self.active_account.as_ref(), sync_status: self.sync_status.as_ref() };
        let needs_auth = view.needs_auth();
        let email = view.display_email();
        let warning = needs_auth.then(|| {
            div()
                .text_color(warning_color())
                .child(icon(IconName::AlertTriangle).size(if compact { 14. } else { 15. }))
        });
        let subtitle: SharedString = if needs_auth {
            if view.auth_disconnected() { "Reconnect".into() } else { "Sign in".into() }
        } else {
            self.active_account
                .as_ref()
                .map(|a| match a.kind {
                    crate::api::AccountKind::Offline => "Local".into(),
                    _ => SharedString::from("Synced"),
                })
                .unwrap_or_else(|| "Local".into())
        };
        let badge = if view.logged_in() {
            self.sync_status.as_ref().and_then(|s| {
                plan_badge(&s.plan, Some(&s.plan_name), Some(&s.role), false, cx)
            })
        } else {
            None
        };
        if compact {
            div()
                .id("account-switcher")
                .flex()
                .items_center()
                .gap_2()
                .rounded_full()
                .py_0p5()
                .pl_0p5()
                .pr_2()
                .hover(move |s| s.bg(t.bg_card_hover))
                .child(user_avatar(email.as_deref(), 28., cx))
                .children(warning)
                .child(match badge {
                    Some(b) => b,
                    None => div()
                        .text_px(11.)
                        .medium()
                        .text_color(if needs_auth { warning_color() } else { t.text_secondary })
                        .child(if needs_auth { subtitle.clone() } else { "Accounts".into() })
                        .into_any_element(),
                })
                .into_any_element()
        } else {
            let title: SharedString = self
                .active_account
                .as_ref()
                .map(|a| a.label.clone().into())
                .unwrap_or_else(|| "Local".into());
            div()
                .id("account-switcher")
                .mb_2()
                .flex()
                .w_full()
                .items_center()
                .gap_2p5()
                .rounded_xl_tw()
                .px_1p5()
                .py_1p5()
                .hover(move |s| s.bg(t.bg_card_hover))
                .child(user_avatar(email.as_deref(), 34., cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(gpui::px(6.75))
                                .child(div().truncate().text_xs_tw().medium().text_color(t.text).child(title))
                                .children(warning),
                        )
                        .child(div().mt_1().flex().items_center().gap(gpui::px(6.75)).child(match badge {
                            Some(b) => b,
                            None => div()
                                .truncate()
                                .text_px(10.)
                                .semibold()
                                .text_color(if needs_auth { warning_color() } else { t.text_muted })
                                .child(subtitle)
                                .into_any_element(),
                        })),
                )
                .child(
                    div()
                        .text_color(t.text_muted)
                        
                        .child(icon(IconName::ChevronDown).size(14.)),
                )
                .into_any_element()
        }
    }
}
