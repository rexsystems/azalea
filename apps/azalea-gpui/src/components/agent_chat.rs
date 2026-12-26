//! Claude or Codex as a chat that looks like the rest of the app. The
//! programs and their sign-in stay the user's own (`azalea_core::agent_chat`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use azalea_core::agent_chat::{self, Answer, Ask, Chat, ChatEvent, ToolUse};
use azalea_core::agents::{AgentKind, AgentSession};
use futures::StreamExt;
use gpui::{
    div, list, prelude::*, px, AnyElement, App, ClipboardItem, Context, Entity, FollowMode,
    ListAlignment, ListState, SharedString, StyleRefinement, Task, WeakEntity, Window,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::text::{TextView, TextViewStyle};

use crate::app::AppState;
use crate::bridge;
use crate::components::context_menu::{MenuItem, MenuSection};
use crate::kv;
use crate::terminal;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::{rise_in, row_in, working};
use crate::ui::style::{r, rpx, spx, Tw};

/// A row moves in only while it is new, not when it is scrolled back to.
const NEW: Duration = Duration::from_millis(500);

enum Row {
    You(String),
    Text(String),
    Tool {
        tool: ToolUse,
        /// Whether it worked, and what came out.
        result: Option<(bool, String)>,
    },
    Trouble(String),
}

pub struct AgentChat {
    app: WeakEntity<AppState>,
    kind: AgentKind,
    session: AgentSession,
    chat: Option<Chat>,
    events: Task<()>,
    /// The program's id of this conversation, once something was said in it.
    thread: Option<String>,
    rows: Vec<(Instant, Row)>,
    list: ListState,
    input: Option<Entity<TextareaState>>,
    hint: String,
    wants_focus: bool,
    clear_input: bool,
    asks: VecDeque<Ask>,
    /// The answers picked so far, by question.
    picked: HashMap<String, Vec<String>>,
    /// Tools whose output is shown.
    open: HashSet<String>,
    /// Said while it was still working; goes out when it is done.
    next: Vec<String>,
    busy: bool,
    writing: bool,
    sign_in: bool,
    models: Vec<(String, String)>,
    model: Option<String>,
}

fn model_key(kind: AgentKind) -> String {
    format!("azalea.agent.model.{}", kind.id())
}

/// What the chat calls it. "Claude Code" is the program, with its own look.
pub fn name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude",
        AgentKind::Codex => "Codex",
    }
}

impl AgentChat {
    pub fn new(app: WeakEntity<AppState>, kind: AgentKind, session: AgentSession) -> Self {
        let list = ListState::new(1, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            app,
            kind,
            session,
            chat: None,
            events: Task::ready(()),
            thread: None,
            rows: Vec::new(),
            list,
            input: None,
            hint: String::new(),
            wants_focus: false,
            clear_input: false,
            asks: VecDeque::new(),
            picked: HashMap::new(),
            open: HashSet::new(),
            next: Vec::new(),
            busy: false,
            writing: false,
            sign_in: false,
            models: Vec::new(),
            model: kv::get(&model_key(kind)),
        }
    }

    pub fn kind(&self) -> AgentKind {
        self.kind
    }

    /// The conversation to pick up in the program's own screen.
    pub fn thread(&self) -> Option<String> {
        self.thread.clone().filter(|_| {
            let said = |(_, row): &(Instant, Row)| matches!(row, Row::Text(_) | Row::Tool { .. });
            self.rows.iter().any(said)
        })
    }

