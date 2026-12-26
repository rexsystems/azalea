//! Claude Code and Codex as a conversation instead of a terminal program.
//!
//! Both have a mode for other apps: they read and write one JSON message per
//! line. [`Claude`] and [`Codex`] turn those into the same [`ChatEvent`]s.
//! What runs is still the program the user installed, with its own sign-in.

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::agents::{self, AgentKind, AgentSession, Mode, Program, SERVER_NAME};
use crate::host::{async_runtime, AppHandle};

/// Of one tool's output. The rest is only for the agent.
const OUTPUT_MAX: usize = 20_000;

/// A model the agent offers, and the effort levels it takes.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub about: String,
    /// From least to most. Empty when the model has no such setting.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// The model an alias such as `default` or `opus` stands for now, such
    /// as `claude-opus-5-6`.
    pub resolved: Option<String>,
}

/// `claude-opus-5-6` → `Opus 5.6`, `claude-sonnet-4-5-20250929` → `Sonnet
/// 4.5`. Anything else stays as it is.
pub fn model_name(id: &str) -> String {
    let base = id.split('[').next().unwrap_or(id);
    let Some(rest) = base.strip_prefix("claude-") else {
        return id.to_string();
    };
    let mut parts: Vec<&str> = rest.split('-').collect();
    // A date at the end.
    if parts
        .last()
        .is_some_and(|p| p.len() == 8 && p.chars().all(|c| c.is_ascii_digit()))
    {
        parts.pop();
    }
    let Some((family, version)) = parts.split_first() else {
        return id.to_string();
    };
    if family.is_empty()
        || version
            .iter()
            .any(|v| !v.chars().all(|c| c.is_ascii_digit()))
    {
        return id.to_string();
    }
    let mut name = family[..1].to_uppercase() + &family[1..];
    if !version.is_empty() {
        name.push(' ');
        name.push_str(&version.join("."));
    }
    name
}

/// A slash command the agent takes, as `/name`.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub about: String,
    /// What goes after the name, such as `[model]`.
    pub hint: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TodoState {
    Waiting,
    Doing,
    Done,
}

/// A step of the agent's own to-do list.
#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub text: String,
    pub state: TodoState,
}

/// A picture sent with a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    pub bytes: Vec<u8>,
}

impl Picture {
    fn base64(&self) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&self.bytes)
    }
}

/// How one answer went.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TurnStats {
    pub seconds: f64,
    /// Read, including what came from the cache.
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// How full the conversation is, and what it cost so far.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Usage {
    pub used_tokens: u64,
    pub max_tokens: u64,
    pub percent: u32,
    /// What the session cost on an API key. None on a subscription.
    pub cost_usd: Option<f64>,
}

/// How much the agent may do without asking. Claude Code's names.
pub const MODES: [&str; 4] = ["default", "acceptEdits", "plan", "auto"];

#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    /// The conversation's id, to pick it up again.
    Started(String),
    /// Each model, and the one in use.
    Models {
        list: Vec<ModelInfo>,
        current: Option<String>,
    },
    /// The slash commands it takes.
    Commands(Vec<Command>),
    /// The permission mode now in force (one of [`MODES`] or another the
    /// program has).
    Mode(String),
    /// The effort level in force when none was picked.
    Effort(String),
    /// The model that answers, as the program names it: `claude-opus-5-6`.
    Using(String),
    /// What it thinks before it answers, where the model shows that.
    /// `fresh` starts a new block.
    Thinking {
        text: String,
        fresh: bool,
    },
    /// More of the answer. `fresh` starts a new part of it.
    Text {
        text: String,
        fresh: bool,
    },
    /// Something the user said, read back from an earlier conversation.
    You(String),
    Tool(ToolUse),
    /// Its to-do list, whole, each time it changes.
    Todos(Vec<Todo>),
    /// The conversation was summed up to make room.
    Compacted,
    Turn(TurnStats),
    Usage(Usage),
    /// Something it could not do, while the conversation goes on.
    Trouble(String),
    ToolDone {
        id: String,
        ok: bool,
        output: String,
    },
    Ask(Ask),
    /// The question was settled some other way.
    AskGone(String),
    /// The agent is done and waits for the next message.
    Done {
        error: Option<String>,
    },
    SignIn,
    /// The program ended.
    Ended(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub words: ToolWords,
    /// The command, path or search.
    pub detail: String,
    /// What a file change writes: `-` and `+` lines, or the whole file.
    pub body: Option<String>,
}

/// How a tool is called while it runs, after, and when it asks.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolWords {
    pub doing: String,
    pub done: String,
    pub ask: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub id: String,
    pub words: ToolWords,
    pub detail: String,
    /// What it would write, for file changes.
    pub body: Option<String>,
    /// "Don't ask again" is on offer.
    pub always: bool,
    /// Questions to the user instead of a yes or no.
    pub questions: Vec<Question>,
    /// It asks to go ahead with a plan: yes, yes and edit on its own, or
    /// keep planning.
    pub plan: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: String,
    pub text: String,
    pub options: Vec<(String, String)>,
    pub several: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Yes,
    Always,
    No,
    /// By question id.
    Choices(Vec<(String, Vec<String>)>),
}

#[derive(Debug)]
enum Input {
    Say(String, Vec<Picture>),
    Answer(String, Answer),
    Interrupt,
    Model(String),
    Effort(String),
    Mode(String),
}

/// A running agent. Dropping it ends the program.
pub struct Chat {
    tx: mpsc::UnboundedSender<Input>,
}

impl Chat {
    pub fn say(&self, text: impl Into<String>) {
        self.say_with(text, Vec::new());
    }
    pub fn say_with(&self, text: impl Into<String>, pictures: Vec<Picture>) {
        let _ = self.tx.send(Input::Say(text.into(), pictures));
    }
    pub fn answer(&self, id: &str, answer: Answer) {
        let _ = self.tx.send(Input::Answer(id.into(), answer));
    }
    pub fn interrupt(&self) {
        let _ = self.tx.send(Input::Interrupt);
    }
    pub fn set_model(&self, model: &str) {
        let _ = self.tx.send(Input::Model(model.into()));
    }
    pub fn set_effort(&self, effort: &str) {
        let _ = self.tx.send(Input::Effort(effort.into()));
    }
    /// One of [`MODES`]. Codex has no such modes and ignores it.
    pub fn set_mode(&self, mode: &str) {
        let _ = self.tx.send(Input::Mode(mode.into()));
    }
}

/// How a chat starts.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The id from [`ChatEvent::Started`], to go on with that conversation.
    pub resume: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// One of [`MODES`]; Claude starts in `default` without it.
    pub mode: Option<String>,
}

/// Starts `kind` beside the terminal in `session`. `on_event` is called off
/// the UI thread.
pub fn start(
    app: &AppHandle,
    kind: AgentKind,
    agent_id: &str,
    session: AgentSession,
    options: Options,
    on_event: impl Fn(ChatEvent) + Send + Sync + 'static,
) -> Result<Chat, String> {
    let Options {
        resume,
        model,
        effort,
        mode,
    } = options;
    let program = agents::set_up(
        app,
        kind,
        agent_id,
        session,
        Mode::Chat {
            resume: resume.as_deref(),
            model: model.as_deref(),
            effort: effort.as_deref(),
            mode: mode.as_deref(),
        },
    )?;
    let (tx, rx) = mpsc::unbounded_channel();
    let wire: Box<dyn Wire> = match kind {
        AgentKind::Claude => Box::new(Claude::new(model)),
        AgentKind::Codex => Box::new(Codex::new(
            program.cwd.to_string_lossy().into_owned(),
            resume,
            model,
            effort,
        )),
    };
    async_runtime::spawn(async move {
        let error = run(program, wire, rx, &on_event).await.err();
        on_event(ChatEvent::Ended(error));
    });
    Ok(Chat { tx })
}

/// What a message leads to: something to show, or a line to send back.
#[derive(Debug, PartialEq)]
enum Out {
    Event(ChatEvent),
    Send(Value),
}

trait Wire: Send {
    fn hello(&mut self) -> Vec<Value>;
    fn read(&mut self, message: &Value) -> Vec<Out>;
    fn write(&mut self, input: Input) -> Vec<Value>;
}

