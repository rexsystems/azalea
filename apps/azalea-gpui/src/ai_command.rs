//! lib/aiCommand.ts: runs one Agent command in a session's shell and reads
//! its output back between two invisible OSC markers.

use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use futures::{channel::mpsc, StreamExt};
use gpui::{App, AsyncApp};
use parking_lot::Mutex;

use crate::{bridge, terminal};

const MAX_OUTPUT: usize = 64_000;

pub struct CommandResult {
    pub output: String,
    pub exit_code: i32,
}

pub enum CommandError {
    Stopped,
    Failed(String),
}

/// `trackedCommand`: control characters tell real output from the echo.
pub fn tracked_command(command: &str, token: &str, powershell: bool) -> String {
    if powershell {
        let quoted = format!("'{}'", command.replace('\'', "''"));
        return format!(
            "[Console]::Write([string][char]27 + ']9999;{token}:start' + [char]7); $global:LASTEXITCODE = 0; try {{ Invoke-Expression {quoted}; $azaleaSucceeded = $?; $azaleaExit = if ($LASTEXITCODE -ne 0) {{ $LASTEXITCODE }} elseif ($azaleaSucceeded) {{ 0 }} else {{ 1 }} }} catch {{ Write-Output $_; $azaleaExit = 1 }}; [Console]::Write([string][char]27 + ']9999;{token}:done:' + $azaleaExit + [char]7)\r\n"
        );
    }
    let quoted = format!("'{}'", command.replace('\'', "'\\''"));
    format!("printf '\\033]9999;%s:start\\007' '{token}'; eval {quoted}; printf '\\033]9999;%s:done:%s\\007' '{token}' \"$?\"\n")
}

fn tail(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    s.chars().skip(count - max).collect()
}

/// `CommandOutputTracker`.
pub struct Tracker {
    token: String,
    buffer: String,
    started: bool,
    pub output: String,
}

impl Tracker {
    pub fn new(token: &str) -> Self {
        Self {
            token: token.to_string(),
            buffer: String::new(),
            started: false,
            output: String::new(),
        }
    }

    pub fn push(&mut self, chunk: &str) -> Option<CommandResult> {
        self.buffer.push_str(chunk);
        if !self.started {
            let start = format!("\x1b]9999;{}:start\x07", self.token);
            match self.buffer.find(&start) {
                None => {
                    self.buffer = tail(&self.buffer, start.chars().count());
                    return None;
                }
                Some(index) => {
                    self.started = true;
                    self.buffer = self.buffer[index + start.len()..].to_string();
                }
            }
        }
        let prefix = format!("\x1b]9999;{}:done:", self.token);
        let mut from = 0;
        while let Some(rel) = self.buffer[from..].find(&prefix) {
            let at = from + rel;
            let rest = &self.buffer[at + prefix.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() && rest[digits.len()..].starts_with('\x07') {
                self.output = tail(
                    &format!("{}{}", self.output, &self.buffer[..at]),
                    MAX_OUTPUT,
                );
                return Some(CommandResult {
                    output: self.output.clone(),
                    exit_code: digits.parse().unwrap_or(0),
                });
            }
            from = at + prefix.len();
        }
        // Keep enough tail to see a marker split across output events.
        let keep = self.token.len() + 40;
        let count = self.buffer.chars().count();
        if count > keep {
            let cut = self
                .buffer
                .char_indices()
                .nth(count - keep)
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.output = tail(
                &format!("{}{}", self.output, &self.buffer[..cut]),
                MAX_OUTPUT,
            );
            self.buffer = self.buffer[cut..].to_string();
        }
        None
    }

    pub fn snapshot(&self) -> String {
        if !self.started {
            return String::new();
        }
        let mut buffer = self.buffer.as_str();
        if let Some(i) = buffer.rfind('\x1b') {
            let rest = &buffer[i..];
            if rest == "\x1b" || (rest.starts_with("\x1b]9999;") && !rest.contains('\x07')) {
                buffer = &buffer[..i];
            }
        }
        tail(&format!("{}{}", self.output, buffer), MAX_OUTPUT)
    }
}

struct Tap {
    tracker: Tracker,
    pending: Vec<u8>,
    snapshot: String,
    result: Option<CommandResult>,
    wake: mpsc::UnboundedSender<()>,
}

static TAPS: Mutex<Option<HashMap<String, Tap>>> = Mutex::new(None);
static RUNNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// `TextDecoder` with `stream: true`.
fn decode_stream(pending: &mut Vec<u8>, bytes: &[u8]) -> String {
    pending.extend_from_slice(bytes);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(s) => {
                out.push_str(s);
                pending.clear();
                return out;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                out.push_str(std::str::from_utf8(&pending[..valid]).unwrap_or_default());
                match e.error_len() {
                    Some(len) => {
                        out.push('\u{fffd}');
                        pending.drain(..valid + len);
                    }
                    None => {
                        pending.drain(..valid);
                        return out;
                    }
                }
            }
        }
    }
}

/// Called from `terminal::feed` on the backend thread.
pub fn tap_output(id: &str, bytes: &[u8]) {
    let mut taps = TAPS.lock();
    let Some(tap) = taps.as_mut().and_then(|t| t.get_mut(id)) else {
        return;
    };
    if tap.result.is_some() {
        return;
    }
    let chunk = decode_stream(&mut tap.pending, bytes);
    match tap.tracker.push(&chunk) {
        Some(result) => {
            tap.snapshot = result.output.clone();
            tap.result = Some(result);
        }
        None => tap.snapshot = tap.tracker.snapshot(),
    }
    let _ = tap.wake.unbounded_send(());
}

