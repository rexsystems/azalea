//! App.tsx: tabs, connecting, reconnecting and the backend session events.

use std::time::Duration;

use azalea_core::sessions::trouble::Trouble;
use gpui::{Context, Window};
use serde_json::Value;

use super::state::*;
use crate::api::{self, Host, HostKeyMismatchEvent, HostKeyUnknownEvent, PortForwardStatus};
use crate::bridge;
use crate::ui::overlay::Confirm;

pub const DEFAULT_COLS: u32 = 120;
pub const DEFAULT_ROWS: u32 = 30;
/// The first try comes at once: most drops are a blip.
const RECONNECT_DELAYS_MS: [u64; 6] = [600, 2500, 5000, 10000, 20000, 30000];

impl AppState {
    // ---------- connecting ----------

    /// Whether the host has nothing to sign in with yet. Reads the system
    /// keychain, which can take its time, so never call it on the UI thread.
    fn needs_key(host: &Host) -> bool {
        // Telnet and serial consoles log in on the line itself.
        if host.options.telnet || host.options.serial.is_some() {
            return false;
        }
        // The system agent brings its own keys.
        if host.options.use_agent && host.key_id.is_none() {
            return false;
        }
        if api::host_has_password(host.id.clone()).unwrap_or(false) {
            return false;
        }
        if let Some(key_id) = &host.key_id {
            // Ghost key_id after a Keychain delete: the host still points at
            // the old id until the user picks again. A keychain that can't be
            // read is not a missing key.
            return !api::private_key_present(key_id.clone()).unwrap_or(true);
        }
        true
    }

    pub(crate) async fn host_needs_key(host: Host) -> bool {
        bridge::blocking(move || Self::needs_key(&host)).await
    }

