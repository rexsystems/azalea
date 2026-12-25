//! Claude Code or Codex beside a terminal: the program the user installed,
//! signed in with their own account, in a terminal of its own. It works on
//! the terminal next to it through `azalea_core::agents`.

use std::collections::HashMap;

use azalea_core::agents::{self, AgentKind, AgentSession};
use gpui::{
    canvas, div, prelude::*, px, AnyElement, ClipboardItem, Context, DispatchPhase, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, SharedString, Window,
};

use crate::ai;
use crate::api;
use crate::app::AppState;
use crate::bridge;
use crate::kv;
use crate::terminal::{self, agent};
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

const WIDTH_KEY: &str = "azalea.agent.panelWidth";
const CHOICE_KEY: &str = "azalea.agent.choice";
const MIN_WIDTH: f32 = 340.;
const MAX_WIDTH: f32 = 1100.;
const DEFAULT_WIDTH: f32 = 540.;
/// What stays for the terminal itself, however wide the panel was made.
const TERMINAL_MIN: f32 = 320.;

/// One terminal's agent.
pub struct AgentPane {
    pub kind: AgentKind,
    /// The local terminal it runs in.
    pub id: String,
    pub ended: bool,
    /// It rang while nobody was looking.
    pub waiting: bool,
}

#[derive(Default)]
pub struct AgentPanelUi {
    pub panes: HashMap<String, AgentPane>,
    /// Terminals whose panel shows the choice of agents.
    choosing: Option<String>,
    /// Terminals whose panel shows Azalea's own chat.
    chat: std::collections::HashSet<String>,
    error: Option<String>,
    width: Option<f32>,
    resizing: Option<(f32, f32)>,
    /// Which agents are installed, looked up when the panel opens.
    found: HashMap<AgentKind, bool>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Choice {
    Agent(AgentKind),
    Chat,
}

fn choice() -> Option<Choice> {
    parse_choice(kv::get(CHOICE_KEY).as_deref())
}

fn parse_choice(saved: Option<&str>) -> Option<Choice> {
    match saved? {
        "chat" => Some(Choice::Chat),
        id => AgentKind::from_id(id).map(Choice::Agent),
    }
}

fn stored_width() -> f32 {
    kv::get(WIDTH_KEY)
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|w| w.is_finite())
        .unwrap_or(DEFAULT_WIDTH)
}

fn fit_width(width: f32, window: f32) -> f32 {
    let most = (window - TERMINAL_MIN).clamp(MIN_WIDTH, MAX_WIDTH);
    width.clamp(MIN_WIDTH, most)
}

/// The AI button shows when AI is on, or when an agent is installed and
/// nobody turned AI off.
pub fn available() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if ai::is_enabled() {
        return true;
    }
    !ai::was_turned_off()
        && *FOUND.get_or_init(|| {
            AgentKind::ALL
                .into_iter()
                .any(|kind| agents::find(kind).is_some())
        })
}

