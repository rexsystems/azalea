//! What an agent in the panel can do with the terminal beside it: the
//! answers to `azalea_core::agents::TerminalRequest`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::Term;
use azalea_core::agents::{AgentSession, TerminalAction, TerminalReply, TerminalRequest};
use futures::FutureExt;
use gpui::{App, AsyncApp, WeakEntity};
use serde_json::{json, Value};

use super::Listener;
use crate::ai_command::{self, CommandError};
use crate::app::AppState;
use crate::ui::overlay::Confirm;

/// Local terminals that run an agent instead of a shell.
const PREFIX: &str = "local-agent-";
/// How long the shell may take to start a command that was typed into it.
const START_WAIT: Duration = Duration::from_secs(6);

pub fn new_id() -> String {
    format!("{PREFIX}{}", uuid::Uuid::new_v4())
}

pub fn is_agent(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// Without colors, titles and carriage returns.
fn strip_ansi(text: &str) -> String {
    static CODES: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let codes = CODES.get_or_init(|| {
        let title = r"\x1b\][^\x07]*(?:\x07|\x1b\\)";
        let style = r"\x1b\[[0-9;?]*[ -/]*[@-~]";
        regex::Regex::new(&format!("{title}|{style}")).expect("a valid pattern")
    });
    codes.replace_all(text, "").replace('\r', "")
}

struct Bound {
    app: WeakEntity<AppState>,
    session: AgentSession,
    powershell: bool,
}

thread_local! {
    static BOUND: RefCell<HashMap<String, Bound>> = RefCell::new(HashMap::new());
}

/// Lets an agent use this terminal.
pub fn bind(app: WeakEntity<AppState>, session: AgentSession, powershell: bool) {
    BOUND.with(|b| {
        b.borrow_mut().insert(
            session.terminal_id.clone(),
            Bound {
                app,
                session,
                powershell,
            },
        )
    });
}

/// Puts text into an agent's message box.
pub fn paste(id: &str, text: &str, cx: &App) {
    let bracketed = super::shared(id).is_some_and(|shared| {
        shared
            .term
            .lock()
            .mode()
            .contains(TermMode::BRACKETED_PASTE)
    });
    if bracketed {
        super::write_raw(id, format!("\x1b[200~{text}\x1b[201~").as_bytes(), cx);
    } else {
        super::write_raw(id, text.as_bytes(), cx);
    }
}

pub fn unbind(terminal_id: &str) {
    BOUND.with(|b| b.borrow_mut().remove(terminal_id));
}

pub fn answer(request: TerminalRequest, reply: TerminalReply, cx: &mut App) {
    let id = request.terminal_id;
    let bound = BOUND.with(|b| {
        b.borrow()
            .get(&id)
            .map(|b| (b.app.clone(), b.session.clone(), b.powershell))
    });
    let (Some((app, session, powershell)), Some(shared)) = (bound, super::shared(&id)) else {
        return reply(Err("The terminal was closed.".into()));
    };
    let full_screen = shared.term.lock().mode().contains(TermMode::ALT_SCREEN);
    match request.action {
        TerminalAction::Info => {
            let cwd = shared.shell.lock().cwd.clone().or(session.cwd);
            let term = shared.term.lock();
            reply(Ok(json!({
                "terminal": session.label,
                "on_this_computer": session.local,
                "folder": cwd,
                "shell": if powershell {
                    "PowerShell"
                } else if ai_command::is_fish(&id) {
                    "fish"
                } else {
                    "POSIX"
                },
                "columns": term.columns(),
                "rows": term.screen_lines(),
                "full_screen_program": full_screen,
                "command_running": ai_command::is_running(&id),
            })));
        }
        TerminalAction::Confirm {
            title,
            body,
            button,
        } => {
            // Closing the question drops the reply, which counts as a no.
            let reply = RefCell::new(Some(reply));
            let _ = app.update(cx, |this, cx| {
                this.confirm(
                    Confirm::new(title, body).confirm_label(button).danger(),
                    move |_, _, _| {
                        if let Some(reply) = reply.borrow_mut().take() {
                            reply(Ok(true.into()));
                        }
                    },
                    cx,
                );
            });
        }
        TerminalAction::Read { lines } => {
            let text = tail(&shared.term.lock(), lines);
            reply(Ok(if text.is_empty() {
                "(the terminal is empty)".into()
            } else {
                text.into()
            }));
        }
        TerminalAction::Type { text } => {
            if text.ends_with('\r') && !super::guard::protected_hosts(&id).is_empty() {
                let term = shared.term.lock();
                let row = format!("{}{}", super::cursor_line(&term), text.trim_end());
                drop(term);
                if let Some((_, why)) = super::guard::check_enter(None, &row) {
                    return reply(Err(format!(
                        "{why} This server asks before such commands: use run_in_terminal, so the user can answer."
                    )));
                }
            }
            super::write_raw(&id, text.replace('\n', "\r").as_bytes(), cx);
            cx.spawn(async move |cx| {
                // Long enough for the program to answer.
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let screen = super::shared(&id)
                    .map(|shared| tail(&shared.term.lock(), 40))
                    .unwrap_or_default();
                reply(Ok(
                    format!("Typed. The terminal now shows:\n{screen}").into()
                ));
            })
            .detach();
        }
        TerminalAction::Run {
            command,
            timeout_secs,
        } => {
            if full_screen {
                return reply(Err("A full-screen program (an editor, a pager, tmux) is open in the terminal, so its output can't be followed. Use type_in_terminal and read_terminal, or ask the user to leave it.".into()));
            }
            cx.spawn(async move |cx| {
                reply(run(&id, command, powershell, session.local, timeout_secs, cx).await)
            })
            .detach();
        }
    }
}

async fn run(
    id: &str,
    command: String,
    powershell: bool,
    local: bool,
    timeout_secs: u64,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let mut run = ai_command::prepare(id, &command, powershell).map_err(|_| {
        "The last command is still running. Look with read_terminal, or stop it with type_in_terminal and ctrl_c.".to_string()
    })?;
    // Windows consoles redraw the screen their own way, so there the typed
    // line can't be told from the output.
    run.tidy = !(powershell || local && cfg!(windows));
    let seen = Rc::new(RefCell::new(String::new()));
    let (tx, rx) = futures::channel::oneshot::channel();
    {
        // On its own, so a command that outlives the wait is still followed.
        let seen = seen.clone();
        cx.spawn(async move |cx| {
            let result = run.run(cx, |output, _| *seen.borrow_mut() = output).await;
            let _ = tx.send(result);
        })
        .detach();
    }
    let mut rx = rx.fuse();
    let mut started = cx.background_executor().timer(START_WAIT).fuse();
    let mut timeout = cx
        .background_executor()
        .timer(Duration::from_secs(timeout_secs))
        .fuse();
    let clean = |output: &str| strip_ansi(output).trim().to_string();
    loop {
        futures::select_biased! {
            result = rx => {
                return match result {
                    Ok(Ok(done)) => Ok(json!({
                        "exit_code": done.exit_code,
                        "output": clean(&done.output),
                    })),
                    Ok(Err(CommandError::Failed(message))) => Err(message),
                    _ => Err(format!(
                        "The command was stopped with Ctrl+C before it ended.\n{}",
                        clean(&seen.borrow())
                    )),
                };
            }
            _ = started => {
                if !ai_command::has_started(id) {
                    ai_command::unveil(id);
                    return Err("The command was typed, but the shell has not started it: something else is reading the keyboard. Look with read_terminal.".into());
                }
            }
            _ = timeout => {
                return Ok(json!({
                    "still_running": true,
                    "note": format!("Not finished after {timeout_secs} seconds. It keeps running in the terminal."),
                    "output": clean(&seen.borrow()),
                }));
            }
        }
    }
}

/// The last `count` lines, with rows that only wrapped joined again.
fn tail(term: &Term<Listener>, count: usize) -> String {
    let top = -(term.grid().history_size() as i32);
    let bottom = term.screen_lines() as i32 - 1;
    let mut lines: Vec<String> = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut row = bottom;
    while row >= top && lines.len() < count + 1 {
        let wrapped = row > top
            && term.grid()[Line(row - 1)][Column(term.columns() - 1)]
                .flags
                .contains(Flags::WRAPLINE);
        parts.push(super::row_text(term, Line(row), true));
        if !wrapped {
            parts.reverse();
            let line = parts.concat();
            parts.clear();
            // Nothing below the last line with text.
            if !(lines.is_empty() && line.is_empty()) {
                lines.push(line);
            }
        }
        row -= 1;
    }
    lines.truncate(count);
    lines.reverse();
    lines.join("\n")
}
