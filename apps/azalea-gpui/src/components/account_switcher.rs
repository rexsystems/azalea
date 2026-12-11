//! AccountSwitcher.tsx: the profile button and its menu.

use gpui::{div, prelude::*, px, AnyElement, App, IntoElement, SharedString};

use crate::api::{AccountKind, AccountRecord, SyncStatus};
use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::Tw;

pub fn is_personal_cloud(kind: &AccountKind) -> bool {
    kind.is_personal_cloud()
}

pub fn email_initials(email: &str) -> String {
    let local = email.trim().split('@').next().unwrap_or("");
    let cleaned: String = local.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    match cleaned.chars().count() {
        0 => "AZ".into(),
        1 => format!("{cleaned}{cleaned}").to_uppercase(),
        _ => cleaned.chars().take(2).collect::<String>().to_uppercase(),
    }
}

/// `<UserAvatar>` (initials; Gravatar images when enabled come later).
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
        .text_size(px(font))
        .bg(t.accent_muted)
        .text_color(t.accent)
        .border_1()
        .border_color(t.border_subtle);
    el = match email.map(str::trim).filter(|e| !e.is_empty()) {
        Some(email) => el.child(email_initials(email)),
        None => el.child(icon(IconName::User).size((size * 0.48).round()).stroke(1.75)),
    };
    el.into_any_element()
}

/// `<PlanBadge>`.
pub fn plan_badge(plan: &str, plan_name: Option<&str>, role: Option<&str>, md: bool, cx: &App) -> Option<AnyElement> {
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
    let color = if is_admin { t.danger } else if is_pro { t.accent } else { t.text_muted };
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

pub fn label(text: impl Into<SharedString>) -> SharedString {
    text.into()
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
        let view = SwitcherView { active: self.active_account.as_ref(), sync_status: self.sync_status.as_ref() };
        let needs_auth = view.needs_auth();
        let disconnected = view.auth_disconnected();
        let logged_in = view.logged_in();
        let email = view.display_email();
        let title: SharedString = match &email {
            Some(e) => crate::util::mask_email(e).into(),
            None => self.active_account.as_ref().map(|a| a.label.clone()).unwrap_or_else(|| "Local".into()).into(),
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
                .tooltip(crate::ui::tooltip::text(if disconnected { "Account disconnected" } else { "Not signed in" }))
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
        let toggle = cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
            this.account_panel_open = !this.account_panel_open;
            cx.notify();
        });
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
                .on_click(toggle)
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
                                .child(div().truncate().text_xs_tw().medium().text_color(t.text).child(title))
                                .children(warning),
                        )
                        .child(div().mt_1().flex().items_center().gap_1p5().child(match badge {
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
                        .child(icon(if open { IconName::ChevronUp } else { IconName::ChevronDown }).size(14.)),
                )
                .into_any_element()
        }
    }
}
