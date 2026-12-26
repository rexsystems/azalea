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

#[derive(Clone, Debug, PartialEq)]
pub enum ChatEvent {
    /// The conversation's id, to pick it up again.
    Started(String),
    /// `(id, name)` of each model, and the one in use.
    Models {
        list: Vec<(String, String)>,
        current: Option<String>,
    },
    Thinking,
    /// More of the answer. `fresh` starts a new part of it.
    Text {
        text: String,
        fresh: bool,
    },
    Tool(ToolUse),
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
    Say(String),
    Answer(String, Answer),
    Interrupt,
    Model(String),
}

/// A running agent. Dropping it ends the program.
pub struct Chat {
    tx: mpsc::UnboundedSender<Input>,
}

impl Chat {
    pub fn say(&self, text: impl Into<String>) {
        let _ = self.tx.send(Input::Say(text.into()));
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
}

/// Starts `kind` beside the terminal in `session`. `resume` is the id from
/// [`ChatEvent::Started`]. `on_event` is called off the UI thread.
pub fn start(
    app: &AppHandle,
    kind: AgentKind,
    agent_id: &str,
    session: AgentSession,
    resume: Option<String>,
    model: Option<String>,
    on_event: impl Fn(ChatEvent) + Send + Sync + 'static,
) -> Result<Chat, String> {
    let program = agents::set_up(
        app,
        kind,
        agent_id,
        session,
        Mode::Chat {
            resume: resume.as_deref(),
            model: model.as_deref(),
        },
    )?;
    let (tx, rx) = mpsc::unbounded_channel();
    let wire: Box<dyn Wire> = match kind {
        AgentKind::Claude => Box::new(Claude::new(model)),
        AgentKind::Codex => Box::new(Codex::new(
            program.cwd.to_string_lossy().into_owned(),
            resume,
            model,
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
    match input.as_object() {
        Some(map) if !map.is_empty() => input.to_string(),
        _ => String::new(),
    }
}

fn tool_body(input: &Value) -> Option<String> {
    if let Some(content) = input["content"].as_str() {
        return Some(cut(content));
    }
    let (old, new) = (input["old_string"].as_str()?, input["new_string"].as_str()?);
    let marked = |mark: &str, text: &str| -> Vec<String> {
        text.lines().map(|line| format!("{mark} {line}")).collect()
    };
    Some(cut(&[marked("-", old), marked("+", new)]
        .concat()
        .join("\n")))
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
    /// What was asked, to answer it: the input and the rules on offer.
    asked: HashMap<String, (Value, Value)>,
    stopping: bool,
    count: u64,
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
        let plan = input["plan"].as_str().map(cut);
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
            body: plan.or_else(|| tool_body(&input)),
            always: rules.as_array().is_some_and(|rules| !rules.is_empty()),
            questions,
        };
        self.asked.insert(id.into(), (input, rules));
        ask
    }

    fn assistant(&mut self, message: &Value, out: &mut Vec<Out>) {
        if message["error"].as_str() == Some("authentication_failed") {
            out.push(Out::Event(ChatEvent::SignIn));
            return;
        }
        let id = text_of(&message["message"], "id");
        let streamed = self.streamed.contains(id);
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
                "tool_use" => {
                    let (id, name) = (text_of(part, "id"), text_of(part, "name"));
                    // Looking up its own tools, and what shows as a question.
                    if ["ToolSearch", "AskUserQuestion"].contains(&name) {
                        self.hidden.insert(id.into());
                        continue;
                    }
                    let (server, tool) = claude_tool(name);
                    out.push(Out::Event(ChatEvent::Tool(ToolUse {
                        id: id.into(),
                        words: tool_words(server, tool),
                        detail: tool_detail(&part["input"]),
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
                "thinking" => out.push(Out::Event(ChatEvent::Thinking)),
                _ => {}
            },
            "content_block_delta" => {
                if let Some(text) = event["delta"]["text"].as_str().filter(|t| !t.is_empty()) {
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
            "control_response" if message["response"]["request_id"] == "hello" => {
                let models = message["response"]["response"]["models"].as_array();
                let list: Vec<(String, String)> = models
                    .into_iter()
                    .flatten()
                    .map(|m| (text_of(m, "value").into(), text_of(m, "displayName").into()))
                    .collect();
                let current = self
                    .model
                    .clone()
                    .or_else(|| list.first().map(|(id, _)| id.clone()));
                out.push(Out::Event(ChatEvent::Models { list, current }));
            }
            "system" if message["subtype"] == "init" && !self.started => {
                self.started = true;
                let id = text_of(message, "session_id").into();
                out.push(Out::Event(ChatEvent::Started(id)));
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
                if error.as_ref().is_some_and(|e| e.contains("/login")) {
                    out.push(Out::Event(ChatEvent::SignIn));
                    out.push(Out::Event(ChatEvent::Done { error: None }));
                } else {
                    out.push(Out::Event(ChatEvent::Done { error }));
                }
            }
            _ => {}
        }
        out
    }

    fn write(&mut self, input: Input) -> Vec<Value> {
        match input {
            Input::Say(text) => {
                self.stopping = false;
                vec![json!({
                    "type": "user",
                    "message": { "role": "user", "content": text },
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
            Input::Answer(id, answer) => {
                let Some((mut input, rules)) = self.asked.remove(&id) else {
                    return Vec::new();
                };
                let response = match answer {
                    Answer::No => json!({
                        "behavior": "deny",
                        "message": "The user said no. Ask what they want instead.",
                    }),
                    Answer::Yes => json!({ "behavior": "allow", "updatedInput": input }),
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
    count: u64,
    thread: Option<String>,
    turn: Option<String>,
    /// Said before the conversation was open.
    waiting: Vec<String>,
    streamed: HashSet<String>,
    /// File changes, as the question about them has only their id.
    changes: HashMap<String, (String, String)>,
    asked: HashMap<String, (String, Value, Value)>,
    models: Option<Vec<(String, String)>>,
}

impl Codex {
    fn new(cwd: String, resume: Option<String>, model: Option<String>) -> Self {
        Self {
            cwd,
            resume,
            model,
            count: THREAD,
            ..Default::default()
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.count += 1;
        json!({ "id": self.count, "method": method, "params": params })
    }

    fn turn(&mut self, text: &str) -> Value {
        let mut params = json!({
            "threadId": self.thread,
            "input": [{ "type": "text", "text": text }],
        });
        if let Some(model) = &self.model {
            params["model"] = model.clone().into();
        }
        self.request("turn/start", params)
    }

    fn models_event(&self) -> Option<Out> {
        let mut list = self.models.clone()?;
        let current = self.model.clone()?;
        if !list.iter().any(|(id, _)| *id == current) {
            list.insert(0, (current.clone(), current.clone()));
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
                        .map(|m| (text_of(m, "model").into(), text_of(m, "displayName").into()))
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
                    out.extend(self.models_event());
                    for text in std::mem::take(&mut self.waiting) {
                        let turn = self.turn(&text);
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
                    out.push(Out::Event(ChatEvent::Thinking));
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
                let ok = item["status"] == "completed";
                (tool_words(None, "Edit"), paths, diff, ok)
            }
            "mcpToolCall" => {
                let (output, ok) = tool_output(&item["result"]["content"]);
                let error = item["error"]["message"].as_str();
                (
                    tool_words(Some(text_of(item, "server")), text_of(item, "tool")),
                    tool_detail(&item["arguments"]),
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
            Input::Say(text) if self.thread.is_none() => {
                self.waiting.push(text);
                Vec::new()
            }
            Input::Say(text) => vec![self.turn(&text)],
            Input::Model(model) => {
                self.model = Some(model);
                Vec::new()
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn events(wire: &mut dyn Wire, message: Value) -> Vec<ChatEvent> {
        let out = wire.read(&message).into_iter();
        out.map(|out| match out {
            Out::Event(event) => event,
            Out::Send(message) => panic!("sent {message}"),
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
        let mut codex = Codex::new("/tmp".into(), None, None);
        codex.hello();
        // Said before it was ready.
        assert!(codex.write(Input::Say("hi".into())).is_empty());
        let out = codex.read(&json!({ "id": THREAD, "result": {
            "thread": { "id": "th" }, "model": "gpt-x" } }));
        assert!(matches!(&out[0], Out::Event(ChatEvent::Started(id)) if id == "th"));
        assert!(matches!(out.last(), Some(Out::Send(turn))
            if turn["method"] == "turn/start" && turn["params"]["input"][0]["text"] == "hi"));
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
            { "model": "gpt-y", "displayName": "GPT Y" } ] } });
        assert_eq!(
            events(&mut codex, models),
            [ChatEvent::Models {
                list: vec![
                    ("gpt-x".into(), "gpt-x".into()),
                    ("gpt-y".into(), "GPT Y".into())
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
}