impl AppState {
    /// The AI button on a terminal.
    pub fn toggle_ai_panel(&mut self, cx: &mut Context<Self>) {
        let Some(tab_id) = self.active_tab_id.clone() else {
            return;
        };
        if self.ai_panel_session_id.as_ref() == Some(&tab_id) {
            return self.close_ai_panel(cx);
        }
        self.ai_panel_session_id = Some(tab_id.clone());
        self.close_server_panel(cx);
        self.agent_panel.error = None;
        self.agent_panel.choosing = None;
        self.look_for_agents();
        if let Some(pane) = self.agent_panel.panes.get_mut(&tab_id) {
            pane.waiting = false;
            let id = pane.id.clone();
            self.focus_agent(&id, cx);
        } else {
            match choice() {
                Some(Choice::Agent(kind)) if self.agent_found(kind) => {
                    self.start_agent(&tab_id, kind, cx)
                }
                Some(Choice::Chat) if ai::is_enabled() => {
                    self.agent_panel.chat.insert(tab_id);
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Hides the panel. An agent in it keeps working.
    pub fn close_ai_panel(&mut self, cx: &mut Context<Self>) {
        self.ai_panel_session_id = None;
        self.focus_active_terminal(cx);
        cx.notify();
    }

    fn look_for_agents(&mut self) {
        self.agent_panel.found = AgentKind::ALL
            .into_iter()
            .map(|kind| (kind, agents::find(kind).is_some()))
            .collect();
    }

    fn agent_found(&self, kind: AgentKind) -> bool {
        self.agent_panel.found.get(&kind).copied().unwrap_or(false)
    }

    fn focus_agent(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.terminal_views.get(id) {
            view.update(cx, |view, cx| view.request_focus(cx));
        }
    }

    fn start_agent(&mut self, tab_id: &str, kind: AgentKind, cx: &mut Context<Self>) {
        self.stop_agent(tab_id, cx);
        self.agent_panel.error = None;
        self.agent_panel.choosing = None;
        self.agent_panel.chat.remove(tab_id);
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let local = api::is_local_session(tab_id);
        let host = self.hosts.iter().find(|h| h.id == tab.host_id && !local);
        let powershell = if local {
            cfg!(windows)
        } else {
            host.and_then(|h| h.os_id.as_deref())
                .is_some_and(|os| os.to_lowercase().contains("windows"))
        };
        let session = AgentSession {
            terminal_id: tab_id.to_string(),
            // SFTP needs SSH, so a Telnet or serial host has no file tools.
            host_id: host.filter(|_| self.tab_is_ssh(tab)).map(|h| h.id.clone()),
            name: tab.title.clone(),
            label: if local {
                "this computer".into()
            } else {
                format!("{} ({}@{})", tab.title, tab.username, tab.hostname)
            },
            local,
            cwd: self.tab_cwd(tab_id).filter(|_| local),
        };
        let id = agent::new_id();
        if let Err(error) = agents::prepare(&bridge::core(cx), kind, &id, session.clone()) {
            self.agent_panel.error = Some(error);
            cx.notify();
            return;
        }
        kv::set(CHOICE_KEY, kind.id());
        agent::bind(cx.entity().downgrade(), session, powershell);
        self.ensure_terminal(&id, true, cx);
        self.agent_panel.panes.insert(
            tab_id.to_string(),
            AgentPane {
                kind,
                id: id.clone(),
                ended: false,
                waiting: false,
            },
        );
        self.focus_agent(&id, cx);
        cx.notify();
    }

    /// Ends a terminal's agent and forgets its panel.
    pub fn stop_agent(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.agent_panel.chat.remove(tab_id);
        agent::unbind(tab_id);
        let Some(pane) = self.agent_panel.panes.remove(tab_id) else {
            return;
        };
        let core = bridge::core(cx);
        agents::close(&core, &pane.id);
        let _ = api::close_local_terminal(&core, pane.id.clone());
        self.drop_terminal(&pane.id, cx);
    }

    /// The agent's program ended by itself (`/exit`, Ctrl+D).
    pub fn on_agent_exit(&mut self, id: &str, cx: &mut Context<Self>) {
        agents::close(&bridge::core(cx), id);
        if let Some(pane) = self.agent_panel.panes.values_mut().find(|p| p.id == id) {
            pane.ended = true;
            pane.waiting = false;
        }
        cx.notify();
    }

    /// The agent is done or asks something.
    pub fn on_agent_bell(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((tab_id, kind)) = self
            .agent_panel
            .panes
            .iter()
            .find(|(_, p)| p.id == id)
            .map(|(tab, p)| (tab.clone(), p.kind))
        else {
            return;
        };
        let tab_shown = self.viewing_terminal && self.active_tab_id.as_ref() == Some(&tab_id);
        let panel_shown = tab_shown && self.ai_panel_session_id.as_ref() == Some(&tab_id);
        if panel_shown && self.window_active {
            return;
        }
        if let Some(pane) = self.agent_panel.panes.get_mut(&tab_id) {
            pane.waiting = !panel_shown;
        }
        if !tab_shown {
            self.tab_attention.insert(tab_id.clone(), true);
        }
        let headline = format!("{} is waiting for you", kind.label());
        let body = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        if self.window_active {
            self.set_status(format!("{headline}: {body}"), cx);
        } else {
            // Off the UI thread: some platforms block while they deliver it.
            std::thread::spawn(move || {
                let _ = notify_rust::Notification::new()
                    .appname("Azalea")
                    .summary(&headline)
                    .body(&body)
                    .show();
            });
        }
        cx.notify();
    }

    /// An agent with something to say, in a panel that is closed.
    pub fn agent_waiting(&self, tab_id: &str) -> bool {
        self.agent_panel
            .panes
            .get(tab_id)
            .is_some_and(|pane| pane.waiting)
    }

    /// Asks the agent about what the terminal shows.
    fn ask_about_terminal(&mut self, id: &str, cx: &mut Context<Self>) {
        // A paste, then Enter on its own: typed this fast, the agent would
        // take the Enter as a new line in the message.
        agent::paste(
            id,
            "Look at the terminal and explain what happened there. If something failed, say how to fix it.",
            cx,
        );
        let id_later = id.to_string();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            cx.update(|cx| terminal::write_raw(&id_later, b"\r", cx));
        })
        .detach();
        self.focus_agent(id, cx);
    }

    /// Back to the choice of agents, from the panel's header.
    pub fn choose_agent(&mut self, cx: &mut Context<Self>) {
        self.look_for_agents();
        self.agent_panel.error = None;
        self.agent_panel.choosing = self.ai_panel_session_id.clone();
        cx.notify();
    }

    /// The panel beside the active terminal: an agent, the choice of one, or
    /// Azalea's own chat.
    pub fn render_ai_side_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab_id = self.ai_panel_session_id.clone().filter(|id| {
            self.viewing_terminal && Some(id) == self.active_tab_id.as_ref() && available()
        });
        let choosing = tab_id.is_some() && self.agent_panel.choosing == tab_id;
        let chat = tab_id
            .as_ref()
            .is_some_and(|id| self.agent_panel.chat.contains(id))
            && !choosing;
        // The chat also hears that it is hidden, to stop what it runs.
        let chat_panel = self.render_ai_panel(chat, window, cx);
        let shown = tab_id
            .as_ref()
            .filter(|_| !choosing && !chat)
            .and_then(|id| self.agent_panel.panes.get(id))
            .map(|pane| pane.id.clone());
        for pane in self.agent_panel.panes.values() {
            if shown.as_ref() != Some(&pane.id) {
                if let Some(view) = self.terminal_views.get(&pane.id) {
                    view.update(cx, |view, _| {
                        view.set_active(false, false);
                        view.set_hidden();
                    });
                }
            }
        }
        let tab_id = tab_id?;
        if chat {
            return chat_panel;
        }

        let t = cx.az().clone();
        let pane = self
            .agent_panel
            .panes
            .get(&tab_id)
            .map(|p| (p.kind, p.id.clone(), p.ended));
        let view = pane
            .as_ref()
            .filter(|_| !choosing)
            .and_then(|(_, id, _)| self.terminal_views.get(id).cloned());
        let title: SharedString = match &pane {
            Some((kind, ..)) if !choosing => kind.label().into(),
            _ => "AI agent".into(),
        };
        let subtitle: SharedString = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.title.clone())
            .unwrap_or_default()
            .into();
        let head_button = |id: &'static str, name: IconName, tip: &'static str| {
            div()
                .id(id)
                .flex_none()
                .rounded_md_tw()
                .p_1p5()
                .cursor_pointer()
                .text_color(t.text_muted)
                .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                .tooltip(crate::ui::tooltip::text(tip))
                .child(icon(name).size(15.))
        };
        let running = pane.as_ref().is_some_and(|(_, _, ended)| !ended) && !choosing;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(t.border_subtle)
            .px_3()
            .py(r(0.5))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .when_some(pane.clone().filter(|_| running), |d, (_, id, _)| {
                        d.child(
                            head_button(
                                "agent-explain",
                                IconName::HelpCircle,
                                "Ask it to explain what the terminal shows",
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.ask_about_terminal(&id, cx)),
                            ),
                        )
                    })
                    .when(!choosing && pane.is_some(), |d| {
                        d.child(
                            head_button(
                                "agent-switch",
                                IconName::ArrowLeftRight,
                                "Use another agent",
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.choose_agent(cx))),
                        )
                    })
                    .child(
                        head_button("agent-close", IconName::X, "Close (it keeps working)")
                            .on_click(cx.listener(|this, _, _, cx| this.close_ai_panel(cx))),
                    ),
            );

        let body: AnyElement = match (view, pane) {
            (Some(view), Some((kind, _, ended))) => {
                view.update(cx, |view, _| view.set_active(true, false));
                let tab = tab_id.clone();
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .flex_col()
                    .child(div().relative().flex_1().min_h_0().child(view))
                    .when(ended, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_between()
                                .border_t_1()
                                .border_color(t.border_subtle)
                                .px_3()
                                .py_2()
                                .child(
                                    div()
                                        .text_sm_tw()
                                        .text_color(t.text_muted)
                                        .child(format!("{} ended.", kind.label())),
                                )
                                .child(
                                    button("agent-again")
                                        .secondary()
                                        .sm()
                                        .label("Start again")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_agent(&tab, kind, cx)
                                        })),
                                ),
                        )
                    })
                    .into_any_element()
            }
            _ => self.render_agent_choice(&tab_id, cx),
        };

        let width = fit_width(
            self.agent_panel.width.unwrap_or_else(stored_width),
            f32::from(window.viewport_size().width),
        );
        let resizing = self.agent_panel.resizing;
        let handle = div()
            .id("agent-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(4.))
            .cursor_col_resize()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.agent_panel.resizing = Some((f32::from(ev.position.x), width));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let entity = cx.entity();
        let tracker = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let Some((start_x, start_w)) = resizing else {
                    return;
                };
                let v = entity.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let all = f32::from(window.viewport_size().width);
                    v.update(cx, |this, cx| {
                        this.agent_panel.width = Some(fit_width(
                            start_w + (start_x - f32::from(ev.position.x)),
                            all,
                        ));
                        cx.notify();
                    });
                });
                let v = entity.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    v.update(cx, |this, cx| {
                        this.agent_panel.resizing = None;
                        if let Some(w) = this.agent_panel.width {
                            kv::set(WIDTH_KEY, format!("{}", w.round()));
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0();

        Some(
            div()
                .id("agent-panel")
                .relative()
                .flex()
                .flex_col()
                .h_full()
                .flex_none()
                .w(px(width))
                .bg(t.bg_panel)
                .border_l_1()
                .border_color(t.border_subtle)
                .child(tracker)
                .child(header)
                .child(body)
                .child(handle)
                .into_any_element(),
        )
    }

    fn render_agent_choice(&mut self, tab_id: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let current = self
            .agent_panel
            .panes
            .get(tab_id)
            .filter(|p| !p.ended)
            .map(|p| p.kind);
        let mut list = div().mt_4().flex().flex_col().gap_3();
        for kind in AgentKind::ALL {
            let found = self.agent_found(kind);
            let tab = tab_id.to_string();
            let about = match kind {
                AgentKind::Claude => "Uses your Claude account or API key.",
                AgentKind::Codex => "Uses your ChatGPT account or API key.",
            };
            let action = if current == Some(kind) {
                button(SharedString::from(format!("agent-back-{}", kind.id())))
                    .secondary()
                    .sm()
                    .label("Go back to it")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.agent_panel.choosing = None;
                        cx.notify();
                    }))
            } else if found {
                button(SharedString::from(format!("agent-start-{}", kind.id())))
                    .primary()
                    .sm()
                    .label("Start")
                    .on_click(cx.listener(move |this, _, _, cx| this.start_agent(&tab, kind, cx)))
            } else {
                button(SharedString::from(format!("agent-install-{}", kind.id())))
                    .secondary()
                    .sm()
                    .label("Install…")
                    .on_click(cx.listener(move |this, _, _, cx| this.install_agent(kind, cx)))
            };
            let command = kind.install_command();
            list = list.child(
                div()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .bg(t.bg_card)
                    .p_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm_tw()
                                            .medium()
                                            .text_color(t.text)
                                            .child(kind.label()),
                                    )
                                    .child(div().text_xs_tw().text_color(t.text_muted).child(
                                        if found {
                                            about
                                        } else {
                                            "Not installed on this computer."
                                        },
                                    )),
                            )
                            .child(div().flex_none().child(action)),
                    )
                    .when(!found, |d| {
                        d.child(
                            div()
                                .mt_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_xs_tw()
                                        .text_color(t.text_secondary)
                                        .child(command),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("agent-copy-{}", kind.id())))
                                        .flex_none()
                                        .cursor_pointer()
                                        .text_color(t.text_muted)
                                        .hover(|s| s.text_color(t.text))
                                        .tooltip(crate::ui::tooltip::text("Copy"))
                                        .child(icon(IconName::Copy).size(13.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                command.into(),
                                            ));
                                            this.set_status("Install command copied", cx);
                                        })),
                                ),
                        )
                    }),
            );
        }
        if ai::is_enabled() {
            let tab = tab_id.to_string();
            list = list.child(
                div()
                    .id("agent-chat")
                    .cursor_pointer()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .hover(|s| s.text_color(t.text))
                    .child("Use Azalea's own chat, with an API key or a local model")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        kv::set(CHOICE_KEY, "chat");
                        this.agent_panel.choosing = None;
                        this.agent_panel.chat.insert(tab.clone());
                        cx.notify();
                    })),
            );
        }
        if current.is_some() {
            list = list.child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("Starting another one ends the one that runs here."),
            );
        }
        div()
            .id("agent-choice")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .child(
                div()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child("It opens here and works in the terminal beside it: reads what is on the screen, runs commands you allow, edits files on the server. You sign in inside it, with your own account."),
            )
            .children(self.agent_panel.error.clone().map(|error| {
                div()
                    .mt_3()
                    .text_sm_tw()
                    .text_color(t.danger)
                    .child(error)
            }))
            .child(list)
            .into_any_element()
    }

    /// Opens a local terminal with the install command typed, not run.
    fn install_agent(&mut self, kind: AgentKind, cx: &mut Context<Self>) {
        let id = self.open_local_terminal(cx);
        cx.spawn(async move |this, cx| {
            // Once the shell has shown its prompt.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            let _ = this.update(cx, |this, cx| {
                terminal::insert_text(&id, kind.install_command(), cx);
                this.set_status(
                    format!(
                        "Press Enter to install {}, then the AI button",
                        kind.label()
                    ),
                    cx,
                );
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_choice_comes_back() {
        assert_eq!(
            parse_choice(Some("claude")),
            Some(Choice::Agent(AgentKind::Claude))
        );
        assert_eq!(
            parse_choice(Some("codex")),
            Some(Choice::Agent(AgentKind::Codex))
        );
        assert_eq!(parse_choice(Some("chat")), Some(Choice::Chat));
        assert_eq!(parse_choice(Some("other")), None);
        assert_eq!(parse_choice(None), None);
    }

    #[test]
    fn the_terminal_keeps_some_room() {
        assert_eq!(fit_width(540., 1400.), 540.);
        assert_eq!(fit_width(1000., 1000.), 680.);
        // A small window: the panel stays usable.
        assert_eq!(fit_width(540., 500.), MIN_WIDTH);
    }
}
