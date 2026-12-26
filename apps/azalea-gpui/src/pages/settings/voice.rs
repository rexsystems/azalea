//! VoiceSettingsSection.tsx: the Voice tab's setup row.

use std::future::Future;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, Animation, AnimationExt, AnyElement, Context, IntoElement, Window,
};

use crate::api::{self, VoicePrefsView, VoiceStatus};
use crate::app::AppState;
use crate::bridge::{self, Listen};
use crate::theme::ActiveAz;
use crate::ui::controls::{button, setting_toggle};
use crate::ui::select::{opt, select};
use crate::ui::style::Tw;

const ACTIVE_PHASES: [&str; 5] = [
    "listening",
    "recognizing",
    "thinking",
    "speaking",
    "starting",
];

#[derive(Default)]
pub struct VoiceUi {
    mounted: bool,
    status: Option<VoiceStatus>,
    busy: bool,
    error: Option<String>,
    listener: Option<Listen>,
}

fn clean_error(err: String) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or(err)
}

impl AppState {
    fn voice_section_mounted(&mut self, cx: &mut Context<Self>) {
        if self.pages.settings.voice.mounted {
            return;
        }
        self.pages.settings.voice.mounted = true;
        let core = bridge::core(cx);
        match api::voice_status(&core) {
            Ok(status) => self.pages.settings.voice.status = Some(status),
            Err(err) => self.pages.settings.voice.error = Some(err),
        }
        let weak = cx.entity().downgrade();
        self.pages.settings.voice.listener =
            Some(bridge::listen("azalea-voice-status", move |payload, cx| {
                let Some(next) = api::voice_status_from(payload) else {
                    return;
                };
                let _ = weak.update(cx, |this, cx| {
                    let ui = &mut this.pages.settings.voice;
                    // Drop our own copy of an error the backend already shows.
                    if next.phase != "error" || ui.error.as_deref() == Some(next.message.as_str()) {
                        ui.error = None;
                    }
                    ui.status = Some(next);
                    cx.notify();
                });
            }));
    }

    /// `run(action)`: busy while the action runs, its error shown below.
    fn voice_run<F, Fut>(&mut self, action: F, cx: &mut Context<Self>)
    where
        F: FnOnce(azalea_core::host::AppHandle) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Option<VoiceStatus>, String>> + Send + 'static,
    {
        let ui = &mut self.pages.settings.voice;
        ui.busy = true;
        ui.error = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { action(core).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.voice;
                match result {
                    Ok(Some(status)) => ui.status = Some(status),
                    Ok(None) => {}
                    Err(err) => ui.error = Some(clean_error(err)),
                }
                ui.busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn voice_save(&mut self, patch: impl FnOnce(&mut VoicePrefsView), cx: &mut Context<Self>) {
        let ui = &self.pages.settings.voice;
        let Some(status) = ui.status.as_ref() else {
            return;
        };
        if ui.busy {
            return;
        }
        let mut prefs = status.preferences.clone();
        patch(&mut prefs);
        self.voice_run(
            move |core| async move { api::voice_set_preferences(&core, prefs).await.map(Some) },
            cx,
        );
    }
}

pub(super) fn render(
    state: &mut AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    state.voice_section_mounted(cx);
    let t = cx.az().clone();
    let ui = &state.pages.settings.voice;
    let Some(status) = ui.status.clone() else {
        return div()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child(
                ui.error
                    .clone()
                    .unwrap_or_else(|| "Loading voice settings…".into()),
            )
            .into_any_element();
    };
    let busy = ui.busy;
    let controls_disabled = busy || status.phase == "downloading";
    let status_active = ACTIVE_PHASES.contains(&status.phase.as_str());
    let is_error = status.phase == "error";
    let alert = ui
        .error
        .clone()
        .or(status.reply_error.clone())
        .or(if is_error {
            Some(status.message.clone())
        } else {
            None
        });
    let show_status = !status.message.is_empty() && !is_error && alert.is_none();
    let prefs = status.preferences.clone();

    let mut out = div().flex().flex_col().gap_4();
    if let Some(alert) = alert {
        out = out.child(div().text_sm_tw().text_color(t.danger).child(alert));
    }
    if show_status {
        let color = if status_active { t.text } else { t.text_muted };
        let dot = div().size(px(8.)).rounded_full().bg(color);
        let dot = if status_active {
            dot.with_animation(
                "voice-status-dot",
                Animation::new(Duration::from_millis(1400)).repeat(),
                |d, x| {
                    // voice-status-pulse: 0.45 → 1 → 0.45, ease-in-out.
                    let k = 1. - (2. * x - 1.).abs();
                    let k = k * k * (3. - 2. * k);
                    d.opacity(0.45 + 0.55 * k)
                },
            )
            .into_any_element()
        } else {
            dot.opacity(0.45).into_any_element()
        };
        out = out.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .size(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dot),
                )
                .child(
                    div()
                        .text_sm_tw()
                        .text_color(t.text_muted)
                        .child(status.message.clone()),
                ),
        );
    }