async fn run(
    program: Program,
    mut wire: Box<dyn Wire>,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    on_event: &(impl Fn(ChatEvent) + Send + Sync),
) -> Result<(), String> {
    let mut command = tokio::process::Command::new(&program.program);
    command
        .args(&program.args)
        .envs(program.env)
        .current_dir(&program.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in &program.env_remove {
        command.env_remove(name);
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("no input")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("no output")?).lines();
    let errors = child.stderr.take().map(|stderr| {
        async_runtime::spawn(async move {
            let mut last = VecDeque::new();
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    last.push_back(line);
                }
                if last.len() > 4 {
                    last.pop_front();
                }
            }
            Vec::from(last).join("\n")
        })
    });
    let mut send = wire.hello();
    loop {
        for message in send.drain(..) {
            let line = format!("{message}\n");
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = stdin.flush().await;
        tokio::select! {
            input = inputs.recv() => match input {
                Some(input) => send = wire.write(input),
                None => {
                    // Its input closing lets it save and leave by itself.
                    drop(stdin);
                    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                    return Ok(());
                }
            },
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    for out in wire.read(&message) {
                        match out {
                            Out::Event(event) => on_event(event),
                            Out::Send(message) => send.push(message),
                        }
                    }
                }
                _ => break,
            },
        }
    }
    let status = child.wait().await.map_err(|e| e.to_string())?;
    if status.success() {
        return Ok(());
    }
    let why = match errors {
        Some(task) => tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default(),
        None => String::new(),
    };
    Err(if why.is_empty() {
        format!("It ended by itself ({status}).")
    } else {
        why
    })
}

fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(OUTPUT_MAX) {
        Some((at, _)) => format!("{}\n…", &text[..at]),
        None => text.to_string(),
    }
}

fn words(doing: &str, done: &str, ask: &str) -> ToolWords {
    ToolWords {
        doing: doing.into(),
        done: done.into(),
        ask: ask.into(),
    }
}

/// `server` is the MCP server a tool belongs to, if any. Where something
/// happens is always said: the agent's own tools work on this computer.
fn tool_words(server: Option<&str>, tool: &str) -> ToolWords {
    if server == Some(SERVER_NAME) {
        return match tool {
            "run_in_terminal" => words(
                "Running in the terminal",
                "Ran in the terminal",
                "Run this in the terminal?",
            ),
            "type_in_terminal" => words(
                "Typing in the terminal",
                "Typed in the terminal",
                "Type this in the terminal?",
            ),
            "read_terminal" | "terminal_info" => words(
                "Reading the terminal",
                "Read the terminal",
                "Read the terminal?",
            ),
            "list_directory" => words(
                "Listing a folder on the server",
                "Listed a folder on the server",
                "List this folder on the server?",
            ),
            "read_file" => words(
                "Reading a file on the server",
                "Read a file on the server",
                "Read this file on the server?",
            ),
            "write_file" => words(
                "Writing a file on the server",
                "Wrote a file on the server",
                "Write this file on the server?",
            ),
            _ => other_words(tool),
        };
    }
    if server.is_some() {
        return other_words(tool);
    }
    match tool {
        "Bash" | "PowerShell" => words(
            "Running on this computer",
            "Ran on this computer",
            "Run this on your computer?",
        ),
        "Read" => words(
            "Reading a file on this computer",
            "Read a file on this computer",
            "Read this file on your computer?",
        ),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => words(
            "Changing a file on this computer",
            "Changed a file on this computer",
            "Change this file on your computer?",
        ),
        "Glob" | "Grep" => words(
            "Searching this computer",
            "Searched this computer",
            "Search your computer?",
        ),
        "WebSearch" => words("Searching the web", "Searched the web", "Search the web?"),
        "WebFetch" => words("Opening a page", "Opened a page", "Open this page?"),
        "Task" | "Agent" => words("Working on a part", "Finished a part", "Start a helper?"),
        "TodoWrite" => words("Planning", "Planned", "Write a plan?"),
        _ => other_words(tool),
    }
}

fn other_words(tool: &str) -> ToolWords {
    words(
        &format!("Using {tool}"),
        &format!("Used {tool}"),
        &format!("Use {tool}?"),
    )
}

/// The one thing worth showing of a tool's input.
fn tool_detail(input: &Value) -> String {
    const KEYS: [&str; 10] = [
        "command",
        "file_path",
        "path",
        "notebook_path",
        "query",
        "pattern",
        "url",
        "description",
        "text",
        "key",
    ];
    if let Some(todos) = input["todos"].as_array() {
        let lines = todos.iter().map(|todo| text_of(todo, "content"));
        return lines.collect::<Vec<_>>().join("\n");
    }
    // Text and a key come together when it types.
    if let (Some(text), Some(key)) = (input["text"].as_str(), input["key"].as_str()) {
        return format!("{text} ({key})");
    }
    if let Some(text) = KEYS.iter().find_map(|key| input[*key].as_str()) {
        return text.to_string();
    }
    // Otherwise each setting as `name: value`.
    match input.as_object() {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(key, value)| match value {
                Value::String(text) => format!("{key}: {text}"),
                other => format!("{key}: {other}"),
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => String::new(),
    }
}

/// What a step shows beside its name. Reading the terminal needs nothing
/// more: how many lines it read is noise.
fn shown_detail(server: Option<&str>, tool: &str, input: &Value) -> String {
    if server == Some(SERVER_NAME) && ["read_terminal", "terminal_info"].contains(&tool) {
        return String::new();
    }
    tool_detail(input)
}

fn tool_body(input: &Value) -> Option<String> {
    if let Some(content) = input["content"].as_str() {
        return Some(cut(content));
    }
    let marked = |mark: &str, text: &str| -> Vec<String> {
        text.lines().map(|line| format!("{mark} {line}")).collect()
    };
    let change = |edit: &Value| -> Option<Vec<String>> {
        let (old, new) = (edit["old_string"].as_str()?, edit["new_string"].as_str()?);
        Some([marked("-", old), marked("+", new)].concat())
    };
    if let Some(edits) = input["edits"].as_array() {
        let parts: Vec<String> = edits.iter().filter_map(change).flatten().collect();
        return (!parts.is_empty()).then(|| cut(&parts.join("\n")));
    }
    Some(cut(&change(input)?.join("\n")))
}

/// `TodoWrite`'s list.
fn todos(input: &Value) -> Vec<Todo> {
    let list = input["todos"].as_array().into_iter().flatten();
    list.map(|todo| Todo {
        // The step as it reads while it is being done, where there is one.
        text: match (text_of(todo, "status"), todo["activeForm"].as_str()) {
            ("in_progress", Some(doing)) if !doing.is_empty() => doing.into(),
            _ => text_of(todo, "content").into(),
        },
        state: match text_of(todo, "status") {
            "in_progress" => TodoState::Doing,
            "completed" => TodoState::Done,
            _ => TodoState::Waiting,
        },
    })
    .collect()
}

/// Models as Claude Code lists them when it starts.
fn claude_models(list: &Value) -> Vec<ModelInfo> {
    let strings = |value: &Value| -> Vec<String> {
        let list = value.as_array().into_iter().flatten();
        list.filter_map(Value::as_str).map(Into::into).collect()
    };
    list.as_array()
        .into_iter()
        .flatten()
        .map(|m| ModelInfo {
            id: text_of(m, "value").into(),
            name: text_of(m, "displayName").into(),
            about: text_of(m, "description").into(),
            efforts: if m["supportsEffort"] == false {
                Vec::new()
            } else {
                strings(&m["supportedEffortLevels"])
            },
            default_effort: None,
            resolved: m["resolvedModel"]
                .as_str()
                .filter(|r| !r.is_empty())
                .map(Into::into),
        })
        .collect()
}

/// The first sentence, which is what fits in a list.
fn first_sentence(text: &str) -> String {
    let text = text.trim();
    match text.find(". ") {
        Some(at) if at < 140 => text[..at + 1].to_string(),
        _ => text.chars().take(140).collect(),
    }
}

fn claude_commands(list: &Value) -> Vec<Command> {
    let mut commands: Vec<Command> = list
        .as_array()
        .into_iter()
        .flatten()
        // Inner ones, and ones it keeps only to say they are gone.
        .filter(|c| {
            !text_of(c, "name").starts_with('_')
                && !text_of(c, "description").starts_with("(removed)")
        })
        .map(|c| Command {
            name: text_of(c, "name").into(),
            about: first_sentence(
                c["menuDescription"]
                    .as_str()
                    .unwrap_or_else(|| text_of(c, "description")),
            ),
            hint: text_of(c, "argumentHint").into(),
        })
        .collect();
    commands.sort_by(|a, b| a.name.cmp(&b.name));
    commands
}

/// Text out of a tool's answer. Ours are JSON with an output and exit code.
fn tool_output(content: &Value) -> (String, bool) {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    if let Ok(Value::Object(answer)) = serde_json::from_str::<Value>(&text) {
        if let Some(output) = answer.get("output").and_then(Value::as_str) {
            let failed = answer
                .get("exit_code")
                .and_then(Value::as_i64)
                .is_some_and(|code| code != 0);
            return (cut(output), !failed);
        }
    }
    (cut(text.trim_end()), true)
}

/// `mcp__server__tool` → its parts.
fn claude_tool(name: &str) -> (Option<&str>, &str) {
    match name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        Some((server, tool)) => (Some(server), tool),
        None => (None, name),
    }
}

