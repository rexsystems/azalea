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
        Self {
            inner: Arc::new(Inner {
                identifier: identifier.into(),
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
        dialog::Dialog
    }

    pub fn opener(&self) -> opener::Opener {
        opener::Opener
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
}

impl PathResolver {
    /// `$XDG_DATA_HOME/<identifier>` on Linux, `~/Library/Application Support/<identifier>`
    /// on macOS and `%APPDATA%\<identifier>` on Windows — the same as Tauri's `app_data_dir`.
    pub fn app_data_dir(&self) -> Result<PathBuf, Error> {
        dirs::data_dir()
            .map(|dir| dir.join(&self.identifier))
            .ok_or_else(|| Error("No data directory".into()))
    }

    pub fn home_dir(&self) -> Result<PathBuf, Error> {
        dirs::home_dir().ok_or_else(|| Error("No home directory".into()))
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

    pub struct Dialog;

    #[derive(Clone, Copy, Debug, Default)]
    pub enum MessageDialogKind {
        #[default]
        Info,
        Warning,
        Error,
    }

    #[derive(Clone, Debug)]
    pub enum MessageDialogButtons {
        Ok,
        OkCancel,
        YesNo,
        OkCustom(String),
        OkCancelCustom(String, String),
    }

    impl Dialog {
        pub fn message(&self, message: impl Into<String>) -> MessageDialogBuilder {
            MessageDialogBuilder {
                message: message.into(),
                title: String::new(),
                kind: MessageDialogKind::Info,
                buttons: MessageDialogButtons::Ok,
            }
        }

        pub fn file(&self) -> FileDialogBuilder {
            FileDialogBuilder {
                filters: Vec::new(),
                file_name: None,
            }
        }
    }

    pub struct MessageDialogBuilder {
        message: String,
        title: String,
        kind: MessageDialogKind,
        buttons: MessageDialogButtons,
    }

    impl MessageDialogBuilder {
        pub fn title(mut self, title: impl Into<String>) -> Self {
            self.title = title.into();
            self
        }

        pub fn kind(mut self, kind: MessageDialogKind) -> Self {
            self.kind = kind;
            self
        }

        pub fn buttons(mut self, buttons: MessageDialogButtons) -> Self {
            self.buttons = buttons;
            self
        }

        /// Shows the dialog without blocking and calls `callback` with the answer.
        pub fn show(self, callback: impl FnOnce(bool) + Send + 'static) {
            let dialog = rfd::AsyncMessageDialog::new()
                .set_title(&self.title)
                .set_description(&self.message)
                .set_level(match self.kind {
                    MessageDialogKind::Info => rfd::MessageLevel::Info,
                    MessageDialogKind::Warning => rfd::MessageLevel::Warning,
                    MessageDialogKind::Error => rfd::MessageLevel::Error,
                });
            let (dialog, ok_label) = match self.buttons {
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
                callback(confirmed);
            });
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
        filters: Vec<(String, Vec<String>)>,
        file_name: Option<String>,
    }

    impl FileDialogBuilder {
        pub fn add_filter(mut self, name: impl Into<String>, extensions: &[&str]) -> Self {
            self.filters.push((
                name.into(),
                extensions.iter().map(|ext| ext.to_string()).collect(),
            ));
            self
        }

        pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
            self.file_name = Some(name.into());
            self
        }

        fn build(&self) -> rfd::AsyncFileDialog {
            let mut dialog = rfd::AsyncFileDialog::new();
            for (name, extensions) in &self.filters {
                dialog = dialog.add_filter(name, extensions);
            }
            if let Some(name) = &self.file_name {
                dialog = dialog.set_file_name(name);
            }
            dialog
        }

        pub fn pick_file(self, callback: impl FnOnce(Option<FilePath>) + Send + 'static) {
            let dialog = self.build();
            super::async_runtime::spawn(async move {
                let picked = dialog.pick_file().await;
                callback(picked.map(|file| FilePath(file.path().to_path_buf())));
            });
        }

        pub fn save_file(self, callback: impl FnOnce(Option<FilePath>) + Send + 'static) {
            let dialog = self.build();
            super::async_runtime::spawn(async move {
                let picked = dialog.save_file().await;
                callback(picked.map(|file| FilePath(file.path().to_path_buf())));
            });
        }
    }

    /// Kept so `use crate::host::dialog::DialogExt` style imports still resolve.
    pub trait DialogExt {}
    impl DialogExt for super::AppHandle {}
}

/// Opening URLs in the default browser, shaped like `tauri_plugin_opener`.
pub mod opener {
    pub struct Opener;

    impl Opener {
        pub fn open_url(
            &self,
            url: impl AsRef<str>,
            _with: Option<&str>,
        ) -> Result<(), super::Error> {
            open::that_detached(url.as_ref()).map_err(|e| super::Error(e.to_string()))
        }

        pub fn open_path(
            &self,
            path: impl AsRef<str>,
            _with: Option<&str>,
        ) -> Result<(), super::Error> {
            open::that_detached(path.as_ref()).map_err(|e| super::Error(e.to_string()))
        }
    }

    pub trait OpenerExt {}
    impl OpenerExt for super::AppHandle {}
}