/// Stops a running command: Ctrl-C to the shell, then the run ends.
#[derive(Clone)]
pub struct AbortHandle {
    session_id: String,
    stopped: Arc<AtomicBool>,
    wake: mpsc::UnboundedSender<()>,
}

impl AbortHandle {
    pub fn abort(&self, cx: &App) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        terminal::write_raw(&self.session_id, b"\x03", cx);
        let _ = self.wake.unbounded_send(());
    }
}

pub struct Run {
    pub abort: AbortHandle,
    session_id: String,
    command: String,
    powershell: bool,
    token: String,
    rx: mpsc::UnboundedReceiver<()>,
    disconnected: Arc<AtomicBool>,
}

/// Prepares a run, or fails when the session already runs one.
pub fn prepare(session_id: &str, command: &str, powershell: bool) -> Result<Run, String> {
    let mut running = RUNNING.lock();
    let running = running.get_or_insert_with(HashSet::new);
    if running.contains(session_id) {
        return Err("A command is already running in this session.".into());
    }
    running.insert(session_id.to_string());
    let (tx, rx) = mpsc::unbounded();
    let token = format!("azalea_{}", uuid::Uuid::new_v4().simple());
    Ok(Run {
        abort: AbortHandle {
            session_id: session_id.to_string(),
            stopped: Arc::new(AtomicBool::new(false)),
            wake: tx,
        },
        session_id: session_id.to_string(),
        command: command.to_string(),
        powershell,
        token,
        rx,
        disconnected: Arc::new(AtomicBool::new(false)),
    })
}

struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(t) = TAPS.lock().as_mut() {
            t.remove(&self.0);
        }
        if let Some(r) = RUNNING.lock().as_mut() {
            r.remove(&self.0);
        }
    }
}

impl Run {
    /// `runAiCommand`. `on_output` sees the output so far after each chunk.
    pub async fn run(
        mut self,
        cx: &mut AsyncApp,
        mut on_output: impl FnMut(String, &mut AsyncApp),
    ) -> Result<CommandResult, CommandError> {
        let _cleanup = Cleanup(self.session_id.clone());
        if self.abort.stopped.load(Ordering::Acquire) {
            return Err(CommandError::Stopped);
        }
        TAPS.lock().get_or_insert_with(HashMap::new).insert(
            self.session_id.clone(),
            Tap {
                tracker: Tracker::new(&self.token),
                pending: Vec::new(),
                snapshot: String::new(),
                result: None,
                wake: self.abort.wake.clone(),
            },
        );
        let status = {
            let id = self.session_id.clone();
            let flag = self.disconnected.clone();
            let wake = self.abort.wake.clone();
            cx.update(|_| {
                bridge::listen("terminal-status", move |payload, _| {
                    let status = payload["status"].as_str().unwrap_or("");
                    if payload["session_id"].as_str() == Some(id.as_str())
                        && matches!(status, "exited" | "disconnected" | "error")
                    {
                        flag.store(true, Ordering::Release);
                        let _ = wake.unbounded_send(());
                    }
                })
            })
        };
        let wrapped = tracked_command(&self.command, &self.token, self.powershell);
        let (id, command) = (self.session_id.clone(), self.command.clone());
        cx.update(|cx| {
            if terminal::log_typed() {
                terminal::log_command(&id, &command, "ai", cx);
            }
            terminal::write_raw(&id, wrapped.as_bytes(), cx);
        });
        let mut last = String::new();
        loop {
            if self.abort.stopped.load(Ordering::Acquire) {
                drop(status);
                return Err(CommandError::Stopped);
            }
            let (snapshot, result) = {
                let mut taps = TAPS.lock();
                match taps.as_mut().and_then(|t| t.get_mut(&self.session_id)) {
                    Some(tap) => (tap.snapshot.clone(), tap.result.take()),
                    None => (String::new(), None),
                }
            };
            if snapshot != last {
                last = snapshot.clone();
                on_output(snapshot, cx);
            }
            if let Some(result) = result {
                drop(status);
                return Ok(result);
            }
            if self.disconnected.load(Ordering::Acquire) {
                drop(status);
                return Err(CommandError::Failed(
                    "Terminal disconnected before command completion.".into(),
                ));
            }
            if self.rx.next().await.is_none() {
                drop(status);
                return Err(CommandError::Stopped);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_split_markers() {
        let mut t = Tracker::new("tok");
        assert!(t.push("echo junk\x1b]9999;to").is_none());
        assert!(t.push("k:start\x07hello ").is_none());
        assert_eq!(t.snapshot(), "hello ");
        assert!(t.push("world\n\x1b]9999;tok:do").is_none());
        let r = t.push("ne:3\x07$ ").expect("done");
        assert_eq!(r.output, "hello world\n");
        assert_eq!(r.exit_code, 3);
    }

    #[test]
    fn quoting() {
        assert_eq!(
            tracked_command("echo 'hi'", "t", false),
            "printf '\\033]9999;%s:start\\007' 't'; eval 'echo '\\''hi'\\'''; printf '\\033]9999;%s:done:%s\\007' 't' \"$?\"\n"
        );
    }

    #[test]
    fn utf8_stream() {
        let mut p = Vec::new();
        let bytes = "é".as_bytes();
        assert_eq!(decode_stream(&mut p, &bytes[..1]), "");
        assert_eq!(decode_stream(&mut p, &bytes[1..]), "é");
    }
}