#[derive(Default)]
struct Claude {
    model: Option<String>,
    started: bool,
    /// Messages whose text came in pieces already.
    streamed: HashSet<String>,
    message: String,
    fresh: bool,
    hidden: HashSet<String>,
    /// What was asked, to answer it: the tool, its input and the rules on
    /// offer.
    asked: HashMap<String, (String, Value, Value)>,
    stopping: bool,
    count: u64,
    /// Control requests whose answer is wanted, by id.
    pending: HashMap<String, Pending>,
    /// The cost of the session, kept until the size comes with it.
    cost: Option<f64>,
    /// The model last said to answer.
    using: Option<String>,
}

/// A model's id, not a placeholder such as `<synthetic>` for its own notes.
fn real_model(model: &str) -> bool {
    !model.is_empty() && !model.starts_with('<')
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pending {
    Size,
    Cost,
    Mode,
    Settings,
}

impl Claude {
    fn new(model: Option<String>) -> Self {
        Self {
            model,
            ..Default::default()
        }
    }

    fn control(&mut self, request: Value) -> Value {
        self.count += 1;
        json!({
            "type": "control_request",
            "request_id": format!("azalea-{}", self.count),
            "request": request,
        })
    }

    /// A control request whose answer becomes an event.
    fn control_for(&mut self, pending: Pending, request: Value) -> Value {
        let message = self.control(request);
        self.pending
            .insert(text_of(&message, "request_id").into(), pending);
        message
    }

    /// After each answer: how full the conversation is and what it cost.
    fn usage_requests(&mut self) -> Vec<Value> {
        vec![
            self.control_for(Pending::Cost, json!({ "subtype": "get_usage" })),
            self.control_for(Pending::Size, json!({ "subtype": "get_context_usage" })),
        ]
    }

    fn answered(&mut self, response: &Value, out: &mut Vec<Out>) {
        let id = text_of(response, "request_id");
        if id == "hello" {
            let body = &response["response"];
            let list = claude_models(&body["models"]);
            let current = self
                .model
                .clone()
                .or_else(|| list.first().map(|m| m.id.clone()));
            out.push(Out::Event(ChatEvent::Models { list, current }));
            let commands = claude_commands(&body["commands"]);
            if !commands.is_empty() {
                out.push(Out::Event(ChatEvent::Commands(commands)));
            }
            if let Some(mode) = body["current_permission_mode"].as_str() {
                out.push(Out::Event(ChatEvent::Mode(mode.into())));
            }
            // Which effort it uses by itself.
            let settings =
                self.control_for(Pending::Settings, json!({ "subtype": "get_settings" }));
            out.push(Out::Send(settings));
            return;
        }
        let Some(pending) = self.pending.remove(id) else {
            return;
        };
        let body = &response["response"];
        let failed = response["subtype"] == "error";
        match pending {
            Pending::Cost if !failed => {
                // A plan has no bill per session.
                self.cost = body["subscription_type"]
                    .is_null()
                    .then(|| body["session"]["total_cost_usd"].as_f64())
                    .flatten();
            }
            Pending::Size if !failed => {
                let number = |key: &str| body[key].as_u64().unwrap_or_default();
                out.push(Out::Event(ChatEvent::Usage(Usage {
                    used_tokens: number("totalTokens"),
                    max_tokens: number("maxTokens"),
                    percent: number("percentage").min(100) as u32,
                    cost_usd: self.cost,
                })));
            }
            Pending::Settings if !failed => {
                if let Some(effort) = body["applied"]["effort"].as_str() {
                    out.push(Out::Event(ChatEvent::Effort(effort.into())));
                }
                if let Some(model) = body["applied"]["model"].as_str().filter(|m| real_model(m)) {
                    out.push(Out::Event(ChatEvent::Using(model.into())));
                }
            }
            // The mode stays as it was: say so, so the switch goes back.
            Pending::Mode if failed => {
                let why = text_of(response, "error");
                out.push(Out::Event(ChatEvent::Trouble(if why.is_empty() {
                    "That mode is not available.".into()
                } else {
                    why.into()
                })));
            }
            _ => {}
        }
    }

    fn ask(&mut self, id: &str, request: &Value) -> Ask {
        let name = text_of(request, "tool_name");
        let input = request["input"].clone();
        let rules = request["permission_suggestions"].clone();
        let (server, tool) = claude_tool(name);
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let questions = if name == "AskUserQuestion" {
            list(&input["questions"])
                .iter()
                .map(|q| Question {
                    id: text_of(q, "question").into(),
                    text: text_of(q, "question").into(),
                    options: list(&q["options"])
                        .iter()
                        .map(|o| (text_of(o, "label").into(), text_of(o, "description").into()))
                        .collect(),
                    several: q["multiSelect"].as_bool().unwrap_or(false),
                })
                .collect()
        } else {
            Vec::new()
        };
        let plan =
            (name == "ExitPlanMode").then(|| input["plan"].as_str().map(cut).unwrap_or_default());
        let ask = Ask {
            id: id.into(),
            words: if plan.is_some() {
                words("Planning", "Planned", "Go ahead with this plan?")
            } else {
                tool_words(server, tool)
            },
            detail: if plan.is_some() {
                String::new()
            } else {
                tool_detail(&input)
            },
            body: plan.clone().or_else(|| tool_body(&input)),
            always: plan.is_some() || rules.as_array().is_some_and(|rules| !rules.is_empty()),
            questions,
            plan: plan.is_some(),
        };
        self.asked.insert(id.into(), (name.into(), input, rules));
        ask
    }

    fn assistant(&mut self, message: &Value, out: &mut Vec<Out>) {
        if message["error"].as_str() == Some("authentication_failed") {
            out.push(Out::Event(ChatEvent::SignIn));
            return;
        }
        let id = text_of(&message["message"], "id");
        let streamed = self.streamed.contains(id);
        // Who wrote this answer: the model in use, also after a switch.
        let model = text_of(&message["message"], "model");
        if real_model(model) && self.using.as_deref() != Some(model) {
            self.using = Some(model.into());
            out.push(Out::Event(ChatEvent::Using(model.into())));
        }
        for part in message["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
        {
            match text_of(part, "type") {
                "text" if !streamed => out.push(Out::Event(ChatEvent::Text {
                    text: text_of(part, "text").into(),
                    fresh: true,
                })),
                "thinking" if !streamed && !text_of(part, "thinking").is_empty() => {
                    out.push(Out::Event(ChatEvent::Thinking {
                        text: text_of(part, "thinking").into(),
                        fresh: true,
                    }))
                }
                "tool_use" => {
                    let (id, name) = (text_of(part, "id"), text_of(part, "name"));
                    if name == "TodoWrite" {
                        self.hidden.insert(id.into());
                        out.push(Out::Event(ChatEvent::Todos(todos(&part["input"]))));
                        continue;
                    }
                    // Looking up its own tools, and what shows as a question
                    // or a plan to approve.
                    if [
                        "ToolSearch",
                        "AskUserQuestion",
                        "ExitPlanMode",
                        "EnterPlanMode",
                    ]
                    .contains(&name)
                    {
                        self.hidden.insert(id.into());
                        continue;
                    }
                    let (server, tool) = claude_tool(name);
                    out.push(Out::Event(ChatEvent::Tool(ToolUse {
                        id: id.into(),
                        words: tool_words(server, tool),
                        detail: shown_detail(server, tool, &part["input"]),
                        body: tool_body(&part["input"]),
                    })));
                }
                _ => {}
            }
        }
    }

    fn stream(&mut self, event: &Value, out: &mut Vec<Out>) {
        match text_of(event, "type") {
            "message_start" => self.message = text_of(&event["message"], "id").into(),
            "content_block_start" => match text_of(&event["content_block"], "type") {
                "text" => self.fresh = true,
                "thinking" => {
                    self.streamed.insert(self.message.clone());
                    out.push(Out::Event(ChatEvent::Thinking {
                        text: String::new(),
                        fresh: true,
                    }))
                }
                _ => {}
            },
            "content_block_delta" => {
                let delta = &event["delta"];
                if let Some(text) = delta["thinking"].as_str().filter(|t| !t.is_empty()) {
                    self.streamed.insert(self.message.clone());
                    out.push(Out::Event(ChatEvent::Thinking {
                        text: text.into(),
                        fresh: false,
                    }));
                } else if let Some(text) = delta["text"].as_str().filter(|t| !t.is_empty()) {
                    self.streamed.insert(self.message.clone());
                    out.push(Out::Event(ChatEvent::Text {
                        text: text.into(),
                        fresh: std::mem::take(&mut self.fresh),
                    }));
                }
            }
            _ => {}
        }
    }

    /// A line of an earlier conversation's transcript, as Claude Code keeps
    /// it on disk.
    fn replay(&mut self, line: &Value, out: &mut Vec<Out>) {
        if line["isMeta"] == true || line["isSidechain"] == true {
            return;
        }
        match text_of(line, "type") {
            "user" => {
                let content = &line["message"]["content"];
                let said = match content {
                    Value::String(text) => Some(text.clone()),
                    Value::Array(parts) if !parts.iter().any(|p| p["type"] == "tool_result") => {
                        let mut words: Vec<String> = parts
                            .iter()
                            .filter_map(|p| p["text"].as_str().map(Into::into))
                            .collect();
                        let pictures = parts.iter().filter(|p| p["type"] == "image").count();
                        if pictures > 0 {
                            words.push(format!("[{pictures} picture(s)]"));
                        }
                        Some(words.join("\n"))
                    }
                    _ => None,
                };
                match said {
                    // What the program wraps a slash command in.
                    Some(text) if text.trim_start().starts_with('<') => {}
                    Some(text) if !text.trim().is_empty() => {
                        out.push(Out::Event(ChatEvent::You(text)))
                    }
                    Some(_) => {}
                    None => out.extend(self.read(line)),
                }
            }
            "assistant" => out.extend(self.read(line)),
            "system" if line["subtype"] == "compact_boundary" => {
                out.push(Out::Event(ChatEvent::Compacted))
            }
            _ => {}
        }
    }
}

impl Wire for Claude {
    fn hello(&mut self) -> Vec<Value> {
        vec![json!({
            "type": "control_request",
            "request_id": "hello",
            "request": { "subtype": "initialize" },
        })]
    }

    fn read(&mut self, message: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        // What a helper agent does shows as the one step that started it.
        let nested = message["parent_tool_use_id"].is_string();
        match text_of(message, "type") {
            "control_response" => self.answered(&message["response"], &mut out),
            "system" if message["subtype"] == "init" => {
                if !self.started {
                    self.started = true;
                    let id = text_of(message, "session_id").into();
                    out.push(Out::Event(ChatEvent::Started(id)));
                }
                if let Some(mode) = message["permissionMode"].as_str() {
                    out.push(Out::Event(ChatEvent::Mode(mode.into())));
                }
                if let Some(model) = message["model"].as_str().filter(|m| real_model(m)) {
                    out.push(Out::Event(ChatEvent::Using(model.into())));
                }
            }
            "system" if message["subtype"] == "status" => {
                if let Some(mode) = message["permissionMode"].as_str() {
                    out.push(Out::Event(ChatEvent::Mode(mode.into())));
                }
            }
            "system" if message["subtype"] == "compact_boundary" => {
                out.push(Out::Event(ChatEvent::Compacted));
            }
            "stream_event" if !nested => self.stream(&message["event"], &mut out),
            "assistant" if !nested => self.assistant(message, &mut out),
            "user" if !nested => {
                let content = message["message"]["content"].as_array();
                for part in content.into_iter().flatten() {
                    let id = text_of(part, "tool_use_id");
                    if part["type"] != "tool_result" || self.hidden.remove(id) {
                        continue;
                    }
                    let (output, ok) = tool_output(&part["content"]);
                    out.push(Out::Event(ChatEvent::ToolDone {
                        id: id.into(),
                        ok: ok && part["is_error"] != true,
                        output,
                    }));
                }
            }
            "control_request" => {
                let id = text_of(message, "request_id");
                let request = &message["request"];
                if request["subtype"] == "can_use_tool" {
                    out.push(Out::Event(ChatEvent::Ask(self.ask(id, request))));
                } else {
                    out.push(Out::Send(json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "error",
                            "request_id": id,
                            "error": "Not supported here.",
                        },
                    })));
                }
            }
            "control_cancel_request" => {
                let id = text_of(message, "request_id");
                self.asked.remove(id);
                out.push(Out::Event(ChatEvent::AskGone(id.into())));
            }
            "result" => {
                let stopped = std::mem::take(&mut self.stopping);
                let failed = message["is_error"] == true || message["subtype"] != "success";
                let error = (failed && !stopped).then(|| {
                    let said = text_of(message, "result");
                    let listed = message["errors"][0].as_str().unwrap_or_default();
                    [said, listed, "Something went wrong."]
                        .into_iter()
                        .find(|text| !text.is_empty())
                        .unwrap_or_default()
                        .to_string()
                });
                let usage = &message["usage"];
                let tokens = |key: &str| usage[key].as_u64().unwrap_or_default();
                let read = tokens("input_tokens")
                    + tokens("cache_read_input_tokens")
                    + tokens("cache_creation_input_tokens");
                if read + tokens("output_tokens") > 0 {
                    out.push(Out::Event(ChatEvent::Turn(TurnStats {
                        seconds: message["duration_ms"].as_f64().unwrap_or_default() / 1000.,
                        input_tokens: read,
                        output_tokens: tokens("output_tokens"),
                    })));
                }
                if error.as_ref().is_some_and(|e| e.contains("/login")) {
                    out.push(Out::Event(ChatEvent::SignIn));
                    out.push(Out::Event(ChatEvent::Done { error: None }));
                } else {
                    out.push(Out::Event(ChatEvent::Done { error }));
                }
                out.extend(self.usage_requests().into_iter().map(Out::Send));
            }
            _ => {}
        }
        out
    }

    fn write(&mut self, input: Input) -> Vec<Value> {
        match input {
            Input::Say(text, pictures) => {
                self.stopping = false;
                let content = if pictures.is_empty() {
                    Value::String(text)
                } else {
                    let mut parts: Vec<Value> = pictures
                        .iter()
                        .map(|p| {
                            json!({ "type": "image", "source": {
                                "type": "base64", "media_type": p.media_type, "data": p.base64(),
                            } })
                        })
                        .collect();
                    if !text.trim().is_empty() {
                        parts.push(json!({ "type": "text", "text": text }));
                    }
                    Value::Array(parts)
                };
                vec![json!({
                    "type": "user",
                    "message": { "role": "user", "content": content },
                })]
            }
            Input::Interrupt => {
                self.stopping = true;
                self.asked.clear();
                vec![self.control(json!({ "subtype": "interrupt" }))]
            }
            Input::Model(model) => {
                vec![self.control(json!({ "subtype": "set_model", "model": model }))]
            }
            Input::Effort(effort) => vec![self.control(json!({
                "subtype": "apply_flag_settings",
                "settings": { "effortLevel": effort },
            }))],
            Input::Mode(mode) => vec![self.control_for(
                Pending::Mode,
                json!({ "subtype": "set_permission_mode", "mode": mode }),
            )],
            Input::Answer(id, answer) => {
                let Some((tool, mut input, rules)) = self.asked.remove(&id) else {
                    return Vec::new();
                };
                let plan = tool == "ExitPlanMode";
                let response = match answer {
                    Answer::No if plan => json!({
                        "behavior": "deny",
                        "message": "The user wants to keep planning. Ask what to change in the plan.",
                    }),
                    Answer::No => json!({
                        "behavior": "deny",
                        "message": "The user said no. Ask what they want instead.",
                    }),
                    Answer::Yes => json!({ "behavior": "allow", "updatedInput": input }),
                    // From the plan straight to changing files without asking.
                    Answer::Always if plan => json!({
                        "behavior": "allow",
                        "updatedInput": input,
                        "updatedPermissions": [{
                            "type": "setMode", "mode": "acceptEdits", "destination": "session",
                        }],
                    }),
                    Answer::Always => json!({
                        "behavior": "allow",
                        "updatedInput": input,
                        "updatedPermissions": rules,
                    }),
                    Answer::Choices(choices) => {
                        let answers: Map<String, Value> = choices
                            .into_iter()
                            .map(|(id, picked)| (id, picked.join(", ").into()))
                            .collect();
                        input["answers"] = answers.into();
                        json!({ "behavior": "allow", "updatedInput": input })
                    }
                };
                vec![json!({
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": id,
                        "response": response,
                    },
                })]
            }
        }
    }
}

