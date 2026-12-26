//! Claude or Codex as a chat that looks like the rest of the app. The
//! programs and their sign-in stay the user's own (`azalea_core::agent_chat`).
//!
//! What Claude Code offers in an editor is here too: models and effort,
//! permission modes (Shift+Tab), slash commands, thinking, to-dos, diffs,
//! pictures, how full the conversation is, and earlier conversations.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use azalea_core::agent_chat::{
    self, Answer, Ask, Chat, ChatEvent, Command, ModelInfo, Options, Picture, Todo, TodoState,
    ToolUse, TurnStats, Usage, MODES,
};
use azalea_core::agents::{AgentKind, AgentSession};
use futures::StreamExt;
use gpui::Focusable;
use gpui::{
    div, img, list, prelude::*, px, AnyElement, App, ClipboardEntry, ClipboardItem, Context,
    Entity, ExternalPaths, FollowMode, Image, ImageFormat, Keystroke, ListAlignment, ListState,
    ObjectFit, PathPromptOptions, SharedString, StyleRefinement, Task, WeakEntity, Window,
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
/// What the API takes in one picture.
const PICTURE_MAX: usize = 5 * 1024 * 1024;
/// Slash commands shown at once.
const COMMANDS_SHOWN: usize = 7;

enum Row {
    You {
        text: String,
        pictures: Vec<Arc<Image>>,
    },
    Text(String),
    Thinking {
        text: String,
        since: Instant,
        took: Option<Duration>,
    },
    Tool {
        tool: ToolUse,
        /// Whether it worked, and what came out.
        result: Option<(bool, String)>,
    },
    Trouble(String),
    /// A quiet line: how an answer went, or that earlier messages were
    /// summed up.
    Note(String),
}

/// A picture waiting to go with the next message.
struct Attached {
    picture: Picture,
    shown: Arc<Image>,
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
    /// Text to put in the box at the next frame.
    set_input: Option<String>,
    asks: VecDeque<Ask>,
    /// The answers picked so far, by question.
    picked: HashMap<String, Vec<String>>,
    /// Tools and thoughts whose insides are shown.
    open: HashSet<String>,
    /// Said while it was still working; goes out when it is done.
    next: Vec<(String, Vec<Picture>)>,
    busy: bool,
    writing: bool,
    sign_in: bool,
    models: Vec<ModelInfo>,
    model: Option<String>,
    effort: Option<String>,
    /// The permission mode in force, as the program says.
    mode: String,
    commands: Vec<Command>,
    /// The highlighted slash command.
    command_at: usize,
    /// The text for which the list of commands was closed with Escape.
    commands_closed: Option<String>,
    todos: Vec<Todo>,
    todos_open: bool,
    usage: Option<Usage>,
    attached: Vec<Attached>,
    /// Keys the box would take for itself otherwise.
    keys: Option<gpui::Subscription>,
    /// Stopped by the user; the answer that ends says so.
    stopping: bool,
}

fn model_key(kind: AgentKind) -> String {
    format!("azalea.agent.model.{}", kind.id())
}

fn effort_key(kind: AgentKind) -> String {
    format!("azalea.agent.effort.{}", kind.id())
}

/// What the chat calls it. "Claude Code" is the program, with its own look.
pub fn name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude",
        AgentKind::Codex => "Codex",
    }
}

/// A mode as the switch shows it, and what it means.
fn mode_words(mode: &str) -> (&'static str, IconName, &'static str) {
    match mode {
        "acceptEdits" => (
            "Edit freely",
            IconName::Pencil,
            "Changes files without asking; still asks before commands",
        ),
        "plan" => (
            "Plan first",
            IconName::FileText,
            "Looks around and writes a plan; changes nothing until you say so",
        ),
        "auto" => (
            "Auto",
            IconName::Zap,
            "Decides by itself what is safe to do, and asks about the rest",
        ),
        _ => (
            "Ask first",
            IconName::Shield,
            "Asks before it changes a file or runs a command",
        ),
    }
}

fn effort_word(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".into(),
        "minimal" => "Minimal".into(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
    }
}

/// `12.3k` tokens.
fn tokens(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1000.).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1_000_000.).replace(".0M", "M"),
    }
}

fn stats_line(stats: &TurnStats) -> String {
    let took = if stats.seconds >= 60. {
        format!(
            "{}m {}s",
            (stats.seconds / 60.) as u64,
            stats.seconds as u64 % 60
        )
    } else {
        format!("{:.1}s", stats.seconds)
    };
    format!(
        "{took} · {} tokens read · {} written",
        tokens(stats.input_tokens),
        tokens(stats.output_tokens)
    )
}

/// A picture the API takes, from what was pasted, dropped or picked.
fn picture(format: ImageFormat, bytes: Vec<u8>) -> Result<Attached, String> {
    let (media_type, format, bytes) = match format {
        ImageFormat::Png => ("image/png", format, bytes),
        ImageFormat::Jpeg => ("image/jpeg", format, bytes),
        ImageFormat::Gif => ("image/gif", format, bytes),
        ImageFormat::Webp => ("image/webp", format, bytes),
        // The rest goes as PNG.
        _ => {
            let decoded = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
            let mut png = Vec::new();
            decoded
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            ("image/png", ImageFormat::Png, png)
        }
    };
    if bytes.len() > PICTURE_MAX {
        return Err("That picture is larger than 5 MB, the most a message takes.".into());
    }
    Ok(Attached {
        shown: Arc::new(Image::from_bytes(format, bytes.clone())),
        picture: Picture {
            media_type: media_type.into(),
            bytes,
        },
    })
}

fn picture_format(path: &Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    Some(match ext.as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        _ => return None,
    })
}

