//! A small, framework-neutral stand-in for the parts of Tauri the backend used.
//!
//! The backend was written against `crate::host::AppHandle`, `crate::host::State`,
//! `crate::host::ipc::Channel` and the dialog / opener plugins. This module keeps the
//! same shapes so the backend code reads the same, while the UI shell (GPUI)
//! supplies the few things only it can do through [`HostBackend`].

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;
use serde::Serialize;

/// What the UI shell provides to the backend.
pub trait HostBackend: Send + Sync + 'static {
    /// Deliver a backend event (same names and JSON payloads the webview used).
    fn emit(&self, event: &str, payload: serde_json::Value);
    /// Show, unminimize and focus the main window.
    fn show_main_window(&self);
    /// Quit the application.
    fn exit(&self, code: i32);
    /// Show or hide the tray icon and set its tooltip.
    fn set_tray(&self, visible: bool, tooltip: &str);

    /// Asks the user to pick a file. The default uses the desktop's native
    /// dialog; a shell without one (a phone) supplies its own.
    fn pick_file(&self, request: dialog::FileRequest, done: dialog::FileCallback) {
        dialog::native_pick_file(request, done);
    }
    /// Asks where to save a file.
    fn save_file(&self, request: dialog::FileRequest, done: dialog::FileCallback) {
        dialog::native_save_file(request, done);
    }
    /// Shows a message and reports whether the user confirmed it.
    fn message(&self, request: dialog::MessageRequest, done: Box<dyn FnOnce(bool) + Send>) {
        dialog::native_message(request, done);
    }
    /// An agent asks for the terminal it sits next to. Only a shell with
    /// terminals of its own can answer.
    fn agent_terminal(
        &self,
        _request: crate::agents::TerminalRequest,
        reply: crate::agents::TerminalReply,
    ) {
        reply(Err("There is no terminal here.".into()));
    }
    /// Opens a URL or a file with the system's default app.
    fn open(&self, target: &str) -> Result<(), String> {
        opener::native_open(target)
    }
}

/// Error type returned by the shim, mirroring `crate::host::Error` usage.
#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<Error> for String {
    fn from(value: Error) -> Self {
        value.0
    }
}

struct Inner {
    identifier: String,
    /// Where app data lives when the shell knows better than `dirs` (phones).
    data_dir: Option<PathBuf>,
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    backend: OnceLock<Arc<dyn HostBackend>>,
}

/// Cloneable handle to the running application (stands in for `crate::host::AppHandle`).
#[derive(Clone)]
pub struct AppHandle {
    inner: Arc<Inner>,
}

impl fmt::Debug for AppHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppHandle").finish_non_exhaustive()
    }
}

impl AppHandle {
    pub fn new(identifier: impl Into<String>) -> Self {
        Self::with_data_dir(identifier, None)
    }

    /// Like [`AppHandle::new`], with the app data directory given by the shell.
    pub fn with_data_dir(identifier: impl Into<String>, data_dir: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Inner {
                identifier: identifier.into(),
                data_dir,
                states: RwLock::new(HashMap::new()),
                backend: OnceLock::new(),
            }),
        }
    }

    /// Install the UI shell. Events emitted before this are dropped.
    pub fn set_backend(&self, backend: Arc<dyn HostBackend>) {
        let _ = self.inner.backend.set(backend);
    }

    fn backend(&self) -> Option<&Arc<dyn HostBackend>> {
        self.inner.backend.get()
    }

    pub fn handle(&self) -> &AppHandle {
        self
    }

    pub fn app_handle(&self) -> &AppHandle {
        self
    }

    pub fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), Error> {
        let value = serde_json::to_value(payload).map_err(|e| Error(e.to_string()))?;
        if let Some(backend) = self.backend() {
            backend.emit(event, value);
        }
        Ok(())
    }

    pub fn manage<T: Send + Sync + 'static>(&self, state: T) -> bool {
        let mut states = self.inner.states.write();
        let id = TypeId::of::<T>();
        if states.contains_key(&id) {
            return false;
        }
        states.insert(id, Arc::new(state));
        true
    }

    /// Replace managed state (used when switching accounts).
    pub fn replace<T: Send + Sync + 'static>(&self, state: T) {
        self.inner
            .states
            .write()
            .insert(TypeId::of::<T>(), Arc::new(state));
    }

    pub fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'static, T>> {
        let states = self.inner.states.read();
        let value = states.get(&TypeId::of::<T>())?.clone();
        let value = value.downcast::<T>().ok()?;
        Some(State {
            value,
            _marker: std::marker::PhantomData,
        })
    }

    pub fn state<T: Send + Sync + 'static>(&self) -> State<'static, T> {
        self.try_state::<T>()
            .unwrap_or_else(|| panic!("state not managed for type {}", std::any::type_name::<T>()))
    }

    pub fn path(&self) -> PathResolver {
        PathResolver {
            identifier: self.inner.identifier.clone(),
            data_dir: self.inner.data_dir.clone(),
        }
    }

    pub fn exit(&self, code: i32) {
        match self.backend() {
            Some(backend) => backend.exit(code),
            None => std::process::exit(code),
        }
    }

    pub fn show_main_window(&self) {
        if let Some(backend) = self.backend() {
            backend.show_main_window();
        }
    }

    pub fn set_tray(&self, visible: bool, tooltip: &str) {
        if let Some(backend) = self.backend() {
            backend.set_tray(visible, tooltip);
        }
    }

    pub fn dialog(&self) -> dialog::Dialog {
        dialog::Dialog {
            backend: self.backend().cloned(),
        }
    }

    /// Hands a request to the terminal an agent sits next to.
    pub async fn agent_terminal(
        &self,
        request: crate::agents::TerminalRequest,
    ) -> Result<serde_json::Value, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        match self.backend() {
            Some(backend) => backend.agent_terminal(
                request,
                Box::new(move |answer| {
                    let _ = tx.send(answer);
                }),
            ),
            None => return Err("There is no terminal here.".into()),
        }
        rx.await
            .unwrap_or_else(|_| Err("The terminal was closed.".into()))
    }

    pub fn opener(&self) -> opener::Opener {
        opener::Opener {
            backend: self.backend().cloned(),
        }
    }
}