const HELLO: u64 = 1;
const ACCOUNT: u64 = 2;
const MODELS: u64 = 3;
const THREAD: u64 = 4;

#[derive(Default)]
struct Codex {
    cwd: String,
    resume: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    count: u64,
    thread: Option<String>,
    turn: Option<String>,
    /// Said before the conversation was open.
    waiting: Vec<(String, Vec<Picture>)>,
    streamed: HashSet<String>,
    /// File changes, as the question about them has only their id.
    changes: HashMap<String, (String, String)>,
    asked: HashMap<String, (String, Value, Value)>,
    models: Option<Vec<ModelInfo>>,
}

impl Codex {
    fn new(
        cwd: String,
        resume: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    ) -> Self {
        Self {
            cwd,
            resume,
            model,
            effort,
            count: THREAD,
            ..Default::default()
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.count += 1;
        json!({ "id": self.count, "method": method, "params": params })
    }

    fn turn(&mut self, text: &str, pictures: &[Picture]) -> Value {
        let mut input: Vec<Value> = pictures
            .iter()
            .map(|p| {
                json!({ "type": "image", "url": format!("data:{};base64,{}", p.media_type, p.base64()) })
            })
            .collect();
        if !text.trim().is_empty() || input.is_empty() {
            input.push(json!({ "type": "text", "text": text }));
        }
        let mut params = json!({ "threadId": self.thread, "input": input });
        if let Some(model) = &self.model {
            params["model"] = model.clone().into();
        }
        if let Some(effort) = &self.effort {
            params["effort"] = effort.clone().into();
        }
        self.request("turn/start", params)
    }

    fn models_event(&self) -> Option<Out> {
        let mut list = self.models.clone()?;
        let current = self.model.clone()?;
        if !list.iter().any(|m| m.id == current) {
            list.insert(
                0,
                ModelInfo {
                    id: current.clone(),
                    name: current.clone(),
                    ..Default::default()
                },
            );
        }
        Some(Out::Event(ChatEvent::Models {
            list,
            current: Some(current),
        }))
    }

    fn answered(&mut self, id: u64, message: &Value, out: &mut Vec<Out>) {
        let result = &message["result"];
        let failed = message["error"]["message"].as_str();
        match id {
            HELLO => {
                out.push(Out::Send(json!({ "method": "initialized" })));
                let ask = |id: u64, method: &str, params: Value| {
                    Out::Send(json!({ "id": id, "method": method, "params": params }))
                };
                out.push(ask(ACCOUNT, "account/read", json!({})));
                out.push(ask(MODELS, "model/list", json!({})));
                let mut params = json!({ "cwd": self.cwd });
                if let Some(model) = &self.model {
                    params["model"] = model.clone().into();
                }
                out.push(match &self.resume {
                    Some(thread) => {
                        params["threadId"] = thread.clone().into();
                        ask(THREAD, "thread/resume", params)
                    }
                    None => ask(THREAD, "thread/start", params),
                });
            }
            ACCOUNT => {
                if result["account"].is_null() && result["requiresOpenaiAuth"] == true {
                    out.push(Out::Event(ChatEvent::SignIn));
                }
            }
            MODELS => {
                let models = result["data"].as_array().into_iter().flatten();
                self.models = Some(
                    models
                        .filter(|m| m["hidden"] != true)
                        .map(|m| ModelInfo {
                            id: text_of(m, "model").into(),
                            name: text_of(m, "displayName").into(),
                            about: text_of(m, "description").into(),
                            efforts: m["supportedReasoningEfforts"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|e| e["reasoningEffort"].as_str().or(e.as_str()))
                                .map(Into::into)
                                .collect(),
                            default_effort: m["defaultReasoningEffort"].as_str().map(Into::into),
                            resolved: None,
                        })
                        .collect(),
                );
                out.extend(self.models_event());
            }
            THREAD => match result["thread"]["id"].as_str() {
                Some(thread) => {
                    self.thread = Some(thread.into());
                    out.push(Out::Event(ChatEvent::Started(thread.into())));
                    if self.model.is_none() {
                        self.model = result["model"].as_str().map(Into::into);
                    }
                    if let Some(model) = result["model"].as_str() {
                        out.push(Out::Event(ChatEvent::Using(model.into())));
                    }
                    out.extend(self.models_event());
                    for (text, pictures) in std::mem::take(&mut self.waiting) {
                        let turn = self.turn(&text, &pictures);
                        out.push(Out::Send(turn));
                    }
                }
                None => out.push(Out::Event(ChatEvent::Done {
                    error: Some(plain_error(failed.unwrap_or("Could not start."))),
                })),
            },
            _ => {
                if let Some(turn) = result["turn"]["id"].as_str() {
                    self.turn = Some(turn.into());
                } else if let Some(failed) = failed {
                    out.push(Out::Event(ChatEvent::Done {
                        error: Some(plain_error(failed)),
                    }));
                }
            }
        }
    }

    fn item(&mut self, item: &Value, over: bool, out: &mut Vec<Out>) {
        let id = text_of(item, "id").to_string();
        let kind = text_of(item, "type");
        let mut body = None;
        let (words, detail, output, ok) = match kind {
            "agentMessage" | "plan" => {
                // Usually it came in pieces.
                if over && !self.streamed.remove(&id) && !text_of(item, "text").is_empty() {
                    out.push(Out::Event(ChatEvent::Text {
                        text: text_of(item, "text").into(),
                        fresh: true,
                    }));
                }
                return;
            }
            "reasoning" => {
                if !over {
                    out.push(Out::Event(ChatEvent::Thinking {
                        text: String::new(),
                        fresh: true,
                    }));
                }
                return;
            }
            "commandExecution" => (
                tool_words(None, "Bash"),
                // Without the shell it is wrapped in.
                match item["commandActions"].as_array().map(Vec::as_slice) {
                    Some([only]) if only["command"].is_string() => text_of(only, "command"),
                    _ => text_of(item, "command"),
                }
                .to_string(),
                cut(text_of(item, "aggregatedOutput").trim_end()),
                item["exitCode"].as_i64() == Some(0),
            ),
            "fileChange" => {
                let changes = item["changes"].as_array().cloned().unwrap_or_default();
                let part = |key: &str| {
                    let parts = changes.iter().map(|change| text_of(change, key));
                    parts.collect::<Vec<_>>().join("\n")
                };
                let (paths, diff) = (part("path"), cut(&part("diff")));
                self.changes
                    .insert(id.clone(), (paths.clone(), diff.clone()));
                body = Some(diff.clone()).filter(|diff| !diff.is_empty());
                let ok = item["status"] == "completed";
                (tool_words(None, "Edit"), paths, diff, ok)
            }
            "mcpToolCall" => {
                let (output, ok) = tool_output(&item["result"]["content"]);
                let error = item["error"]["message"].as_str();
                (
                    tool_words(Some(text_of(item, "server")), text_of(item, "tool")),
                    shown_detail(
                        Some(text_of(item, "server")),
                        text_of(item, "tool"),
                        &item["arguments"],
                    ),
                    error.map(Into::into).unwrap_or(output),
                    ok && error.is_none() && item["status"] == "completed",
                )
            }
            "webSearch" => (
                tool_words(None, "WebSearch"),
                text_of(item, "query").to_string(),
                String::new(),
                true,
            ),
            _ => return,
        };
        // A search only knows what it looked for once it is done.
        if !over || kind == "webSearch" {
            out.push(Out::Event(ChatEvent::Tool(ToolUse {
                id: id.clone(),
                words,
                detail,
                body,
            })));
        }
        if over {
            out.push(Out::Event(ChatEvent::ToolDone { id, ok, output }));
        }
    }

    fn asks(&mut self, message: &Value) -> Out {
        let params = &message["params"];
        let method = text_of(message, "method");
        let id = message["id"].to_string();
        let mut ask = Ask {
            id: id.clone(),
            words: tool_words(None, "Bash"),
            detail: text_of(params, "command").into(),
            body: None,
            always: true,
            questions: Vec::new(),
            plan: false,
        };
        match method {
            "item/commandExecution/requestApproval" => {
                if ask.detail.is_empty() {
                    ask.detail = text_of(params, "reason").into();
                }
            }
            "item/fileChange/requestApproval" => {
                ask.words = tool_words(None, "Edit");
                if let Some((paths, diff)) = self.changes.get(text_of(params, "itemId")) {
                    ask.detail = paths.clone();
                    ask.body = Some(diff.clone()).filter(|diff| !diff.is_empty());
                }
            }
            "mcpServer/elicitation/request" => {
                let meta = &params["_meta"];
                let server = text_of(params, "serverName");
                let said = text_of(params, "message");
                // The tool's name is only in the sentence.
                let tool = said.split('"').nth(1).unwrap_or_default();
                let call = meta["codex_approval_kind"] == "mcp_tool_call" && !tool.is_empty();
                let fields = params["requestedSchema"]["properties"].as_object();
                if !call && (params["mode"] != "form" || fields.is_some_and(|f| !f.is_empty())) {
                    return Out::Send(json!({
                        "id": message["id"],
                        "result": { "action": "decline" },
                    }));
                }
                ask.words = if call {
                    tool_words(Some(server), tool)
                } else {
                    words(said, said, said)
                };
                ask.detail = tool_detail(&meta["tool_params"]);
                ask.body = tool_body(&meta["tool_params"]);
                ask.always = meta["persist"].to_string().contains("session");
            }
            "item/permissions/requestApproval" => {
                ask.words = words(
                    "Asking for more access",
                    "Asked for more access",
                    "Give it more access on your computer?",
                );
                ask.detail = text_of(params, "reason").into();
                ask.body = Some(cut(
                    &serde_json::to_string_pretty(&params["permissions"]).unwrap_or_default()
                ));
            }
            "item/tool/requestUserInput" => {
                let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
                ask.words = words("Asking you", "Asked you", "A question for you");
                ask.questions = list(&params["questions"])
                    .iter()
                    .map(|q| Question {
                        id: text_of(q, "id").into(),
                        text: text_of(q, "question").into(),
                        options: list(&q["options"])
                            .iter()
                            .map(|o| (text_of(o, "label").into(), text_of(o, "description").into()))
                            .collect(),
                        several: false,
                    })
                    .collect();
            }
            _ => {
                return Out::Send(json!({
                    "id": message["id"],
                    "error": { "code": -32601, "message": "Not supported here." },
                }))
            }
        }
        self.asked
            .insert(id, (method.into(), message["id"].clone(), params.clone()));
        Out::Event(ChatEvent::Ask(ask))
    }
}

/// The provider's error comes as JSON inside the message.
fn plain_error(message: &str) -> String {
    serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|e| {
            let inner = e["error"]["message"].as_str().or(e["message"].as_str());
            inner.map(Into::into)
        })
        .unwrap_or_else(|| message.to_string())
}