/// The model's own name: "Default" says which one it is now.
fn model_label(model: &ModelInfo) -> String {
    let name = model
        .name
        .split(" (")
        .next()
        .unwrap_or_default()
        .to_string();
    let now = model
        .about
        .split("(currently ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .filter(|now| !now.is_empty());
    match now {
        Some(now) if model.id == "default" => now.to_string(),
        _ => name,
    }
}

/// `+3 −1` for a change shown as `-`/`+` lines.
fn change_count(body: &str) -> Option<(usize, usize)> {
    let (mut added, mut removed) = (0, 0);
    for line in body.lines() {
        if line.starts_with("+ ") || line == "+" {
            added += 1;
        } else if line.starts_with("- ") || line == "-" {
            removed += 1;
        }
    }
    (added + removed > 0).then_some((added, removed))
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
            set_input: None,
            asks: VecDeque::new(),
            picked: HashMap::new(),
            open: HashSet::new(),
            next: Vec::new(),
            busy: false,
            writing: false,
            sign_in: false,
            models: Vec::new(),
            model: kv::get(&model_key(kind)),
            effort: kv::get(&effort_key(kind)),
            mode: "default".into(),
            commands: Vec::new(),
            command_at: 0,
            commands_closed: None,
            todos: Vec::new(),
            todos_open: true,
            usage: None,
            attached: Vec::new(),
            keys: None,
            stopping: false,
        }
    }

    pub fn kind(&self) -> AgentKind {
        self.kind
    }

    pub fn session(&self) -> &AgentSession {
        &self.session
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
        let options = Options {
            resume: self.thread(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            // A restart keeps the mode; a new chat starts asking first.
            mode: Some(self.mode.clone()).filter(|m| m != "default"),
        };
        let chat = agent_chat::start(
            &bridge::core(cx),
            self.kind,
            pane_id,
            self.session.clone(),
            options,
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
        self.todos.clear();
        self.usage = None;
        self.mode = "default".into();
        self.list.reset(1);
    }

    /// Shows an earlier conversation, to go on with it once it starts.
    pub fn load_past(&mut self, id: &str, cx: &mut Context<Self>) {
        let events = agent_chat::replay(&bridge::core(cx), self.kind, &self.session, id);
        self.clear();
        self.thread = Some(id.to_string());
        for event in events {
            self.show(event);
        }
        self.settle();
        // Earlier rows don't move in.
        let long_ago = Instant::now() - NEW * 2;
        for (born, _) in &mut self.rows {
            *born = long_ago;
        }
        self.list.reset(self.rows.len() + 1);
        self.list.scroll_to_end();
        cx.notify();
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
        self.end_thinking();
        // Whatever still ran was cut short.
        for (_, row) in &mut self.rows {
            if let Row::Tool { result, .. } = row {
                result.get_or_insert((false, "Stopped.".into()));
            }
        }
    }

    fn end_thinking(&mut self) {
        if let Some((_, Row::Thinking { since, took, .. })) = self.rows.last_mut() {
            took.get_or_insert_with(|| since.elapsed());
        }
    }

    fn push(&mut self, row: Row) {
        // The last place in the list is for what goes on right now.
        let at = self.rows.len();
        self.rows.push((Instant::now(), row));
        self.list.splice(at..at, 1);
    }

    fn remeasure_last(&mut self) {
        if let Some(last) = self.rows.len().checked_sub(1) {
            self.list.remeasure_items(last..last + 1);
        }
    }

    pub fn say(&mut self, text: &str, cx: &mut Context<Self>) {
        self.say_with(text, Vec::new(), cx);
    }

    fn say_with(&mut self, text: &str, pictures: Vec<Picture>, cx: &mut Context<Self>) {
        let text = text.trim();
        let Some(chat) = &self.chat else { return };
        if text.is_empty() && pictures.is_empty() {
            return;
        }
        if self.busy {
            self.next.push((text.into(), pictures));
        } else {
            let shown = pictures
                .iter()
                .filter_map(|p| {
                    let format = ImageFormat::from_mime_type(&p.media_type)?;
                    Some(Arc::new(Image::from_bytes(format, p.bytes.clone())))
                })
                .collect();
            chat.say_with(text, pictures);
            self.busy = true;
            // A finished list makes room for the next one.
            if self.todos.iter().all(|t| t.state == TodoState::Done) {
                self.todos.clear();
            }
            self.push(Row::You {
                text: text.into(),
                pictures: shown,
            });
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    /// What an event changes in what is shown. Also used for an earlier
    /// conversation, so it reaches nothing outside the chat.
    fn show(&mut self, event: ChatEvent) {
        match event {
            ChatEvent::Started(id) => self.thread = Some(id),
            ChatEvent::Models { list, current } => {
                self.models = list;
                self.model = current;
            }
            ChatEvent::Commands(list) => self.commands = list,
            ChatEvent::Mode(mode) => self.mode = mode,
            ChatEvent::Effort(effort) => {
                if self.effort.is_none() {
                    self.effort = Some(effort);
                }
            }
            ChatEvent::Thinking { text, fresh } => {
                match self.rows.last_mut() {
                    Some((
                        _,
                        Row::Thinking {
                            text: so_far,
                            took: None,
                            ..
                        },
                    )) if !fresh => so_far.push_str(&text),
                    _ => {
                        self.end_thinking();
                        self.push(Row::Thinking {
                            text,
                            since: Instant::now(),
                            took: None,
                        })
                    }
                }
                self.remeasure_last();
            }
            ChatEvent::Text { text, fresh } => {
                self.end_thinking();
                self.writing = true;
                match self.rows.last_mut() {
                    Some((_, Row::Text(said))) if !fresh => said.push_str(&text),
                    _ => self.push(Row::Text(text)),
                }
                self.remeasure_last();
            }
            ChatEvent::You(text) => self.push(Row::You {
                text,
                pictures: Vec::new(),
            }),
            ChatEvent::Tool(tool) => {
                self.end_thinking();
                self.push(Row::Tool { tool, result: None })
            }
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
            ChatEvent::Todos(list) => self.todos = list,
            ChatEvent::Compacted => self.push(Row::Note(
                "Earlier messages were summed up to make room".into(),
            )),
            ChatEvent::Turn(stats) => self.push(Row::Note(stats_line(&stats))),
            ChatEvent::Usage(usage) => self.usage = Some(usage),
            ChatEvent::Trouble(text) => self.push(Row::Trouble(text)),
            ChatEvent::Ask(ask) => self.asks.push_back(ask),
            ChatEvent::AskGone(id) => self.asks.retain(|ask| ask.id != id),
            ChatEvent::Done { error } => {
                self.settle();
                if std::mem::take(&mut self.stopping) {
                    self.push(Row::Note("Stopped".into()));
                }
                if let Some(error) = error {
                    self.push(Row::Trouble(error));
                }
            }
            ChatEvent::SignIn => self.sign_in = true,
            ChatEvent::Ended(error) => {
                self.stop();
                if let Some(error) = error {
                    self.push(Row::Trouble(error));
                }
            }
        }
    }

    fn on_event(&mut self, pane_id: &str, event: ChatEvent, cx: &mut Context<Self>) {
        let was_writing = std::mem::take(&mut self.writing);
        let (asks, done, ended, started) = (
            matches!(event, ChatEvent::Ask(_)),
            matches!(event, ChatEvent::Done { .. }),
            matches!(event, ChatEvent::Ended(_)),
            matches!(
                event,
                ChatEvent::Started(_)
                    | ChatEvent::Usage(_)
                    | ChatEvent::Mode(_)
                    | ChatEvent::Effort(_)
            ),
        );
        self.show(event);
        if started {
            self.writing = was_writing;
        }
        let mut call = asks;
        if done {
            if self.next.is_empty() {
                call = true;
            } else {
                let next = std::mem::take(&mut self.next);
                let text: Vec<String> = next.iter().map(|(t, _)| t.clone()).collect();
                let pictures = next.into_iter().flat_map(|(_, p)| p).collect();
                self.say_with(&text.join("\n\n"), pictures, cx);
            }
        }
        if ended {
            let id = pane_id.to_string();
            let _ = self.app.update(cx, |app, cx| app.on_agent_exit(&id, cx));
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

    fn input_text(&self, cx: &App) -> String {
        self.input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// The slash commands that fit what is typed, while only a command is.
    fn matching_commands(&self, typed: &str) -> Vec<Command> {
        let Some(word) = typed.strip_prefix('/') else {
            return Vec::new();
        };
        if word.contains(char::is_whitespace) || self.commands_closed.as_deref() == Some(typed) {
            return Vec::new();
        }
        let word = word.to_lowercase();
        let mut first: Vec<Command> = Vec::new();
        let mut then: Vec<Command> = Vec::new();
        for command in self
            .local_commands()
            .into_iter()
            .chain(self.commands.clone())
        {
            if first.iter().chain(&then).any(|c| c.name == command.name) {
                continue;
            }
            let name = command.name.to_lowercase();
            if name.starts_with(&word) {
                first.push(command);
            } else if name.contains(&word) {
                then.push(command);
            }
        }
        first.extend(then);
        first.truncate(COMMANDS_SHOWN);
        first
    }

    /// The commands the chat itself takes.
    fn local_commands(&self) -> Vec<Command> {
        let command = |name: &str, about: &str| Command {
            name: name.into(),
            about: about.into(),
            hint: String::new(),
        };
        let mut list = vec![
            command("new", "Start a new conversation"),
            command("model", "Pick the model and its effort"),
        ];
        if self.kind == AgentKind::Claude {
            list.push(command("mode", "Pick how much it may do without asking"));
            list.push(command("resume", "Go on with an earlier conversation"));
        }
        list
    }

    /// Puts a command in the box, ready for what goes after it.
    fn complete_command(&mut self, command: &Command, window: &mut Window, cx: &mut Context<Self>) {
        let local = ["new", "model", "mode", "resume"].contains(&command.name.as_str());
        if local || command.hint.is_empty() {
            self.clear_input = true;
            self.run_command(&format!("/{}", command.name), window, cx);
        } else {
            self.set_input = Some(format!("/{} ", command.name));
            self.wants_focus = true;
        }
        self.command_at = 0;
        cx.notify();
    }

    /// The chat's own commands; the rest goes to the agent as it is.
    fn run_command(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        match text.trim() {
            "/new" | "/clear" => {
                let app = self.app.clone();
                window.defer(cx, move |_, cx| {
                    let _ = app.update(cx, |app, cx| app.new_agent_chat(cx));
                });
            }
            "/model" | "/effort" => self.model_menu(window, cx),
            "/mode" if self.kind == AgentKind::Claude => self.mode_menu(window, cx),
            "/resume" if self.kind == AgentKind::Claude => {
                let app = self.app.clone();
                let at = window.mouse_position();
                window.defer(cx, move |_, cx| {
                    let _ = app.update(cx, |app, cx| app.past_agent_chats(at, cx));
                });
            }
            other => self.say(other, cx),
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input_text(cx).trim().to_string();
        if (text.is_empty() && self.attached.is_empty()) || self.chat.is_none() {
            return;
        }
        // Enter on a command that is only begun picks the highlighted one.
        let matching = self.matching_commands(&text);
        if let Some(command) = matching.get(self.command_at.min(matching.len().saturating_sub(1))) {
            if text != format!("/{}", command.name) {
                let command = command.clone();
                return self.complete_command(&command, window, cx);
            }
        }
        self.clear_input = true;
        // Typed words answer the first open question.
        let open = self.asks.front().and_then(|ask| {
            let mut open = ask.questions.iter();
            open.position(|q| !self.picked.contains_key(&q.id))
        });
        match open {
            Some(question) if !text.is_empty() => {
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
            _ if text.starts_with('/') && self.attached.is_empty() => {
                self.run_command(&text, window, cx)
            }
            _ => {
                let pictures = self.attached.drain(..).map(|a| a.picture).collect();
                self.say_with(&text, pictures, cx);
            }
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

    fn choose_effort(&mut self, effort: String, cx: &mut Context<Self>) {
        kv::set(&effort_key(self.kind), &effort);
        if let Some(chat) = &self.chat {
            chat.set_effort(&effort);
        }
        self.effort = Some(effort);
        cx.notify();
    }

    /// Asks the program to switch; the switch moves once it says it did.
    fn choose_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        match &self.chat {
            Some(chat) => chat.set_mode(mode),
            None => self.mode = mode.into(),
        }
        cx.notify();
    }

    /// Shift+Tab, as in Claude Code.
    fn next_mode(&mut self, cx: &mut Context<Self>) {
        let at = MODES.iter().position(|m| *m == self.mode).unwrap_or(0);
        let next = MODES[(at + 1) % MODES.len()];
        self.choose_mode(next, cx);
    }

    fn current_model(&self) -> Option<&ModelInfo> {
        let model = self.model.as_ref()?;
        self.models.iter().find(|m| &m.id == model)
    }

    fn open_menu(
        &mut self,
        sections: Vec<MenuSection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = window.mouse_position();
        let _ = self
            .app
            .update(cx, |app, cx| app.open_menu(at, sections, cx));
    }

    fn model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let models = self
            .models
            .iter()
            .map(|m| {
                let (this, model) = (this.clone(), m.id.clone());
                MenuItem {
                    id: format!("model-{}", m.id).into(),
                    label: m.name.clone().into(),
                    icon: (self.model.as_ref() == Some(&m.id)).then_some(IconName::Tick),
                    danger: false,
                    disabled: false,
                    action: Rc::new(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.choose_model(model.clone(), cx));
                    }),
                }
            })
            .collect();
        let mut sections = vec![MenuSection(models)];
        let efforts = self
            .current_model()
            .map(|m| m.efforts.clone())
            .unwrap_or_default();
        if !efforts.is_empty() {
            let current = self
                .effort
                .clone()
                .or_else(|| self.current_model().and_then(|m| m.default_effort.clone()));
            let items = efforts
                .into_iter()
                .map(|effort| {
                    let (this, chosen) = (this.clone(), effort.clone());
                    MenuItem {
                        id: format!("effort-{effort}").into(),
                        label: format!("{} effort", effort_word(&effort)).into(),
                        icon: (current.as_ref() == Some(&effort)).then_some(IconName::Tick),
                        danger: false,
                        disabled: false,
                        action: Rc::new(move |_, _, cx| {
                            let _ =
                                this.update(cx, |this, cx| this.choose_effort(chosen.clone(), cx));
                        }),
                    }
                })
                .collect();
            sections.push(MenuSection(items));
        }
        self.open_menu(sections, window, cx);
    }

    fn mode_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let items = MODES
            .iter()
            .map(|mode| {
                let (this, chosen) = (this.clone(), mode.to_string());
                let (label, name, _) = mode_words(mode);
                MenuItem {
                    id: format!("mode-{mode}").into(),
                    label: label.into(),
                    icon: Some(if self.mode == *mode {
                        IconName::Tick
                    } else {
                        name
                    }),
                    danger: false,
                    disabled: false,
                    action: Rc::new(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.choose_mode(&chosen, cx));
                    }),
                }
            })
            .collect();
        self.open_menu(vec![MenuSection(items)], window, cx);
    }

    fn attach(&mut self, result: Result<Attached, String>, cx: &mut Context<Self>) {
        match result {
            Ok(attached) => self.attached.push(attached),
            Err(error) => self.push(Row::Trouble(error)),
        }
        cx.notify();
    }

    /// Pictures go with the message; other files are named for it to read.
    fn add_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        let mut named = Vec::new();
        for path in paths {
            match picture_format(path) {
                Some(format) => {
                    let read = std::fs::read(path).map_err(|e| e.to_string());
                    self.attach(read.and_then(|bytes| picture(format, bytes)), cx);
                }
                None => named.push(format!("@{}", path.display())),
            }
        }
        if !named.is_empty() {
            let mut text = self.input_text(cx);
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            text.push_str(&named.join(" "));
            text.push(' ');
            self.set_input = Some(text);
            self.wants_focus = true;
        }
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.add_paths(&paths, cx));
        })
        .detach();
    }

    /// Ctrl+V with a picture on the clipboard attaches it; text pastes as
    /// usual.
    fn paste_picture(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let mut found = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    found = true;
                    self.attach(picture(image.format, image.bytes.clone()), cx);
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    found = true;
                    self.add_paths(&paths.0, cx);
                }
                ClipboardEntry::String(_) => {}
            }
        }
        found
    }

    /// Keys for the list of commands, the mode, stopping and pasting
    /// pictures. True when the key was used here.
    fn on_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = keystroke.key.as_str();
        let m = &keystroke.modifiers;
        let typed = self.input_text(cx);
        let matching = self.matching_commands(&typed);
        if !matching.is_empty() && !m.control && !m.alt && !m.platform {
            match key {
                "up" => {
                    self.command_at = (self.command_at + matching.len() - 1) % matching.len();
                }
                "down" => self.command_at = (self.command_at + 1) % matching.len(),
                "tab" if !m.shift => {
                    let command = matching[self.command_at.min(matching.len() - 1)].clone();
                    self.complete_command(&command, window, cx);
                }
                "escape" => self.commands_closed = Some(typed),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        match key {
            "tab" if m.shift && self.kind == AgentKind::Claude => {
                self.next_mode(cx);
                true
            }
            "escape" if self.busy => {
                if let Some(chat) = &self.chat {
                    chat.interrupt();
                    self.stopping = true;
                }
                self.next.clear();
                cx.notify();
                true
            }
            "v" if (m.control || m.platform) && !m.shift && !m.alt => self.paste_picture(cx),
            _ => false,
        }
    }

    fn toggle(&mut self, key: String, cx: &mut Context<Self>) {
        // What was clicked stays where it is.
        self.list.pause_following_tail();
        if !self.open.remove(&key) {
            self.open.insert(key);
        }
        let rows = self.rows.len();
        self.list.remeasure_items(0..rows);
        cx.notify();
    }

    fn row(&self, i: usize, this: &Entity<Self>, cx: &App) -> AnyElement {
        let Some((born, row)) = self.rows.get(i) else {
            return self.now(cx);
        };
        let t = cx.az();
        let el = div().px_4().py_1p5().w_full();
        let el = match row {
            Row::You { text, pictures } => el.pt_3().flex().justify_end().child(
                div()
                    .max_w(gpui::relative(0.88))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1p5()
                    .when(!pictures.is_empty(), |d| {
                        d.child(div().flex().flex_wrap().justify_end().gap_1p5().children(
                            pictures.iter().map(|picture| {
                                img(picture.clone())
                                    .max_w(px(220.))
                                    .max_h(px(160.))
                                    .object_fit(ObjectFit::Contain)
                                    .rounded_lg_tw()
                            }),
                        ))
                    })
                    .when(!text.is_empty(), |d| {
                        d.child(
                            div()
                                .rounded_lg_tw()
                                .bg(t.bg_card_hover)
                                .px_3()
                                .py_2()
                                .text_sm_tw()
                                .text_color(t.text)
                                .child(text.clone()),
                        )
                    }),
            ),
            Row::Text(text) => {
                let terminal = self.session.terminal_id.clone();
                let id = SharedString::from(format!("agent-text-{i}"));
                let group = SharedString::from(format!("agent-text-group-{i}"));
                let copied = text.clone();
                el.group(group.clone())
                    .relative()
                    .text_sm_tw()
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
                    .when(!self.writing || i + 1 < self.rows.len(), |d| {
                        d.child(
                            div()
                                .id(("agent-copy", i))
                                .absolute()
                                .bottom_0()
                                .right(px(10.))
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .rounded_md_tw()
                                .p_1()
                                .cursor_pointer()
                                .bg(t.bg_panel)
                                .text_color(t.text_muted)
                                .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                                .tooltip(crate::ui::tooltip::text("Copy"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                                })
                                .child(icon(IconName::Copy).size(13.)),
                        )
                    })
            }
            Row::Thinking { text, since, took } => {
                let key = format!("think-{i}");
                let open = self.open.contains(&key) && !text.is_empty();
                let title = match took {
                    None => "Thinking".to_string(),
                    Some(took) if took.as_secs() >= 1 => {
                        format!("Thought for {}s", took.as_secs())
                    }
                    Some(_) => "Thought".to_string(),
                };
                let _ = since;
                let toggled = this.clone();
                let preview = text
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or_default()
                    .to_string();
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(("agent-think", i))
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .when(!text.is_empty(), |d| {
                                    d.cursor_pointer()
                                        .hover(|d| d.text_color(t.text_secondary))
                                        .on_click(move |_, _, cx| {
                                            toggled
                                                .update(cx, |this, cx| this.toggle(key.clone(), cx))
                                        })
                                })
                                .child(if took.is_none() {
                                    working(t.text_muted)
                                } else {
                                    icon(IconName::Activity).size(13.).into_any_element()
                                })
                                .child(title)
                                .when(!text.is_empty(), |d| {
                                    d.child(
                                        icon(if open {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .size(12.),
                                    )
                                }),
                        )
                        .when(!open && took.is_none() && !preview.is_empty(), |d| {
                            d.child(
                                div()
                                    .mt_1()
                                    .pl_5()
                                    .truncate()
                                    .text_xs_tw()
                                    .italic()
                                    .text_color(t.text_muted)
                                    .child(preview),
                            )
                        })
                        .when(open, |d| {
                            d.child(
                                div()
                                    .mt_1p5()
                                    .ml_1p5()
                                    .pl_3()
                                    .border_l_2()
                                    .border_color(t.border_subtle)
                                    .text_xs_tw()
                                    .line_height(r(1.45))
                                    .text_color(t.text_secondary)
                                    .child(text.clone()),
                            )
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
            Row::Note(text) => el.py_0p5().child(
                div()
                    .text_px(11.5)
                    .text_color(t.text_muted)
                    .child(text.clone()),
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
        // A change shows what it changed; what it says back is a line of
        // thanks.
        let failed = matches!(result, Some((false, _)));
        let inside = match (&tool.body, &output) {
            (Some(body), Some(output)) if failed => Some(format!("{output}\n\n{body}")),
            (Some(body), _) => Some(body.clone()),
            (None, output) => output.clone(),
        };
        let counts = tool.body.as_deref().and_then(change_count);
        let key = format!("tool-{}", tool.id);
        let open = self.open.contains(&key);
        let title = match result {
            Some((true, _)) => tool.words.done.clone(),
            Some((false, _)) => format!("{}, failed", tool.words.done),
            None if asked => "Waiting for your answer".into(),
            None => tool.words.doing.clone(),
        };
        let first = tool.detail.lines().next().unwrap_or_default().to_string();
        let toggled = this.clone();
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
                    .when(inside.is_some(), |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(t.bg_card_hover))
                            .on_click(move |_, _, cx| {
                                toggled.update(cx, |this, cx| this.toggle(key.clone(), cx))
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
                    .children(counts.map(|(added, removed)| {
                        div()
                            .flex()
                            .flex_none()
                            .gap_1p5()
                            .mono()
                            .text_px(12.)
                            .child(div().text_color(t.host_green).child(format!("+{added}")))
                            .child(div().text_color(t.danger).child(format!("−{removed}")))
                    }))
                    .when(inside.is_some(), |d| {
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
            .children(inside.filter(|_| open).map(|inside| {
                let id = SharedString::from(format!("agent-out-{}", tool.id));
                rise_in(
                    SharedString::from(format!("{id}-in")),
                    div()
                        .border_t_1()
                        .border_color(t.border_subtle)
                        .bg(t.terminal_bg)
                        .child(if counts.is_some() {
                            diff_box(id, &inside, cx)
                        } else {
                            mono_box(id, inside, cx)
                        }),
                )
            }))
            .into_any_element()
    }

    /// The end of the list: what goes on, or what could be asked.
    fn now(&self, cx: &App) -> AnyElement {
        let t = cx.az();
        let running = matches!(
            self.rows.last(),
            Some((
                _,
                Row::Tool { result: None, .. } | Row::Thinking { took: None, .. }
            ))
        );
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
            .child("Working")
            .child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .opacity(0.8)
                    .child("Esc to stop"),
            )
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
                .child(if change_count(&text).is_some() {
                    diff_box(id.into(), &text, cx)
                } else {
                    mono_box(id.into(), text, cx)
                })
        };
        let body: Option<AnyElement> = ask.body.clone().map(|body| {
            if ask.plan {
                // A plan is written to be read.
                div()
                    .id("agent-plan")
                    .max_h(rpx(22.))
                    .overflow_y_scroll()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .px_3()
                    .py_2()
                    .text_sm_tw()
                    .text_color(t.text)
                    .child(
                        TextView::markdown("agent-plan-text", body)
                            .selectable(true)
                            .style(markdown_style(cx)),
                    )
                    .into_any_element()
            } else {
                block("agent-ask-body", body, cx).into_any_element()
            }
        });
        let (yes, always, no) = if ask.plan {
            (
                "Start, ask before edits",
                "Start, edit freely",
                "Keep planning",
            )
        } else {
            ("Allow", "Always allow", "Don't allow")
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
            .children(body)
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
                            .label(yes)
                            .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::Yes, cx))),
                    )
                    .when(ask.always, |d| {
                        let tip = if ask.plan {
                            "It changes files without asking; it still asks before commands"
                        } else {
                            "It won't ask again before doing this kind of thing"
                        };
                        d.child(
                            div()
                                .id("agent-always-tip")
                                .tooltip(crate::ui::tooltip::text(tip))
                                .child(
                                    button("agent-always")
                                        .secondary()
                                        .sm()
                                        .label(always)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.answer(Answer::Always, cx)
                                        })),
                                ),
                        )
                    })
                    .child(
                        button("agent-no")
                            .ghost()
                            .sm()
                            .label(no)
                            .on_click(cx.listener(|this, _, _, cx| this.answer(Answer::No, cx))),
                    ),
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

    /// Its to-do list, above the box, as long as there is one.
    fn todos_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.todos.is_empty() {
            return None;
        }
        let t = cx.az().clone();
        let done = self
            .todos
            .iter()
            .filter(|todo| todo.state == TodoState::Done)
            .count();
        // Out of the way while a question is up, and once all are done.
        let all_done = done == self.todos.len() && !self.busy;
        let open = self.todos_open && self.asks.is_empty() && !all_done;
        let now = self
            .todos
            .iter()
            .find(|todo| todo.state == TodoState::Doing)
            .map(|todo| todo.text.clone());
        let rows = self.todos.iter().enumerate().map(|(i, todo)| {
            let (mark, color, text) = match todo.state {
                TodoState::Done => (
                    icon(IconName::Tick).size(13.).into_any_element(),
                    t.host_green,
                    t.text_muted,
                ),
                TodoState::Doing => (
                    icon(IconName::Loader2).spin().size(13.).into_any_element(),
                    t.accent,
                    t.text,
                ),
                TodoState::Waiting => (
                    div()
                        .size(px(11.))
                        .m(px(1.))
                        .rounded_full()
                        .border_1()
                        .border_color(t.text_muted)
                        .into_any_element(),
                    t.text_muted,
                    t.text_secondary,
                ),
            };
            div()
                .id(("agent-todo", i))
                .flex()
                .items_start()
                .gap_2()
                .py_0p5()
                .child(div().flex_none().pt_0p5().text_color(color).child(mark))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_xs_tw()
                        .text_color(text)
                        .when(todo.state == TodoState::Done, |d| d.line_through())
                        .child(todo.text.clone()),
                )
        });
        Some(
            div()
                .mx_3()
                .mb_2()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_card)
                .child(
                    div()
                        .id("agent-todos-head")
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .cursor_pointer()
                        .text_xs_tw()
                        .text_color(t.text_secondary)
                        .hover(|d| d.text_color(t.text))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.todos_open = !this.todos_open;
                            cx.notify();
                        }))
                        .child(icon(IconName::Check).size(13.))
                        .child(div().flex_none().semibold().child("To-dos"))
                        .child(
                            div()
                                .flex_none()
                                .text_color(t.text_muted)
                                .child(format!("{done} of {}", self.todos.len())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(t.text_muted)
                                .when(!open, |d| d.children(now)),
                        )
                        .child(
                            icon(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronUp
                            })
                            .size(12.),
                        ),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .id("agent-todos")
                            .max_h(rpx(11.))
                            .overflow_y_scroll()
                            .px_3()
                            .pb_2()
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }

    /// The slash commands that fit what is typed.
    fn commands_list(&mut self, typed: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let matching = self.matching_commands(typed);
        if matching.is_empty() {
            self.command_at = 0;
            return None;
        }
        self.command_at = self.command_at.min(matching.len() - 1);
        let t = cx.az().clone();
        let rows = matching.into_iter().enumerate().map(|(i, command)| {
            let on = i == self.command_at;
            let picked = command.clone();
            div()
                .id(("agent-command", i))
                .flex()
                .items_baseline()
                .gap_2()
                .rounded_md_tw()
                .px_2()
                .py_1p5()
                .cursor_pointer()
                .when(on, |d| d.bg(t.bg_card_hover))
                .hover(|d| d.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.complete_command(&picked, window, cx)
                }))
                .child(
                    div()
                        .flex_none()
                        .mono()
                        .text_px(12.5)
                        .text_color(t.text)
                        .child(format!("/{}", command.name)),
                )
                .when(!command.hint.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .max_w(px(120.))
                            .truncate()
                            .mono()
                            .text_px(11.5)
                            .text_color(t.text_muted)
                            .child(command.hint.clone()),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(command.about.clone()),
                )
        });
        Some(rise_in(
            "agent-commands-in",
            div()
                .mx_3()
                .mb_1p5()
                .p_1()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border)
                .bg(t.bg_card)
                .children(rows)
                .child(
                    div()
                        .px_2()
                        .pt_1()
                        .text_px(11.)
                        .text_color(t.text_muted)
                        .child("↑↓ to pick · Tab or Enter to use · Esc to close"),
                ),
        ))
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = match self.input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 10)
                        .submit_on_enter(true)
                });
                // The box's own keys come before any listener, so these are
                // taken first, while it has focus.
                let (this, watched) = (cx.entity().downgrade(), input.downgrade());
                self.keys = Some(cx.intercept_keystrokes(move |ev, window, cx| {
                    let (Some(this), Some(input)) = (this.upgrade(), watched.upgrade()) else {
                        return;
                    };
                    if !input.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    if this.update(cx, |this, cx| this.on_key(&ev.keystroke, window, cx)) {
                        cx.stop_propagation();
                    }
                }));
                cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
                    match ev {
                        InputEvent::Change => {
                            this.command_at = 0;
                            cx.notify()
                        }
                        // Shift+Enter is a new line.
                        InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                        _ => {}
                    }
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
            format!("Ask {}, or type / for commands", name(self.kind))
        };
        let (clear, focus, set) = (
            std::mem::take(&mut self.clear_input),
            std::mem::take(&mut self.wants_focus),
            self.set_input.take(),
        );
        let new_hint = self.hint != hint;
        input.update(cx, |input, cx| {
            if clear {
                input.set_value("", window, cx);
            }
            if let Some(text) = set {
                input.set_value(text, window, cx);
            }
            if focus {
                input.focus(window, cx);
            }
            if new_hint {
                input.set_placeholder(hint.clone(), window, cx);
            }
        });
        self.hint = hint;
        let typed = input.read(cx).value().to_string();
        let commands = self.commands_list(&typed, cx);
        let t = cx.az().clone();
        let ready = (!typed.trim().is_empty() || !self.attached.is_empty()) && self.chat.is_some();
        let model = self
            .current_model()
            .map(model_label)
            .or_else(|| self.model.clone());
        let takes_effort = self.current_model().is_some_and(|m| !m.efforts.is_empty());
        let effort = self
            .effort
            .clone()
            .filter(|e| takes_effort && self.current_model().is_some_and(|m| m.efforts.contains(e)))
            .map(|e| effort_word(&e));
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
        let chip = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .min_w_0()
                .items_center()
                .gap_1()
                .rounded_md_tw()
                .px_1p5()
                .py_1()
                .text_xs_tw()
                .text_color(t.text_muted)
                .cursor_pointer()
                .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
        };
        let next = self.next.iter().enumerate().map(|(i, (text, pictures))| {
            let text = if text.is_empty() {
                format!("{} picture(s)", pictures.len())
            } else {
                text.clone()
            };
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
                    .child(div().min_w_0().flex_1().truncate().child(text))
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
        let attached = self.attached.iter().enumerate().map(|(i, attached)| {
            div()
                .id(("agent-attached", i))
                .relative()
                .size(px(52.))
                .flex_none()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .overflow_hidden()
                .child(
                    img(attached.shown.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
                .child(
                    div()
                        .id(("agent-attached-x", i))
                        .absolute()
                        .top(px(2.))
                        .right(px(2.))
                        .rounded_full()
                        .p(px(2.))
                        .cursor_pointer()
                        .bg(t.bg_panel)
                        .text_color(t.text_secondary)
                        .hover(|d| d.text_color(t.text))
                        .tooltip(crate::ui::tooltip::text("Remove"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if i < this.attached.len() {
                                this.attached.remove(i);
                            }
                            cx.notify();
                        }))
                        .child(icon(IconName::X).size(10.)),
                )
        });
        let attached: Vec<_> = attached.collect();
        let (mode_label, mode_icon, mode_about) = mode_words(&self.mode);
        let usage = self.usage.clone().filter(|u| u.max_tokens > 0);
        let usage_tip = usage.as_ref().map(|u| {
            let mut tip = format!(
                "{} of {} tokens in this conversation",
                tokens(u.used_tokens),
                tokens(u.max_tokens)
            );
            if let Some(cost) = u.cost_usd {
                tip.push_str(&format!(" · ${cost:.2} so far"));
            }
            tip.push_str(". /compact makes room.");
            tip
        });
        div()
            .flex_none()
            .children(next)
            .children(commands)
            .child(
                div()
                    .mx_3()
                    .mb_3()
                    .rounded_xl_tw()
                    .border_1()
                    .border_color(if self.mode == "plan" {
                        t.accent.opacity(0.6)
                    } else {
                        t.border
                    })
                    .bg(t.bg_input)
                    .when(!attached.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_1p5()
                                .px_2()
                                .pt_2()
                                .children(attached),
                        )
                    })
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
                            .gap_1()
                            .px_1p5()
                            .pb_1p5()
                            .pt_1()
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap_0p5()
                                    .child(
                                        chip("agent-attach")
                                            .tooltip(crate::ui::tooltip::text(
                                                "Attach pictures or files (or paste, or drop them here)",
                                            ))
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.pick_files(cx)),
                                            )
                                            .child(icon(IconName::Plus).size(14.)),
                                    )
                                    .when(self.kind == AgentKind::Claude, |d| {
                                        d.child(
                                            chip("agent-mode")
                                                .when(self.mode != "default", |d| {
                                                    d.text_color(t.text_secondary)
                                                })
                                                .tooltip(crate::ui::tooltip::text(format!(
                                                    "{mode_about}. Shift+Tab switches."
                                                )))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.mode_menu(window, cx)
                                                }))
                                                .child(icon(mode_icon).size(13.))
                                                .child(div().truncate().child(mode_label)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap_1()
                                    .when(!self.models.is_empty(), |d| {
                                        d.child(
                                            chip("agent-model")
                                                .tooltip(crate::ui::tooltip::text(
                                                    "Model and effort",
                                                ))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.model_menu(window, cx)
                                                }))
                                                .child(
                                                    div().truncate().child(model.unwrap_or_default()),
                                                )
                                                .children(effort.map(|effort| {
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .gap_1()
                                                        .child(icon(IconName::Gauge).size(12.))
                                                        .child(effort)
                                                }))
                                                .child(icon(IconName::ChevronDown).size(12.)),
                                        )
                                    })
                                    .children(usage.map(|u| {
                                        let color = if u.percent >= 85 {
                                            t.danger
                                        } else if u.percent >= 60 {
                                            t.host_yellow
                                        } else {
                                            t.text_muted
                                        };
                                        div()
                                            .id("agent-usage")
                                            .flex()
                                            .flex_none()
                                            .items_center()
                                            .gap_1()
                                            .px_1()
                                            .text_px(11.)
                                            .text_color(t.text_muted)
                                            .tooltip(crate::ui::tooltip::text(
                                                usage_tip.clone().unwrap_or_default(),
                                            ))
                                            .child(
                                                div()
                                                    .w(px(22.))
                                                    .h(px(4.))
                                                    .rounded_full()
                                                    .bg(t.border)
                                                    .child(
                                                        div()
                                                            .h_full()
                                                            .rounded_full()
                                                            .bg(color)
                                                            .w(px(22. * u.percent.max(4) as f32
                                                                / 100.)),
                                                    ),
                                            )
                                            .child(format!("{}%", u.percent))
                                    }))
                                    .child(if self.busy && !ready {
                                        round("agent-stop", IconName::Square, true)
                                            .cursor_pointer()
                                            .tooltip(crate::ui::tooltip::text("Stop (Esc)"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(chat) = &this.chat {
                                                    chat.interrupt();
                                                    this.stopping = true;
                                                }
                                                this.next.clear();
                                                cx.notify();
                                            }))
                                    } else {
                                        round("agent-send", IconName::ArrowUp, ready).when(
                                            ready,
                                            |d| {
                                                d.cursor_pointer()
                                                    .tooltip(crate::ui::tooltip::text("Send"))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| this.submit(window, cx),
                                                    ))
                                            },
                                        )
                                    }),
                            ),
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