    pub fn start(&mut self, pane_id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let chat = agent_chat::start(
            &bridge::core(cx),
            self.kind,
            pane_id,
            self.session.clone(),
            self.thread(),
            self.model.clone(),
            move |event| {
                let _ = tx.unbounded_send(event);
            },
        )?;
        self.chat = Some(chat);
        self.sign_in = false;
        self.settle();
        let id: Rc<str> = pane_id.into();
        self.events = cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let id = id.clone();
                if this
                    .update(cx, |this, cx| this.on_event(&id, event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        cx.notify();
        Ok(())
    }

    /// Ends the program and keeps what was said.
    pub fn stop(&mut self) {
        self.chat = None;
        self.events = Task::ready(());
        self.settle();
    }

    pub fn clear(&mut self) {
        self.stop();
        self.thread = None;
        self.rows.clear();
        self.open.clear();
        self.next.clear();
        self.list.reset(1);
    }

    pub fn focus(&mut self, cx: &mut Context<Self>) {
        self.wants_focus = true;
        cx.notify();
    }

    fn settle(&mut self) {
        self.busy = false;
        self.writing = false;
        self.asks.clear();
        self.picked.clear();
        // Whatever still ran was cut short.
        for (_, row) in &mut self.rows {
            if let Row::Tool { result, .. } = row {
                result.get_or_insert((false, "Stopped.".into()));
            }
        }
    }

    fn push(&mut self, row: Row) {
        // The last place in the list is for what goes on right now.
        let at = self.rows.len();
        self.rows.push((Instant::now(), row));
        self.list.splice(at..at, 1);
    }

    pub fn say(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        let Some(chat) = &self.chat else { return };
        if text.is_empty() {
            return;
        }
        if self.busy {
            self.next.push(text.into());
        } else {
            chat.say(text);
            self.busy = true;
            self.push(Row::You(text.into()));
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    fn on_event(&mut self, pane_id: &str, event: ChatEvent, cx: &mut Context<Self>) {
        let mut call = false;
        let was_writing = std::mem::take(&mut self.writing);
        match event {
            ChatEvent::Started(id) => {
                self.thread = Some(id);
                self.writing = was_writing;
            }
            ChatEvent::Models { list, current } => {
                self.models = list;
                self.model = current;
            }
            ChatEvent::Thinking => {}
            ChatEvent::Text { text, fresh } => {
                self.writing = true;
                match self.rows.last_mut() {
                    Some((_, Row::Text(said))) if !fresh => said.push_str(&text),
                    _ => self.push(Row::Text(text)),
                }
                let last = self.rows.len() - 1;
                self.list.remeasure_items(last..last + 1);
            }
            ChatEvent::Tool(tool) => self.push(Row::Tool { tool, result: None }),
            ChatEvent::ToolDone { id, ok, output } => {
                let done = |(_, row): &mut (Instant, Row)| match row {
                    Row::Tool { tool, result } if tool.id == id => {
                        *result = Some((ok, output.clone()));
                        true
                    }
                    _ => false,
                };
                self.rows.iter_mut().rev().any(done);
            }
            ChatEvent::Ask(ask) => {
                self.asks.push_back(ask);
                call = true;
            }
            ChatEvent::AskGone(id) => self.asks.retain(|ask| ask.id != id),
            ChatEvent::Done { error } => {
                self.settle();
                if let Some(error) = error {
                    self.push(Row::Trouble(error));
                }
                if self.next.is_empty() {
                    call = true;
                } else {
                    let next = std::mem::take(&mut self.next).join("\n\n");
                    self.say(&next, cx);
                }
            }
            ChatEvent::SignIn => self.sign_in = true,
            ChatEvent::Ended(error) => {
                self.stop();
                if let Some(error) = error {
                    self.push(Row::Trouble(error));
                }
                let id = pane_id.to_string();
                let _ = self.app.update(cx, |app, cx| app.on_agent_exit(&id, cx));
            }
        }
        if call {
            let id = pane_id.to_string();
            let _ = self.app.update(cx, |app, cx| app.on_agent_bell(&id, cx));
        }
        cx.notify();
    }

    fn answer(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if let (Some(ask), Some(chat)) = (self.asks.pop_front(), &self.chat) {
            chat.answer(&ask.id, answer);
        }
        self.picked.clear();
        cx.notify();
    }

    /// Picks an option, and answers once nothing is left to pick.
    fn pick(&mut self, question: usize, option: String, cx: &mut Context<Self>) {
        let Some(ask) = self.asks.front() else { return };
        let Some(q) = ask.questions.get(question) else {
            return;
        };
        let picked = self.picked.entry(q.id.clone()).or_default();
        if q.several {
            match picked.iter().position(|p| *p == option) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(option),
            }
        } else {
            *picked = vec![option];
        }
        if ask.questions.len() == 1 && !q.several {
            self.send_picked(cx);
        }
        cx.notify();
    }

    fn send_picked(&mut self, cx: &mut Context<Self>) {
        let choices = self.picked.drain().collect();
        self.answer(Answer::Choices(choices), cx);
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.input else { return };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() || self.chat.is_none() {
            return;
        }
        self.clear_input = true;
        // Typed words answer the first open question.
        let open = self.asks.front().and_then(|ask| {
            let mut open = ask.questions.iter();
            open.position(|q| !self.picked.contains_key(&q.id))
        });
        match open {
            Some(question) => {
                self.pick(question, text, cx);
                let all = |ask: &Ask| {
                    ask.questions
                        .iter()
                        .all(|q| self.picked.contains_key(&q.id))
                };
                if self.asks.front().is_some_and(all) && !self.picked.is_empty() {
                    self.send_picked(cx);
                }
            }
            None => self.say(&text, cx),
        }
        cx.notify();
    }

    fn choose_model(&mut self, model: String, cx: &mut Context<Self>) {
        kv::set(&model_key(self.kind), &model);
        if let Some(chat) = &self.chat {
            chat.set_model(&model);
        }
        self.model = Some(model);
        cx.notify();
    }

    fn model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let items = self
            .models
            .iter()
            .map(|(id, label)| {
                let (this, model) = (this.clone(), id.clone());
                MenuItem {
                    id: id.clone().into(),
                    label: label.clone().into(),
                    icon: (self.model.as_ref() == Some(id)).then_some(IconName::Tick),
                    danger: false,
                    disabled: false,
                    action: Rc::new(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.choose_model(model.clone(), cx));
                    }),
                }
            })
            .collect();
        let at = window.mouse_position();
        let _ = self.app.update(cx, |app, cx| {
            app.open_menu(at, vec![MenuSection(items)], cx)
        });
    }