    if !status.model_ready {
        let label = if status.phase == "downloading" && status.download_percent > 0 {
            format!("Downloading speech {}%…", status.download_percent)
        } else {
            "Download speech model".into()
        };
        out = out.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm_tw().text_color(t.text_muted).child(
                    "Download the local multilingual recognition model (~60 MB) once. No API key is needed.",
                ))
                .child(div().flex().child(button("settings-voice-download-model").disabled(controls_disabled).label(label).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.voice_run(|core| async move { api::voice_download_model(&core).await.map(Some) }, cx)
                    }),
                ))),
        );
    }
    if !status.tts_ready {
        let label = if status.phase == "downloading" && status.tts_download_percent > 0 {
            format!("Downloading Piper {}%…", status.tts_download_percent)
        } else {
            "Download Piper voice".into()
        };
        out = out.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm_tw().text_color(t.text_muted).child(
                    "Optional Piper download for spoken replies (~90 MB). Without it, Azalea uses system speech.",
                ))
                .child(div().flex().child(button("settings-voice-download-tts").disabled(controls_disabled).label(label).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.voice_run(|core| async move { api::voice_download_tts(&core).await.map(Some) }, cx)
                    }),
                ))),
        );
    }

    let dim = |d: gpui::Div| if controls_disabled { d.opacity(0.6) } else { d };
    let view = cx.entity();
    let model_ready = status.model_ready;
    out = out.child(dim(div()).child(
        setting_toggle("settings-voice-enabled", "Enable voice assistant", prefs.enabled)
            .description("Off by default. Listens on the system microphone for Hey Azalea. Audio stays on this computer.")
            .disabled(controls_disabled)
            .on_change({
                let view = view.clone();
                move |enabled, _, cx| {
                    view.update(cx, |this, cx| {
                        if enabled && !model_ready {
                            this.pages.settings.voice.error = Some("Download the speech model first.".into());
                            cx.notify();
                        } else {
                            this.voice_save(|p| p.enabled = enabled, cx);
                        }
                    })
                }
            }),
    ));

    let toggle = |id: &'static str,
                  label: &'static str,
                  desc: &'static str,
                  checked: bool,
                  set: fn(&mut VoicePrefsView, bool)| {
        let view = view.clone();
        setting_toggle(id, label, checked)
            .description(desc)
            .disabled(controls_disabled)
            .on_change(move |on, _, cx| {
                view.update(cx, |this, cx| this.voice_save(|p| set(p, on), cx))
            })
    };
    let mut group = dim(div().flex().flex_col().gap_3()).child(toggle(
        "settings-voice-tray",
        "Keep listening in the tray",
        "When voice is on, closing the window keeps listening. Separate from Settings → Appearance → Close to system tray.",
        prefs.keep_in_tray,
        |p, on| p.keep_in_tray = on,
    ));
    if !status.tray_available {
        group = group.child(div().text_xs_tw().text_color(t.text_muted).child(
            "The system tray is unavailable in this desktop session. Closing the window will quit Azalea.",
        ));
    }
    group = group
        .child(toggle(
            "settings-voice-replies",
            "Voice replies",
            "Speaks results with Piper when downloaded, otherwise system speech.",
            prefs.voice_replies,
            |p, on| p.voice_replies = on,
        ))
        .child(toggle(
            "settings-voice-wol",
            "Wake saved servers by voice",
            "Sends Wake-on-LAN to hosts that have a MAC address in the active account.",
            prefs.allow_wake_on_lan,
            |p, on| p.allow_wake_on_lan = on,
        ));
    out = out.child(group);

    out = out
        .child(
            select(
                "settings-voice-language",
                prefs.language.clone(),
                vec![opt("auto", "Automatic"), opt("en", "English"), opt("ro", "Română (experimental)")],
            )
            .label("Recognition language")
            .disabled(controls_disabled)
            .on_change({
                let view = view.clone();
                move |v, _, cx| {
                    let v = v.to_string();
                    view.update(cx, |this, cx| this.voice_save(|p| p.language = v, cx))
                }
            }),
        )
        .child(
            select(
                "settings-voice-sensitivity",
                prefs.sensitivity.to_string(),
                vec![opt("0.006", "Quiet speech"), opt("0.012", "Normal"), opt("0.025", "Noisy room")],
            )
            .label("Microphone sensitivity")
            .disabled(controls_disabled)
            .on_change({
                let view = view.clone();
                move |v, _, cx| {
                    // Number("…") of a listed option always parses.
                    let n: f32 = v.parse().unwrap_or(f32::NAN);
                    view.update(cx, |this, cx| this.voice_save(|p| p.sensitivity = n, cx))
                }
            }),
        )
        .child(div().text_xs_tw().text_color(t.text_muted).child(
            "Pick the language you speak for short commands. If a saved name is misheard, repeat it. Ambiguous names never wake a server.",
        ));
    if let Some(mic) = status.microphone.clone() {
        out = out.child(
            div()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(format!("Microphone: {mic}")),
        );
    }
    if !status.speech_available {
        out = out.child(div().text_sm_tw().text_color(t.text_muted).child(
            "Download Piper for spoken replies, or install espeak-ng on Linux. Recognition and Wake-on-LAN still work.",
        ));
    }
    out = out.child(
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button("settings-voice-test")
                    .secondary()
                    .disabled(controls_disabled || !status.speech_available)
                    .label("Test voice reply")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.voice_run(
                            |core| async move { api::voice_test_reply(&core).await.map(|_| None) },
                            cx,
                        )
                    })),
            )
            .child(
                button("settings-voice-restart")
                    .secondary()
                    .disabled(controls_disabled || !prefs.enabled)
                    .label("Restart listening")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.voice_run(
                            |core| async move { api::voice_restart(&core).await.map(Some) },
                            cx,
                        )
                    })),
            ),
    );
    out = out.child(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs_tw()
            .text_color(t.text_muted)
            .child("“Hey Azalea, wake up server [saved host name]”")
            .child("“Hei Azalea, pornește serverul [numele salvat]”")
            .child("“Hey Azalea, open Azalea” · “Hey Azalea, status”")
            .child(
                "“Hey Azalea, ask AI [question]” (answers with the provider from Settings → AI)",
            ),
    );
    if let Some(cmd) = status.last_command.clone() {
        out = out.child(
            div()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .p_3()
                .text_sm_tw()
                .child(div().text_color(t.text_muted).child(cmd))
                .child(
                    div()
                        .mt_1()
                        .text_color(t.text)
                        .child(status.last_reply.clone().unwrap_or_default()),
                ),
        );
    }
    out.into_any_element()
}
