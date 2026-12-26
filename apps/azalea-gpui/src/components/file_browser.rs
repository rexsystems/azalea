//! FileBrowserPanel.tsx: the SFTP side panel beside a terminal.

use std::cmp::Ordering;
use std::path::PathBuf;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Context, DispatchPhase, DragMoveEvent, Entity,
    ExternalPaths, MouseButton, MouseMoveEvent, MouseUpEvent, PathPromptOptions, PromptLevel,
    SharedString, Window,
};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};

use crate::api::{self, FileEntry};
use crate::app::AppState;
use crate::bridge;
use crate::clipboard::{self, Pasted};
use crate::components::context_menu::{item, MenuSection};
use crate::kv;
use crate::theme::{with_alpha, ActiveAz};
use crate::ui::field::{bare_input, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

gpui::actions!(file_browser, [PasteIntoFolder]);

/// Ctrl+V (Cmd+V on macOS) pastes copied files or a picture into the open
/// folder while the panel has focus. Inputs inside the panel keep their own.
pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("ctrl-v", PasteIntoFolder, Some("FileBrowser")),
        gpui::KeyBinding::new("cmd-v", PasteIntoFolder, Some("FileBrowser")),
    ]);
}

const WIDTH_KEY: &str = "azalea.sftp.panelWidth";
const MIN_WIDTH: f32 = 260.;
const MAX_WIDTH: f32 = 720.;
const DEFAULT_WIDTH: f32 = 340.;

const TEXT_EXTS: &[&str] = &[
    "txt",
    "md",
    "log",
    "conf",
    "cfg",
    "ini",
    "yml",
    "yaml",
    "json",
    "toml",
    "env",
    "sh",
    "bash",
    "zsh",
    "py",
    "js",
    "ts",
    "tsx",
    "jsx",
    "rs",
    "go",
    "c",
    "h",
    "cpp",
    "hpp",
    "java",
    "rb",
    "php",
    "sql",
    "xml",
    "html",
    "css",
    "scss",
    "vue",
    "svelte",
    "dockerfile",
    "service",
    "timer",
];

struct UploadState {
    id: String,
    filename: String,
    bytes_done: u64,
    bytes_total: u64,
}

struct EditorState {
    remote_path: String,
    name: String,
    contents: Entity<TextareaState>,
    dirty: bool,
    saving: bool,
}

#[derive(Default)]
pub struct FileBrowserUi {
    /// The session the panel was mounted for (`key={filesPanelSessionId}`).
    session_id: Option<String>,
    path: Option<String>,
    entries: Vec<FileEntry>,
    loading: bool,
    error: Option<String>,
    home_path: Option<String>,
    transfer: Option<String>,
    upload: Option<UploadState>,
    notice: Option<String>,
    drag_over: bool,
    selected: Option<String>,
    width: Option<f32>,
    resizing: Option<(f32, f32)>,
    editor: Option<EditorState>,
    path_input: Option<Entity<InputState>>,
    path_editing: bool,
    path_had_focus: bool,
    /// Put the loaded path into the path field on the next render.
    sync_path: bool,
    filter: Option<Entity<InputState>>,
    clear_filter: bool,
    pending_editor: Option<(String, String, String)>,
    listener: Option<bridge::Listen>,
    generation: u64,
    focus: Option<gpui::FocusHandle>,
    /// After the first (home) listing, go here: the terminal's folder.
    start_at: Option<String>,
}

fn clamp_width(width: f32, viewport_width: f32) -> f32 {
    let max = MAX_WIDTH.min((viewport_width * 0.55).floor());
    width.round().min(max).max(MIN_WIDTH)
}

fn read_stored_width() -> f32 {
    kv::get(WIDTH_KEY)
        .and_then(|raw| raw.parse::<f32>().ok())
        .filter(|w| w.is_finite())
        .unwrap_or(DEFAULT_WIDTH)
}

fn format_size(size: u64) -> String {
    let s = size as f64;
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", s / 1024.)
    } else if size < 1024 * 1024 * 1024 {
        format!("{:.1} MB", s / (1024. * 1024.))
    } else {
        format!("{:.1} GB", s / (1024. * 1024. * 1024.))
    }
}

/// `toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })`
fn format_mtime(mtime: Option<i64>) -> Option<String> {
    use chrono::TimeZone;
    let mtime = mtime.filter(|m| *m > 0)?;
    let ms = if mtime < 1_000_000_000_000 {
        mtime * 1000
    } else {
        mtime
    };
    let date = chrono::Local.timestamp_millis_opt(ms).single()?;
    Some(date.format("%b %-d, %I:%M %p").to_string())
}

fn file_icon(name: &str) -> IconName {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    if [
        "sh", "py", "js", "ts", "rs", "go", "c", "cpp", "java", "rb", "php",
    ]
    .contains(&ext.as_str())
    {
        IconName::FileCode
    } else if TEXT_EXTS.contains(&ext.as_str()) {
        IconName::FileText
    } else {
        IconName::File
    }
}

