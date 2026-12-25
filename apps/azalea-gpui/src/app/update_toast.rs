//! The card in the bottom right corner that offers a new version. Azalea looks
//! for one once, when it starts, and says nothing when there is none. The
//! download and what went wrong with it show here too, also when the install
//! was started from Settings.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, relative, Animation, AnimationExt, AnyElement, Context, SharedString,
};

use crate::app::{AppState, TabStatus};
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, mask, IconName};
use crate::ui::overlay::{shadow_xl, Confirm};
use crate::ui::r;
use crate::ui::style::Tw;
use crate::updater::{self, PendingUpdate, Progress, UpdateCheck};

/// Lets the window settle before the card slides in.
const START_DELAY: Duration = Duration::from_millis(1500);

enum Phase {
    Offered,
    Installing(Arc<Progress>),
    Failed(SharedString),
}

pub struct UpdateToast {
    update: PendingUpdate,
    phase: Phase,
}

fn open_sessions_message(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some(
            "Azalea restarts to update. The open terminal comes back with its text, but what runs in it stops."
                .into(),
        ),
        n => Some(format!(
            "Azalea restarts to update. The {n} open terminals come back with their text, but what runs in them stops."
        )),
    }
}

/// "12 of 36 MB", or what has arrived when the size isn't known.
fn download_label(done: u64, total: u64) -> String {
    let mb = |bytes: u64| bytes / 1_000_000;
    if total == 0 {
        format!("{} MB", mb(done))
    } else {
        format!("{} of {} MB", mb(done), mb(total))
    }
}

impl AppState {
    /// The one check at startup. A failed one stays quiet: Settings → About
    /// has a button that says what is wrong.
    pub(super) fn check_update_at_start(&mut self, cx: &mut Context<Self>) {
        if !updater::supported() || !updater::can_install() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_DELAY).await;
            let UpdateCheck::Available(update) = bridge::run(updater::check()).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.update_toast.is_none() {
                    this.update_toast = Some(UpdateToast {
                        update,
                        phase: Phase::Offered,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn update_installing(&self) -> bool {
        matches!(
            &self.update_toast,
            Some(UpdateToast {
                phase: Phase::Installing(_),
                ..
            })
        )
    }

    /// Takes the offer away, but not an install that is already running.
    pub fn dismiss_update(&mut self, cx: &mut Context<Self>) {
        if !self.update_installing() {
            self.update_toast = None;
            cx.notify();
        }
    }

    /// Installs and restarts, after a question when that would end sessions.
    pub fn request_update_install(&mut self, update: PendingUpdate, cx: &mut Context<Self>) {
        let open = self
            .tabs
            .iter()
            .filter(|t| matches!(t.status, TabStatus::Connected | TabStatus::Reconnecting))
            .count();
        match open_sessions_message(open) {
            Some(message) => self.confirm(
                Confirm::new("Update and restart?", message).confirm_label("Update"),
                move |this, _, cx| this.install_update(update.clone(), cx),
                cx,
            ),
            None => self.install_update(update, cx),
        }
    }

    fn install_update(&mut self, update: PendingUpdate, cx: &mut Context<Self>) {
        if self.update_installing() {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.update_toast = Some(UpdateToast {
            update: update.clone(),
            phase: Phase::Installing(progress.clone()),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut result = bridge::run(updater::download_and_install(update, progress)).await;
            if result.is_ok() {
                // The tabs and their text come back in the new version.
                let _ = this.update(cx, |this, _| this.keep_tabs_for_restart());
                result = cx.update(|cx| {
                    crate::app::before_quit(cx);
                    updater::relaunch()
                });
            }
            let _ = this.update(cx, |this, cx| {
                if let (Err(err), Some(toast)) = (result, &mut this.update_toast) {
                    let message = if err == updater::NETWORK_ERROR {
                        updater::format_error(&err)
                    } else {
                        err
                    };
                    toast.phase = Phase::Failed(message.into());
                    cx.notify();
                }
            });
        })
        .detach();
        // Moves the progress bar.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let running = this.update(cx, |this, cx| {
                cx.notify();
                this.update_installing()
            });
            if !matches!(running, Ok(true)) {
                return;
            }
        })
        .detach();
    }

