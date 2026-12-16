//! UpdateSection.tsx (embedded in Settings > About).

use gpui::{div, prelude::*, AnyElement, Context, Window};

use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, IconName};
use crate::ui::select::{opt, select};
use crate::ui::style::{r, Tw};
use crate::updater::{self, Channel, UpdateCheck};

#[derive(Default)]
pub struct UpdateUi {
    busy: bool,
    status: Option<String>,
    error: Option<String>,
    pending_version: Option<String>,
    pending: Option<updater::PendingUpdate>,
    generation: u64,
}

impl AppState {
    /// The section mounts with the About tab and checks quietly.
    pub(super) fn update_section_mounted(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.update;
        *ui = UpdateUi {
            generation: ui.generation + 1,
            ..Default::default()
        };
        if updater::supported() {
            self.update_run_check(true, cx);
        }
    }

    fn update_run_check(&mut self, silent: bool, cx: &mut Context<Self>) {
        if !updater::supported() {
            return;
        }
        let ui = &mut self.pages.settings.update;
        ui.busy = true;
        if !silent {
            ui.error = None;
            ui.status = Some("Checking for updates…".into());
            ui.pending_version = None;
            ui.pending = None;
        }
        let generation = ui.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(updater::check()).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.update;
                if ui.generation != generation {
                    return;
                }
                match result {
                    UpdateCheck::Unavailable { message } => {
                        if !silent {
                            ui.error = Some(message);
                            ui.status = None;
                        }
                    }
                    UpdateCheck::Current => {
                        if !silent {
                            ui.status = Some("You're on the latest version.".into());
                        }
                    }
                    UpdateCheck::Available(update) => {
                        ui.status = Some(format!("Azalea {} is available.", update.version));
                        ui.pending_version = Some(update.version.clone());
                        ui.pending = Some(update);
                    }
                }
                ui.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Checks again at once: the two channels rarely offer the same build.
    fn update_set_channel(&mut self, channel: Channel, cx: &mut Context<Self>) {
        if updater::channel() == channel {
            return;
        }
        updater::set_channel(channel);
        let ui = &mut self.pages.settings.update;
        *ui = UpdateUi {
            generation: ui.generation + 1,
            ..Default::default()
        };
        self.update_run_check(false, cx);
        cx.notify();
    }

    fn update_install(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.update;
        let (Some(update), Some(_)) = (ui.pending.clone(), ui.pending_version.as_ref()) else {
            return;
        };
        ui.busy = true;
        ui.error = None;
        ui.status = Some("Downloading update…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            // On success the app restarts into the new version.
            let result = bridge::run(updater::download_and_install(update)).await;
            if let Err(err) = result {
                let _ = this.update(cx, |this, cx| {
                    let ui = &mut this.pages.settings.update;
                    ui.error = Some(err);
                    ui.status = None;
                    ui.busy = false;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub(super) fn render(
    state: &mut AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let ui = &state.pages.settings.update;
    let busy = ui.busy;
    let pending = ui.pending_version.clone();
    let mut buttons = div().flex().flex_wrap().items_center().gap_2().child(
        button("settings-update-check")
            .secondary()
            .disabled(busy)
            .child(if busy && pending.is_none() {
                icon(IconName::Loader2).size(14.).spin().into_any_element()
            } else {
                icon(IconName::RefreshCw).size(14.).into_any_element()
            })
            .label("Check for updates")
            .on_click(cx.listener(|this, _, _, cx| this.update_run_check(false, cx))),
    );
    if let Some(version) = pending {
        buttons = buttons.child(
            button("settings-update-install")
                .disabled(busy)
                .child(if busy {
                    icon(IconName::Loader2).size(14.).spin().into_any_element()
                } else {
                    icon(IconName::Download).size(14.).into_any_element()
                })
                .label(format!("Install {version}"))
                .on_click(cx.listener(|this, _, _, cx| this.update_install(cx))),
        );
    }
    let mut card = div()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .px(r(0.875))
        .py_3()
        .child(buttons)
        .child(
            div().mt_3().child(
                select(
                    "settings-update-channel",
                    updater::channel().as_str(),
                    vec![
                        opt("stable", "Stable"),
                        opt("nightly", "Nightly (every change, less tested)"),
                    ],
                )
                .label("Release channel")
                .disabled(busy)
                .on_change({
                    let view = cx.entity();
                    move |v, _, cx| {
                        let channel = Channel::parse(&v);
                        view.update(cx, |this, cx| this.update_set_channel(channel, cx))
                    }
                }),
            ),
        );
    if let Some(status) = ui.status.clone() {
        card = card.child(
            div()
                .mt_3()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(status),
        );
    }
    if let Some(error) = ui.error.clone() {
        card = card.child(div().mt_3().text_xs_tw().text_color(t.danger).child(error));
    }
    card.into_any_element()
}
