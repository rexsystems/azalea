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
