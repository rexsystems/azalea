//! Split view handlers from App.tsx: splitActiveTab, openSplitSession,
//! splitWithExistingTab, splitSessionOptions and the "Split terminal" picker.

use std::rc::Rc;

use gpui::{AnyElement, Context, SharedString, Window};

use crate::api::{self, Host};
use crate::app::sessions::{DEFAULT_COLS, DEFAULT_ROWS};
use crate::app::{AppState, TabSession, TabStatus};
use crate::bridge;
use crate::ui::select_host::{select_host_dialog, OpenSessionOption, SelectHostProps};

impl AppState {
    /// splitActiveTab: unsplit, or pick what goes beside the active tab.
    pub fn split_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        if let Some(mate) = tab.split_with_id.clone() {
            // Already split: unsplit (keep both tabs open).
            for t in self.tabs.iter_mut() {
                if t.id == tab.id || t.id == mate {
                    t.split_with_id = None;
                }
            }
            self.split_ratio = 0.5;
            self.focus_active_terminal(cx);
            cx.notify();
            return;
        }
        self.split_picker_open = true;
        cx.notify();
    }

    /// splitSessionOptions: the other open tabs the active one can pair with.
    pub fn split_session_options(&self) -> Vec<OpenSessionOption> {
        let active = self.active_tab_id.as_deref();
        self.tabs
            .iter()
            .filter(|t| !t.popped_out && Some(t.id.as_str()) != active)
            .map(|t| {
                let local = api::is_local_session(&t.id);
                OpenSessionOption {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    subtitle: if local {
                        "Local terminal".into()
                    } else {
                        format!("{}@{}:{}", t.username, t.hostname, t.port)
                    },
                    local,
                }
            })
            .collect()
    }

    /// openSplitSession: connect to `host` in a new tab shown beside the
    /// active one.
    pub fn open_split_session(&mut self, host: Host, cx: &mut Context<Self>) {
        let Some(anchor_id) = self.active_tab_id.clone() else {
            return;
        };
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut target = host.clone();
            if Self::host_needs_key(&host) {
                let Some(rx) = this
                    .update(cx, |this, cx| this.pick_key_for_host(host.clone(), cx))
                    .ok()
                    .flatten()
                else {
                    return;
                };
                let Some(key_id) = rx.await.ok().flatten() else {
                    return;
                };
                let updated = api::update_host(
                    &core,
                    host.id.clone(),
                    api::UpdateHostInput {
                        auth_type: Some("key".into()),
                        key_id: Some(Some(key_id)),
                        ..Default::default()
                    },
                );
                match updated {
                    Ok(h) => {
                        target = h;
                        let _ = this.update(cx, |this, cx| this.refresh_hosts(cx));
                    }
                    Err(err) => {
                        let _ = this.update(cx, |this, cx| {
                            this.set_status(format!("Split failed: {}", bridge::clean_err(err)), cx)
                        });
                        return;
                    }
                }
            }

            let host_id = target.id.clone();
            let core2 = core.clone();
            let prepared =
                bridge::run(async move { api::prepare_ssh(&core2, host_id).await }).await;
            let session_id = match prepared {
                Ok(id) => id,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.set_status(format!("Split failed: {err}"), cx)
                    });
                    return;
                }
            };
            let linked = this
                .update(cx, |this, cx| {
                    // The anchor may have closed while the key picker was up.
                    let Some(anchor_index) = this.tabs.iter().position(|t| t.id == anchor_id)
                    else {
                        return false;
                    };
                    this.split_ratio = 0.5;
                    // Drop any pair the anchor was already in.
                    for t in this.tabs.iter_mut() {
                        if t.split_with_id.as_deref() == Some(anchor_id.as_str()) {
                            t.split_with_id = None;
                        }
                    }
                    this.tabs[anchor_index].split_with_id = Some(session_id.clone());
                    // Keep the split tab glued to its partner in the tab bar.
                    this.tabs.insert(
                        anchor_index + 1,
                        TabSession {
                            id: session_id.clone(),
                            host_id: target.id.clone(),
                            title: target.name.clone(),
                            hostname: target.hostname.clone(),
                            port: target.port,
                            username: target.username.clone(),
                            status: TabStatus::Connecting,
                            error: None,
                            logs: vec!["Starting session...".into()],
                            had_connected: false,
                            split_with_id: Some(anchor_id.clone()),
                            popped_out: false,
                        },
                    );
                    this.ensure_terminal(&session_id, false, cx);
                    // Like the web pane's mount effect: the new pane takes the
                    // keyboard (and so becomes the active tab).
                    if let Some(view) = this.terminal_views.get(&session_id) {
                        view.update(cx, |view, cx| view.request_focus(cx));
                    }
                    this.after_tabs_changed(cx);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !linked {
                let sid = session_id.clone();
                let _ = bridge::run(async move { api::disconnect_ssh(&core, sid).await }).await;
                return;
            }
            let sid = session_id.clone();
            let core2 = core.clone();
            let started = bridge::run(async move {
                api::start_ssh(&core2, sid, DEFAULT_COLS, DEFAULT_ROWS).await
            })
            .await;
            if let Err(err) = started {
                let _ = this.update(cx, |this, cx| {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == session_id) {
                        tab.status = TabStatus::Error;
                        tab.error = Some(err.clone());
                        tab.logs = vec![format!("Failed to start session: {err}")];
                    }
                    this.set_status(format!("Split failed: {err}"), cx);
                });
            }
        })
        .detach();
    }

    /// splitWithExistingTab: show an open tab beside the active one.
    pub fn split_with_existing_tab(&mut self, session_id: &str, cx: &mut Context<Self>) {
        let Some(anchor_id) = self.active_tab_id.clone() else {
            return;
        };
        if anchor_id == session_id {
            return;
        }
        let mate_ok = self
            .tabs
            .iter()
            .any(|t| t.id == session_id && !t.popped_out);
        if !mate_ok || !self.tabs.iter().any(|t| t.id == anchor_id) {
            return;
        }
        self.split_ratio = 0.5;
        // Clear any previous split links that involve either pane.
        for t in self.tabs.iter_mut() {
            let involved = t.id == anchor_id
                || t.id == session_id
                || t.split_with_id.as_deref() == Some(anchor_id.as_str())
                || t.split_with_id.as_deref() == Some(session_id);
            if involved {
                t.split_with_id = None;
            }
        }
        for t in self.tabs.iter_mut() {
            if t.id == anchor_id {
                t.split_with_id = Some(session_id.to_string());
            } else if t.id == session_id {
                t.split_with_id = Some(anchor_id.clone());
            }
        }
        // Move the mate right after the anchor.
        if let Some(mate_index) = self.tabs.iter().position(|t| t.id == session_id) {
            let mate = self.tabs.remove(mate_index);
            if let Some(anchor_index) = self.tabs.iter().position(|t| t.id == anchor_id) {
                self.tabs.insert(anchor_index + 1, mate);
            } else {
                self.tabs.push(mate);
            }
        }
        self.viewing_terminal = true;
        self.after_view_change(cx);
        // The pane that just appeared takes the keyboard, as in the web app.
        if let Some(view) = self.terminal_views.get(session_id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
        cx.notify();
    }
}

/// `<SelectHostDialog title="Split terminal">`.
pub fn render_split_picker(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if !state.split_picker_open {
        return None;
    }
    if state.active_tab().is_none() {
        state.split_picker_open = false;
        return None;
    }
    let view = cx.entity();
    let view2 = view.clone();
    let view3 = view.clone();
    Some(select_host_dialog(
        SelectHostProps {
            id: "split-picker",
            title: "Split terminal".into(),
            message: Some(SharedString::from(
                "Pick an open terminal or start another host beside this one.",
            )),
            hosts: state.hosts.clone(),
            sessions: state.split_session_options(),
            busy: false,
            result: None,
            on_select: Rc::new(move |host, _, cx| {
                view.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.open_split_session(host, cx);
                    cx.notify();
                })
            }),
            on_select_session: Some(Rc::new(move |id, _, cx| {
                view2.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.split_with_existing_tab(&id, cx);
                })
            })),
            on_cancel: Rc::new(move |_, cx| {
                view3.update(cx, |this, cx| {
                    this.split_picker_open = false;
                    this.focus_active_terminal(cx);
                    cx.notify();
                })
            }),
        },
        window,
        cx,
    ))
}