    fn row(&self, i: usize, this: &Entity<Self>, cx: &App) -> AnyElement {
        let Some((born, row)) = self.rows.get(i) else {
            return self.now(cx);
        };
        let t = cx.az();
        let el = div().px_4().py_1p5().w_full();
        let el = match row {
            Row::You(text) => el.pt_3().flex().justify_end().child(
                div()
                    .max_w(gpui::relative(0.88))
                    .rounded_lg_tw()
                    .bg(t.bg_card_hover)
                    .px_3()
                    .py_2()
                    .text_sm_tw()
                    .text_color(t.text)
                    .child(text.clone()),
            ),
            Row::Text(text) => {
                let terminal = self.session.terminal_id.clone();
                let id = SharedString::from(format!("agent-text-{i}"));
                el.text_sm_tw()
                    .line_height(r(1.5))
                    .text_color(t.text)
                    .child(
                        TextView::markdown(id, text.clone())
                            .selectable(true)
                            .style(markdown_style(cx))
                            .stream_fade(!cx.reduce_motion())
                            .code_block_actions(move |code, _, cx| {
                                code_buttons(&terminal, code.code(), cx)
                            }),
                    )
            }
            Row::Tool { tool, result } => el.child(self.tool_row(tool, result, this, cx)),
            Row::Trouble(text) => el.child(
                div()
                    .flex()
                    .gap_2()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.danger.opacity(0.4))
                    .bg(t.danger.opacity(0.08))
                    .px_3()
                    .py_2()
                    .text_sm_tw()
                    .text_color(t.text)
                    .child(
                        div()
                            .flex_none()
                            .pt_0p5()
                            .text_color(t.danger)
                            .child(icon(IconName::AlertTriangle).size(15.)),
                    )
                    .child(div().min_w_0().flex_1().child(text.clone())),
            ),
        };
        if born.elapsed() < NEW {
            rise_in(("agent-row", i), el)
        } else {
            el.into_any_element()
        }
    }

    fn tool_row(
        &self,
        tool: &ToolUse,
        result: &Option<(bool, String)>,
        this: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let t = cx.az();
        let asked = self.asks.iter().any(|ask| ask.detail == tool.detail);
        let (state, color) = match result {
            None if asked => (icon(IconName::Clock), t.host_yellow),
            None => (icon(IconName::Loader2).spin(), t.text_muted),
            Some((true, _)) => (icon(IconName::Tick), t.host_green),
            Some((false, _)) => (icon(IconName::X), t.danger),
        };
        let output = result.as_ref().map(|(_, output)| output.clone());
        let output = output.filter(|output| !output.is_empty());
        let open = self.open.contains(&tool.id);
        let title = match result {
            Some((true, _)) => tool.words.done.clone(),
            Some((false, _)) => format!("{}, failed", tool.words.done),
            None if asked => "Waiting for your answer".into(),
            None => tool.words.doing.clone(),
        };
        let first = tool.detail.lines().next().unwrap_or_default().to_string();
        let (id, toggled) = (tool.id.clone(), this.clone());
        div()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .overflow_hidden()
            .child(
                div()
                    .id(SharedString::from(format!("agent-tool-{}", tool.id)))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .px_3()
                    .py_2()
                    .when(output.is_some(), |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(t.bg_card_hover))
                            .on_click(move |_, _, cx| {
                                toggled.update(cx, |this, cx| {
                                    // What was clicked stays where it is.
                                    this.list.pause_following_tail();
                                    if !this.open.remove(&id) {
                                        this.open.insert(id.clone());
                                    }
                                    cx.notify();
                                })
                            })
                    })
                    .child(div().flex_none().text_color(color).child(state.size(15.)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(title),
                            )
                            .when(!first.is_empty(), |d| {
                                d.child(
                                    div()
                                        .mt_0p5()
                                        .truncate()
                                        .mono()
                                        .text_px(13.)
                                        .text_color(t.text)
                                        .child(first),
                                )
                            }),
                    )
                    .when(output.is_some(), |d| {
                        d.child(
                            div().flex_none().text_color(t.text_muted).child(
                                icon(if open {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(14.),
                            ),
                        )
                    }),
            )
            .children(output.filter(|_| open).map(|output| {
                let id = SharedString::from(format!("agent-out-{}", tool.id));
                rise_in(
                    SharedString::from(format!("{id}-in")),
                    div()
                        .border_t_1()
                        .border_color(t.border_subtle)
                        .bg(t.terminal_bg)
                        .child(mono_box(id, output, cx)),
                )
            }))
            .into_any_element()
    }

    /// The end of the list: what goes on, or what could be asked.
    fn now(&self, cx: &App) -> AnyElement {
        let t = cx.az();
        let running = matches!(self.rows.last(), Some((_, Row::Tool { result: None, .. })));
        if !self.busy || self.writing || running || !self.asks.is_empty() {
            return div().h_3().into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap_2p5()
            .px_4()
            .py_3()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child(working(t.text_secondary))
            .child("Thinking")
            .into_any_element()
    }

    fn start_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let place = if self.session.local {
            "this computer".to_string()
        } else {
            self.session.name.clone()
        };
        let asks: [(IconName, &str, &str); 4] = [
            (
                IconName::HelpCircle,
                "Explain what the terminal shows",
                "Look at the terminal and explain what happened there. If something failed, say how to fix it.",
            ),
            (
                IconName::Activity,
                "Check how it is doing",
                "Check how this machine is doing: load, memory, disks and failed services. Tell me only what needs attention.",
            ),
            (
                IconName::Archive,
                "Find what fills the disk",
                "Find what takes the most disk space here and what could safely be removed. Don't remove anything.",
            ),
            (
                IconName::Shield,
                "Look for security problems",
                "Look for security problems here: open ports, SSH settings, missing updates. Change nothing, list what you would fix.",
            ),
        ];
        let title = div()
            .px_1()
            .pb_3()
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(format!("What should {} do on {place}?", name(self.kind))),
            )
            .child(
                div()
                    .mt_1()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child(match self.kind {
                        AgentKind::Claude => {
                            "It can read the terminal beside it, and asks before it runs something there."
                        }
                        // Its own shell may be allowed more.
                        AgentKind::Codex => {
                            "It can read the terminal beside it, and asks before it runs something there. What it runs outside that terminal, on this computer, follows your Codex settings."
                        }
                    }),
            );
        let rows = asks.into_iter().enumerate().map(|(i, (name, label, ask))| {
            row_in(
                ("agent-idea-in", i),
                i + 1,
                div()
                    .id(("agent-idea", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .bg(t.bg_card)
                    .px_3()
                    .py_2p5()
                    .cursor_pointer()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                    .on_click(cx.listener(move |this, _, _, cx| this.say(ask, cx)))
                    .child(icon(name).size(16.))
                    .child(label),
            )
        });
        div()
            .id("agent-start")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .justify_end()
            .gap_2()
            .p_4()
            .child(rise_in("agent-title-in", title))
            .children(rows)
            .into_any_element()
    }

    fn ask_card(&self, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let card = div()
            .mx_3()
            .mb_2()
            .flex()
            .flex_col()
            .gap_2p5()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.accent.opacity(0.5))
            .bg(t.bg_card)
            .p_3();
        let id = SharedString::from(format!("agent-ask-{}", ask.id));
        if !ask.questions.is_empty() {
            return rise_in(id, card.children(self.questions(ask, cx)));
        }
        let more = self.asks.len() - 1;
        let block = |id: &'static str, text: String, cx: &App| {
            div()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.terminal_bg)
                .overflow_hidden()
                .child(mono_box(id.into(), text, cx))
        };
        let card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(ask.words.ask.clone()),
                    )
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(format!("{more} more after this")),
                        )
                    }),
            )
            .when(!ask.detail.is_empty(), |d| {
                d.child(block("agent-ask-detail", ask.detail.clone(), cx))
            })
            .children(
                ask.body
                    .clone()
                    .map(|body| block("agent-ask-body", body, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        button("agent-yes")
                            .primary()
                            .sm()
                            .label("Allow")
                            .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::Yes, cx))),
                    )
                    .child(
                        button("agent-no")
                            .secondary()
                            .sm()
                            .label("Don't allow")
                            .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::No, cx))),
                    )
                    .when(ask.always, |d| {
                        d.child(
                            div()
                                .id("agent-always-tip")
                                .tooltip(crate::ui::tooltip::text(
                                    "It won't ask again before doing this kind of thing",
                                ))
                                .child(
                                    button("agent-always")
                                        .ghost()
                                        .sm()
                                        .label("Always allow")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.answer(Answer::Always, cx)
                                        })),
                                ),
                        )
                    }),
            );
        rise_in(id, card)
    }

    fn questions(&self, ask: &Ask, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.az().clone();
        let mut out = Vec::new();
        for (qi, q) in ask.questions.iter().enumerate() {
            let picked = self.picked.get(&q.id);
            out.push(
                div()
                    .text_sm_tw()
                    .semibold()
                    .text_color(t.text)
                    .child(q.text.clone())
                    .into_any_element(),
            );
            for (oi, (label, about)) in q.options.iter().enumerate() {
                let on = picked.is_some_and(|picked| picked.contains(label));
                let option = label.clone();
                out.push(
                    div()
                        .id(SharedString::from(format!("agent-option-{qi}-{oi}")))
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(if on { t.accent } else { t.border_subtle })
                        .px_3()
                        .py_2()
                        .cursor_pointer()
                        .hover(|d| d.bg(t.bg_card_hover))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.pick(qi, option.clone(), cx)),
                        )
                        .child(div().text_sm_tw().text_color(t.text).child(label.clone()))
                        .when(!about.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt_0p5()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(about.clone()),
                            )
                        })
                        .into_any_element(),
                );
            }
        }
        let several = ask.questions.len() > 1 || ask.questions.iter().any(|q| q.several);
        out.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(several, |d| {
                    d.child(
                        button("agent-send-picked")
                            .primary()
                            .sm()
                            .label("Answer")
                            .disabled(self.picked.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.send_picked(cx))),
                    )
                })
                .child(
                    button("agent-skip")
                        .ghost()
                        .sm()
                        .label("Skip")
                        .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::No, cx))),
                )
                .into_any_element(),
        );
        out
    }

    fn sign_in_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        rise_in(
            "agent-sign-in-in",
            div()
                .mx_3()
                .mb_2()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border)
                .bg(t.bg_card)
                .p_3()
                .child(
                    div()
                        .text_sm_tw()
                        .semibold()
                        .text_color(t.text)
                        .child(format!("{} needs you to sign in", self.kind.label())),
                )
                .child(
                    div()
                        .mt_1()
                        .mb_3()
                        .text_sm_tw()
                        .text_color(t.text_secondary)
                        .child("You do that once, in its own screen. Then come back here from the menu at the top."),
                )
                .child(
                    button("agent-sign-in")
                        .primary()
                        .sm()
                        .label("Open its screen")
                        .on_click(cx.listener(|this, _, window, cx| {
                            // It replaces this view, so once this click is over.
                            let app = this.app.clone();
                            window.defer(cx, move |_, cx| {
                                let _ = app.update(cx, |app, cx| app.show_agent_screen(cx));
                            });
                        })),
                ),
        )
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = match self.input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 8)
                        .submit_on_enter(true)
                });
                cx.subscribe(&input, |this, _, ev: &InputEvent, cx| match ev {
                    InputEvent::Change => cx.notify(),
                    // Shift+Enter is a new line.
                    InputEvent::PressEnter { shift: false, .. } => this.submit(cx),
                    _ => {}
                })
                .detach();
                self.input.insert(input).clone()
            }
        };
        let asking = self
            .asks
            .front()
            .is_some_and(|ask| !ask.questions.is_empty());
        let hint = if asking {
            "Or type an answer".to_string()
        } else if self.busy {
            "Say what comes next".to_string()
        } else {
            format!("Ask {}", name(self.kind))
        };
        let (clear, focus) = (
            std::mem::take(&mut self.clear_input),
            std::mem::take(&mut self.wants_focus),
        );
        let new_hint = self.hint != hint;
        input.update(cx, |input, cx| {
            if clear {
                input.set_value("", window, cx);
            }
            if focus {
                input.focus(window, cx);
            }
            if new_hint {
                input.set_placeholder(hint.clone(), window, cx);
            }
        });
        self.hint = hint;
        let t = cx.az().clone();
        let ready = !input.read(cx).value().trim().is_empty() && self.chat.is_some();
        let model = self.model.as_ref().map(|model| {
            let known = self.models.iter().find(|(id, _)| id == model);
            known.map_or(model.clone(), |(_, label)| label.clone())
        });
        let round = |id: &'static str, name: IconName, on: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .size(r(1.75))
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(if on { t.accent } else { t.bg_card_hover })
                .text_color(if on { t.accent_fg } else { t.text_muted })
                .child(icon(name).size(14.))
        };
        let next = self.next.iter().enumerate().map(|(i, text)| {
            rise_in(
                ("agent-next-in", i),
                div()
                    .mx_3()
                    .mb_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(icon(IconName::Clock).size(13.))
                    .child(div().min_w_0().flex_1().truncate().child(text.clone()))
                    .child(
                        div()
                            .id(("agent-next-x", i))
                            .cursor_pointer()
                            .hover(|d| d.text_color(t.text))
                            .tooltip(crate::ui::tooltip::text("Don't send this"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.next.len() {
                                    this.next.remove(i);
                                }
                                cx.notify();
                            }))
                            .child(icon(IconName::X).size(13.)),
                    ),
            )
        });
        let next: Vec<AnyElement> = next.collect();
        div()
            .flex_none()
            .children(next)
            .child(
                div()
                    .mx_3()
                    .mb_3()
                    .rounded_xl_tw()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg_input)
                    .child(
                        div()
                            .px_2()
                            .pt_2()
                            .text_sm_tw()
                            .text_color(t.text)
                            .child(Textarea::new(&input).appearance(false).bordered(false)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_2()
                            .pb_2()
                            .pt_1()
                            .child(
                                div()
                                    .id("agent-model")
                                    .flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap_1()
                                    .rounded_md_tw()
                                    .px_1p5()
                                    .py_1()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .when(!self.models.is_empty(), |d| {
                                        d.cursor_pointer()
                                            .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.model_menu(window, cx)
                                            }))
                                            .child(
                                                div().truncate().child(model.unwrap_or_default()),
                                            )
                                            .child(icon(IconName::ChevronDown).size(12.))
                                    }),
                            )
                            .child(if self.busy && !ready {
                                round("agent-stop", IconName::Square, true)
                                    .cursor_pointer()
                                    .tooltip(crate::ui::tooltip::text("Stop"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(chat) = &this.chat {
                                            chat.interrupt();
                                        }
                                        this.next.clear();
                                        cx.notify();
                                    }))
                            } else {
                                round("agent-send", IconName::ArrowUp, ready).when(ready, |d| {
                                    d.cursor_pointer()
                                        .tooltip(crate::ui::tooltip::text("Send"))
                                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                                })
                            }),
                    ),
            )
            .into_any_element()
    }
}