fn is_likely_text_file(name: &str) -> bool {
    let base = name.to_lowercase();
    if base == "dockerfile" || base == "makefile" || base == "cmakelists.txt" {
        return true;
    }
    if base.starts_with('.') && !base[1..].contains('.') {
        return true;
    }
    let ext = if base.contains('.') {
        base.rsplit('.').next().unwrap_or("")
    } else {
        ""
    };
    TEXT_EXTS.contains(&ext)
}

fn parent_path(path: &str) -> String {
    if path == "/" || !path.contains('/') {
        return "/".into();
    }
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(idx) if idx > 0 => trimmed[..idx].to_string(),
        _ => "/".into(),
    }
}

fn basename(local: &str) -> String {
    local
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("upload")
        .to_string()
}

/// `localeCompare(b, undefined, { sensitivity: "base", numeric: true })`
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = crate::util::locale_cmp(&x.to_string(), &y.to_string());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn sort_entries(mut entries: Vec<FileEntry>) -> Vec<FileEntry> {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    entries
}

fn shell_quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

impl AppState {
    fn fb_join(&self, name: &str) -> String {
        match self.file_browser.path.as_deref() {
            Some("/") => format!("/{name}"),
            Some(p) => format!("{p}/{name}"),
            None => name.to_string(),
        }
    }

    fn fb_busy(&self) -> bool {
        self.file_browser.transfer.is_some() || self.file_browser.upload.is_some()
    }

