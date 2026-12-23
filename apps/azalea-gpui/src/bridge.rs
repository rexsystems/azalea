//! Glue between GPUI and the backend in `azalea-core`.
//!
//! Backend work runs on the core's tokio runtime. [`run`] hands a future to it
//! and gives back a future GPUI can await. Backend events arrive on a channel
//! and are fanned out to listeners registered with [`listen`].

use std::{cell::RefCell, collections::HashMap, future::Future, rc::Rc, sync::Arc};

use azalea_core::agents::{TerminalReply, TerminalRequest};
use azalea_core::host::{async_runtime, AppHandle, HostBackend};
use futures::{channel::mpsc, StreamExt};
use gpui::{App, AsyncApp, Global};
use serde_json::Value;

pub enum ShellMsg {
    Emit(String, Value),
    ShowMain,
    Exit(i32),
    SetTray(bool, String),
    /// New output was fed into a terminal; repaint it.
    TermDirty(String),
    /// Something a terminal asked for (a reply to the host, a clipboard copy).
    TermEvent(String, alacritty_terminal::event::Event),
    /// An agent asks for the terminal beside it.
    AgentTerminal(TerminalRequest, TerminalReply),
}

struct GpuiBackend {
    tx: mpsc::UnboundedSender<ShellMsg>,
}

static SHELL_TX: std::sync::OnceLock<mpsc::UnboundedSender<ShellMsg>> = std::sync::OnceLock::new();

/// Sends a message to the UI thread from any thread.
pub fn send_shell(msg: ShellMsg) {
    if let Some(tx) = SHELL_TX.get() {
        let _ = tx.unbounded_send(msg);
    }
}

impl HostBackend for GpuiBackend {
    fn emit(&self, event: &str, payload: Value) {
        // Output goes straight into the terminal on this thread; the UI only
        // hears that it has something new to paint.
        if event == "terminal-output" {
            if let (Some(id), Some(data)) =
                (payload["session_id"].as_str(), payload["data"].as_str())
            {
                if crate::terminal::feed(id, &crate::util::b64_decode(data)) {
                    let _ = self.tx.unbounded_send(ShellMsg::TermDirty(id.to_string()));
                }
            }
            return;
        }
        let _ = self
            .tx
            .unbounded_send(ShellMsg::Emit(event.to_string(), payload));
    }
    fn agent_terminal(&self, request: TerminalRequest, reply: TerminalReply) {
        let _ = self
            .tx
            .unbounded_send(ShellMsg::AgentTerminal(request, reply));
    }
    fn show_main_window(&self) {
        let _ = self.tx.unbounded_send(ShellMsg::ShowMain);
    }
    fn exit(&self, code: i32) {
        let _ = self.tx.unbounded_send(ShellMsg::Exit(code));
    }
    fn set_tray(&self, visible: bool, tooltip: &str) {
        let _ = self
            .tx
            .unbounded_send(ShellMsg::SetTray(visible, tooltip.to_string()));
    }
}

pub struct Core {
    pub app: AppHandle,
}

impl Global for Core {}

pub fn core(cx: &App) -> AppHandle {
    cx.global::<Core>().app.clone()
}

type Listener = Rc<dyn Fn(&Value, &mut App)>;

#[derive(Default)]
struct Bus {
    next_id: u64,
    listeners: HashMap<String, Vec<(u64, Listener)>>,
}

thread_local! {
    static BUS: RefCell<Bus> = RefCell::new(Bus::default());
}

/// Drops the listener when dropped, like the `unlisten` function Tauri returns.
pub struct Listen {
    event: String,
    id: u64,
}

impl Drop for Listen {
    fn drop(&mut self) {
        BUS.with(|bus| {
            if let Some(list) = bus.borrow_mut().listeners.get_mut(&self.event) {
                list.retain(|(id, _)| *id != self.id);
            }
        });
    }
}

pub fn listen(event: &str, f: impl Fn(&Value, &mut App) + 'static) -> Listen {
    BUS.with(|bus| {
        let mut bus = bus.borrow_mut();
        bus.next_id += 1;
        let id = bus.next_id;
        bus.listeners
            .entry(event.to_string())
            .or_default()
            .push((id, Rc::new(f)));
        Listen {
            event: event.to_string(),
            id,
        }
    })
}

/// Delivers an event to every listener, the way `emit` reached every webview.
pub fn dispatch(event: &str, payload: &Value, cx: &mut App) {
    let listeners: Vec<Listener> = BUS.with(|bus| {
        bus.borrow()
            .listeners
            .get(event)
            .map(|l| l.iter().map(|(_, f)| f.clone()).collect())
            .unwrap_or_default()
    });
    for f in listeners {
        f(payload, cx);
    }
}

pub type ShellHandler = Box<dyn Fn(ShellMsg, &mut App)>;

/// Installs the GPUI backend and starts pumping its messages.
pub fn install(app: &AppHandle, cx: &mut App, on_shell: ShellHandler) {
    let (tx, mut rx) = mpsc::unbounded();
    let _ = SHELL_TX.set(tx.clone());
    app.set_backend(Arc::new(GpuiBackend { tx }));
    cx.set_global(Core { app: app.clone() });
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(msg) = rx.next().await {
            cx.update(|cx| match msg {
                ShellMsg::Emit(event, payload) => dispatch(&event, &payload, cx),
                ShellMsg::TermDirty(id) => crate::terminal::on_dirty(&id, cx),
                ShellMsg::TermEvent(id, ev) => crate::terminal::on_event(&id, ev, cx),
                ShellMsg::AgentTerminal(request, reply) => {
                    crate::terminal::agent::answer(request, reply, cx)
                }
                other => on_shell(other, cx),
            });
        }
    })
    .detach();
}

/// Runs a future on the backend runtime and returns its output.
/// Starts a backend task without waiting for its result.
pub fn detach<F, T>(future: F)
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    drop(async_runtime::spawn(future));
}

pub fn run<F, T>(future: F) -> impl Future<Output = T> + 'static
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let handle = async_runtime::spawn(future);
    async move { handle.await.expect("backend task panicked") }
}

/// Starts a long-lived task on the backend runtime, not waited for.
pub fn spawn_detached<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    drop(async_runtime::spawn(future));
}

/// Runs blocking work on the backend's blocking pool.
pub fn blocking<F, T>(f: F) -> impl Future<Output = T> + 'static
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let handle = async_runtime::spawn_blocking(f);
    async move { handle.await.expect("backend task panicked") }
}

/// `String(err).replace(/^Error:\s*/, "")` from the web front end.
pub fn clean_err(err: impl std::fmt::Display) -> String {
    let s = err.to_string();
    s.strip_prefix("Error:")
        .map(|r| r.trim_start().to_string())
        .unwrap_or(s)
}