/// Stand-in for the `crate::host::Manager` trait; the methods are inherent on [`AppHandle`].
pub trait Manager {}
impl Manager for AppHandle {}

/// Stand-in for the `crate::host::Emitter` trait; `emit` is inherent on [`AppHandle`].
pub trait Emitter {}
impl Emitter for AppHandle {}

/// Managed state reference (stands in for `crate::host::State`).
pub struct State<'a, T: Send + Sync + 'static> {
    value: Arc<T>,
    _marker: std::marker::PhantomData<&'a T>,
}

impl<T: Send + Sync + 'static> Clone for State<'_, T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            _marker: std::marker::PhantomData,
        }
    }
}

impl<'a, T: Send + Sync + 'static> State<'a, T> {
    pub fn inner(&self) -> &T {
        &self.value
    }
}

impl<T: Send + Sync + 'static> std::ops::Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// Resolves the app's directories the way Tauri did, so existing data is found.
pub struct PathResolver {
    identifier: String,
    data_dir: Option<PathBuf>,
}

impl PathResolver {
    /// `$XDG_DATA_HOME/<identifier>` on Linux, `~/Library/Application Support/<identifier>`
    /// on macOS and `%APPDATA%\<identifier>` on Windows — the same as Tauri's `app_data_dir`.
    pub fn app_data_dir(&self) -> Result<PathBuf, Error> {
        if let Some(dir) = &self.data_dir {
            return Ok(dir.clone());
        }
        dirs::data_dir()
            .map(|dir| dir.join(&self.identifier))
            .ok_or_else(|| Error("No data directory".into()))
    }

    pub fn home_dir(&self) -> Result<PathBuf, Error> {
        dirs::home_dir()
            .or_else(|| self.data_dir.clone())
            .ok_or_else(|| Error("No home directory".into()))
    }
}

pub mod async_runtime {
    use std::future::Future;
    use std::sync::OnceLock;

    pub use tokio::task::JoinHandle;

    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

    /// The shared multi-threaded runtime all backend work runs on.
    pub fn runtime() -> &'static tokio::runtime::Runtime {
        RUNTIME.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("azalea-rt")
                .build()
                .expect("tokio runtime")
        })
    }

    pub fn handle() -> tokio::runtime::Handle {
        runtime().handle().clone()
    }

    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        runtime().spawn(future)
    }

    pub fn spawn_blocking<F, R>(func: F) -> JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        runtime().spawn_blocking(func)
    }

    pub fn block_on<F: Future>(future: F) -> F::Output {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
            Err(_) => runtime().block_on(future),
        }
    }
}

pub mod ipc {
    use std::sync::Arc;

    /// Typed one-way stream to the UI (stands in for `crate::host::ipc::Channel`).
    pub struct Channel<T> {
        sink: Arc<dyn Fn(T) + Send + Sync>,
    }