    pub(super) fn render_update_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let toast = self.update_toast.as_ref()?;
        // An offer never covers a terminal; it waits on the other pages.
        if self.viewing_terminal && matches!(toast.phase, Phase::Offered) {
            return None;
        }
        let t = cx.az().clone();
        let version = &toast.update.version;
        let line = |text: SharedString| {
            div()
                .mt_1()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(text)
        };
        let notes = {
            let url = updater::release_url(version);
            move |label: &'static str| {
                let url = url.clone();
                button("update-toast-notes")
                    .secondary()
                    .sm()
                    .label(label)
                    .on_click(move |_, _, cx| cx.open_url(&url))
            }
        };
        let install = |label: &'static str, cx: &mut Context<Self>| {
            let update = toast.update.clone();
            button("update-toast-install").sm().label(label).on_click(
                cx.listener(move |this, _, _, cx| this.request_update_install(update.clone(), cx)),
            )
        };
        let actions = || div().mt_3().flex().gap_2();

        let (title, body): (&str, Vec<AnyElement>) = match &toast.phase {
            Phase::Offered => (
                "Update available",
                vec![
                    line(format!("Azalea {version}. You have {}.", crate::APP_VERSION).into())
                        .into_any_element(),
                    actions()
                        .child(install("Update", cx))
                        .child(notes("What's new"))
                        .into_any_element(),
                ],
            ),
            Phase::Installing(progress) => {
                let (done, total) = progress.get();
                let downloaded = total > 0 && done >= total;
                let share = if total == 0 {
                    0.
                } else {
                    (done as f32 / total as f32).min(1.)
                };
                let text = if downloaded {
                    "Installing. Azalea restarts when it's done.".to_string()
                } else {
                    format!("Downloading, {}", download_label(done, total))
                };
                (
                    "Updating Azalea",
                    vec![
                        line(text.into()).into_any_element(),
                        div()
                            .mt_3()
                            .h(px(4.))
                            .w_full()
                            .rounded_full()
                            .overflow_hidden()
                            .bg(t.bg_card_hover)
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(share))
                                    .rounded_full()
                                    .bg(t.accent),
                            )
                            .into_any_element(),
                    ],
                )
            }
            Phase::Failed(error) => (
                "The update didn't install",
                vec![
                    line(error.clone()).text_color(t.danger).into_any_element(),
                    actions()
                        .child(install("Try again", cx))
                        .child(notes("Download page"))
                        .into_any_element(),
                ],
            ),
        };

        let card = div()
            .id("update-toast")
            .occlude()
            .flex()
            .gap_3()
            .w(r(21.))
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border)
            .bg(t.bg_panel)
            .shadow(shadow_xl(cx))
            .p_4()
            .child(
                div()
                    .flex_none()
                    .pt(px(1.))
                    .child(mask("icons/logo-mono.svg", 20.).text_color(t.accent)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(title.to_string()),
                    )
                    .children(body),
            )
            .when(!self.update_installing(), |d| {
                d.child(
                    div()
                        .id("update-toast-close")
                        .flex_none()
                        .size_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md_tw()
                        .text_color(t.text_muted)
                        .hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
                        .tooltip(crate::ui::tooltip::text("Not now"))
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_update(cx)))
                        .child(icon(IconName::X).size(14.)),
                )
            });
        // Above the status bar, and beside the host drawer so its buttons stay
        // in reach.
        let right = if self.show_host_drawer() { 29. } else { 1. };
        Some(
            div()
                .absolute()
                .right(r(right))
                .bottom(r(3.))
                .child(card)
                .with_animation(
                    "update-toast-in",
                    Animation::new(Duration::from_millis(220))
                        .with_easing(|x| 1. - (1. - x) * (1. - x)),
                    |d, delta| d.opacity(delta).bottom(r(2. + delta)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(download_label(12_400_000, 0), "12 MB");
        assert_eq!(download_label(12_400_000, 37_700_000), "12 of 37 MB");
        assert_eq!(open_sessions_message(0), None);
        assert!(open_sessions_message(3).unwrap().contains("3 open"));
    }
}