/// Tables keep their numbers whole and scroll when they are too wide.
fn markdown_style(cx: &App) -> TextViewStyle {
    let mut table = StyleRefinement::default().text_px(13.);
    table.overflow.x = Some(gpui::Overflow::Scroll);
    TextViewStyle::default()
        .table(table)
        .table_cell(StyleRefinement::default().whitespace_nowrap())
        .table_head(StyleRefinement::default().text_color(cx.az().text_secondary))
}

/// Text as it is, scrolling past a dozen lines.
fn mono_box(id: SharedString, text: String, cx: &App) -> AnyElement {
    let t = cx.az();
    div()
        .id(id)
        .max_h(rpx(15.))
        .overflow_y_scroll()
        .px_3()
        .py_2()
        .mono()
        .text_px(12.5)
        .text_color(t.text_secondary)
        .child(text)
        .into_any_element()
}

fn code_buttons(terminal: &str, code: SharedString, cx: &App) -> AnyElement {
    let t = cx.az();
    let small = |id: &'static str, name: IconName, tip: &'static str| {
        div()
            .id(id)
            .rounded_md_tw()
            .p_1()
            .cursor_pointer()
            .text_color(t.text_muted)
            .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
            .tooltip(crate::ui::tooltip::text(tip))
            .child(icon(name).size(14.))
    };
    let (typed, terminal) = (code.trim_end().to_string(), terminal.to_string());
    div()
        .flex()
        .gap_0p5()
        // More than one line would run as it is typed.
        .when(!typed.contains('\n'), |d| {
            d.child(
                small(
                    "code-type",
                    IconName::SquareTerminal,
                    "Type it in the terminal",
                )
                .on_click(move |_, _, cx| terminal::insert_text(&terminal, &typed, cx)),
            )
        })
        .child(
            small("code-copy", IconName::Copy, "Copy").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()))
            }),
        )
        .into_any_element()
}

impl Render for AgentChat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.rows.is_empty() && !self.busy {
            self.start_page(cx)
        } else {
            let this = cx.entity();
            list(self.list.clone(), move |i, _, cx| {
                this.read(cx).row(i, &this, cx)
            })
            .flex_1()
            .min_h_0()
            .pt_2()
            .into_any_element()
        };
        let ask = self.asks.front().cloned();
        let ask = ask.map(|ask| self.ask_card(&ask, cx));
        let sign_in = self.sign_in.then(|| self.sign_in_card(cx));
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(spx(0.))
            .child(body)
            .children(ask)
            .children(sign_in)
            .child(self.composer(window, cx))
    }
}