impl Wire for Codex {
    fn hello(&mut self) -> Vec<Value> {
        vec![json!({
            "id": HELLO,
            "method": "initialize",
            "params": { "clientInfo": {
                "name": "azalea",
                "title": "Azalea",
                "version": env!("CARGO_PKG_VERSION"),
            } },
        })]
    }

    fn read(&mut self, message: &Value) -> Vec<Out> {
        let mut out = Vec::new();
        let params = &message["params"];
        let Some(method) = message["method"].as_str() else {
            if let Some(id) = message["id"].as_u64() {
                self.answered(id, message, &mut out);
            }
            return out;
        };
        if !message["id"].is_null() {
            out.push(self.asks(message));
            return out;
        }
        // Helpers have conversations of their own.
        let ours = params["threadId"].as_str() == self.thread.as_deref();
        match method {
            "item/started" if ours => self.item(&params["item"], false, &mut out),
            "item/completed" if ours => self.item(&params["item"], true, &mut out),
            "item/agentMessage/delta" | "item/plan/delta" if ours => {
                let fresh = self.streamed.insert(text_of(params, "itemId").into());
                out.push(Out::Event(ChatEvent::Text {
                    text: text_of(params, "delta").into(),
                    fresh,
                }));
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" if ours => {
                out.push(Out::Event(ChatEvent::Thinking {
                    text: text_of(params, "delta").into(),
                    fresh: false,
                }));
            }
            "turn/plan/updated" if ours => {
                let steps = params["plan"].as_array().into_iter().flatten();
                let list = steps.map(|step| Todo {
                    text: text_of(step, "step").into(),
                    state: match text_of(step, "status") {
                        "inProgress" | "in_progress" => TodoState::Doing,
                        "completed" => TodoState::Done,
                        _ => TodoState::Waiting,
                    },
                });
                out.push(Out::Event(ChatEvent::Todos(list.collect())));
            }
            "thread/tokenUsage/updated" if ours => {
                let usage = &params["tokenUsage"];
                let used = usage["last"]["totalTokens"].as_u64().unwrap_or_default();
                let max = usage["modelContextWindow"].as_u64().unwrap_or_default();
                if max > 0 {
                    out.push(Out::Event(ChatEvent::Usage(Usage {
                        used_tokens: used,
                        max_tokens: max,
                        percent: (used * 100 / max).min(100) as u32,
                        cost_usd: None,
                    })));
                }
            }
            "turn/started" if ours => {
                self.turn = params["turn"]["id"].as_str().map(Into::into);
            }
            "turn/completed" if ours => {
                self.turn = None;
                let error = &params["turn"]["error"];
                if error["codexErrorInfo"] == "unauthorized" {
                    out.push(Out::Event(ChatEvent::SignIn));
                }
                out.push(Out::Event(ChatEvent::Done {
                    error: error["message"].as_str().map(plain_error),
                }));
            }
            "serverRequest/resolved" => {
                let id = params["requestId"].to_string();
                if self.asked.remove(&id).is_some() {
                    out.push(Out::Event(ChatEvent::AskGone(id)));
                }
            }
            _ => {}
        }
        out
    }