    /// Mounts the panel for a session (resets state, loads home).
    fn fb_mount(&mut self, session_id: String, cx: &mut Context<Self>) {
        let width = self.file_browser.width.unwrap_or_else(read_stored_width);
        let generation = self.file_browser.generation + 1;
        self.file_browser = FileBrowserUi {
            session_id: Some(session_id.clone()),
            width: Some(width),
            generation,
            path_input: self.file_browser.path_input.take(),
            filter: self.file_browser.filter.take(),
            clear_filter: true,
            start_at: self.tab_cwd(&session_id),
            ..Default::default()
        };
        let weak = cx.entity().downgrade();
        let sid = session_id.clone();
        self.file_browser.listener = Some(bridge::listen(
            "sftp-transfer-progress",
            move |payload, cx| {
                let get_str = |k: &str| {
                    payload
                        .get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let get_u64 = |k: &str| payload.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
                let get_bool = |k: &str| payload.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
                if get_str("session_id") != sid || get_bool("done") || get_bool("cancelled") {
                    return;
                }
                let transfer_id = get_str("transfer_id");
                let _ = weak.update(cx, |this, cx| {
                    let Some(up) = this.file_browser.upload.as_mut() else {
                        return;
                    };
                    if up.id != transfer_id {
                        return;
                    }
                    let name = get_str("filename");
                    if !name.is_empty() {
                        up.filename = name;
                    }
                    up.bytes_done = get_u64("bytes_done");
                    up.bytes_total = get_u64("bytes_total");
                    cx.notify();
                });
            },
        ));
        self.fb_load(None, cx);
    }

    fn fb_load(&mut self, target: Option<String>, cx: &mut Context<Self>) {
        let Some(session_id) = self.file_browser.session_id.clone() else {
            return;
        };
        let generation = self.file_browser.generation;
        self.file_browser.loading = true;
        self.file_browser.error = None;
        cx.notify();
        let core = bridge::core(cx);
        let is_home = target.is_none();
        cx.spawn(async move |this, cx| {
            let result =
                bridge::run(async move { api::sftp_list(&core, session_id, target).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.file_browser;
                if ui.generation != generation {
                    return;
                }
                match result {
                    Ok(list) => {
                        ui.path = Some(list.path.clone());
                        ui.path_editing = false;
                        ui.sync_path = true;
                        ui.entries = sort_entries(list.entries);
                        ui.selected = None;
                        if is_home {
                            ui.home_path = Some(list.path);
                        }
                        if let Some(dir) = ui.start_at.take() {
                            if ui.path.as_deref() != Some(dir.as_str()) {
                                ui.loading = false;
                                this.fb_load(Some(dir), cx);
                                return;
                            }
                        }
                    }
                    Err(e) => ui.error = Some(e),
                }
                ui.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn fb_go_to_path(&mut self, raw: String, cx: &mut Context<Self>) {
        let next = if raw.trim().is_empty() {
            "/".to_string()
        } else {
            raw.trim().to_string()
        };
        if Some(&next) == self.file_browser.path.as_ref() {
            self.file_browser.path_editing = false;
            self.file_browser.sync_path = true;
            cx.notify();
            return;
        }
        self.fb_load(Some(next), cx);
    }

    fn fb_upload_paths(&mut self, local_paths: Vec<String>, cx: &mut Context<Self>) {
        let Some(current) = self.file_browser.path.clone() else {
            return;
        };
        if self.fb_busy() || local_paths.is_empty() {
            return;
        }
        let Some(session_id) = self.file_browser.session_id.clone() else {
            return;
        };
        self.file_browser.notice = None;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut ok = 0usize;
            for local in &local_paths {
                let filename = basename(local);
                let transfer_id = uuid::Uuid::new_v4().to_string();
                let _ = this.update(cx, |this, cx| {
                    this.file_browser.upload = Some(UploadState {
                        id: transfer_id.clone(),
                        filename: filename.clone(),
                        bytes_done: 0,
                        bytes_total: 0,
                    });
                    cx.notify();
                });
                let remote = if current == "/" {
                    format!("/{filename}")
                } else {
                    format!("{current}/{filename}")
                };
                let (core2, sid, local2, tid) = (
                    core.clone(),
                    session_id.clone(),
                    local.clone(),
                    transfer_id.clone(),
                );
                let result =
                    bridge::run(
                        async move { api::sftp_upload(&core2, sid, local2, remote, tid).await },
                    )
                    .await;
                if let Err(message) = result {
                    let current = current.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.file_browser.upload = None;
                        this.file_browser.notice =
                            Some(if message.to_lowercase().contains("upload cancelled") {
                                "Upload cancelled".into()
                            } else {
                                message
                            });
                        this.fb_load(Some(current), cx);
                    });
                    return;
                }
                ok += 1;
            }
            let _ = this.update(cx, |this, cx| {
                this.file_browser.upload = None;
                this.file_browser.notice = Some(if ok == 1 {
                    format!("Uploaded {}", basename(&local_paths[0]))
                } else {
                    format!("Uploaded {ok} files")
                });
                this.fb_load(Some(current), cx);
            });
        })
        .detach();
    }

    /// Ctrl/Cmd+V or "Paste here": copied files are uploaded as files, a
    /// copied picture is saved as a new PNG/JPEG in the open folder.
    fn fb_paste(&mut self, cx: &mut Context<Self>) {
        if self.file_browser.path.is_none() || self.fb_busy() {
            return;
        }
        let item = cx.read_from_clipboard();
        match item.as_ref().and_then(clipboard::classify) {
            Some(Pasted::Files(paths)) => {
                let paths = paths
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                self.fb_upload_paths(paths, cx);
            }
            Some(Pasted::Image(img)) => self.fb_paste_image(img, cx),
            Some(Pasted::Text(_)) | None => {
                self.file_browser.notice =
                    Some("Copy a picture or files to paste them here".into());
                cx.notify();
            }
        }
    }

    fn fb_paste_image(&mut self, img: gpui::Image, cx: &mut Context<Self>) {
        let (Some(current), Some(session_id)) = (
            self.file_browser.path.clone(),
            self.file_browser.session_id.clone(),
        ) else {
            return;
        };
        let prepared = match clipboard::prepare_image(&img) {
            Ok(p) => p,
            Err(e) => {
                self.file_browser.notice = Some(e);
                cx.notify();
                return;
            }
        };
        let name = clipboard::unique_name(&clipboard::paste_file_name(prepared.ext), |n| {
            self.file_browser.entries.iter().any(|e| e.name == n)
        });
        let remote = self.fb_join(&name);
        self.file_browser.transfer = Some(format!("Pasting {name}…"));
        self.file_browser.notice = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::sftp_save_bytes(&core, session_id, remote, prepared.bytes, false).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.file_browser.transfer = None;
                match result {
                    Ok(_) => {
                        this.file_browser.notice = Some(format!("Pasted {name}"));
                        this.file_browser.selected = Some(name.clone());
                    }
                    Err(e) => {
                        this.file_browser.notice = Some(format!("Couldn't paste the picture: {e}"))
                    }
                }
                this.fb_load(Some(current), cx);
            });
        })
        .detach();
    }

    fn fb_cancel_upload(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.file_browser.upload.as_ref().map(|u| u.id.clone()) else {
            return;
        };
        cx.spawn(async move |_, _| {
            let _ = bridge::run(async move { api::sftp_cancel_transfer(id).await }).await;
        })
        .detach();
    }

    fn fb_upload_file(&mut self, cx: &mut Context<Self>) {
        if self.file_browser.path.is_none() || self.fb_busy() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let paths: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            let _ = this.update(cx, |this, cx| this.fb_upload_paths(paths, cx));
        })
        .detach();
    }

    fn fb_download(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if self.file_browser.path.is_none() || self.fb_busy() || entry.is_dir {
            return;
        }
        let Some(session_id) = self.file_browser.session_id.clone() else {
            return;
        };
        let remote = self.fb_join(&entry.name);
        let dir = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/"));
        let picked = cx.prompt_for_new_path(&dir, Some(&entry.name));
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(target))) = picked.await else {
                return;
            };
            let name = entry.name.clone();
            let _ = this.update(cx, |this, cx| {
                this.file_browser.transfer = Some(format!("Downloading {name}..."));
                this.file_browser.notice = None;
                cx.notify();
            });
            let target = target.to_string_lossy().to_string();
            let result =
                bridge::run(
                    async move { api::sftp_download(&core, session_id, remote, target).await },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.file_browser.notice = Some(match result {
                    Ok(_) => format!("Downloaded {}", entry.name),
                    Err(e) => e,
                });
                this.file_browser.transfer = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn fb_open_editor(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if self.file_browser.path.is_none() || self.fb_busy() || entry.is_dir {
            return;
        }
        let Some(session_id) = self.file_browser.session_id.clone() else {
            return;
        };
        let remote = self.fb_join(&entry.name);
        self.file_browser.transfer = Some(format!("Opening {}...", entry.name));
        self.file_browser.notice = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let r2 = remote.clone();
            let result =
                bridge::run(async move { api::sftp_read_text(&core, session_id, r2).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.file_browser.transfer = None;
                match result {
                    Ok(contents) => {
                        this.file_browser.pending_editor = Some((remote, entry.name, contents))
                    }
                    Err(e) => this.file_browser.notice = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fb_save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.file_browser.session_id.clone() else {
            return;
        };
        let Some(editor) = self.file_browser.editor.as_mut() else {
            return;
        };
        if editor.saving {
            return;
        }
        editor.saving = true;
        let remote = editor.remote_path.clone();
        let name = editor.name.clone();
        let contents = editor.contents.read(cx).value().to_string();
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                api::sftp_write_text(&core, session_id, remote, contents).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(editor) = this.file_browser.editor.as_mut() {
                    editor.saving = false;
                    if result.is_ok() {
                        editor.dirty = false;
                    }
                }
                match result {
                    Ok(_) => {
                        this.file_browser.notice = Some(format!("Saved {name}"));
                        if let Some(path) = this.file_browser.path.clone() {
                            this.fb_load(Some(path), cx);
                        }
                    }
                    Err(e) => this.file_browser.notice = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fb_close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.file_browser.editor.as_ref().is_some_and(|e| e.dirty);
        if !dirty {
            self.file_browser.editor = None;
            cx.notify();
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Unsaved changes",
            Some("Discard unsaved changes?"),
            &["Discard", "Keep editing"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    this.file_browser.editor = None;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn fb_open_entry(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if entry.is_dir && self.file_browser.path.is_some() {
            let next = self.fb_join(&entry.name);
            self.fb_load(Some(next), cx);
            return;
        }
        if is_likely_text_file(&entry.name) {
            self.fb_open_editor(entry, cx);
            return;
        }
        self.fb_download(entry, cx);
    }

    fn fb_cd_terminal(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(id) = self.file_browser.session_id.clone() else {
            return;
        };
        crate::terminal::send_command(&id, &format!("cd {}", shell_quote(&path)), "typed", cx);
    }

    fn fb_menu(
        &mut self,
        entry: FileEntry,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let remote = self.fb_join(&entry.name);
        let text = is_likely_text_file(&entry.name);
        let mut items = Vec::new();
        let e = entry.clone();
        items.push(item(
            "open",
            if entry.is_dir {
                "Open folder"
            } else if text {
                "Edit"
            } else {
                "Download"
            },
            if entry.is_dir {
                IconName::Folder
            } else if text {
                IconName::Pencil
            } else {
                IconName::Download
            },
            move |this, _, cx| this.fb_open_entry(e.clone(), cx),
        ));
        if !entry.is_dir {
            let e = entry.clone();
            items.push(item(
                "download",
                "Download",
                IconName::Download,
                move |this, _, cx| this.fb_download(e.clone(), cx),
            ));
            if text {
                let e = entry.clone();
                items.push(item(
                    "edit",
                    "Edit in panel",
                    IconName::Pencil,
                    move |this, _, cx| this.fb_open_editor(e.clone(), cx),
                ));
            }
        }
        items.push(item(
            "paste",
            "Paste here",
            IconName::Upload,
            move |this, _, cx| this.fb_paste(cx),
        ));
        let r = remote.clone();
        items.push(item(
            "copy-path",
            "Copy path",
            IconName::Copy,
            move |this, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(r.clone()));
                this.file_browser.notice = Some("Path copied".into());
                cx.notify();
            },
        ));
        if entry.is_dir {
            let r = remote.clone();
            items.push(item(
                "cd",
                "cd in terminal",
                IconName::TerminalSquare,
                move |this, _, cx| this.fb_cd_terminal(r.clone(), cx),
            ));
        }
        self.open_menu(position, vec![MenuSection(items)], cx);
    }

    /// The `<FileBrowserPanel>` beside the active terminal.
    pub fn render_file_browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.files_panel_session_id.clone();
        let show = self.viewing_terminal && session.is_some() && session == self.active_tab_id;
        if !show {
            if self.file_browser.session_id.is_some() {
                // Unmounted: drop the progress listener and per-session state.
                let width = self.file_browser.width;
                let path_input = self.file_browser.path_input.take();
                let filter = self.file_browser.filter.take();
                let generation = self.file_browser.generation + 1;
                self.file_browser = FileBrowserUi {
                    width,
                    path_input,
                    filter,
                    generation,
                    ..Default::default()
                };
            }
            return None;
        }
        let session = session.unwrap();
        if self.file_browser.session_id.as_deref() != Some(session.as_str()) {
            self.fb_mount(session, cx);
        }
        let t = cx.az().clone();
        let viewport_w = f32::from(window.viewport_size().width);
        let width = clamp_width(self.file_browser.width.unwrap_or(DEFAULT_WIDTH), viewport_w);

        // Fields.
        let path_input = match self.file_browser.path_input.clone() {
            Some(e) => e,
            None => {
                let e = cx.new(|cx| InputState::new(window, cx));
                cx.subscribe_in(
                    &e,
                    window,
                    |this, state, ev: &InputEvent, window, cx| match ev {
                        InputEvent::Change => this.file_browser.path_editing = true,
                        InputEvent::PressEnter { .. } => {
                            // onKeyDown Enter -> blur() -> onBlur goToPath.
                            if this.file_browser.path_editing {
                                this.file_browser.path_editing = false;
                                let raw = value(state, cx);
                                this.fb_go_to_path(raw, cx);
                            }
                            window.focus(&this.focus, cx);
                        }
                        _ => {}
                    },
                )
                .detach();
                self.file_browser.path_input = Some(e.clone());
                e
            }
        };
        let filter = match self.file_browser.filter.clone() {
            Some(e) => e,
            None => {
                let e = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files…"));
                cx.subscribe(&e, |_, _, ev: &InputEvent, cx| {
                    if let InputEvent::Change = ev {
                        cx.notify();
                    }
                })
                .detach();
                self.file_browser.filter = Some(e.clone());
                e
            }
        };
        if std::mem::take(&mut self.file_browser.sync_path) {
            let p = self
                .file_browser
                .path
                .clone()
                .unwrap_or_else(|| "...".into());
            set_value(&path_input, p, window, cx);
        }
        if std::mem::take(&mut self.file_browser.clear_filter) {
            set_value(&filter, "", window, cx);
        }
        if let Some((remote_path, name, contents)) = self.file_browser.pending_editor.take() {
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(contents));
            cx.subscribe(&state, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    if let Some(ed) = this.file_browser.editor.as_mut() {
                        ed.dirty = true;
                    }
                    cx.notify();
                }
            })
            .detach();
            focus_textarea(&state, window, cx);
            self.file_browser.editor = Some(EditorState {
                remote_path,
                name,
                contents: state,
                dirty: false,
                saving: false,
            });
        }

        let ui = &self.file_browser;
        let query = value(&filter, cx).trim().to_lowercase();
        let filtered: Vec<FileEntry> = if query.is_empty() {
            ui.entries.clone()
        } else {
            ui.entries
                .iter()
                .filter(|e| e.name.to_lowercase().contains(&query))
                .cloned()
                .collect()
        };
        let dir_count = filtered.iter().filter(|e| e.is_dir).count();
        let file_count = filtered.len() - dir_count;
        let path = ui.path.clone();
        let loading = ui.loading;
        let error = ui.error.clone();
        let resizing = ui.resizing.is_some();
        let selected = ui.selected.clone();

        let icon_btn = |id: &'static str, name: IconName, title: &'static str| {
            div()
                .id(id)
                .rounded_md_tw()
                .p_1p5()
                .text_color(t.text_muted)
                .hover(move |s| s.bg(t.bg_card_hover))
                .tooltip(crate::ui::tooltip::text(title))
                .child(icon(name).size(15.))
        };

        // Header.
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(t.border_subtle)
            .px_3()
            .py_2()
            .child(
                div()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm_tw()
                            .medium()
                            .text_color(t.text_secondary)
                            .child("Files"),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child("SFTP"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        icon_btn(
                            "fb-upload",
                            IconName::Upload,
                            "Upload file here (or drop or paste files and pictures)",
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.fb_upload_file(cx))),
                    )
                    .when_some(
                        self.file_browser
                            .session_id
                            .as_deref()
                            .and_then(|sid| self.tab_cwd(sid))
                            .filter(|cwd| self.file_browser.path.as_ref() != Some(cwd)),
                        |d, cwd| {
                            d.child(
                                icon_btn(
                                    "fb-terminal-dir",
                                    IconName::SquareTerminal,
                                    "Go to the terminal's folder",
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.fb_load(Some(cwd.clone()), cx),
                                )),
                            )
                        },
                    )
                    .child(
                        icon_btn("fb-home", IconName::Home, "Home").on_click(cx.listener(
                            |this, _, _, cx| {
                                let home = this.file_browser.home_path.clone();
                                this.fb_load(home, cx);
                            },
                        )),
                    )
                    .child(
                        div()
                            .id("fb-refresh")
                            .rounded_md_tw()
                            .p_1p5()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .tooltip(crate::ui::tooltip::text("Refresh"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let p = this.file_browser.path.clone();
                                this.fb_load(p, cx);
                            }))
                            .child({
                                let i = icon(IconName::RefreshCw).size(15.);
                                if loading {
                                    i.spin()
                                } else {
                                    i
                                }
                            }),
                    )
                    .when_some(path.clone(), |d, p| {
                        d.child(
                            icon_btn("fb-cd", IconName::TerminalSquare, "cd terminal here")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.fb_cd_terminal(p.clone(), cx)
                                })),
                        )
                    })
                    .child(
                        icon_btn(
                            "fb-big",
                            IconName::ExternalLink,
                            "Open this folder in Files: both sides, sync, editing",
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let tab = this.file_browser.session_id.clone();
                            let folder = this.file_browser.path.clone();
                            this.open_files_for(tab, folder, window, cx)
                        })),
                    )
                    .child(
                        icon_btn("fb-close", IconName::X, "Close").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.files_panel_session_id = None;
                                cx.notify();
                            },
                        )),
                    ),
            );

        // Path bar.
        let at_root = path.as_deref().is_none_or(|p| p == "/");
        // onFocus / onBlur of the path field (InputState's own focus events
        // aren't reliable here, so follow the focus between frames).
        let path_focused = crate::ui::field::is_focused(&path_input, window, cx);
        if path_focused && !self.file_browser.path_had_focus {
            self.file_browser.path_editing = true;
        } else if !path_focused
            && self.file_browser.path_had_focus
            && self.file_browser.path_editing
        {
            let raw = value(&path_input, cx);
            self.fb_go_to_path(raw, cx);
        }
        self.file_browser.path_had_focus = path_focused;
        let path_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(t.border_subtle)
            .px_2()
            .py_1p5()
            .child(
                div()
                    .id("fb-up")
                    .rounded(r(0.25))
                    .p_1()
                    .text_color(t.text_muted)
                    .tooltip(crate::ui::tooltip::text("Up"))
                    .when(at_root, |d| d.opacity(0.3))
                    .when(!at_root, |d| {
                        d.hover(move |s| s.bg(t.bg_card_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = this.file_browser.path.clone() {
                                    this.fb_load(Some(parent_path(&p)), cx);
                                }
                            }))
                    })
                    .child(icon(IconName::ArrowUp).size(15.)),
            )
            .child(
                div()
                    .id("fb-path")
                    .min_w_0()
                    .flex_1()
                    .rounded_md_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .bg(t.bg_base)
                    .px_2()
                    .py_1()
                    .text_xs_tw()
                    .text_color(t.text)
                    .tooltip(crate::ui::tooltip::text("Type a path and press Enter"))
                    .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.file_browser.path_editing = false;
                            this.file_browser.sync_path = true;
                            window.focus(&this.focus, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(
                        crate::ui::field::input_slot(bare_input(&path_input, true).text_xs_tw())
                            .h(r(1.0)),
                    ),
            );

        // Filter bar.
        let has_filter = !value(&filter, cx).is_empty();
        let filter_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .border_b_1()
            .border_color(t.border_subtle)
            .px_2()
            .py_1p5()
            .child(icon(IconName::Search).size(15.).color(t.text_muted))
            .child(crate::ui::field::input_slot(bare_input(&filter, false).text_xs_tw()).h(r(1.0)))
            .when(has_filter, |d| {
                d.child(
                    div()
                        .id("fb-clear-filter")
                        .rounded(r(0.25))
                        .p_0p5()
                        .text_color(t.text_muted)
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .tooltip(crate::ui::tooltip::text("Clear filter"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.file_browser.clear_filter = true;
                            cx.notify();
                        }))
                        .child(icon(IconName::X).size(14.)),
                )
            });

        // Entries.
        let mut list = div()
            .id("fb-list")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .px_1p5()
            .py_1p5();
        let message = |text: SharedString, color| {
            div()
                .px_2()
                .py_1()
                .text_xs_tw()
                .text_color(color)
                .child(text)
        };
        if let Some(e) = &error {
            list = list.child(message(e.clone().into(), t.danger));
        } else if loading && self.file_browser.entries.is_empty() {
            list = list.child(message("Loading…".into(), t.text_muted));
        } else if !loading && filtered.is_empty() {
            list = list.child(message(
                if query.is_empty() {
                    "Empty directory"
                } else {
                    "No matches"
                }
                .into(),
                t.text_muted,
            ));
        }
        for entry in filtered {
            let is_selected = selected.as_deref() == Some(entry.name.as_str());
            let text = is_likely_text_file(&entry.name);
            let mtime = format_mtime(entry.mtime);
            let group: SharedString = format!("fb-row-{}", entry.name).into();
            let (e_click, e_menu, e_dl, e_edit) =
                (entry.clone(), entry.clone(), entry.clone(), entry.clone());
            let title = if entry.is_dir {
                "Double-click to open"
            } else if text {
                "Double-click to edit"
            } else {
                "Double-click to download"
            };
            let hover_btn = |id: String, name: IconName, tip: &'static str| {
                div()
                    .id(SharedString::from(id))
                    .flex_none()
                    .rounded(r(0.25))
                    .p_1()
                    .text_color(t.text_muted)
                    .opacity(0.)
                    .group_hover(group.clone(), |s| s.opacity(1.))
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(tip))
                    .child(icon(name).size(14.))
            };
            let mut row = div()
                .id(SharedString::from(format!("fb-entry-{}", entry.name)))
                .group(group.clone())
                .flex()
                .w_full()
                .items_center()
                .gap_0p5()
                .rounded_md_tw()
                .px_0p5()
                .py_0p5()
                .when(is_selected, |d| d.bg(with_alpha(t.accent, 0.14)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.file_browser.selected = Some(e_menu.name.clone());
                        this.fb_menu(e_menu.clone(), ev.position, cx);
                    }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("fb-open-{}", entry.name)))
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap_2()
                        .rounded_md_tw()
                        .px_1p5()
                        .py_1p5()
                        .tooltip(crate::ui::tooltip::text(title))
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            this.file_browser.selected = Some(e_click.name.clone());
                            cx.notify();
                            if ev.click_count() >= 2 {
                                this.fb_open_entry(e_click.clone(), cx);
                            }
                        }))
                        .child(
                            icon(if entry.is_dir {
                                IconName::Folder
                            } else {
                                file_icon(&entry.name)
                            })
                            .size(16.)
                            .color(if entry.is_dir {
                                t.accent
                            } else {
                                t.text_muted
                            }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs_tw()
                                        .text_color(t.text)
                                        .child(entry.name.clone()),
                                )
                                .children(mtime.map(|m| {
                                    div()
                                        .truncate()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child(m)
                                })),
                        )
                        .when(!entry.is_dir, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(format_size(entry.size)),
                            )
                        }),
                );
            if !entry.is_dir {
                row = row.child(
                    hover_btn(
                        format!("fb-dl-{}", entry.name),
                        IconName::Download,
                        "Download",
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.fb_download(e_dl.clone(), cx)),
                    ),
                );
                if text {
                    row = row.child(
                        hover_btn(
                            format!("fb-edit-{}", entry.name),
                            IconName::Pencil,
                            "Edit remote file",
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fb_open_editor(e_edit.clone(), cx)
                        })),
                    );
                }
            }
            list = list.child(row);
        }

        // Footer.
        let footer_body: AnyElement = match &self.file_browser.upload {
            Some(up) => {
                let pct = if up.bytes_total > 0 {
                    ((up.bytes_done as f64 / up.bytes_total as f64) * 100.)
                        .round()
                        .min(100.) as f32
                } else {
                    0.
                };
                let label = if up.bytes_total > 0 {
                    format!(
                        "Uploading {} · {} / {}",
                        up.filename,
                        format_size(up.bytes_done),
                        format_size(up.bytes_total)
                    )
                } else {
                    format!("Uploading {}", up.filename)
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .mb_1()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(div().truncate().child(label))
                                    .child(
                                        div()
                                            .id("fb-cancel-upload")
                                            .flex_none()
                                            .rounded(r(0.25))
                                            .px_1p5()
                                            .py_0p5()
                                            .medium()
                                            .text_color(t.danger)
                                            .hover(move |s| s.bg(t.bg_card_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.fb_cancel_upload(cx)
                                            }))
                                            .child("Cancel"),
                                    ),
                            )
                            .child(
                                div()
                                    .h_1p5()
                                    .overflow_hidden()
                                    .rounded_full()
                                    .bg(t.bg_input)
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(t.accent)
                                            .w(gpui::relative(pct / 100.)),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            None => {
                let right = if resizing {
                    format!("{width}px")
                } else {
                    self.file_browser
                        .transfer
                        .clone()
                        .or(self.file_browser.notice.clone())
                        .unwrap_or_default()
                };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(format!(
                        "{dir_count} folder{} · {file_count} file{}",
                        if dir_count == 1 { "" } else { "s" },
                        if file_count == 1 { "" } else { "s" }
                    ))
                    .child(div().truncate().child(right))
                    .into_any_element()
            }
        };
        let footer = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1p5()
            .border_t_1()
            .border_color(t.border_subtle)
            .px_3()
            .py_1p5()
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(footer_body);

        // Resize handle (left edge).
        let handle = div()
            .id("fb-resize")
            .group("fb-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w_1p5()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.file_browser.resizing = Some((f32::from(ev.position.x), width));
                    cx.notify();
                }),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(1.))
                    .when(resizing, |d| d.bg(t.accent))
                    .group_hover("fb-resize", move |s| s.bg(t.accent)),
            );
        let tracker = canvas(|_, _, _| {}, {
            let resizing = self.file_browser.resizing;
            let view = cx.entity();
            move |_, _, window, _| {
                let Some((start_x, start_w)) = resizing else {
                    return;
                };
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let vw = f32::from(window.viewport_size().width);
                    v.update(cx, |this, cx| {
                        let next = clamp_width(start_w + (start_x - f32::from(ev.position.x)), vw);
                        this.file_browser.width = Some(next);
                        cx.notify();
                    });
                });
                let v = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    v.update(cx, |this, cx| {
                        this.file_browser.resizing = None;
                        if let Some(w) = this.file_browser.width {
                            kv::set(WIDTH_KEY, format!("{}", w as i64));
                        }
                        cx.notify();
                    });
                });
            }
        })
        .absolute()
        .size_0();

        let focus = self
            .file_browser
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let mut panel = div()
            .id("file-browser-panel")
            .track_focus(&focus)
            .key_context("FileBrowser")
            .on_action(cx.listener(|this, _: &PasteIntoFolder, _, cx| this.fb_paste(cx)))
            .relative()
            .flex()
            .h_full()
            .flex_none()
            .flex_col()
            .border_l_1()
            .w(px(width))
            .bg(t.bg_panel)
            .border_color(t.border_subtle)
            .on_drag_move(
                cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let over = ev.bounds.contains(&ev.event.position);
                    if this.file_browser.drag_over != over {
                        this.file_browser.drag_over = over;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.file_browser.drag_over = false;
                let list: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                this.fb_upload_paths(list, cx);
            }))
            .child(tracker)
            .child(handle)
            .child(header)
            .child(path_bar)
            .child(filter_bar)
            .child(list)
            .child(footer);
        if resizing {
            panel = panel.child(
                div()
                    .absolute()
                    .left_3()
                    .top(gpui::relative(0.5))
                    .mt(px(-12.))
                    .rounded_full()
                    .border_1()
                    .border_color(t.accent)
                    .bg(t.bg_card)
                    .px_2p5()
                    .py_1()
                    .font_family("JetBrains Mono")
                    .text_xs_tw()
                    .semibold()
                    .text_color(t.text)
                    .shadow_lg()
                    .child(format!("{width}px")),
            );
        }
        if self.file_browser.drag_over {
            panel = panel.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_dashed()
                    .border_color(t.accent)
                    .bg(with_alpha(t.accent, 0.12))
                    .child(
                        div()
                            .text_sm_tw()
                            .medium()
                            .text_color(t.accent)
                            .child("Drop to upload"),
                    ),
            );
        }
        if let Some(editor) = &self.file_browser.editor {
            let can_save = editor.dirty && !editor.saving;
            panel = panel.child(
                div()
                    .id("fb-editor")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .flex_col()
                    .bg(t.bg_panel)
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .border_b_1()
                            .border_color(t.border_subtle)
                            .px_3()
                            .py_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_xs_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(format!(
                                        "{}{}",
                                        editor.name,
                                        if editor.dirty { " *" } else { "" }
                                    )),
                            )
                            .child(
                                div()
                                    .id("fb-save")
                                    .rounded(r(0.25))
                                    .px_2()
                                    .py_1()
                                    .text_xs_tw()
                                    .medium()
                                    .bg(t.accent)
                                    .text_color(t.accent_fg)
                                    .when(!can_save, |d| d.opacity(0.4))
                                    .when(can_save, |d| {
                                        d.cursor_pointer().on_click(
                                            cx.listener(|this, _, _, cx| this.fb_save_editor(cx)),
                                        )
                                    })
                                    .child(if editor.saving { "Saving..." } else { "Save" }),
                            )
                            .child(icon_btn("fb-editor-close", IconName::X, "Close").on_click(
                                cx.listener(|this, _, window, cx| this.fb_close_editor(window, cx)),
                            )),
                    )
                    .child(
                        div().min_h_0().flex_1().px_3().py_2().child(
                            Textarea::new(&editor.contents)
                                .appearance(false)
                                .bordered(false)
                                .h(gpui::relative(1.))
                                .p_0()
                                .text_xs_tw()
                                .font_family("JetBrains Mono"),
                        ),
                    ),
            );
        }
        Some(crate::ui::motion::panel_in("file-browser-in", panel))
    }
}

fn focus_textarea(state: &Entity<TextareaState>, window: &mut Window, cx: &mut Context<AppState>) {
    let handle = gpui::Focusable::focus_handle(state.read(cx), cx);
    window.focus(&handle, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_paths() {
        assert_eq!(parent_path("/"), "/");
        assert_eq!(parent_path("/home"), "/");
        assert_eq!(parent_path("/home/alex/"), "/home");
        assert_eq!(parent_path("/home/alex"), "/home");
    }

    #[test]
    fn text_files() {
        assert!(is_likely_text_file("Dockerfile"));
        assert!(is_likely_text_file(".bashrc"));
        assert!(!is_likely_text_file(".config.bak"));
        assert!(is_likely_text_file("main.rs"));
        assert!(!is_likely_text_file("photo.png"));
    }

    #[test]
    fn natural_sort() {
        let names = ["file10", "File2", "file1", "a"];
        let mut v: Vec<&str> = names.to_vec();
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["a", "file1", "File2", "file10"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(500), "500 B");
        assert_eq!(format_size(2048), "2.0 KB");
    }
}
