//! "Share session": a link to watch this terminal live in any browser,
//! optionally letting the other person type. End-to-end encrypted through
//! the account's Azalea server (see azalea_core::share).

use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context, SharedString, Window};

use super::popovers::{panel, save_button};
use crate::api::{self, share_core};
use crate::app::AppState;
use crate::bridge;
use crate::terminal::share_tap;
use crate::theme::ActiveAz;
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

pub struct LiveShare {
    pub link: String,
    pub control: bool,
    pub viewers: usize,
    pub status: SharedString,
}

#[derive(Default)]
pub struct ShareUi {
    pub open: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// The choice before starting.
    pub allow_typing: bool,
    pub copied: bool,
}

impl AppState {
    pub fn is_shared(&self, tab_id: &str) -> bool {
        self.live_shares.contains_key(tab_id)
    }

    pub fn toggle_share_popover(&mut self, cx: &mut Context<Self>) {
        self.snippets_open = false;
        self.forwards_open = false;
        self.tmux_open = false;
        self.containers_open = false;
        self.services_open = false;
        self.share_ui.open = !self.share_ui.open;
        self.share_ui.error = None;
        self.share_ui.copied = false;
        cx.notify();
    }

    fn start_share(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        if self.share_ui.busy || self.is_shared(&tab.id) {
            return;
        }
        self.share_ui.busy = true;
        self.share_ui.error = None;
        cx.notify();
        let control = self.share_ui.allow_typing;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let created = bridge::run(async move { api::share_create(&core).await }).await;
            let created = match created {
                Ok(c) => c,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| {
                        this.share_ui.busy = false;
                        this.share_ui.error = Some(e);
                        cx.notify();
                    });
                    return;
                }
            };
            let (out_tx, out_rx) = tokio::sync::mpsc::channel(1024);
            let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let link = created.link.clone();
            let key = created.key.clone();
            let sid = tab.id.clone();
            let _ = this.update(cx, |this, cx| {
                this.share_ui.busy = false;
                share_tap::start(&sid, key, out_tx, tab.title.clone(), control);
                this.live_shares.insert(
                    sid.clone(),
                    LiveShare {
                        link: link.clone(),
                        control,
                        viewers: 0,
                        status: "Connecting…".into(),
                    },
                );
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                this.share_ui.copied = true;
                this.set_status("Share link copied: send it to whoever should watch", cx);
                cx.notify();
            });
            // The stream runs on the backend; events come back here.
            bridge::spawn_detached(share_core::run_host(created, out_rx, ev_tx));
            while let Some(event) = ev_rx.recv().await {
                let done = matches!(event, share_core::Event::Ended);
                let alive = this.update(cx, |this, cx| {
                    this.on_share_event(&sid, event, cx);
                });
                if done || alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_share_event(&mut self, sid: &str, event: share_core::Event, cx: &mut Context<Self>) {
        use share_core::Event;
        match event {
            Event::Connected => {
                if let Some(s) = self.live_shares.get_mut(sid) {
                    s.status = "Live".into();
                }
            }
            Event::Viewers { count, joined } => {
                let before = self.live_shares.get(sid).map(|s| s.viewers).unwrap_or(0);
                if let Some(s) = self.live_shares.get_mut(sid) {
                    s.viewers = count;
                }
                if joined {
                    share_tap::send_full(sid);
                    if count > before {
                        self.set_status(
                            format!(
                                "Someone is watching your terminal ({count} viewer{})",
                                if count == 1 { "" } else { "s" }
                            ),
                            cx,
                        );
                    }
                }
            }
            Event::Input(data) => {
                // Typing is allowed only while the host says so.
                if share_tap::allows_input(sid) {
                    match self.terminal_views.get(sid).cloned() {
                        Some(view) => view.update(cx, |v, cx| v.type_from_viewer(&data, cx)),
                        None => crate::terminal::write_raw(sid, &data, cx),
                    }
                }
            }
            Event::Reconnecting(_) => {
                if let Some(s) = self.live_shares.get_mut(sid) {
                    s.status = "Reconnecting…".into();
                }
            }
            Event::Ended => {
                share_tap::stop(sid);
                if self.live_shares.remove(sid).is_some() {
                    self.set_status("Stopped sharing", cx);
                }
            }
        }
        cx.notify();
    }

    pub fn stop_share(&mut self, sid: &str, cx: &mut Context<Self>) {
        share_tap::stop(sid);
        if let Some(s) = self.live_shares.get_mut(sid) {
            s.status = "Stopping…".into();
        }
        cx.notify();
    }

    fn set_share_control(&mut self, sid: &str, control: bool, cx: &mut Context<Self>) {
        if let Some(s) = self.live_shares.get_mut(sid) {
            s.control = control;
        }
        share_tap::set_control(sid, control);
        cx.notify();
    }

    pub(super) fn render_share_popover(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.active_tab().cloned()?;
        if !(self.viewing_terminal && self.share_ui.open) {
            return None;
        }
        let t = cx.az().clone();
        let sid = tab.id.clone();
        let live = self.live_shares.get(&sid);
        let mut p = panel("share-popover", 22., cx).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(t.border_subtle)
                .px_3()
                .py_2()
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child("Share session"),
                )
                .child(
                    div()
                        .id("share-close")
                        .rounded_md_tw()
                        .p(r(0.375))
                        .cursor_pointer()
                        .text_color(t.text_muted)
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.share_ui.open = false;
                            cx.notify();
                        }))
                        .child(icon(IconName::X).size(15.)),
                ),
        );
        let text = |s: String| div().text_xs_tw().text_color(t.text_muted).child(s);
        let mut body = div().flex().flex_col().gap(r(0.625)).px_3().py(r(0.75));
        let toggle_row = |id: &'static str, on: bool, label: &'static str, hint: &'static str| {
            div()
                .id(id)
                .flex()
                .items_start()
                .gap_2()
                .cursor_pointer()
                .child(
                    div()
                        .mt(r(0.125))
                        .flex_none()
                        .size(r(0.875))
                        .rounded(r(0.25))
                        .border_1()
                        .border_color(if on { t.accent } else { t.border })
                        .bg(if on {
                            t.accent
                        } else {
                            gpui::transparent_black()
                        })
                        .text_color(t.accent_fg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |d| d.child(icon(IconName::Check).size(10.))),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_xs_tw().medium().text_color(t.text).child(label))
                        .child(div().text_xs_tw().text_color(t.text_muted).child(hint)),
                )
        };
        match live {
            None => {
                body = body
                    .child(text(
                        "Anyone with the link can watch this terminal live in their browser. It's end-to-end encrypted: the key is in the link, your server only passes scrambled bytes along."
                            .into(),
                    ))
                    .child(
                        toggle_row(
                            "share-allow-typing",
                            self.share_ui.allow_typing,
                            "Let them type",
                            "Their keystrokes go to this shell. Only for people you trust.",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.share_ui.allow_typing = !this.share_ui.allow_typing;
                            cx.notify();
                        })),
                    );
                if let Some(err) = self.share_ui.error.clone() {
                    body = body.child(div().text_xs_tw().text_color(t.danger).child(err));
                }
                body = body.child(
                    save_button(
                        "share-start",
                        if self.share_ui.busy {
                            "Starting…"
                        } else {
                            "Start sharing and copy link"
                        },
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.start_share(cx))),
                );
            }
            Some(live) => {
                let link = live.link.clone();
                let control = live.control;
                let viewers = live.viewers;
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(r(0.5)).rounded_full().bg(
                                if live.status.as_ref() == "Live" {
                                    t.host_green
                                } else {
                                    t.text_muted
                                },
                            ))
                            .child(
                                div()
                                    .text_xs_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(live.status.clone()),
                            )
                            .child(text(match viewers {
                                0 => "· nobody watching yet".into(),
                                1 => "· 1 viewer".into(),
                                n => format!("· {n} viewers"),
                            })),
                    )
                    .child(
                        div()
                            .id("share-link")
                            .rounded_md_tw()
                            .border_1()
                            .border_color(t.border_subtle)
                            .bg(t.bg_base)
                            .px_2()
                            .py_1()
                            .text_xs_tw()
                            .mono()
                            .text_color(t.text_secondary)
                            .truncate()
                            .cursor_pointer()
                            .tooltip(crate::ui::tooltip::text("Copy link"))
                            .on_click(cx.listener({
                                let link = link.clone();
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                    this.share_ui.copied = true;
                                    cx.notify();
                                }
                            }))
                            .child(link.clone()),
                    )
                    .child(text(if self.share_ui.copied {
                        "Copied. The part after # is the key: send the whole link.".into()
                    } else {
                        "Click the link to copy it. The part after # is the key.".into()
                    }))
                    .child(
                        toggle_row(
                            "share-control",
                            control,
                            "Let them type",
                            "Change it any time; it applies at once.",
                        )
                        .on_click(cx.listener({
                            let sid = sid.clone();
                            move |this, _, _, cx| this.set_share_control(&sid, !control, cx)
                        })),
                    )
                    .child(
                        div()
                            .id("share-stop")
                            .flex()
                            .justify_center()
                            .rounded_md_tw()
                            .px_2()
                            .py_1()
                            .text_xs_tw()
                            .medium()
                            .cursor_pointer()
                            .text_color(t.danger)
                            .border_1()
                            .border_color(t.border_subtle)
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .on_click(cx.listener({
                                let sid = sid.clone();
                                move |this, _, _, cx| this.stop_share(&sid, cx)
                            }))
                            .child("Stop sharing"),
                    );
            }
        }
        p = p.child(body);
        Some(p.into_any_element())
    }
}