    impl<T> Clone for Channel<T> {
        fn clone(&self) -> Self {
            Self {
                sink: self.sink.clone(),
            }
        }
    }

    impl<T> Channel<T> {
        pub fn new(sink: impl Fn(T) + Send + Sync + 'static) -> Self {
            Self {
                sink: Arc::new(sink),
            }
        }

        pub fn send(&self, value: T) -> Result<(), super::Error> {
            (self.sink)(value);
            Ok(())
        }
    }
}

/// Native dialogs, shaped like `tauri_plugin_dialog`.
pub mod dialog {
    use std::path::PathBuf;
    use std::sync::Arc;

    pub struct Dialog {
        pub(super) backend: Option<Arc<dyn super::HostBackend>>,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum MessageDialogKind {
        #[default]
        Info,
        Warning,
        Error,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum MessageDialogButtons {
        Ok,
        OkCancel,
        YesNo,
        OkCustom(String),
        OkCancelCustom(String, String),
    }

    /// A file dialog: filters as (name, extensions) and a suggested name.
    #[derive(Clone, Debug, Default)]
    pub struct FileRequest {
        pub filters: Vec<(String, Vec<String>)>,
        pub file_name: Option<String>,
    }

    /// A message dialog.
    #[derive(Clone, Debug)]
    pub struct MessageRequest {
        pub title: String,
        pub message: String,
        pub kind: MessageDialogKind,
        pub buttons: MessageDialogButtons,
    }

    pub type FileCallback = Box<dyn FnOnce(Option<PathBuf>) + Send>;

    impl Dialog {
        pub fn message(&self, message: impl Into<String>) -> MessageDialogBuilder {
            MessageDialogBuilder {
                backend: self.backend.clone(),
                request: MessageRequest {
                    message: message.into(),
                    title: String::new(),
                    kind: MessageDialogKind::Info,
                    buttons: MessageDialogButtons::Ok,
                },
            }
        }

        pub fn file(&self) -> FileDialogBuilder {
            FileDialogBuilder {
                backend: self.backend.clone(),
                request: FileRequest::default(),
            }
        }
    }

    pub struct MessageDialogBuilder {
        backend: Option<Arc<dyn super::HostBackend>>,
        request: MessageRequest,
    }

    impl MessageDialogBuilder {
        pub fn title(mut self, title: impl Into<String>) -> Self {
            self.request.title = title.into();
            self
        }

        pub fn kind(mut self, kind: MessageDialogKind) -> Self {
            self.request.kind = kind;
            self
        }

        pub fn buttons(mut self, buttons: MessageDialogButtons) -> Self {
            self.request.buttons = buttons;
            self
        }

        /// Shows the dialog without blocking and calls `callback` with the answer.
        pub fn show(self, callback: impl FnOnce(bool) + Send + 'static) {
            match self.backend {
                Some(backend) => backend.message(self.request, Box::new(callback)),
                None => native_message(self.request, Box::new(callback)),
            }
        }
    }

    /// A picked path (stands in for `crate::host::dialog::FilePath`).
    pub struct FilePath(PathBuf);

    impl FilePath {
        pub fn into_path(self) -> Result<PathBuf, super::Error> {
            Ok(self.0)
        }
    }

    pub struct FileDialogBuilder {
        backend: Option<Arc<dyn super::HostBackend>>,
        request: FileRequest,
    }

    impl FileDialogBuilder {
        pub fn add_filter(mut self, name: impl Into<String>, extensions: &[&str]) -> Self {
            self.request.filters.push((
                name.into(),
                extensions.iter().map(|ext| ext.to_string()).collect(),
            ));
            self
        }

        pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
            self.request.file_name = Some(name.into());
            self
        }

        pub fn pick_file(self, callback: impl FnOnce(Option<FilePath>) + Send + 'static) {
            let done: FileCallback = Box::new(move |path| callback(path.map(FilePath)));
            match self.backend {
                Some(backend) => backend.pick_file(self.request, done),
                None => native_pick_file(self.request, done),
            }
        }

        pub fn save_file(self, callback: impl FnOnce(Option<FilePath>) + Send + 'static) {
            let done: FileCallback = Box::new(move |path| callback(path.map(FilePath)));
            match self.backend {
                Some(backend) => backend.save_file(self.request, done),
                None => native_save_file(self.request, done),
            }
        }
    }

    #[cfg(desktop)]
    fn native_file_dialog(request: &FileRequest) -> rfd::AsyncFileDialog {
        let mut dialog = rfd::AsyncFileDialog::new();
        for (name, extensions) in &request.filters {
            dialog = dialog.add_filter(name, extensions);
        }
        if let Some(name) = &request.file_name {
            dialog = dialog.set_file_name(name);
        }
        dialog
    }