    /// connectToHost. Resolves to the new session id, or None.
    pub fn connect_to_host(
        &mut self,
        host: Host,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Option<String>> {
        self.connect_with_text(host, None, cx)
    }

    /// Connects with earlier terminal text already above the new session's.
    pub(super) fn connect_with_text(
        &mut self,
        host: Host,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Option<String>> {
        self.connect_in_tab(host, text, false, cx)
    }

    /// `behind` leaves on screen what is there: the tab only joins the bar.
    fn connect_in_tab(
        &mut self,
        host: Host,
        text: Option<String>,
        behind: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Option<String>> {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let target = Self::with_sign_in(&this, &core, host, cx).await?;

            let _ = this.update(cx, |this, cx| {
                // It also keeps the host from being clicked meanwhile, and
                // the next one to open behind may be the same.
                if !behind {
                    this.connecting_host_id = Some(target.id.clone());
                }
                this.set_status(format!("Connecting to {}...", target.name), cx);
            });

            let host_id = target.id.clone();
            let core2 = core.clone();
            let prepared =
                bridge::run(async move { api::prepare_ssh(&core2, host_id).await }).await;
            let session_id = match prepared {
                Ok(id) => id,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        if !behind {
                            this.connecting_host_id = None;
                        }
                        this.set_status(format!("Connection failed: {err}"), cx);
                    });
                    return None;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.tabs.push(TabSession::connecting(&session_id, &target));
                this.ensure_terminal(&session_id, false, cx);
                if let Some(text) = &text {
                    crate::terminal::keep::restore(&session_id, text);
                }
                if !behind {
                    this.active_tab_id = Some(session_id.clone());
                    this.viewing_terminal = true;
                    this.after_view_change(cx);
                } else if this.active_tab().is_none() {
                    // The one to show when the terminals come up.
                    this.active_tab_id = Some(session_id.clone());
                }
                cx.notify();
            });
            let sid = session_id.clone();
            let core2 = core.clone();
            let started = bridge::run(async move {
                api::start_ssh(&core2, sid, DEFAULT_COLS, DEFAULT_ROWS).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = &started {
                    this.session_failed(&session_id, err.clone(), None, cx);
                }
                if !behind {
                    this.connecting_host_id = None;
                }
                cx.notify();
            });
            started.ok().map(|_| session_id)
        })
    }

    /// Asks how to sign in when the host has neither a key nor a password,
    /// and saves the answer on it. None when the dialog was closed.
    pub(crate) async fn with_sign_in(
        this: &gpui::WeakEntity<Self>,
        core: &azalea_core::host::AppHandle,
        host: Host,
        cx: &mut gpui::AsyncApp,
    ) -> Option<Host> {
        if !Self::host_needs_key(host.clone()).await {
            return Some(host);
        }
        Self::ask_sign_in(this, core, host, false, cx).await
    }

    /// Asks for a password or a key and saves the answer on the host.
    pub(super) async fn ask_sign_in(
        this: &gpui::WeakEntity<Self>,
        core: &azalea_core::host::AppHandle,
        host: Host,
        only_keys: bool,
        cx: &mut gpui::AsyncApp,
    ) -> Option<Host> {
        let (tx, rx) = futures::channel::oneshot::channel();
        let asked = host.clone();
        this.update(cx, |this, cx| {
            this.key_picker = Some(KeyPicker {
                host: asked,
                focus_password: !only_keys,
                only_keys,
                resolve: tx,
            });
            cx.notify();
        })
        .ok()?;
        let (what, input) = match rx.await.ok().flatten()? {
            SignIn::Key(key_id) => (
                "key",
                api::UpdateHostInput {
                    auth_type: Some("key".into()),
                    key_id: Some(Some(key_id)),
                    ..Default::default()
                },
            ),
            SignIn::Password(password) => (
                "password",
                api::UpdateHostInput {
                    auth_type: Some("password".into()),
                    password: Some(password),
                    ..Default::default()
                },
            ),
        };
        let updated = api::update_host(core, host.id.clone(), input);
        this.update(cx, |this, cx| match updated {
            Ok(saved) => {
                this.refresh_hosts(cx);
                this.set_status(format!("Saved {what} on {}", saved.name), cx);
                Some(saved)
            }
            Err(err) => {
                this.set_status(bridge::clean_err(err), cx);
                None
            }
        })
        .ok()
        .flatten()
    }

    pub fn connect_host(&mut self, host: Host, cx: &mut Context<Self>) {
        self.connect_to_host(host, cx).detach();
    }

    /// Connects in a new tab and stays on the page, as a browser does with a
    /// middle click on a link.
    pub fn connect_host_behind(&mut self, host: Host, cx: &mut Context<Self>) {
        // Connecting makes it the most recent one. The list stays as it is
        // until the page is left, or the next click meets another host.
        if self.pages.home_order.is_empty() {
            self.pages.home_order = crate::pages::home::by_recency(&self.hosts)
                .into_iter()
                .map(|h| h.id)
                .collect();
        }
        self.connect_in_tab(host, None, true, cx).detach();
    }

    /// openLocalTerminal
    pub fn open_local_terminal(&mut self, cx: &mut Context<Self>) -> String {
        self.open_local_with_text(None, cx)
    }

    pub(super) fn open_local_with_text(
        &mut self,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) -> String {
        let session_id = api::create_local_session_id();
        self.tabs.push(TabSession {
            id: session_id.clone(),
            host_id: "local".into(),
            title: "Local Terminal".into(),
            hostname: "localhost".into(),
            port: 0,
            username: String::new(),
            status: TabStatus::Connecting,
            error: None,
            trouble: None,
            logs: Vec::new(),
            had_connected: true,
            split_group: None,
            popped_out: false,
        });
        self.ensure_terminal(&session_id, true, cx);
        if let Some(text) = &text {
            crate::terminal::keep::restore(&session_id, text);
        }
        self.active_tab_id = Some(session_id.clone());
        self.viewing_terminal = true;
        self.status_message = "Local terminal".into();
        self.after_view_change(cx);
        cx.notify();
        session_id
    }

    // ---------- tabs ----------

    pub fn select_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.active_tab_id = Some(tab_id.to_string());
        self.viewing_terminal = true;
        // The bar below says "Connected to" the one before.
        let tab = self.active_tab().filter(|_| !api::is_local_session(tab_id));
        if let Some(tab) = tab.filter(|tab| tab.status == TabStatus::Connected) {
            self.status_message = format!("Connected to {}", tab.title).into();
        }
        self.after_view_change(cx);
        self.focus_active_terminal(cx);
        cx.notify();
    }

    /// `near` is the X that was clicked, for the question to open under it.
    pub fn request_close_tab(
        &mut self,
        tab_id: &str,
        near: Option<gpui::Bounds<gpui::Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let local = api::is_local_session(tab_id);
        let title = if local {
            "Close terminal?"
        } else {
            "Close connection?"
        };
        let message = if local {
            format!(
                "Close \"{}\"? Anything running in it will be stopped.",
                tab.title
            )
        } else {
            format!("Disconnect from \"{}\"?", tab.title)
        };
        let message = match self.agent_panel.panes.get(tab_id).filter(|p| !p.ended) {
            Some(pane) => format!("{message} {} beside it ends too.", pane.kind.label()),
            None => message,
        };
        let id = tab_id.to_string();
        self.confirm(
            Confirm::new(title, message)
                .confirm_label("Close")
                .danger()
                .near(near),
            move |this, _, cx| this.close_tab(id.clone(), cx),
            cx,
        );
    }

    pub fn remove_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.keep_tab_text(tab_id, cx);
        if self.files_panel_session_id.as_deref() == Some(tab_id) {
            self.files_panel_session_id = None;
        }
        self.forget_server(tab_id);
        if self.ai_panel_session_id.as_deref() == Some(tab_id) {
            self.ai_panel_session_id = None;
        }
        self.reconnect_attempts.remove(tab_id);
        self.reconnect_ui.remove(tab_id);
        self.reconnect_timers.remove(tab_id);
        self.shell_cwd.remove(tab_id);
        self.pending_cd.remove(tab_id);
        self.pending_line.remove(tab_id);
        self.drop_questions(tab_id);
        self.failure_log_open.remove(tab_id);
        self.stop_agent(tab_id, cx);
        if self.live_shares.contains_key(tab_id) {
            self.stop_share(tab_id, cx);
        }
        let was_active = self.active_tab_id.as_deref() == Some(tab_id);
        // Closing a pane keeps the rest of its grid on screen.
        let grid_mate = was_active
            .then(|| {
                let pos = self.tabs.iter().position(|t| t.id == tab_id)?;
                let group = self.tabs[pos].split_group?;
                self.tabs
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| *i != pos && t.split_group == Some(group) && !t.popped_out)
                    .min_by_key(|(i, _)| i.abs_diff(pos))
                    .map(|(_, t)| t.id.clone())
            })
            .flatten();
        self.tabs.retain(|t| t.id != tab_id);
        self.normalize_splits();
        if was_active {
            self.active_tab_id = grid_mate.or_else(|| self.tabs.last().map(|t| t.id.clone()));
        }
        if self.tabs.is_empty() {
            self.viewing_terminal = false;
            // It was about a connection that is gone.
            self.status_message = "Ready".into();
        }
        self.drop_terminal(tab_id, cx);
        self.after_tabs_changed(cx);
        self.after_view_change(cx);
        cx.notify();
    }

    pub fn close_tab(&mut self, tab_id: String, cx: &mut Context<Self>) {
        self.closing_tabs.insert(tab_id.clone());
        self.clear_reconnect_state(&tab_id, cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let id = tab_id.clone();
            if api::is_local_session(&id) {
                let _ = api::close_local_terminal(&core, id);
            } else {
                let _ = bridge::run(async move { api::disconnect_ssh(&core, id).await }).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.forward_statuses.remove(&tab_id);
                this.remove_tab(&tab_id, cx);
                this.closing_tabs.remove(&tab_id);
            });
        })
        .detach();
    }

    /// closeAllSessions
    pub fn close_all_sessions(&mut self, cx: &mut Context<Self>) -> gpui::Task<()> {
        let open: Vec<String> = self.tabs.iter().map(|t| t.id.clone()).collect();
        for id in &open {
            self.closing_tabs.insert(id.clone());
            self.clear_reconnect_state(id, cx);
            crate::app::popout::close_popout(id, cx);
        }
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let core2 = core.clone();
            let ids = open.clone();
            bridge::run(async move {
                for id in ids {
                    if api::is_local_session(&id) {
                        let _ = api::close_local_terminal(&core2, id);
                    } else {
                        let _ = api::disconnect_ssh(&core2, id).await;
                    }
                }
                let _ = api::disconnect_all_ssh(&core2).await;
                let _ = api::close_all_local_terminals(&core2);
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                for id in &open {
                    this.closing_tabs.remove(id);
                    this.drop_terminal(id, cx);
                }
                this.tabs.clear();
                this.active_tab_id = None;
                this.viewing_terminal = false;
                this.forward_statuses.clear();
                this.after_tabs_changed(cx);
                this.after_view_change(cx);
                cx.notify();
            });
        })
    }

    /// Keeps broadcasting and presence in step with the open tabs.
    pub fn after_tabs_changed(&mut self, cx: &mut Context<Self>) {
        if self.broadcasting && self.tabs.iter().filter(|t| !t.popped_out).count() < 2 {
            self.broadcasting = false;
        }
        crate::terminal::set_broadcast_targets(self.broadcast_ids());
        let ssh = self
            .tabs
            .iter()
            .filter(|t| !api::is_local_session(&t.id))
            .count();
        let local = self.tabs.len() - ssh;
        crate::integrations::presence::send(
            ssh,
            local,
            self.files_panel_session_id.is_some(),
            self.batch_hosts.is_some(),
            cx,
        );
    }

    pub fn broadcast_ids(&self) -> Vec<String> {
        if !self.broadcasting {
            return Vec::new();
        }
        // In a split view, broadcast types into the panes on screen only.
        let grid = self.active_split_members();
        if !grid.is_empty() {
            return self
                .tabs
                .iter()
                .filter(|t| grid.contains(&t.id) && t.status == TabStatus::Connected)
                .map(|t| t.id.clone())
                .collect();
        }
        self.tabs
            .iter()
            .filter(|t| !t.popped_out && t.status == TabStatus::Connected)
            .map(|t| t.id.clone())
            .collect()
    }

    // ---------- reconnecting ----------

    fn clear_reconnect_timer(&mut self, session_id: &str) {
        self.reconnect_timers.remove(session_id);
    }

    pub fn clear_reconnect_state(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.clear_reconnect_timer(session_id);
        self.reconnect_attempts.remove(session_id);
        if self.reconnect_ui.remove(session_id).is_some() {
            cx.notify();
        }
    }

    fn set_reconnect_phase(
        &mut self,
        session_id: &str,
        phase: ReconnectPhase,
        next_retry_at: Option<i64>,
    ) {
        if let Some(info) = self.reconnect_ui.get_mut(session_id) {
            info.phase = phase;
            if let Some(at) = next_retry_at {
                info.next_retry_at = at;
            }
        }
    }

    pub fn schedule_reconnect(
        &mut self,
        session_id: &str,
        last_error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // A late "disconnected" for a tab that was just closed must not
        // start reconnecting a session nobody can see.
        if self.closing_tabs.contains(session_id)
            || self.reconnect_timers.contains_key(session_id)
            || !self.tabs.iter().any(|t| t.id == session_id)
        {
            return;
        }
        let attempt = self
            .reconnect_attempts
            .get(session_id)
            .copied()
            .unwrap_or(0);
        let delay = RECONNECT_DELAYS_MS[(attempt as usize).min(RECONNECT_DELAYS_MS.len() - 1)];
        let next_retry_at = crate::util::now_ms() + delay as i64;
        self.reconnect_attempts
            .insert(session_id.to_string(), attempt + 1);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
            tab.status = TabStatus::Reconnecting;
            if last_error.is_some() {
                tab.error = last_error.clone();
            }
        }
        self.reconnect_ui.insert(
            session_id.to_string(),
            ReconnectInfo {
                attempt: attempt + 1,
                next_retry_at,
                phase: ReconnectPhase::Disconnected,
                last_error,
            },
        );
        if attempt == 0 {
            self.status_message = "Connection lost, reconnecting…".into();
        }
        let id = session_id.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                // Detach this task's slot before starting the next attempt.
                if let Some(task) = this.reconnect_timers.remove(&id) {
                    task.detach();
                }
                this.set_reconnect_phase(
                    &id,
                    ReconnectPhase::Reconnecting,
                    Some(crate::util::now_ms()),
                );
                this.run_reconnect(id.clone(), cx);
                cx.notify();
            });
        });
        self.reconnect_timers.insert(session_id.to_string(), task);
        cx.notify();
    }

    fn run_reconnect(&mut self, session_id: String, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let sid = session_id.clone();
            let result = bridge::run(async move {
                api::reconnect_ssh(&core, sid, DEFAULT_COLS, DEFAULT_ROWS).await
            })
            .await;
            if let Err(err) = result {
                let _ = this.update(cx, |this, cx| {
                    this.session_failed(&session_id, bridge::clean_err(err), None, cx)
                });
            }
        })
        .detach();
    }

    pub fn retry_reconnect_now(&mut self, session_id: &str, cx: &mut Context<Self>) {
        if self.closing_tabs.contains(session_id) {
            return;
        }
        self.clear_reconnect_timer(session_id);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
            tab.status = TabStatus::Reconnecting;
        }
        let last_error = self
            .reconnect_ui
            .get(session_id)
            .and_then(|i| i.last_error.clone());
        self.reconnect_ui.insert(
            session_id.to_string(),
            ReconnectInfo {
                attempt: self
                    .reconnect_attempts
                    .get(session_id)
                    .copied()
                    .unwrap_or(1),
                next_retry_at: crate::util::now_ms(),
                phase: ReconnectPhase::Reconnecting,
                last_error,
            },
        );
        self.run_reconnect(session_id.to_string(), cx);
        cx.notify();
    }

    // ---------- backend events ----------

    pub fn install_listeners(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let on = |event: &str, f: fn(&mut AppState, &Value, &mut Context<AppState>)| {
            let weak = weak.clone();
            bridge::listen(event, move |payload, cx| {
                let payload = payload.clone();
                let _ = weak.update(cx, |this, cx| f(this, &payload, cx));
            })
        };
        self.listeners.push(on("agent-bell", |this, p, cx| {
            if let Some(id) = p.as_str() {
                this.on_agent_bell(id, cx);
            }
        }));
        self.listeners.push(on("terminal-status", |this, p, cx| {
            this.on_terminal_status(p, cx);
            // What happens to an SSH tab after a drop is decided above.
            let (Some(id), Some(status)) = (p["session_id"].as_str(), p["status"].as_str()) else {
                return;
            };
            if this.terminal_views.contains_key(id)
                && (status == "connected" || api::is_local_session(id))
            {
                let error = p["error"].as_str().map(str::to_string);
                this.on_terminal_view_status(id, status, error, cx);
            }
        }));
        self.listeners.push(on("connection-log", |this, p, cx| {
            let (Some(id), Some(msg)) = (p["session_id"].as_str(), p["message"].as_str()) else {
                return;
            };
            if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == id) {
                tab.logs.push(msg.to_string());
                cx.notify();
            } else if let Some((host_id, _)) = api::files_host(id) {
                this.files_log(host_id, msg, cx);
            }
        }));
        self.listeners.push(on("host-key-mismatch", |this, p, cx| {
            if let Ok(ev) = serde_json::from_value::<HostKeyMismatchEvent>(p.clone()) {
                this.key_mismatches
                    .retain(|x| x.session_id != ev.session_id);
                this.key_mismatches.push(ev);
                cx.notify();
            }
        }));
        self.listeners.push(on("host-key-unknown", |this, p, cx| {
            if let Ok(ev) = serde_json::from_value::<HostKeyUnknownEvent>(p.clone()) {
                this.unknown_host_keys
                    .retain(|x| x.session_id != ev.session_id);
                this.unknown_host_keys.push(ev);
                cx.notify();
            }
        }));
        self.listeners.push(on("auth-prompt", |this, p, cx| {
            if let Ok(mut ev) = serde_json::from_value::<AuthPromptEvent>(p.clone()) {
                static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                ev.seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                this.auth_prompts.retain(|x| x.session_id != ev.session_id);
                this.auth_prompts.push(ev);
                this.pages.auth_prompt_changed = true;
                cx.notify();
            }
        }));
        self.listeners
            .push(on("host-os-updated", |this, _, cx| this.refresh_hosts(cx)));
        self.listeners
            .push(on("port-forward-status", |this, p, cx| {
                if let Ok(status) = serde_json::from_value::<PortForwardStatus>(p.clone()) {
                    let session = this
                        .forward_statuses
                        .entry(status.session_id.clone())
                        .or_default();
                    if status.state == "stopped" {
                        session.remove(&status.forward_id);
                    } else {
                        session.insert(status.forward_id.clone(), status);
                    }
                    cx.notify();
                }
            }));
        self.listeners.push(on("recording-status", |this, p, cx| {
            this.on_recording_status(p, cx)
        }));
        self.listeners
            .push(on("azalea-open-settings-ai", |this, _, cx| {
                this.settings_mounted = true;
                this.viewing_terminal = false;
                this.requested_nav = crate::pages::NavPage::Settings;
                this.focus_settings_ai = true;
                this.sync_nav();
                this.after_view_change(cx);
                cx.notify();
            }));
    }

    fn on_terminal_status(&mut self, p: &Value, cx: &mut Context<Self>) {
        let Some(session_id) = p["session_id"].as_str().map(str::to_string) else {
            return;
        };
        let status = p["status"].as_str().unwrap_or("").to_string();
        let error = p["error"].as_str().map(str::to_string);
        let trouble: Option<Trouble> = serde_json::from_value(p["trouble"].clone()).ok().flatten();
        // The attempt that asked is over, one way or the other.
        self.drop_questions(&session_id);

        // Shell ended cleanly (exit / Ctrl+D): close the tab, no confirm, no reconnect.
        if status == "exited" && crate::terminal::agent::is_agent(&session_id) {
            self.on_agent_exit(&session_id, cx);
            return;
        }
        if status == "exited" {
            self.forward_statuses.remove(&session_id);
            self.clear_reconnect_state(&session_id, cx);
            self.remove_tab(&session_id, cx);
            return;
        }

        if status == "disconnected" {
            if self.closing_tabs.contains(&session_id) || api::is_local_session(&session_id) {
                return;
            }
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
                tab.status = TabStatus::Disconnected;
            }
            self.schedule_reconnect(&session_id, None, cx);
            return;
        }

        if status == "error" {
            let msg = error.unwrap_or_else(|| "Connection failed".into());
            if msg == "HOST_KEY_CHANGED" {
                // The dialog comes from host-key-mismatch; never reconnect by
                // itself into the same failure.
                let msg =
                    "The server's key is not the one Azalea knows, so nothing was sent to it."
                        .to_string();
                self.session_failed(&session_id, msg, Some(Trouble::ServerKey), cx);
                return;
            }
            let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) else {
                return;
            };
            // Mid-session drop: stay in the terminal and try again, unless the
            // server gave an answer that won't change.
            let retry = tab.had_connected && trouble.is_none_or(Trouble::may_pass);
            tab.logs.push(format!("Error: {msg}"));
            if retry {
                tab.status = TabStatus::Reconnecting;
                tab.error = Some(msg.clone());
                self.schedule_reconnect(&session_id, Some(msg), cx);
                cx.notify();
            } else {
                self.session_failed(&session_id, msg, trouble, cx);
            }
            return;
        }

        if status == "connected" {
            self.clear_reconnect_state(&session_id, cx);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
                tab.status = TabStatus::Connected;
                tab.error = None;
                tab.trouble = None;
                tab.had_connected = true;
            }
            self.after_tabs_changed(cx);
            let tab = self.tabs.iter().find(|t| t.id == session_id);
            let fallback = tab.and_then(|t| {
                let mut logs = t.logs.iter().rev();
                logs.find(|l| l.ends_with("Using SSH instead.")).cloned()
            });
            let connected = || match tab {
                Some(tab) => format!("Connected to {}", tab.title),
                None => "Connected".into(),
            };
            self.set_status(fallback.unwrap_or_else(connected), cx);
            return;
        }

        if let Some(st) = TabStatus::parse(&status) {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
                tab.status = st;
                tab.error = error;
            }
            cx.notify();
        }
    }

    /// Closes the dialogs of a session that nobody waits on anymore.
    pub(crate) fn drop_questions(&mut self, session_id: &str) {
        self.unknown_host_keys
            .retain(|k| k.session_id != session_id);
        let before = self.auth_prompts.len();
        self.auth_prompts.retain(|p| p.session_id != session_id);
        if self.auth_prompts.len() != before {
            self.pages.auth_prompt_changed = true;
        }
    }

    /// handleTerminalStatusChange: the terminal view's own status reports.
    pub fn on_terminal_view_status(
        &mut self,
        session_id: &str,
        status: &str,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(st) = TabStatus::parse(status) else {
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == session_id) {
            tab.status = st;
            tab.error = error;
            if st == TabStatus::Connected {
                tab.had_connected = true;
            }
        }
        if st == TabStatus::Connected {
            self.tour_after_connect(cx);
        }
        // The server's shell history, once per host, for suggestions.
        if st == TabStatus::Connected {
            let host_id = self
                .tabs
                .iter()
                .find(|t| t.id == session_id)
                .filter(|t| !api::is_local_session(&t.id) && self.tab_is_ssh(t))
                .map(|t| t.host_id.clone());
            if let Some(host_id) = host_id {
                if crate::terminal::suggest::wants_remote(&host_id) {
                    let core = bridge::core(cx);
                    let sid = session_id.to_string();
                    cx.spawn(async move |_, _| {
                        let cmd = crate::terminal::suggest::REMOTE_HISTORY_COMMAND.to_string();
                        if let Ok((_, out, _)) =
                            bridge::run(async move { api::session_exec(&core, sid, cmd).await })
                                .await
                        {
                            crate::terminal::suggest::set_remote(
                                &host_id,
                                crate::terminal::suggest::parse_history(&out),
                            );
                        }
                    })
                    .detach();
                }
            }
        }
        // A tab opened from the tmux or containers popover.
        if st == TabStatus::Connected {
            if let Some(line) = self.pending_line.remove(session_id) {
                crate::terminal::write_raw(session_id, format!("{line}\r").as_bytes(), cx);
            }
        }
        self.after_tabs_changed(cx);
        cx.notify();
    }

    // ---------- keyboard ----------

    pub fn on_toggle_palette(
        &mut self,
        _: &crate::app::keys::ToggleCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette_open {
            self.close_palette(window, cx);
            return;
        }
        self.command_palette_open = true;
        self.pages.palette.return_focus = window.focused(cx).filter(|handle| *handle != self.focus);
        self.pages.open_palette(window, cx);
        cx.notify();
    }

    fn cycle_tab(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.command_palette_open {
            return;
        }
        let cycle: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| !t.popped_out)
            .map(|t| t.id.clone())
            .collect();
        if cycle.is_empty() {
            return;
        }
        let index = self
            .active_tab_id
            .as_ref()
            .and_then(|id| cycle.iter().position(|c| c == id))
            .map(|i| i as isize)
            .unwrap_or(-1);
        let len = cycle.len() as isize;
        let next = ((index + step + len) % len) as usize;
        let id = cycle[next].clone();
        self.active_tab_id = Some(id);
        self.viewing_terminal = true;
        self.after_view_change(cx);
        self.focus_active_terminal(cx);
        cx.notify();
    }

    pub fn on_next_tab(
        &mut self,
        _: &crate::app::keys::NextTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_tab(1, cx);
    }

    pub fn on_previous_tab(
        &mut self,
        _: &crate::app::keys::PreviousTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cycle_tab(-1, cx);
    }

    pub fn on_close_active_tab(
        &mut self,
        _: &crate::app::keys::CloseActiveTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette_open || !self.viewing_terminal {
            return;
        }
        if let Some(id) = self.active_tab_id.clone() {
            self.request_close_tab(&id, None, cx);
        }
    }

    pub fn on_duplicate_active_tab(
        &mut self,
        _: &crate::app::keys::DuplicateActiveTab,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.command_palette_open || !self.viewing_terminal {
            return;
        }
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        // The copy opens in the same folder when the shell told us which.
        let cwd = self.tab_cwd(&tab.id);
        if api::is_local_session(&tab.id) {
            let sid = self.open_local_terminal(cx);
            if let Some(dir) = cwd {
                self.cd_when_ready(&sid, dir, cx);
            }
            return;
        }
        if let Some(host) = self.hosts.iter().find(|h| h.id == tab.host_id).cloned() {
            let task = self.connect_to_host(host, cx);
            cx.spawn(async move |this, cx| {
                if let (Some(sid), Some(dir)) = (task.await, cwd) {
                    let _ = this.update(cx, |this, cx| this.cd_when_ready(&sid, dir, cx));
                }
            })
            .detach();
        }
    }
}