/// `-` and `+` lines on red and green, as a diff reads.
fn diff_box(id: SharedString, text: &str, cx: &App) -> AnyElement {
    let t = cx.az();
    let lines = text.lines().map(|line| {
        let (mark, rest, color, bg) = if let Some(rest) = line.strip_prefix('+') {
            ("+", rest, t.host_green, Some(t.host_green.opacity(0.12)))
        } else if let Some(rest) = line.strip_prefix('-') {
            ("-", rest, t.danger, Some(t.danger.opacity(0.12)))
        } else {
            (" ", line, t.text_muted, None)
        };
        let rest = rest.strip_prefix(' ').unwrap_or(rest).to_string();
        div()
            .flex()
            .px_3()
            .when_some(bg, |d, bg| d.bg(bg))
            .child(div().flex_none().w(px(14.)).text_color(color).child(mark))
            .child(div().min_w_0().flex_1().text_color(t.text_secondary).child(
                if rest.is_empty() {
                    " ".to_string()
                } else {
                    rest
                },
            ))
    });
    div()
        .id(id)
        .max_h(rpx(18.))
        .overflow_y_scroll()
        .py_2()
        .mono()
        .text_px(12.5)
        .children(lines.collect::<Vec<_>>())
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
        let todos = self.todos_card(cx);
        let t = cx.az().clone();
        div()
            .id("agent-chat")
            .flex()
            .flex_col()
            .size_full()
            .min_h(spx(0.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add_paths(&paths.0, cx)))
            .drag_over::<ExternalPaths>(move |d, _, _, _| d.bg(t.accent.opacity(0.06)))
            .child(body)
            .children(todos)
            .children(ask)
            .children(sign_in)
            .child(self.composer(window, cx))
    }
}