    /// The desktop's native open dialog. Phones have none: nothing is picked.
    pub fn native_pick_file(request: FileRequest, done: FileCallback) {
        #[cfg(desktop)]
        {
            let dialog = native_file_dialog(&request);
            super::async_runtime::spawn(async move {
                let picked = dialog.pick_file().await;
                done(picked.map(|file| file.path().to_path_buf()));
            });
        }
        #[cfg(not(desktop))]
        {
            let _ = request;
            done(None);
        }
    }

    /// The desktop's native save dialog. Phones have none: nothing is picked.
    pub fn native_save_file(request: FileRequest, done: FileCallback) {
        #[cfg(desktop)]
        {
            let dialog = native_file_dialog(&request);
            super::async_runtime::spawn(async move {
                let picked = dialog.save_file().await;
                done(picked.map(|file| file.path().to_path_buf()));
            });
        }
        #[cfg(not(desktop))]
        {
            let _ = request;
            done(None);
        }
    }

    /// The desktop's native message box. Without one the answer is "no".
    pub fn native_message(request: MessageRequest, done: Box<dyn FnOnce(bool) + Send>) {
        #[cfg(desktop)]
        {
            let dialog = rfd::AsyncMessageDialog::new()
                .set_title(&request.title)
                .set_description(&request.message)
                .set_level(match request.kind {
                    MessageDialogKind::Info => rfd::MessageLevel::Info,
                    MessageDialogKind::Warning => rfd::MessageLevel::Warning,
                    MessageDialogKind::Error => rfd::MessageLevel::Error,
                });
            let (dialog, ok_label) = match request.buttons {
                MessageDialogButtons::Ok => (dialog.set_buttons(rfd::MessageButtons::Ok), None),
                MessageDialogButtons::OkCancel => {
                    (dialog.set_buttons(rfd::MessageButtons::OkCancel), None)
                }
                MessageDialogButtons::YesNo => {
                    (dialog.set_buttons(rfd::MessageButtons::YesNo), None)
                }
                MessageDialogButtons::OkCustom(ok) => (
                    dialog.set_buttons(rfd::MessageButtons::OkCustom(ok.clone())),
                    Some(ok),
                ),
                MessageDialogButtons::OkCancelCustom(ok, cancel) => (
                    dialog.set_buttons(rfd::MessageButtons::OkCancelCustom(ok.clone(), cancel)),
                    Some(ok),
                ),
            };
            super::async_runtime::spawn(async move {
                let result = dialog.show().await;
                let confirmed = match result {
                    rfd::MessageDialogResult::Ok | rfd::MessageDialogResult::Yes => true,
                    rfd::MessageDialogResult::Custom(label) => {
                        ok_label.as_deref() == Some(label.as_str())
                    }
                    _ => false,
                };
                done(confirmed);
            });
        }
        #[cfg(not(desktop))]
        {
            let _ = request;
            done(false);
        }
    }

    /// Kept so `use crate::host::dialog::DialogExt` style imports still resolve.
    pub trait DialogExt {}
    impl DialogExt for super::AppHandle {}
}

/// Opening URLs in the default browser, shaped like `tauri_plugin_opener`.
pub mod opener {
    use std::sync::Arc;

    pub struct Opener {
        pub(super) backend: Option<Arc<dyn super::HostBackend>>,
    }

    impl Opener {
        fn open(&self, target: &str) -> Result<(), super::Error> {
            match &self.backend {
                Some(backend) => backend.open(target),
                None => native_open(target),
            }
            .map_err(super::Error)
        }

        pub fn open_url(
            &self,
            url: impl AsRef<str>,
            _with: Option<&str>,
        ) -> Result<(), super::Error> {
            self.open(url.as_ref())
        }

        pub fn open_path(
            &self,
            path: impl AsRef<str>,
            _with: Option<&str>,
        ) -> Result<(), super::Error> {
            self.open(path.as_ref())
        }
    }

    /// Opens with the desktop's default app. Phones need their shell for this.
    pub fn native_open(target: &str) -> Result<(), String> {
        #[cfg(desktop)]
        {
            open::that_detached(target).map_err(|e| e.to_string())
        }
        #[cfg(not(desktop))]
        {
            Err(format!("Can't open {target} here."))
        }
    }

    pub trait OpenerExt {}
    impl OpenerExt for super::AppHandle {}
}