    fn write(&mut self, input: Input) -> Vec<Value> {
        match input {
            Input::Say(text, pictures) if self.thread.is_none() => {
                self.waiting.push((text, pictures));
                Vec::new()
            }
            Input::Say(text, pictures) => vec![self.turn(&text, &pictures)],
            Input::Model(model) => {
                self.model = Some(model);
                Vec::new()
            }
            // Said with the next message.
            Input::Effort(effort) => {
                self.effort = Some(effort);
                Vec::new()
            }
            Input::Mode(_) => Vec::new(),
            Input::Interrupt => match self.turn.clone() {
                Some(turn) => {
                    let params = json!({ "threadId": self.thread, "turnId": turn });
                    vec![self.request("turn/interrupt", params)]
                }
                None => Vec::new(),
            },
            Input::Answer(id, answer) => {
                let Some((method, id, params)) = self.asked.remove(&id) else {
                    return Vec::new();
                };
                let result = match (method.as_str(), answer) {
                    ("mcpServer/elicitation/request", Answer::No) => {
                        json!({ "action": "decline" })
                    }
                    ("mcpServer/elicitation/request", Answer::Always) => json!({
                        "action": "accept", "content": {}, "_meta": { "persist": "session" },
                    }),
                    ("mcpServer/elicitation/request", _) => {
                        json!({ "action": "accept", "content": {} })
                    }
                    ("item/permissions/requestApproval", Answer::No) => {
                        json!({ "permissions": {} })
                    }
                    ("item/permissions/requestApproval", answer) => json!({
                        "permissions": params["permissions"],
                        "scope": if answer == Answer::Always { "session" } else { "turn" },
                    }),
                    (_, Answer::Choices(choices)) => {
                        let answers: Map<String, Value> = choices
                            .into_iter()
                            .map(|(id, picked)| (id, json!({ "answers": picked })))
                            .collect();
                        json!({ "answers": answers })
                    }
                    ("item/tool/requestUserInput", _) => json!({ "answers": {} }),
                    (_, Answer::Yes) => json!({ "decision": "accept" }),
                    (_, Answer::Always) => json!({ "decision": "acceptForSession" }),
                    (_, Answer::No) => json!({ "decision": "decline" }),
                };
                vec![json!({ "id": id, "result": result })]
            }
        }
    }
}

/// An earlier conversation beside the same server.
#[derive(Clone, Debug, PartialEq)]
pub struct PastChat {
    pub id: String,
    pub title: String,
    pub when: std::time::SystemTime,
}

/// Claude Code keeps each folder's conversations in a folder of its own.
fn claude_transcripts(folder: &std::path::Path) -> Option<std::path::PathBuf> {
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))?;
    let name: String = folder
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(config.join("projects").join(name))
}

/// A conversation's title: its summary, or what was asked first.
fn transcript_title(path: &std::path::Path) -> Option<String> {
    use std::io::BufRead;
    let file = std::fs::File::open(path).ok()?;
    let mut first = None;
    for line in std::io::BufReader::new(file).lines().take(400) {
        let Ok(line) = serde_json::from_str::<Value>(&line.ok()?) else {
            continue;
        };
        match text_of(&line, "type") {
            "summary" | "custom-title" | "ai-title" => {
                let title = ["summary", "customTitle", "aiTitle", "title"]
                    .iter()
                    .find_map(|key| line[*key].as_str().filter(|t| !t.trim().is_empty()));
                if let Some(title) = title {
                    return Some(title.trim().to_string());
                }
            }
            "user" if first.is_none() && line["isMeta"] != true => {
                let content = &line["message"]["content"];
                let text = content.as_str().map(Into::into).or_else(|| {
                    let parts = content.as_array()?;
                    if parts.iter().any(|p| p["type"] == "tool_result") {
                        return None;
                    }
                    parts
                        .iter()
                        .find_map(|p| p["text"].as_str().map(String::from))
                });
                first = text.filter(|t| !t.trim().is_empty() && !t.trim_start().starts_with('<'));
            }
            _ => {}
        }
    }
    first.map(|text| {
        let line = text.lines().next().unwrap_or_default().trim().to_string();
        match line.char_indices().nth(80) {
            Some((at, _)) => format!("{}…", &line[..at]),
            None => line,
        }
    })
}

/// Earlier conversations beside the server in `session`, newest first.
/// Only Claude keeps them where Azalea can read them; Codex lists none.
pub fn past_chats(app: &AppHandle, kind: AgentKind, session: &AgentSession) -> Vec<PastChat> {
    if kind != AgentKind::Claude {
        return Vec::new();
    }
    let Some(dir) = agents::work_folder(app, session)
        .ok()
        .and_then(|folder| claude_transcripts(&folder))
    else {
        return Vec::new();
    };
    past_in(&dir)
}

fn past_in(dir: &std::path::Path) -> Vec<PastChat> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut chats: Vec<PastChat> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                return None;
            }
            let when = entry.metadata().ok()?.modified().ok()?;
            let id = path.file_stem()?.to_string_lossy().into_owned();
            let title = transcript_title(&path)?;
            Some(PastChat { id, title, when })
        })
        .collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.when));
    chats.truncate(40);
    chats
}

/// What was said in an earlier conversation, to show before it goes on.
pub fn replay(
    app: &AppHandle,
    kind: AgentKind,
    session: &AgentSession,
    id: &str,
) -> Vec<ChatEvent> {
    // An id is a file name, never a path.
    if kind != AgentKind::Claude || id.contains(['/', '\\', '.']) {
        return Vec::new();
    }
    let Some(dir) = agents::work_folder(app, session)
        .ok()
        .and_then(|folder| claude_transcripts(&folder))
    else {
        return Vec::new();
    };
    std::fs::read_to_string(dir.join(format!("{id}.jsonl")))
        .map(|text| replay_text(&text))
        .unwrap_or_default()
}

fn replay_text(text: &str) -> Vec<ChatEvent> {
    let mut claude = Claude::default();
    let mut out = Vec::new();
    for line in text.lines() {
        if let Ok(line) = serde_json::from_str::<Value>(line) {
            claude.replay(&line, &mut out);
        }
    }
    out.into_iter()
        .filter_map(|out| match out {
            Out::Event(event) => Some(event),
            Out::Send(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(wire: &mut dyn Wire, message: Value) -> Vec<ChatEvent> {
        let out = wire.read(&message).into_iter();
        out.filter_map(|out| match out {
            Out::Event(event) => Some(event),
            Out::Send(_) => None,
        })
        .collect()
    }

    fn text(text: &str, fresh: bool) -> ChatEvent {
        ChatEvent::Text {
            text: text.into(),
            fresh,
        }
    }

    /// Asks to run `df`, as Claude Code 2.1.358 does.
    fn claude_asks(claude: &mut Claude) -> Ask {
        let asked = events(
            claude,
            json!({ "type": "control_request", "request_id": "r1", "request": {
                "subtype": "can_use_tool",
                "tool_name": "mcp__azalea_terminal__run_in_terminal",
                "input": { "command": "df -h" },
                "permission_suggestions": [{ "type": "addRules" }],
            } }),
        );
        match asked.as_slice() {
            [ChatEvent::Ask(ask)] => ask.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn claude_streams_its_answer_once() {
        let mut claude = Claude::new(None);
        let stream = |event: Value| json!({ "type": "stream_event", "event": event });
        let start = json!({ "type": "message_start", "message": { "id": "m1" } });
        assert_eq!(events(&mut claude, stream(start)), []);
        let block = json!({ "type": "content_block_start", "content_block": { "type": "text" } });
        assert_eq!(events(&mut claude, stream(block)), []);
        let delta = |said: &str| {
            stream(json!({ "type": "content_block_delta",
                "delta": { "type": "text_delta", "text": said } }))
        };
        assert_eq!(events(&mut claude, delta("The")), [text("The", true)]);
        assert_eq!(events(&mut claude, delta(" disk")), [text(" disk", false)]);
        let whole = |id: &str| {
            json!({ "type": "assistant", "message": { "id": id,
                "content": [{ "type": "text", "text": "The disk" }] } })
        };
        assert_eq!(events(&mut claude, whole("m1")), []);
        // One that never came in pieces.
        assert_eq!(events(&mut claude, whole("m2")), [text("The disk", true)]);
    }

    #[test]
    fn claude_asks_and_hears_the_answer() {
        let mut claude = Claude::new(None);
        let ask = claude_asks(&mut claude);
        assert_eq!(ask.words.ask, "Run this in the terminal?");
        assert_eq!((ask.detail.as_str(), ask.always), ("df -h", true));
        let sent = claude.write(Input::Answer("r1".into(), Answer::Always));
        let response = &sent[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert_eq!(response["updatedInput"]["command"], "df -h");
        assert_eq!(response["updatedPermissions"][0]["type"], "addRules");
        // Only once.
        assert!(claude
            .write(Input::Answer("r1".into(), Answer::Yes))
            .is_empty());

        claude_asks(&mut claude);
        let sent = claude.write(Input::Answer("r1".into(), Answer::No));
        assert_eq!(sent[0]["response"]["response"]["behavior"], "deny");
    }

    #[test]
    fn claude_shows_what_its_tools_did() {
        let mut claude = Claude::new(None);
        let uses = events(
            &mut claude,
            json!({ "type": "assistant", "message": { "id": "m", "content": [
                { "type": "tool_use", "id": "s", "name": "ToolSearch", "input": {} },
                { "type": "tool_use", "id": "t", "name": "Bash", "input": { "command": "ls" } },
            ] } }),
        );
        assert!(matches!(&uses[..], [ChatEvent::Tool(tool)]
            if tool.id == "t" && tool.words.done == "Ran on this computer"));
        let result = |id: &str, said: &str| {
            json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": id, "content": [{ "type": "text", "text": said }] }
            ] } })
        };
        assert_eq!(events(&mut claude, result("s", "")), []);
        assert_eq!(
            events(&mut claude, result("t", r#"{"exit_code":2,"output":"no"}"#)),
            [ChatEvent::ToolDone {
                id: "t".into(),
                ok: false,
                output: "no".into()
            }]
        );
    }

    #[test]
    fn stopping_claude_is_not_an_error() {
        let result = json!({ "type": "result", "subtype": "error_during_execution",
            "is_error": true, "errors": ["Request was aborted."] });
        let mut claude = Claude::new(None);
        claude.write(Input::Interrupt);
        assert_eq!(
            events(&mut claude, result.clone()),
            [ChatEvent::Done { error: None }]
        );
        let error = Some("Request was aborted.".to_string());
        assert_eq!(events(&mut claude, result), [ChatEvent::Done { error }]);
    }

    fn codex() -> Codex {
        let mut codex = Codex::new("/tmp".into(), None, None, Some("high".into()));
        codex.hello();
        // Said before it was ready.
        assert!(codex.write(Input::Say("hi".into(), Vec::new())).is_empty());
        let out = codex.read(&json!({ "id": THREAD, "result": {
            "thread": { "id": "th" }, "model": "gpt-x" } }));
        assert!(matches!(&out[0], Out::Event(ChatEvent::Started(id)) if id == "th"));
        assert!(matches!(out.last(), Some(Out::Send(turn))
            if turn["method"] == "turn/start" && turn["params"]["input"][0]["text"] == "hi"
                && turn["params"]["effort"] == "high"));
        codex
    }

    #[test]
    fn codex_asks_before_our_tools() {
        let mut codex = codex();
        // As Codex 0.163 does.
        let asked = events(
            &mut codex,
            json!({ "method": "mcpServer/elicitation/request", "id": 0, "params": {
                "threadId": "th", "serverName": "azalea_terminal", "mode": "form",
                "_meta": { "codex_approval_kind": "mcp_tool_call",
                    "tool_params": { "command": "df -h" } },
                "message": "Allow the azalea_terminal MCP server to run tool \"run_in_terminal\"?",
                "requestedSchema": { "type": "object", "properties": {} },
            } }),
        );
        assert!(matches!(&asked[..], [ChatEvent::Ask(ask)]
            if ask.words.ask == "Run this in the terminal?" && ask.detail == "df -h" && !ask.always));
        let sent = codex.write(Input::Answer("0".into(), Answer::Yes));
        assert_eq!(sent[0]["id"], 0);
        assert_eq!(sent[0]["result"]["action"], "accept");
    }

    #[test]
    fn a_form_codex_cannot_show_is_declined() {
        let out = codex().read(&json!({ "method": "mcpServer/elicitation/request", "id": 3,
            "params": { "serverName": "x", "mode": "form", "message": "Your token?",
                "requestedSchema": { "properties": { "token": { "type": "string" } } } } }));
        assert!(matches!(&out[..], [Out::Send(m)] if m["result"]["action"] == "decline"));
    }

    #[test]
    fn codex_errors_are_readable_and_its_model_is_listed() {
        let mut codex = codex();
        let models = json!({ "id": MODELS, "result": { "data": [
            { "model": "gpt-y", "displayName": "GPT Y",
              "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }],
              "defaultReasoningEffort": "low" } ] } });
        assert_eq!(
            events(&mut codex, models),
            [ChatEvent::Models {
                list: vec![
                    ModelInfo {
                        id: "gpt-x".into(),
                        name: "gpt-x".into(),
                        ..Default::default()
                    },
                    ModelInfo {
                        id: "gpt-y".into(),
                        name: "GPT Y".into(),
                        about: String::new(),
                        efforts: vec!["low".into(), "high".into()],
                        default_effort: Some("low".into()),
                        resolved: None,
                    }
                ],
                current: Some("gpt-x".into()),
            }]
        );
        let message = r#"{"type":"error","error":{"message":"Not for this account."}}"#;
        let failed = |thread: &str| {
            json!({ "method": "turn/completed", "params": { "threadId": thread,
                "turn": { "error": { "message": message, "codexErrorInfo": "other" } } } })
        };
        // A helper's conversation.
        assert_eq!(events(&mut codex, failed("other")), []);
        let error = Some("Not for this account.".to_string());
        assert_eq!(
            events(&mut codex, failed("th")),
            [ChatEvent::Done { error }]
        );
    }

    #[test]
    fn claude_lists_models_efforts_commands_and_its_mode() {
        let mut claude = Claude::new(None);
        // As Claude Code 2.1.358 answers.
        let hello = json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": "hello", "response": {
                "commands": [
                    { "name": "compact", "description": "Free up context by summarizing the conversation so far", "argumentHint": "<optional custom summarization instructions>" },
                    { "name": "__hidden", "description": "x" },
                ],
                "models": [{ "value": "default", "displayName": "Default (recommended)",
                    "description": "Use the default model", "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] }],
                "current_permission_mode": "default",
            } } });
        let out = events(&mut claude, hello);
        assert!(matches!(&out[0], ChatEvent::Models { list, current }
            if list[0].efforts.len() == 5 && current.as_deref() == Some("default")));
        assert!(matches!(&out[1], ChatEvent::Commands(list)
            if list.len() == 1 && list[0].name == "compact"));
        assert_eq!(out[2], ChatEvent::Mode("default".into()));
    }

    #[test]
    fn claude_changes_effort_and_mode_while_it_runs() {
        let mut claude = Claude::new(None);
        let sent = claude.write(Input::Effort("max".into()));
        assert_eq!(sent[0]["request"]["subtype"], "apply_flag_settings");
        assert_eq!(sent[0]["request"]["settings"]["effortLevel"], "max");
        let sent = claude.write(Input::Mode("plan".into()));
        assert_eq!(sent[0]["request"]["mode"], "plan");
        let id = sent[0]["request_id"].as_str().unwrap().to_string();
        let refused = json!({ "type": "control_response", "response": {
            "subtype": "error", "request_id": id, "error": "Not now." } });
        assert_eq!(
            events(&mut claude, refused),
            [ChatEvent::Trouble("Not now.".into())]
        );
        let status = json!({ "type": "system", "subtype": "status", "permissionMode": "plan" });
        assert_eq!(
            events(&mut claude, status),
            [ChatEvent::Mode("plan".into())]
        );
    }

    #[test]
    fn claude_streams_its_thinking() {
        let mut claude = Claude::new(None);
        let stream = |event: Value| json!({ "type": "stream_event", "event": event });
        events(
            &mut claude,
            stream(json!({ "type": "message_start", "message": { "id": "m1" } })),
        );
        let start =
            json!({ "type": "content_block_start", "content_block": { "type": "thinking" } });
        assert_eq!(
            events(&mut claude, stream(start)),
            [ChatEvent::Thinking {
                text: String::new(),
                fresh: true
            }]
        );
        let delta = json!({ "type": "content_block_delta",
            "delta": { "type": "thinking_delta", "thinking": "The disk is full" } });
        assert_eq!(
            events(&mut claude, stream(delta)),
            [ChatEvent::Thinking {
                text: "The disk is full".into(),
                fresh: false
            }]
        );
        // Not again when the whole message comes.
        let whole = json!({ "type": "assistant", "message": { "id": "m1",
            "content": [{ "type": "thinking", "thinking": "The disk is full" }] } });
        assert_eq!(events(&mut claude, whole), []);
    }

    #[test]
    fn claude_todos_edits_and_usage() {
        let mut claude = Claude::new(None);
        let uses = events(
            &mut claude,
            json!({ "type": "assistant", "message": { "id": "m", "content": [
                { "type": "tool_use", "id": "a", "name": "TodoWrite", "input": { "todos": [
                    { "content": "Look", "status": "completed", "activeForm": "Looking" },
                    { "content": "Fix", "status": "in_progress", "activeForm": "Fixing" },
                ] } },
                { "type": "tool_use", "id": "b", "name": "MultiEdit", "input": {
                    "file_path": "/a.rs",
                    "edits": [{ "old_string": "x", "new_string": "y" }] } },
            ] } }),
        );
        assert_eq!(
            uses[0],
            ChatEvent::Todos(vec![
                Todo {
                    text: "Look".into(),
                    state: TodoState::Done
                },
                Todo {
                    text: "Fixing".into(),
                    state: TodoState::Doing
                },
            ])
        );
        assert!(matches!(&uses[1], ChatEvent::Tool(tool)
            if tool.detail == "/a.rs" && tool.body.as_deref() == Some("- x\n+ y")));

        let result = json!({ "type": "result", "subtype": "success", "duration_ms": 2500,
            "usage": { "input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 5 } });
        let out = claude.read(&result);
        assert!(out.iter().any(|o| *o
            == Out::Event(ChatEvent::Turn(TurnStats {
                seconds: 2.5,
                input_tokens: 100,
                output_tokens: 5
            }))));
        let asked: Vec<Value> = out
            .into_iter()
            .filter_map(|o| match o {
                Out::Send(m) => Some(m),
                Out::Event(_) => None,
            })
            .collect();
        assert_eq!(asked.len(), 2);
        let answer = |m: &Value, body: Value| {
            json!({ "type": "control_response", "response": {
                "subtype": "success", "request_id": m["request_id"], "response": body } })
        };
        let cost = answer(
            &asked[0],
            json!({ "session": { "total_cost_usd": 0.25 }, "subscription_type": null }),
        );
        assert_eq!(events(&mut claude, cost), []);
        let size = answer(
            &asked[1],
            json!({ "totalTokens": 50000, "maxTokens": 200000, "percentage": 25 }),
        );
        assert_eq!(
            events(&mut claude, size),
            [ChatEvent::Usage(Usage {
                used_tokens: 50000,
                max_tokens: 200000,
                percent: 25,
                cost_usd: Some(0.25),
            })]
        );
    }

    #[test]
    fn a_plan_is_started_with_or_without_asking_before_edits() {
        let mut claude = Claude::new(None);
        let asked = events(
            &mut claude,
            json!({ "type": "control_request", "request_id": "p", "request": {
                "subtype": "can_use_tool", "tool_name": "ExitPlanMode",
                "input": { "plan": "1. Look\n2. Fix" } } }),
        );
        assert!(matches!(&asked[..], [ChatEvent::Ask(ask)]
            if ask.plan && ask.always && ask.body.as_deref() == Some("1. Look\n2. Fix")));
        let sent = claude.write(Input::Answer("p".into(), Answer::Always));
        let permissions = &sent[0]["response"]["response"]["updatedPermissions"];
        assert_eq!(permissions[0]["mode"], "acceptEdits");
    }

    #[test]
    fn pictures_go_with_the_message() {
        let mut claude = Claude::new(None);
        let picture = Picture {
            media_type: "image/png".into(),
            bytes: vec![1, 2, 3],
        };
        let sent = claude.write(Input::Say("what is this".into(), vec![picture]));
        let content = &sent[0]["message"]["content"];
        assert_eq!(content[0]["source"]["data"], "AQID");
        assert_eq!(content[1]["text"], "what is this");
    }

    #[test]
    fn an_earlier_conversation_reads_back() {
        let transcript = [
            json!({ "type": "user", "message": { "role": "user", "content": "<command-name>/clear</command-name>" } }),
            json!({ "type": "user", "message": { "role": "user", "content": "Why is the disk full?" } }),
            json!({ "type": "assistant", "message": { "id": "m", "content": [
                { "type": "text", "text": "Let me look." },
                { "type": "tool_use", "id": "t", "name": "Bash", "input": { "command": "df -h" } } ] } }),
            json!({ "type": "user", "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t", "content": "100%" } ] } }),
            json!({ "type": "user", "isMeta": true, "message": { "content": "meta" } }),
        ]
        .map(|line| line.to_string())
        .join("\n");
        let events = replay_text(&transcript);
        assert_eq!(events[0], ChatEvent::You("Why is the disk full?".into()));
        assert_eq!(events[1], text("Let me look.", true));
        assert!(matches!(&events[2], ChatEvent::Tool(tool) if tool.detail == "df -h"));
        assert!(matches!(&events[3], ChatEvent::ToolDone { output, .. } if output == "100%"));
        assert_eq!(events.len(), 4);

        let dir = std::env::temp_dir().join(format!("azalea-past-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("abc.jsonl"), &transcript).unwrap();
        std::fs::write(dir.join("empty.jsonl"), "").unwrap();
        let past = past_in(&dir);
        assert_eq!(past.len(), 1);
        assert_eq!(
            (past[0].id.as_str(), past[0].title.as_str()),
            ("abc", "Why is the disk full?")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcripts_are_found_by_folder() {
        let dir = claude_transcripts(std::path::Path::new("/home/a/.local/share/x y")).unwrap();
        assert!(dir.ends_with("projects/-home-a--local-share-x-y"));
    }

    #[test]
    fn models_read_by_their_name_and_version() {
        assert_eq!(model_name("claude-opus-5-6"), "Opus 5.6");
        assert_eq!(model_name("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_name("claude-opus-5-5[1m]"), "Opus 5.5");
        assert_eq!(model_name("gpt-5.1-codex"), "gpt-5.1-codex");
        let mut claude = Claude::new(None);
        let answer = json!({ "type": "assistant", "message": { "id": "m",
            "model": "claude-fable-5-2", "content": [] } });
        assert_eq!(
            events(&mut claude, answer.clone()),
            [ChatEvent::Using("claude-fable-5-2".into())]
        );
        // Said once.
        assert_eq!(events(&mut claude, answer), []);
    }
}
