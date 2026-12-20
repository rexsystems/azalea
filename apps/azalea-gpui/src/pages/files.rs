//! Files: a two-pane file manager (this computer on one side, a server on
//! the other, or two servers), so nobody needs WinSCP or FileZilla.
//!
//! - folders on both sides, sortable, filterable, with hidden files on demand
//! - multi-select (click, Ctrl/Cmd, Shift, Ctrl+A), keyboard (F2 rename, F3
//!   preview, F5 copy, F6 move, F7 new folder, Del delete, Enter, Backspace)
//! - drag between panes or onto a folder, or from the desktop
//! - a transfer queue: three at a time, speed and time left, cancel, retry,
//!   resume of partial files, folders, modification times kept
//! - compare (what's only here, what's newer) and update the other side
//! - permissions editor with octal, recursive; folder size (du)
//! - on the server: copy without downloading, pack into .tar.gz/.zip, unpack,
//!   search by name, open a terminal there
//! - preview and edit text, view pictures; bookmarks per server
//!
//! The engine is `azalea_core::sessions::sftp_ops`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, Context, Entity, ExternalPaths, FocusHandle,
    MouseButton, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};

use crate::api::{self, Conflict, RemoteEntry, TransferProgress};
use crate::app::{AppState, PendingPrompt, TabStatus};
use crate::bridge;
use crate::components::context_menu::{item, MenuItem, MenuSection};
use crate::theme::{with_alpha, ActiveAz};
use crate::ui::field::{bare_input, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::style::Tw;

gpui::actions!(
    files,
    [
        FmCopy,
        FmMove,
        FmMkdir,
        FmRename,
        FmDelete,
        FmOpen,
        FmUp,
        FmSelectAll,
        FmRefresh,
        FmPreview,
        FmCursorUp,
        FmCursorDown,
        FmProperties,
        FmEscape
    ]
);

pub fn bind_keys(cx: &mut gpui::App) {
    use gpui::KeyBinding as K;
    let c = Some("FileManager");
    cx.bind_keys([
        K::new("f5", FmCopy, c),
        K::new("f6", FmMove, c),
        K::new("f7", FmMkdir, c),
        K::new("f2", FmRename, c),
        K::new("f3", FmPreview, c),
        K::new("delete", FmDelete, c),
        K::new("f8", FmDelete, c),
        K::new("enter", FmOpen, c),
        K::new("backspace", FmUp, c),
        K::new("up", FmCursorUp, c),
        K::new("down", FmCursorDown, c),
        K::new("alt-enter", FmProperties, c),
        K::new("escape", FmEscape, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-a", FmSelectAll, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-r", FmRefresh, c),
        #[cfg(target_os = "macos")]
        K::new("cmd-backspace", FmDelete, c),
        #[cfg(not(target_os = "macos"))]
        K::new("ctrl-a", FmSelectAll, c),
        #[cfg(not(target_os = "macos"))]
        K::new("ctrl-r", FmRefresh, c),
    ]);
}

const ROW_H: f32 = 26.;
/// Transfers running at once.
const PARALLEL: usize = 3;
const CONFLICT_KEY: &str = "azalea-fm-conflict";
const HIDDEN_KEY: &str = "azalea-fm-hidden";
const BOOKMARKS_KEY: &str = "azalea-fm-bookmarks";

// ---------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Side::Left => "l",
            Side::Right => "r",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Loc {
    Local,
    Remote(String),
    /// Not chosen yet (a server pane before anything is connected).
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mode: Option<u32>,
    pub owner: Option<String>,
}

impl From<RemoteEntry> for Entry {
    fn from(e: RemoteEntry) -> Self {
        Entry {
            name: e.name,
            is_dir: e.is_dir,
            is_link: e.is_link,
            size: e.size,
            mtime: e.mtime,
            mode: e.mode,
            owner: e.uid.map(|u| match e.gid {
                Some(g) => format!("{u}:{g}"),
                None => u.to_string(),
            }),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Kind,
}

/// A row's state when comparing the two panes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Diff {
    OnlyHere,
    NewerHere,
    OlderHere,
    SizeDiffers,
    Same,
}

pub struct SearchResults {
    pub query: String,
    pub running: bool,
    pub items: Vec<Entry>,
}

pub struct Pane {
    pub loc: Loc,
    pub path: String,
    pub entries: Vec<Entry>,
    /// What the list shows (filtered and sorted), as of the last render.
    pub view: Vec<Entry>,
    pub loading: bool,
    pub error: Option<String>,
    pub selected: BTreeSet<String>,
    pub cursor: Option<usize>,
    pub anchor: Option<usize>,
    pub sort: SortKey,
    pub asc: bool,
    pub back: Vec<String>,
    pub fwd: Vec<String>,
    pub path_input: Option<Entity<InputState>>,
    pub filter: Option<Entity<InputState>>,
    pub sync_path: bool,
    pub clear_filter: bool,
    pub gen: u64,
    pub scroll: UniformListScrollHandle,
    pub search: Option<SearchResults>,
    pub disk: Option<(u64, u64)>,
    pub home: Option<String>,
}

impl Pane {
    fn new(loc: Loc) -> Self {
        Self {
            loc,
            path: String::new(),
            entries: Vec::new(),
            view: Vec::new(),
            loading: false,
            error: None,
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            sort: SortKey::Name,
            asc: true,
            back: Vec::new(),
            fwd: Vec::new(),
            path_input: None,
            filter: None,
            sync_path: true,
            clear_filter: false,
            gen: 0,
            scroll: UniformListScrollHandle::new(),
            search: None,
            disk: None,
            home: None,
        }
    }

    fn join(&self, name: &str) -> String {
        match self.loc {
            Loc::Local => Path::new(&self.path)
                .join(name)
                .to_string_lossy()
                .to_string(),
            _ => api_join(&self.path, name),
        }
    }

    fn parent(&self) -> Option<String> {
        match self.loc {
            Loc::Local => Path::new(&self.path)
                .parent()
                .map(|p| p.to_string_lossy().to_string()),
            _ => (self.path != "/").then(|| remote_parent(&self.path)),
        }
    }

    /// The selected entries, or the one under the cursor.
    fn targets(&self) -> Vec<Entry> {
        let picked: Vec<Entry> = self
            .view
            .iter()
            .filter(|e| self.selected.contains(&e.name))
            .cloned()
            .collect();
        if !picked.is_empty() {
            return picked;
        }
        self.cursor
            .and_then(|i| self.view.get(i).cloned())
            .into_iter()
            .collect()
    }
}

fn loc_join(loc: &Loc, base: &str, name: &str) -> String {
    match loc {
        Loc::Local => Path::new(base).join(name).to_string_lossy().to_string(),
        _ => api_join(base, name),
    }
}

fn api_join(base: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.to_string();
    }
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

fn remote_parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => trimmed[..i].to_string(),
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
pub enum JobKind {
    Upload {
        sid: String,
        local: PathBuf,
        remote: String,
    },
    Download {
        sid: String,
        remote: String,
        local: PathBuf,
    },
    LocalCopy {
        from: PathBuf,
        to: PathBuf,
    },
    RemoteCopy {
        sid: String,
        from: String,
        to: String,
    },
    /// Server to server: through a temporary folder here.
    Relay {
        from_sid: String,
        from: String,
        to_sid: String,
        to: String,
    },
}

pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    pub label: String,
    pub status: JobStatus,
    pub progress: api::Shared<TransferProgress>,
    pub cancel: Arc<AtomicBool>,
    pub conflict: Conflict,
    pub started: Option<Instant>,
    pub finished: Option<Instant>,
    /// Bytes per second, smoothed.
    pub speed: f64,
    last_sample: Option<(Instant, u64)>,
    /// Move: delete the source once the copy is done.
    pub delete_after: Option<(Loc, String)>,
    /// A temporary archive on the server to delete afterwards.
    pub cleanup_remote: Option<(String, String)>,
}

pub struct Props {
    pub side: Side,
    pub entries: Vec<Entry>,
    /// The permission bits being edited.
    pub mode: u32,
    pub recursive: bool,
    pub size: Option<Result<u64, String>>,
    pub busy: bool,
}

pub struct Preview {
    pub side: Side,
    pub path: String,
    pub name: String,
    pub kind: PreviewKind,
    pub editor: Option<Entity<TextareaState>>,
    pub dirty: bool,
    pub saving: bool,
    pub truncated: bool,
}

pub enum PreviewKind {
    Loading,
    Text(String),
    Image(Arc<gpui::Image>),
    Binary(u64),
    Error(String),
}

pub struct FilesUi {
    pub left: Pane,
    pub right: Pane,
    pub active: Side,
    pub jobs: Vec<Job>,
    next_job: u64,
    polling: bool,
    pub conflict: Conflict,
    pub hidden: bool,
    pub compare: bool,
    pub props: Option<Props>,
    pub preview: Option<Preview>,
    pub focus: FocusHandle,
    pub queue_open: bool,
    pending_preview_text: Option<String>,
}

/// What is dragged when rows are picked up.
#[derive(Clone)]
pub struct DraggedFiles {
    pub side: Side,
    pub names: Vec<String>,
}

pub struct DragFilesPreview {
    label: String,
}

impl gpui::Render for DragFilesPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.az().clone();
        div()
            .rounded_md_tw()
            .border_1()
            .border_color(t.accent)
            .bg(t.bg_panel)
            .px(px(10.))
            .py(px(4.))
            .text_xs_tw()
            .text_color(t.text)
            .child(self.label.clone())
    }
}

fn conflict_from(s: &str) -> Conflict {
    match s {
        "skip" => Conflict::Skip,
        "resume" => Conflict::Resume,
        "newer" => Conflict::Newer,
        _ => Conflict::Overwrite,
    }
}

fn conflict_str(c: Conflict) -> &'static str {
    match c {
        Conflict::Overwrite => "overwrite",
        Conflict::Skip => "skip",
        Conflict::Resume => "resume",
        Conflict::Newer => "newer",
    }
}

fn conflict_label(c: Conflict) -> &'static str {
    match c {
        Conflict::Overwrite => "Overwrite",
        Conflict::Skip => "Skip",
        Conflict::Resume => "Resume partial",
        Conflict::Newer => "Only if newer",
    }
}

pub fn format_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = size as f64;
    let mut u = 0;
    while v >= 1024. && u < UNITS.len() - 1 {
        v /= 1024.;
        u += 1;
    }
    if u == 0 {
        format!("{size} B")
    } else if v < 10. {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

fn format_time(mtime: Option<i64>) -> String {
    use chrono::TimeZone;
    mtime
        .and_then(|t| chrono::Local.timestamp_opt(t, 0).single())
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub fn mode_string(mode: u32, is_dir: bool) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

fn format_eta(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0. {
        return String::new();
    }
    let s = secs.round() as u64;
    match s {
        0..=59 => format!("{s}s left"),
        60..=3599 => format!("{}m {:02}s left", s / 60, s % 60),
        _ => format!("{}h {:02}m left", s / 3600, (s % 3600) / 60),
    }
}

fn natural_lt(a: &str, b: &str) -> std::cmp::Ordering {
    // Numbers compare by value: file2 before file10.
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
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
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x
                    .to_lowercase()
                    .cmp(y.to_lowercase())
                    .then_with(|| x.cmp(&y));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default()
}

/// Sorts and filters what a pane shows. Folders first, always.
pub fn visible(
    entries: &[Entry],
    filter: &str,
    hidden: bool,
    sort: SortKey,
    asc: bool,
) -> Vec<Entry> {
    let filter = filter.trim().to_lowercase();
    let mut out: Vec<Entry> = entries
        .iter()
        .filter(|e| hidden || !e.name.starts_with('.'))
        .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        let by = match sort {
            SortKey::Name => natural_lt(&a.name, &b.name),
            SortKey::Size => a
                .size
                .cmp(&b.size)
                .then_with(|| natural_lt(&a.name, &b.name)),
            SortKey::Modified => a
                .mtime
                .cmp(&b.mtime)
                .then_with(|| natural_lt(&a.name, &b.name)),
            SortKey::Kind => extension(&a.name)
                .cmp(&extension(&b.name))
                .then_with(|| natural_lt(&a.name, &b.name)),
        };
        b.is_dir
            .cmp(&a.is_dir)
            .then(if asc { by } else { by.reverse() })
    });
    out
}

/// How each entry here compares with the other pane's (by name).
pub fn compare(here: &[Entry], there: &[Entry]) -> HashMap<String, Diff> {
    let theirs: HashMap<&str, &Entry> = there.iter().map(|e| (e.name.as_str(), e)).collect();
    here.iter()
        .map(|e| {
            let d = match theirs.get(e.name.as_str()) {
                None => Diff::OnlyHere,
                Some(o) if e.is_dir || o.is_dir => Diff::Same,
                Some(o) => match (e.mtime, o.mtime) {
                    // A second of slack: some filesystems round.
                    (Some(a), Some(b)) if a > b + 1 => Diff::NewerHere,
                    (Some(a), Some(b)) if b > a + 1 => Diff::OlderHere,
                    _ if e.size != o.size => Diff::SizeDiffers,
                    _ => Diff::Same,
                },
            };
            (e.name.clone(), d)
        })
        .collect()
}

fn local_home() -> String {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".into())
}

fn list_local(path: &str) -> Result<(String, Vec<Entry>), String> {
    let dir = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        let link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata());
        let Ok(meta) = meta else { continue };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let mode = None;
        out.push(Entry {
            name,
            is_dir: meta.is_dir(),
            is_link: link,
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            mode,
            owner: None,
        });
    }
    Ok((dir.to_string_lossy().to_string(), out))
}

/// Recursive local copy with progress (std, run off the UI thread).
fn copy_local(
    from: &Path,
    to: &Path,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: &api::Shared<TransferProgress>,
) -> Result<u64, String> {
    let mut plan: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    let meta = std::fs::metadata(from).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        let mut stack = vec![(from.to_path_buf(), to.to_path_buf())];
        while let Some((src, dst)) = stack.pop() {
            std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            for e in std::fs::read_dir(&src).map_err(|e| e.to_string())? {
                let e = e.map_err(|e| e.to_string())?;
                let ft = e.file_type().map_err(|e| e.to_string())?;
                if ft.is_symlink() {
                    continue;
                }
                let target = dst.join(e.file_name());
                if ft.is_dir() {
                    stack.push((e.path(), target));
                } else {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    plan.push((e.path(), target, len));
                }
            }
        }
    } else {
        plan.push((from.to_path_buf(), to.to_path_buf(), meta.len()));
    }
    {
        let mut p = progress.lock();
        p.total = plan.iter().map(|f| f.2).sum();
        p.files_total = plan.len() as u64;
    }
    let mut done = 0u64;
    for (src, dst, len) in plan {
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled".into());
        }
        if dst.exists() {
            let skip = match conflict {
                Conflict::Skip => true,
                Conflict::Newer => {
                    let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                    m(&dst).zip(m(&src)).is_some_and(|(d, s)| d >= s)
                }
                _ => false,
            };
            if skip {
                done += len;
                let mut p = progress.lock();
                p.done = done;
                p.files_done += 1;
                continue;
            }
        }
        progress.lock().current = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        if let Ok(t) = std::fs::metadata(&src).and_then(|m| m.modified()) {
            if let Ok(f) = std::fs::File::options().write(true).open(&dst) {
                let _ = f.set_modified(t);
            }
        }
        done += len;
        let mut p = progress.lock();
        p.done = done;
        p.files_done += 1;
    }
    Ok(done)
}

fn is_text_name(name: &str) -> bool {
    const TEXT: &[&str] = &[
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
        "fish",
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
        "kt",
        "rb",
        "php",
        "sql",
        "xml",
        "html",
        "htm",
        "css",
        "scss",
        "vue",
        "svelte",
        "service",
        "timer",
        "socket",
        "csv",
        "tsv",
        "properties",
        "gradle",
        "lua",
        "pl",
        "r",
        "swift",
        "tf",
        "hcl",
        "nix",
        "dockerfile",
        "makefile",
        "gitignore",
        "editorconfig",
    ];
    let lower = name.to_lowercase();
    let ext = extension(&lower);
    TEXT.contains(&ext.as_str())
        || TEXT.contains(&lower.as_str())
        || lower.starts_with('.') && !lower[1..].contains('.')
}

fn image_format(name: &str) -> Option<gpui::ImageFormat> {
    Some(match extension(name).as_str() {
        "png" => gpui::ImageFormat::Png,
        "jpg" | "jpeg" => gpui::ImageFormat::Jpeg,
        "gif" => gpui::ImageFormat::Gif,
        "webp" => gpui::ImageFormat::Webp,
        "bmp" => gpui::ImageFormat::Bmp,
        "svg" => gpui::ImageFormat::Svg,
        _ => return None,
    })
}

fn is_archive(name: &str) -> bool {
    let l = name.to_lowercase();
    [
        ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst",
        ".gz",
    ]
    .iter()
    .any(|e| l.ends_with(e))
}

fn file_icon(e: &Entry) -> IconName {
    if e.is_dir {
        return IconName::Folder;
    }
    if is_text_name(&e.name) {
        IconName::FileCode
    } else if image_format(&e.name).is_some() || is_archive(&e.name) {
        IconName::FileText
    } else {
        IconName::File
    }
}

fn read_bookmarks() -> HashMap<String, Vec<String>> {
    crate::kv::get(BOOKMARKS_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_bookmarks(map: &HashMap<String, Vec<String>>) {
    if let Ok(s) = serde_json::to_string(map) {
        crate::kv::set(BOOKMARKS_KEY, &s);
    }
}

// ---------------------------------------------------------------- state

impl AppState {
    fn fm(&self) -> &FilesUi {
        self.pages.files.as_ref().expect("files page mounted")
    }

    fn fm_mut(&mut self) -> &mut FilesUi {
        self.pages.files.as_mut().expect("files page mounted")
    }

    fn fm_pane(&self, side: Side) -> &Pane {
        match side {
            Side::Left => &self.fm().left,
            Side::Right => &self.fm().right,
        }
    }

    fn fm_pane_mut(&mut self, side: Side) -> &mut Pane {
        match side {
            Side::Left => &mut self.fm_mut().left,
            Side::Right => &mut self.fm_mut().right,
        }
    }

    /// SSH sessions that can serve files (connected, not local or telnet).
    pub fn fm_sessions(&self) -> Vec<(String, String)> {
        self.tabs
            .iter()
            .filter(|t| {
                t.status == TabStatus::Connected
                    && !api::is_local_session(&t.id)
                    && !self
                        .hosts
                        .iter()
                        .any(|h| h.id == t.host_id && h.options.telnet)
            })
            .map(|t| (t.id.clone(), t.title.clone()))
            .collect()
    }

    fn fm_loc_label(&self, loc: &Loc) -> String {
        match loc {
            Loc::Local => "This computer".into(),
            Loc::None => "Choose a server".into(),
            Loc::Remote(sid) => self
                .tabs
                .iter()
                .find(|t| &t.id == sid)
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "Disconnected".into()),
        }
    }

    /// The bookmark key: a server's host id, or "local".
    fn fm_bookmark_key(&self, loc: &Loc) -> Option<String> {
        match loc {
            Loc::Local => Some("local".into()),
            Loc::Remote(sid) => self
                .tabs
                .iter()
                .find(|t| &t.id == sid)
                .map(|t| t.host_id.clone()),
            Loc::None => None,
        }
    }

    pub fn fm_ensure(&mut self, cx: &mut Context<Self>) {
        if self.pages.files.is_some() {
            return;
        }
        // The server side starts on the terminal you were just using.
        let remote = self
            .active_tab_id
            .clone()
            .filter(|id| self.fm_sessions().iter().any(|(s, _)| s == id))
            .or_else(|| self.fm_sessions().first().map(|(s, _)| s.clone()));
        let conflict = conflict_from(&crate::kv::get(CONFLICT_KEY).unwrap_or_default());
        self.pages.files = Some(FilesUi {
            left: Pane::new(Loc::Local),
            right: Pane::new(remote.clone().map(Loc::Remote).unwrap_or(Loc::None)),
            active: if remote.is_some() {
                Side::Right
            } else {
                Side::Left
            },
            jobs: Vec::new(),
            next_job: 0,
            polling: false,
            conflict,
            hidden: crate::kv::get(HIDDEN_KEY).as_deref() == Some("1"),
            compare: false,
            props: None,
            preview: None,
            focus: cx.focus_handle(),
            queue_open: true,
            pending_preview_text: None,
        });
        self.fm_load(Side::Left, None, false, cx);
        if remote.is_some() {
            // Start where that terminal's shell is, when it says.
            let start = remote.as_deref().and_then(|sid| self.tab_cwd(sid));
            self.fm_load(Side::Right, start, false, cx);
        }
    }

    /// Opens the Files page with `sid` on the server side.
    pub fn open_files_for(
        &mut self,
        sid: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fm_ensure(cx);
        if let Some(sid) = sid {
            let start = self.tab_cwd(&sid);
            self.fm_set_loc(Side::Right, Loc::Remote(sid), start, cx);
            self.fm_mut().active = Side::Right;
        }
        self.navigate(crate::pages::NavPage::Files, window, cx);
    }

    fn fm_set_loc(&mut self, side: Side, loc: Loc, start: Option<String>, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        pane.loc = loc;
        pane.entries.clear();
        pane.view.clear();
        pane.selected.clear();
        pane.cursor = None;
        pane.back.clear();
        pane.fwd.clear();
        pane.search = None;
        pane.disk = None;
        pane.home = None;
        pane.path.clear();
        self.fm_load(side, start, false, cx);
    }

    /// Lists `target` (home when None). `history`: remember where we were.
    pub fn fm_load(
        &mut self,
        side: Side,
        target: Option<String>,
        history: bool,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane_mut(side);
        if pane.loc == Loc::None {
            return;
        }
        pane.gen += 1;
        let gen = pane.gen;
        pane.loading = true;
        pane.error = None;
        let prev = pane.path.clone();
        let loc = pane.loc.clone();
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result: Result<(String, Vec<Entry>), String> = match &loc {
                Loc::Local => {
                    let target = target.clone().unwrap_or_else(local_home);
                    bridge::run(async move { list_local(&target) }).await
                }
                Loc::Remote(sid) => {
                    let (c, sid2, t) = (core.clone(), sid.clone(), target.clone());
                    bridge::run(async move { api::fm_list(&c, sid2, t).await })
                        .await
                        .map(|(p, list)| (p, list.into_iter().map(Entry::from).collect()))
                }
                Loc::None => return,
            };
            let disk = if let (Loc::Remote(sid), Ok((path, _))) = (&loc, &result) {
                let (c, sid2, p) = (core.clone(), sid.clone(), path.clone());
                bridge::run(async move { api::fm_disk_space(&c, sid2, p).await }).await
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                let Some(fm) = this.pages.files.as_mut() else {
                    return;
                };
                let pane = match side {
                    Side::Left => &mut fm.left,
                    Side::Right => &mut fm.right,
                };
                if pane.gen != gen {
                    return;
                }
                pane.loading = false;
                match result {
                    Ok((path, entries)) => {
                        let moved = path != prev;
                        if history && moved && !prev.is_empty() {
                            pane.back.push(prev.clone());
                            pane.fwd.clear();
                        }
                        if target.is_none() && pane.home.is_none() {
                            pane.home = Some(path.clone());
                        }
                        if moved {
                            pane.selected.clear();
                            pane.cursor = None;
                            pane.search = None;
                            pane.clear_filter = true;
                            // Coming up out of a folder: land on it.
                            if prev.starts_with(&path) && prev.len() > path.len() {
                                let child = prev[path.len()..]
                                    .trim_start_matches(['/', '\\'])
                                    .split(['/', '\\'])
                                    .next()
                                    .unwrap_or("")
                                    .to_string();
                                pane.selected.insert(child);
                            }
                        } else {
                            // A refresh keeps the selection that still exists.
                            let names: BTreeSet<String> =
                                entries.iter().map(|e| e.name.clone()).collect();
                            pane.selected.retain(|n| names.contains(n));
                        }
                        pane.path = path;
                        pane.entries = entries;
                        pane.sync_path = true;
                        pane.disk = disk;
                    }
                    Err(e) => pane.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fm_refresh(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.fm_pane(side).path.clone();
        if !path.is_empty() {
            self.fm_load(side, Some(path), false, cx);
        }
    }

    /// Refreshes whichever pane shows `loc` at `dir`.
    fn fm_refresh_where(&mut self, loc: &Loc, dir: &str, cx: &mut Context<Self>) {
        for side in [Side::Left, Side::Right] {
            let p = self.fm_pane(side);
            let same_dir = p.path == dir
                || Path::new(&p.path) == Path::new(dir)
                || p.path.trim_end_matches('/') == dir.trim_end_matches('/');
            if &p.loc == loc && same_dir {
                self.fm_refresh(side, cx);
            }
        }
    }

    fn fm_up(&mut self, side: Side, cx: &mut Context<Self>) {
        if let Some(parent) = self.fm_pane(side).parent() {
            self.fm_load(side, Some(parent), true, cx);
        }
    }

    fn fm_back(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        if let Some(prev) = pane.back.pop() {
            let cur = pane.path.clone();
            pane.fwd.push(cur);
            self.fm_load(side, Some(prev), false, cx);
        }
    }

    fn fm_forward(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        if let Some(next) = pane.fwd.pop() {
            let cur = pane.path.clone();
            pane.back.push(cur);
            self.fm_load(side, Some(next), false, cx);
        }
    }

    fn fm_open(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        if entry.is_dir {
            let target = self.fm_pane(side).join(&entry.name);
            self.fm_load(side, Some(target), true, cx);
        } else {
            self.fm_preview(side, entry, cx);
        }
    }

    // ---------- selection ----------

    fn fm_click(
        &mut self,
        side: Side,
        ix: usize,
        ev: &gpui::MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.fm_mut().active = side;
        let ctrl = ev.modifiers.secondary(cx);
        let shift = ev.modifiers.shift;
        let pane = self.fm_pane_mut(side);
        let Some(entry) = pane.view.get(ix).cloned() else {
            return;
        };
        if shift {
            let from = pane.anchor.unwrap_or(ix);
            let (a, b) = if from <= ix { (from, ix) } else { (ix, from) };
            if !ctrl {
                pane.selected.clear();
            }
            for e in &pane.view[a..=b] {
                pane.selected.insert(e.name.clone());
            }
        } else if ctrl {
            if !pane.selected.remove(&entry.name) {
                pane.selected.insert(entry.name.clone());
            }
            pane.anchor = Some(ix);
        } else {
            if !(pane.selected.contains(&entry.name) && pane.selected.len() > 1) {
                pane.selected.clear();
                pane.selected.insert(entry.name.clone());
            }
            pane.anchor = Some(ix);
        }
        pane.cursor = Some(ix);
        if ev.click_count >= 2 && !ctrl && !shift {
            self.fm_open(side, entry, cx);
        }
        cx.notify();
    }

    fn fm_move_cursor(&mut self, delta: i32, cx: &mut Context<Self>) {
        let side = self.fm().active;
        let pane = self.fm_pane_mut(side);
        if pane.view.is_empty() {
            return;
        }
        let cur = pane.cursor.map(|c| c as i32).unwrap_or(-1);
        let next = (cur + delta).clamp(0, pane.view.len() as i32 - 1) as usize;
        pane.cursor = Some(next);
        pane.anchor = Some(next);
        pane.selected.clear();
        pane.selected.insert(pane.view[next].name.clone());
        pane.scroll.scroll_to_item(next, ScrollStrategy::Center);
        cx.notify();
    }

    // ---------- transfers ----------

    fn fm_queue(
        &mut self,
        kind: JobKind,
        label: String,
        delete_after: Option<(Loc, String)>,
        cx: &mut Context<Self>,
    ) {
        let fm = self.fm_mut();
        fm.next_job += 1;
        let conflict = fm.conflict;
        fm.jobs.push(Job {
            id: fm.next_job,
            kind,
            label,
            status: JobStatus::Queued,
            progress: Default::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            conflict,
            started: None,
            finished: None,
            speed: 0.,
            last_sample: None,
            delete_after,
            cleanup_remote: None,
        });
        fm.queue_open = true;
        self.fm_pump(cx);
    }

    /// Starts queued jobs up to the limit, and the progress ticker.
    fn fm_pump(&mut self, cx: &mut Context<Self>) {
        let running = self
            .fm()
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .count();
        let starts: Vec<u64> = self
            .fm()
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Queued)
            .take(PARALLEL.saturating_sub(running))
            .map(|j| j.id)
            .collect();
        for id in starts {
            self.fm_start(id, cx);
        }
        if !self.fm().polling
            && self
                .fm()
                .jobs
                .iter()
                .any(|j| j.status == JobStatus::Running)
        {
            self.fm_mut().polling = true;
            cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        let Some(fm) = this.pages.files.as_mut() else {
                            return false;
                        };
                        let now = Instant::now();
                        let mut any = false;
                        for job in fm
                            .jobs
                            .iter_mut()
                            .filter(|j| j.status == JobStatus::Running)
                        {
                            any = true;
                            let done = job.progress.lock().done;
                            if let Some((t, b)) = job.last_sample {
                                let dt = now.duration_since(t).as_secs_f64();
                                if dt > 0. {
                                    let inst = done.saturating_sub(b) as f64 / dt;
                                    job.speed = if job.speed == 0. {
                                        inst
                                    } else {
                                        job.speed * 0.7 + inst * 0.3
                                    };
                                }
                            }
                            job.last_sample = Some((now, done));
                        }
                        if !any {
                            fm.polling = false;
                        }
                        cx.notify();
                        any
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            })
            .detach();
        }
    }

    fn fm_start(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.fm_mut().jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        job.status = JobStatus::Running;
        job.started = Some(Instant::now());
        job.cancel.store(false, Ordering::SeqCst);
        *job.progress.lock() = TransferProgress::default();
        let (kind, conflict, cancel, progress) = (
            job.kind.clone(),
            job.conflict,
            job.cancel.clone(),
            job.progress.clone(),
        );
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let k = kind.clone();
            let result: Result<u64, String> = bridge::run(async move {
                match k {
                    JobKind::Upload { sid, local, remote } => {
                        api::fm_upload(&core, sid, local, remote, conflict, cancel, progress).await
                    }
                    JobKind::Download { sid, remote, local } => {
                        api::fm_download(&core, sid, remote, local, conflict, cancel, progress)
                            .await
                    }
                    JobKind::LocalCopy { from, to } => tokio::task::spawn_blocking(move || {
                        copy_local(&from, &to, conflict, &cancel, &progress)
                    })
                    .await
                    .map_err(|e| e.to_string())?,
                    JobKind::RemoteCopy { sid, from, to } => {
                        api::fm_remote_copy(&core, sid, from, to).await.map(|_| 0)
                    }
                    JobKind::Relay {
                        from_sid,
                        from,
                        to_sid,
                        to,
                    } => {
                        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
                        let name = from.rsplit('/').next().unwrap_or("item").to_string();
                        let local = tmp.path().join(&name);
                        api::fm_download(
                            &core,
                            from_sid,
                            from,
                            local.clone(),
                            Conflict::Overwrite,
                            cancel.clone(),
                            progress.clone(),
                        )
                        .await?;
                        api::fm_upload(&core, to_sid, local, to, conflict, cancel, progress).await
                    }
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| this.fm_finished(id, result, cx));
        })
        .detach();
    }

    fn fm_finished(&mut self, id: u64, result: Result<u64, String>, cx: &mut Context<Self>) {
        let Some(fm) = self.pages.files.as_mut() else {
            return;
        };
        let Some(job) = fm.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        job.finished = Some(Instant::now());
        let cancelled = job.cancel.load(Ordering::SeqCst);
        job.status = match &result {
            Ok(_) => JobStatus::Done,
            Err(_) if cancelled => JobStatus::Cancelled,
            Err(e) => JobStatus::Failed(e.clone()),
        };
        let kind = job.kind.clone();
        let delete_after = job.delete_after.take().filter(|_| result.is_ok());
        let cleanup = job.cleanup_remote.take();
        // Refresh where the files landed.
        let (loc, dest) = match &kind {
            JobKind::Upload { sid, remote, .. } => {
                (Loc::Remote(sid.clone()), remote_parent(remote))
            }
            JobKind::Download { local, .. } | JobKind::LocalCopy { to: local, .. } => (
                Loc::Local,
                local
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default(),
            ),
            JobKind::RemoteCopy { sid, to, .. } => (Loc::Remote(sid.clone()), remote_parent(to)),
            JobKind::Relay { to_sid, to, .. } => (Loc::Remote(to_sid.clone()), remote_parent(to)),
        };
        self.fm_refresh_where(&loc, &dest, cx);
        if let Some((loc, path)) = delete_after {
            self.fm_delete_paths(loc, vec![path], cx);
        }
        if let Some((sid, path)) = cleanup {
            let core = bridge::core(cx);
            cx.spawn(async move |_, _| {
                let _ = bridge::run(async move {
                    api::fm_remove(&core, sid, path, Arc::new(AtomicBool::new(false))).await
                })
                .await;
            })
            .detach();
        }
        self.fm_pump(cx);
        cx.notify();
    }

    fn fm_retry(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.fm_mut().jobs.iter_mut().find(|j| j.id == id) {
            job.status = JobStatus::Queued;
            job.speed = 0.;
            job.last_sample = None;
            // Pick up where it stopped.
            if job.conflict == Conflict::Overwrite {
                job.conflict = Conflict::Resume;
            }
        }
        self.fm_pump(cx);
    }

    /// Copies (or moves) the selection in `from` to the other pane's folder,
    /// or into `into` (a folder name in the other pane).
    fn fm_transfer(
        &mut self,
        from: Side,
        names: Option<Vec<String>>,
        into: Option<String>,
        moving: bool,
        cx: &mut Context<Self>,
    ) {
        let (src_loc, src_path, src_entries, src_targets) = {
            let p = self.fm_pane(from);
            (
                p.loc.clone(),
                p.path.clone(),
                p.entries.clone(),
                p.targets(),
            )
        };
        let (dst_loc, dst_path) = {
            let p = self.fm_pane(from.other());
            (p.loc.clone(), p.path.clone())
        };
        if src_loc == Loc::None || dst_loc == Loc::None || dst_path.is_empty() {
            self.set_status("Pick a folder on both sides first", cx);
            return;
        }
        let items: Vec<Entry> = match names {
            Some(names) => src_entries
                .iter()
                .filter(|e| names.contains(&e.name))
                .cloned()
                .collect(),
            None => src_targets,
        };
        if items.is_empty() {
            return;
        }
        let dst_dir = match &into {
            Some(sub) => loc_join(&dst_loc, &dst_path, sub),
            None => dst_path.clone(),
        };
        let (sloc, dloc) = (src_loc.clone(), dst_loc.clone());
        let mut jobs = Vec::new();
        for e in &items {
            let from_path = loc_join(&sloc, &src_path, &e.name);
            let to_path = match dloc {
                Loc::Local => Path::new(&dst_dir)
                    .join(&e.name)
                    .to_string_lossy()
                    .to_string(),
                _ => api_join(&dst_dir, &e.name),
            };
            if sloc == dloc && from_path == to_path {
                continue;
            }
            // Moving within one server is a rename: instant, nothing copied.
            if moving && sloc == dloc {
                if let Loc::Remote(sid) = &sloc {
                    let core = bridge::core(cx);
                    let (sid, f, t, l) = (
                        sid.clone(),
                        from_path.clone(),
                        to_path.clone(),
                        sloc.clone(),
                    );
                    let (src_dir, dst_dir2) = (src_path.clone(), dst_dir.clone());
                    cx.spawn(async move |this, cx| {
                        let r = bridge::run(async move { api::fm_rename(&core, sid, f, t).await })
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if let Err(e) = r {
                                this.set_status(format!("Move failed: {e}"), cx);
                            }
                            this.fm_refresh_where(&l, &src_dir, cx);
                            this.fm_refresh_where(&l, &dst_dir2, cx);
                        });
                    })
                    .detach();
                    continue;
                }
                if sloc == Loc::Local && std::fs::rename(&from_path, &to_path).is_ok() {
                    let (a, b) = (src_path.clone(), dst_dir.clone());
                    self.fm_refresh_where(&Loc::Local, &a, cx);
                    self.fm_refresh_where(&Loc::Local, &b, cx);
                    continue;
                }
            }
            let kind = match (&sloc, &dloc) {
                (Loc::Local, Loc::Remote(sid)) => JobKind::Upload {
                    sid: sid.clone(),
                    local: PathBuf::from(&from_path),
                    remote: to_path.clone(),
                },
                (Loc::Remote(sid), Loc::Local) => JobKind::Download {
                    sid: sid.clone(),
                    remote: from_path.clone(),
                    local: PathBuf::from(&to_path),
                },
                (Loc::Local, Loc::Local) => JobKind::LocalCopy {
                    from: PathBuf::from(&from_path),
                    to: PathBuf::from(&to_path),
                },
                (Loc::Remote(a), Loc::Remote(b)) if a == b => JobKind::RemoteCopy {
                    sid: a.clone(),
                    from: from_path.clone(),
                    to: to_path.clone(),
                },
                (Loc::Remote(a), Loc::Remote(b)) => JobKind::Relay {
                    from_sid: a.clone(),
                    from: from_path.clone(),
                    to_sid: b.clone(),
                    to: to_path.clone(),
                },
                _ => continue,
            };
            let verb = if moving { "Move" } else { "Copy" };
            let label = format!("{verb} {}{}", e.name, if e.is_dir { "/" } else { "" });
            let delete = moving.then(|| (sloc.clone(), from_path.clone()));
            jobs.push((kind, label, delete));
        }
        for (kind, label, delete) in jobs {
            self.fm_queue(kind, label, delete, cx);
        }
    }

    /// Files dropped from the desktop onto a pane (or a folder in it).
    fn fm_drop_external(
        &mut self,
        side: Side,
        paths: Vec<PathBuf>,
        into: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let dir = match &into {
            Some(sub) => pane.join(sub),
            None => pane.path.clone(),
        };
        let loc = pane.loc.clone();
        for p in paths {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let kind = match &loc {
                Loc::Remote(sid) => JobKind::Upload {
                    sid: sid.clone(),
                    local: p.clone(),
                    remote: api_join(&dir, &name),
                },
                Loc::Local => JobKind::LocalCopy {
                    from: p.clone(),
                    to: Path::new(&dir).join(&name),
                },
                Loc::None => return,
            };
            self.fm_queue(kind, format!("Copy {name}"), None, cx);
        }
    }

    // ---------- file operations ----------

    fn fm_delete_paths(&mut self, loc: Loc, paths: Vec<String>, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut errors = Vec::new();
            let mut dirs = Vec::new();
            for path in paths {
                let r: Result<(), String> = match &loc {
                    Loc::Local => {
                        let p = PathBuf::from(&path);
                        bridge::run(async move {
                            tokio::task::spawn_blocking(move || {
                                if p.is_dir() && !p.is_symlink() {
                                    std::fs::remove_dir_all(&p)
                                } else {
                                    std::fs::remove_file(&p)
                                }
                                .map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        })
                        .await
                    }
                    Loc::Remote(sid) => {
                        let (c, sid, p) = (core.clone(), sid.clone(), path.clone());
                        bridge::run(async move {
                            api::fm_remove(&c, sid, p, Arc::new(AtomicBool::new(false)))
                                .await
                                .map(|_| ())
                        })
                        .await
                    }
                    Loc::None => Ok(()),
                };
                if let Err(e) = r {
                    errors.push(format!("{path}: {e}"));
                }
                dirs.push(match loc {
                    Loc::Local => Path::new(&path)
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    _ => remote_parent(&path),
                });
            }
            let _ = this.update(cx, |this, cx| {
                dirs.dedup();
                for d in dirs {
                    this.fm_refresh_where(&loc, &d, cx);
                }
                if let Some(first) = errors.first() {
                    this.set_status(format!("Couldn't delete {first}"), cx);
                }
            });
        })
        .detach();
    }

    fn fm_delete(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let items = pane.targets();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|e| pane.join(&e.name)).collect();
        let loc = pane.loc.clone();
        let what = if items.len() == 1 {
            format!(
                "“{}”{}",
                items[0].name,
                if items[0].is_dir {
                    " and everything in it"
                } else {
                    ""
                }
            )
        } else {
            format!("{} items", items.len())
        };
        let where_ = if loc == Loc::Local {
            "from this computer"
        } else {
            "from the server"
        };
        self.confirm(
            Confirm::new(
                "Delete?",
                format!("Delete {what} {where_}? This can't be undone."),
            )
            .confirm_label("Delete")
            .danger(),
            move |this, _, cx| this.fm_delete_paths(loc.clone(), paths.clone(), cx),
            cx,
        );
    }

    fn fm_mkdir(&mut self, side: Side, file: bool, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        if pane.loc == Loc::None || pane.path.is_empty() {
            return;
        }
        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
        let title = if file { "New file" } else { "New folder" };
        self.prompt(
            PendingPrompt::new(title, move |name, this, _, cx| {
                let name = name.trim().to_string();
                if name.is_empty() || name.contains('/') {
                    return;
                }
                let core = bridge::core(cx);
                let (loc, dir) = (loc.clone(), dir.clone());
                cx.spawn(async move |this, cx| {
                    let r: Result<(), String> = match &loc {
                        Loc::Local => {
                            let p = Path::new(&dir).join(&name);
                            if file {
                                std::fs::OpenOptions::new()
                                    .write(true)
                                    .create_new(true)
                                    .open(p)
                                    .map(|_| ())
                                    .map_err(|e| e.to_string())
                            } else {
                                std::fs::create_dir(p).map_err(|e| e.to_string())
                            }
                        }
                        Loc::Remote(sid) => {
                            let (c, sid, p) = (core.clone(), sid.clone(), api_join(&dir, &name));
                            bridge::run(async move {
                                if file {
                                    api::fm_touch(&c, sid, p).await
                                } else {
                                    api::fm_mkdir(&c, sid, p).await
                                }
                            })
                            .await
                        }
                        Loc::None => Ok(()),
                    };
                    let _ = this.update(cx, |this, cx| match r {
                        Err(e) => this.set_status(format!("Couldn't create {name}: {e}"), cx),
                        Ok(()) => {
                            this.fm_refresh_where(&loc, &dir, cx);
                            if let Some(fm) = this.pages.files.as_mut() {
                                let pane = match side {
                                    Side::Left => &mut fm.left,
                                    Side::Right => &mut fm.right,
                                };
                                pane.selected = [name.clone()].into();
                            }
                        }
                    });
                })
                .detach();
                let _ = this;
            })
            .placeholder(if file { "notes.txt" } else { "new-folder" })
            .confirm_label("Create"),
            cx,
        );
    }

    fn fm_rename(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Some(entry) = pane.targets().into_iter().next() else {
            return;
        };
        let (loc, dir, old) = (pane.loc.clone(), pane.path.clone(), entry.name.clone());
        self.prompt(
            PendingPrompt::new("Rename", move |name, _this, _, cx| {
                let name = name.trim().to_string();
                if name.is_empty() || name == old || name.contains('/') {
                    return;
                }
                let core = bridge::core(cx);
                let (loc, dir, old) = (loc.clone(), dir.clone(), old.clone());
                cx.spawn(async move |this, cx| {
                    let r = match &loc {
                        Loc::Local => {
                            let to = Path::new(&dir).join(&name);
                            if to.exists() {
                                Err(format!("{name} already exists"))
                            } else {
                                std::fs::rename(Path::new(&dir).join(&old), to)
                                    .map_err(|e| e.to_string())
                            }
                        }
                        Loc::Remote(sid) => {
                            let (c, sid, f, t) = (
                                core.clone(),
                                sid.clone(),
                                api_join(&dir, &old),
                                api_join(&dir, &name),
                            );
                            bridge::run(async move { api::fm_rename(&c, sid, f, t).await }).await
                        }
                        Loc::None => Ok(()),
                    };
                    let _ = this.update(cx, |this, cx| match r {
                        Err(e) => this.set_status(format!("Rename failed: {e}"), cx),
                        Ok(()) => {
                            if let Some(fm) = this.pages.files.as_mut() {
                                let pane = match side {
                                    Side::Left => &mut fm.left,
                                    Side::Right => &mut fm.right,
                                };
                                pane.selected = [name.clone()].into();
                            }
                            this.fm_refresh_where(&loc, &dir, cx);
                        }
                    });
                })
                .detach();
            })
            .default_value(entry.name.clone())
            .confirm_label("Rename"),
            cx,
        );
    }

    fn fm_compress(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let items = pane.targets();
        if items.is_empty() {
            return;
        }
        let names: Vec<String> = items.iter().map(|e| e.name.clone()).collect();
        let dir = pane.path.clone();
        let default = if names.len() == 1 {
            format!("{}.tar.gz", names[0])
        } else {
            "archive.tar.gz".into()
        };
        self.prompt(
            PendingPrompt::new("Pack on the server", move |archive, _this, _, cx| {
                let archive = archive.trim().to_string();
                if archive.is_empty() {
                    return;
                }
                let core = bridge::core(cx);
                let (sid, dir, names) = (sid.clone(), dir.clone(), names.clone());
                let loc = Loc::Remote(sid.clone());
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.set_status(format!("Packing {archive}…"), cx)
                    });
                    let path = api_join(&dir, &archive);
                    let d = dir.clone();
                    let r =
                        bridge::run(
                            async move { api::fm_compress(&core, sid, d, names, path).await },
                        )
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match r {
                            Ok(()) => this.set_status(format!("Packed {archive}"), cx),
                            Err(e) => this.set_status(format!("Packing failed: {e}"), cx),
                        }
                        this.fm_refresh_where(&loc, &dir, cx);
                    });
                })
                .detach();
            })
            .message("A .tar.gz or .zip, made on the server (nothing is downloaded).")
            .default_value(default)
            .confirm_label("Pack"),
            cx,
        );
    }

    fn fm_extract(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let Some(entry) = pane.targets().into_iter().find(|e| is_archive(&e.name)) else {
            return;
        };
        let (dir, path) = (pane.path.clone(), pane.join(&entry.name));
        let loc = pane.loc.clone();
        let core = bridge::core(cx);
        self.set_status(format!("Unpacking {}…", entry.name), cx);
        cx.spawn(async move |this, cx| {
            let r = bridge::run(async move { api::fm_extract(&core, sid, path).await }).await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(()) => this.set_status(format!("Unpacked {}", entry.name), cx),
                    Err(e) => this.set_status(format!("Unpacking failed: {e}"), cx),
                }
                this.fm_refresh_where(&loc, &dir, cx);
            });
        })
        .detach();
    }

    /// Packs on the server, downloads the one archive, deletes it there:
    /// much faster than thousands of small files over SFTP.
    fn fm_download_archive(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let other = self.fm_pane(side.other());
        if other.loc != Loc::Local || other.path.is_empty() {
            self.set_status("Open a folder on this computer on the other side first", cx);
            return;
        }
        let local_dir = other.path.clone();
        let pane = self.fm_pane(side);
        let names: Vec<String> = pane.targets().iter().map(|e| e.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let dir = pane.path.clone();
        let base = if names.len() == 1 {
            names[0].clone()
        } else {
            "files".into()
        };
        let archive_name = format!("{base}.tar.gz");
        let tmp = format!("/tmp/azalea-{}.tar.gz", uuid::Uuid::new_v4().simple());
        let core = bridge::core(cx);
        self.set_status(format!("Packing {archive_name} on the server…"), cx);
        cx.spawn(async move |this, cx| {
            let (c, s, d, n, t) = (
                core.clone(),
                sid.clone(),
                dir.clone(),
                names.clone(),
                tmp.clone(),
            );
            let r = bridge::run(async move { api::fm_compress(&c, s, d, n, t).await }).await;
            let _ = this.update(cx, |this, cx| match r {
                Err(e) => this.set_status(format!("Packing failed: {e}"), cx),
                Ok(()) => {
                    this.fm_queue(
                        JobKind::Download {
                            sid: sid.clone(),
                            remote: tmp.clone(),
                            local: Path::new(&local_dir).join(&archive_name),
                        },
                        format!("Download {archive_name}"),
                        None,
                        cx,
                    );
                    if let Some(job) = this.pages.files.as_mut().and_then(|f| f.jobs.last_mut()) {
                        job.cleanup_remote = Some((sid.clone(), tmp.clone()));
                    }
                }
            });
        })
        .detach();
    }

    fn fm_terminal_here(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let path = pane.path.clone();
        match pane.loc.clone() {
            Loc::Remote(sid) => {
                crate::terminal::send_command(
                    &sid,
                    &format!("cd {}", crate::app::shell_events::quote_path(&path)),
                    "typed",
                    cx,
                );
                self.select_tab(&sid, cx);
                let _ = window;
            }
            Loc::Local => {
                let sid = self.open_local_terminal(cx);
                self.cd_when_ready(&sid, path, cx);
            }
            Loc::None => {}
        }
    }

    fn fm_toggle_bookmark(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Some(key) = self.fm_bookmark_key(&pane.loc) else {
            return;
        };
        let path = pane.path.clone();
        let mut map = read_bookmarks();
        let list = map.entry(key).or_default();
        if let Some(i) = list.iter().position(|p| *p == path) {
            list.remove(i);
        } else {
            list.push(path);
            list.sort();
        }
        write_bookmarks(&map);
        cx.notify();
    }

    fn fm_bookmarks_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let Some(key) = self.fm_bookmark_key(&pane.loc) else {
            return;
        };
        let here = pane.path.clone();
        let marked = read_bookmarks().get(&key).cloned().unwrap_or_default();
        let mut items: Vec<MenuItem> = marked
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let p2 = p.clone();
                let mut it = item("bm", p.clone(), IconName::Folder, move |this, _, cx| {
                    this.fm_load(side, Some(p2.clone()), true, cx)
                });
                it.id = format!("fm-bm-{i}").into();
                it
            })
            .collect();
        let starred = marked.contains(&here);
        let toggle = item(
            "bm-toggle",
            if starred {
                "Remove this folder"
            } else {
                "Bookmark this folder"
            },
            if starred {
                IconName::Minus
            } else {
                IconName::Plus
            },
            move |this, _, cx| this.fm_toggle_bookmark(side, cx),
        );
        let mut sections = vec![MenuSection(vec![toggle])];
        if items.is_empty() {
            items.push(
                item(
                    "bm-none",
                    "No bookmarks yet",
                    IconName::Folder,
                    |_, _, _| {},
                )
                .disabled(true),
            );
        }
        sections.insert(0, MenuSection(items));
        self.open_menu(position, sections, cx);
    }

    fn fm_location_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut first = vec![item(
            "loc-local",
            "This computer",
            IconName::Home,
            move |this, _, cx| this.fm_set_loc(side, Loc::Local, None, cx),
        )];
        for (i, (sid, title)) in self.fm_sessions().into_iter().enumerate() {
            let s = sid.clone();
            let mut it = item("loc", title, IconName::Server, move |this, _, cx| {
                let start = this.tab_cwd(&s);
                this.fm_set_loc(side, Loc::Remote(s.clone()), start, cx)
            });
            it.id = format!("fm-loc-{i}").into();
            first.push(it);
        }
        // Not connected yet: connect, then open it here.
        let connected: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.status == TabStatus::Connected)
            .map(|t| t.host_id.clone())
            .collect();
        let mut hosts: Vec<_> = self
            .hosts
            .iter()
            .filter(|h| !h.options.telnet && !connected.contains(&h.id))
            .cloned()
            .collect();
        hosts.sort_by_key(|h| std::cmp::Reverse(h.last_connected_at));
        let more: Vec<MenuItem> = hosts
            .into_iter()
            .take(12)
            .enumerate()
            .map(|(i, h)| {
                let label = format!("Connect to {}", h.name);
                let mut it = item(
                    "loc-host",
                    label,
                    IconName::Globe,
                    move |this, window, cx| {
                        let task = this.connect_to_host(h.clone(), cx);
                        // Stay here while it connects.
                        this.navigate(crate::pages::NavPage::Files, window, cx);
                        cx.spawn(async move |this, cx| {
                            if let Some(sid) = task.await {
                                let _ = this.update(cx, |this, cx| {
                                    this.fm_set_loc(side, Loc::Remote(sid), None, cx);
                                    this.viewing_terminal = false;
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    },
                );
                it.id = format!("fm-host-{i}").into();
                it
            })
            .collect();
        let mut sections = vec![MenuSection(first)];
        if !more.is_empty() {
            sections.push(MenuSection(more));
        }
        self.open_menu(position, sections, cx);
    }

    fn fm_row_menu(
        &mut self,
        side: Side,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let items = pane.targets();
        let remote = matches!(pane.loc, Loc::Remote(_));
        let one = items.len() == 1;
        let single = items.first().cloned();
        let other_ready = self.fm_pane(side.other()).loc != Loc::None;
        let arrow = if side == Side::Left { "→" } else { "←" };
        let mut a = Vec::new();
        if let Some(e) = single.clone().filter(|_| one) {
            let e2 = e.clone();
            a.push(item(
                "open",
                if e.is_dir { "Open" } else { "Preview" },
                if e.is_dir {
                    IconName::Folder
                } else {
                    IconName::FileText
                },
                move |this, _, cx| this.fm_open(side, e2.clone(), cx),
            ));
        }
        if !items.is_empty() {
            a.push(
                item(
                    "copy",
                    format!("Copy to other side {arrow}  F5"),
                    IconName::Copy,
                    move |this, _, cx| this.fm_transfer(side, None, None, false, cx),
                )
                .disabled(!other_ready),
            );
            a.push(
                item(
                    "move",
                    format!("Move to other side {arrow}  F6"),
                    IconName::ArrowLeftRight,
                    move |this, _, cx| this.fm_transfer(side, None, None, true, cx),
                )
                .disabled(!other_ready),
            );
        }
        let mut b = Vec::new();
        if one {
            b.push(item(
                "rename",
                "Rename  F2",
                IconName::Pencil,
                move |this, _, cx| this.fm_rename(side, cx),
            ));
        }
        if !items.is_empty() {
            b.push(item(
                "props",
                "Properties & permissions",
                IconName::Lock,
                move |this, _, cx| this.fm_open_props(side, cx),
            ));
            let paths: Vec<String> = items
                .iter()
                .map(|e| self.fm_pane(side).join(&e.name))
                .collect();
            b.push(item(
                "copy-path",
                "Copy path",
                IconName::Copy,
                move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")))
                },
            ));
        }
        let mut c = Vec::new();
        if remote && !items.is_empty() {
            c.push(item(
                "pack",
                "Pack on the server (.tar.gz / .zip)",
                IconName::FileText,
                move |this, _, cx| this.fm_compress(side, cx),
            ));
            c.push(item(
                "dl-archive",
                "Download as one archive (fast for many files)",
                IconName::Download,
                move |this, _, cx| this.fm_download_archive(side, cx),
            ));
            if items.iter().any(|e| is_archive(&e.name)) {
                c.push(item(
                    "unpack",
                    "Unpack here",
                    IconName::FileText,
                    move |this, _, cx| this.fm_extract(side, cx),
                ));
            }
        }
        let mut d = vec![
            item(
                "new-folder",
                "New folder  F7",
                IconName::Folder,
                move |this, _, cx| this.fm_mkdir(side, false, cx),
            ),
            item(
                "new-file",
                "New file",
                IconName::File,
                move |this, _, cx| this.fm_mkdir(side, true, cx),
            ),
            item(
                "terminal",
                "Open terminal here",
                IconName::SquareTerminal,
                move |this, window, cx| this.fm_terminal_here(side, window, cx),
            ),
        ];
        if !items.is_empty() {
            d.push(
                item(
                    "delete",
                    "Delete  Del",
                    IconName::Trash2,
                    move |this, _, cx| this.fm_delete(side, cx),
                )
                .danger(),
            );
        }
        let sections: Vec<MenuSection> = [a, b, c, d]
            .into_iter()
            .filter(|s| !s.is_empty())
            .map(MenuSection)
            .collect();
        self.open_menu(position, sections, cx);
    }

    fn fm_open_props(&mut self, side: Side, cx: &mut Context<Self>) {
        let entries = self.fm_pane(side).targets();
        let Some(first) = entries.first() else {
            return;
        };
        let mode = first
            .mode
            .unwrap_or(if first.is_dir { 0o755 } else { 0o644 });
        self.fm_mut().props = Some(Props {
            side,
            entries,
            mode,
            recursive: false,
            size: None,
            busy: false,
        });
        cx.notify();
    }

    fn fm_props_size(&mut self, cx: &mut Context<Self>) {
        let Some(props) = self.fm().props.as_ref() else {
            return;
        };
        let side = props.side;
        let pane = self.fm_pane(side);
        let paths: Vec<String> = props.entries.iter().map(|e| pane.join(&e.name)).collect();
        let loc = pane.loc.clone();
        self.fm_mut().props.as_mut().unwrap().size = Some(Err("Counting…".into()));
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut total = 0u64;
            let mut err = None;
            for p in paths {
                let r = match &loc {
                    Loc::Remote(sid) => {
                        let (c, s) = (core.clone(), sid.clone());
                        bridge::run(async move { api::fm_folder_size(&c, s, p).await }).await
                    }
                    Loc::Local => {
                        bridge::run(async move {
                            tokio::task::spawn_blocking(move || {
                                Ok::<u64, String>(local_size(Path::new(&p)))
                            })
                            .await
                            .map_err(|e| e.to_string())?
                        })
                        .await
                    }
                    Loc::None => Ok(0),
                };
                match r {
                    Ok(n) => total += n,
                    Err(e) => err = Some(e),
                }
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(p) = this.pages.files.as_mut().and_then(|f| f.props.as_mut()) {
                    p.size = Some(match err {
                        Some(e) => Err(e),
                        None => Ok(total),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fm_props_apply(&mut self, cx: &mut Context<Self>) {
        let Some(props) = self.fm().props.as_ref() else {
            return;
        };
        let side = props.side;
        let pane = self.fm_pane(side);
        let (mode, recursive) = (props.mode, props.recursive);
        let targets: Vec<(String, bool)> = props
            .entries
            .iter()
            .map(|e| (pane.join(&e.name), e.is_dir))
            .collect();
        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
        // Inside folders, files don't get execute bits just because the
        // folder needs them to be entered.
        let file_mode = mode & !0o111;
        self.fm_mut().props.as_mut().unwrap().busy = true;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mut err = None;
            for (path, is_dir) in targets {
                let r = match &loc {
                    Loc::Remote(sid) => {
                        let (c, s) = (core.clone(), sid.clone());
                        // A folder's mode goes on folders; files below get the
                        // same without x.
                        let (m, dm) = if is_dir {
                            (file_mode, Some(mode))
                        } else {
                            (mode, None)
                        };
                        bridge::run(async move {
                            api::fm_chmod(&c, s, path, m, dm, recursive && is_dir).await
                        })
                        .await
                        .map(|_| ())
                    }
                    Loc::Local => {
                        local_chmod(Path::new(&path), mode, file_mode, recursive && is_dir)
                    }
                    Loc::None => Ok(()),
                };
                if let Err(e) = r {
                    err = Some(e);
                }
            }
            let _ = this.update(cx, |this, cx| {
                match err {
                    Some(e) => {
                        this.set_status(format!("Couldn't change permissions: {e}"), cx);
                        if let Some(p) = this.pages.files.as_mut().and_then(|f| f.props.as_mut()) {
                            p.busy = false;
                        }
                    }
                    None => {
                        if let Some(f) = this.pages.files.as_mut() {
                            f.props = None;
                        }
                        this.set_status("Permissions changed", cx);
                    }
                }
                this.fm_refresh_where(&loc, &dir, cx);
            });
        })
        .detach();
    }

    // ---------- preview ----------

    fn fm_preview(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        if entry.is_dir {
            return;
        }
        let pane = self.fm_pane(side);
        let path = pane.join(&entry.name);
        let loc = pane.loc.clone();
        let name = entry.name.clone();
        self.fm_mut().preview = Some(Preview {
            side,
            path: path.clone(),
            name: name.clone(),
            kind: PreviewKind::Loading,
            editor: None,
            dirty: false,
            saving: false,
            truncated: false,
        });
        cx.notify();
        let image = image_format(&name);
        let text = is_text_name(&name);
        // Pictures up to 32 MB, text up to 2 MB (editable when whole).
        let max = if image.is_some() { 32 << 20 } else { 2 << 20 };
        let size = entry.size;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let bytes: Result<Vec<u8>, String> = match &loc {
                Loc::Local => {
                    let p = path.clone();
                    bridge::run(async move {
                        use tokio::io::AsyncReadExt;
                        let f = tokio::fs::File::open(&p).await.map_err(|e| e.to_string())?;
                        let mut buf = Vec::new();
                        f.take(max as u64)
                            .read_to_end(&mut buf)
                            .await
                            .map_err(|e| e.to_string())?;
                        Ok(buf)
                    })
                    .await
                }
                Loc::Remote(sid) => {
                    let (c, s, p) = (core.clone(), sid.clone(), path.clone());
                    bridge::run(async move { api::fm_read_head(&c, s, p, max).await }).await
                }
                Loc::None => Err("No location".into()),
            };
            let _ = this.update(cx, |this, cx| {
                let Some(pv) = this.pages.files.as_mut().and_then(|f| f.preview.as_mut()) else {
                    return;
                };
                if pv.path != path {
                    return;
                }
                pv.truncated = size > max as u64;
                pv.kind = match bytes {
                    Err(e) => PreviewKind::Error(e),
                    Ok(b) => {
                        if let Some(fmt) = image {
                            PreviewKind::Image(Arc::new(gpui::Image::from_bytes(fmt, b)))
                        } else if text
                            || std::str::from_utf8(&b[..b.len().min(4096)]).is_ok()
                                && !b.contains(&0)
                        {
                            PreviewKind::Text(String::from_utf8_lossy(&b).into_owned())
                        } else {
                            PreviewKind::Binary(size)
                        }
                    }
                };
                if let PreviewKind::Text(t) = &pv.kind {
                    if !pv.truncated {
                        let t = t.clone();
                        if let Some(f) = this.pages.files.as_mut() {
                            f.pending_preview_text = Some(t);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fm_save_preview(&mut self, cx: &mut Context<Self>) {
        let Some(pv) = self.fm().preview.as_ref() else {
            return;
        };
        let Some(editor) = pv.editor.clone() else {
            return;
        };
        let text = editor.read(cx).value().to_string();
        let (side, path) = (pv.side, pv.path.clone());
        let loc = self.fm_pane(side).loc.clone();
        let dir = self.fm_pane(side).path.clone();
        self.fm_mut().preview.as_mut().unwrap().saving = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let r = match &loc {
                Loc::Local => std::fs::write(&path, text.as_bytes()).map_err(|e| e.to_string()),
                Loc::Remote(sid) => {
                    let (c, s, p) = (core.clone(), sid.clone(), path.clone());
                    bridge::run(
                        async move { api::fm_write_file(&c, s, p, text.into_bytes()).await },
                    )
                    .await
                }
                Loc::None => Ok(()),
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(pv) = this.pages.files.as_mut().and_then(|f| f.preview.as_mut()) {
                    pv.saving = false;
                    if r.is_ok() {
                        pv.dirty = false;
                    }
                }
                match r {
                    Ok(()) => this.set_status("Saved", cx),
                    Err(e) => this.set_status(format!("Couldn't save: {e}"), cx),
                }
                this.fm_refresh_where(&loc, &dir, cx);
            });
        })
        .detach();
    }

    // ---------- search ----------

    fn fm_search(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        if pane.loc == Loc::None || pane.path.is_empty() {
            return;
        }
        let (loc, root) = (pane.loc.clone(), pane.path.clone());
        self.prompt(
            PendingPrompt::new("Find files", move |query, this, _, cx| {
                let query = query.trim().to_string();
                if query.is_empty() {
                    return;
                }
                if let Some(f) = this.pages.files.as_mut() {
                    let pane = match side {
                        Side::Left => &mut f.left,
                        Side::Right => &mut f.right,
                    };
                    pane.search = Some(SearchResults {
                        query: query.clone(),
                        running: true,
                        items: Vec::new(),
                    });
                }
                let core = bridge::core(cx);
                let (loc, root) = (loc.clone(), root.clone());
                cx.spawn(async move |this, cx| {
                    let q = query.clone();
                    let r: Result<Vec<(String, bool, u64, Option<i64>)>, String> = match &loc {
                        Loc::Remote(sid) => {
                            let (c, s, rt) = (core.clone(), sid.clone(), root.clone());
                            bridge::run(async move { api::fm_search(&c, s, rt, q).await }).await
                        }
                        Loc::Local => {
                            let rt = root.clone();
                            bridge::run(async move {
                                tokio::task::spawn_blocking(move || {
                                    Ok(search_local(Path::new(&rt), &q, 2000))
                                })
                                .await
                                .map_err(|e| e.to_string())?
                            })
                            .await
                        }
                        Loc::None => Ok(Vec::new()),
                    };
                    let _ = this.update(cx, |this, cx| {
                        let Some(f) = this.pages.files.as_mut() else {
                            return;
                        };
                        let pane = match side {
                            Side::Left => &mut f.left,
                            Side::Right => &mut f.right,
                        };
                        let Some(s) = pane.search.as_mut().filter(|s| s.query == query) else {
                            return;
                        };
                        s.running = false;
                        match r {
                            Ok(items) => {
                                s.items = items
                                    .into_iter()
                                    .map(|(rel, is_dir, size, mtime)| Entry {
                                        name: rel,
                                        is_dir,
                                        is_link: false,
                                        size,
                                        mtime,
                                        mode: None,
                                        owner: None,
                                    })
                                    .collect()
                            }
                            Err(e) => this.set_status(format!("Search failed: {e}"), cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            })
            .message("Names containing this, in this folder and everything under it.")
            .placeholder("nginx.conf")
            .confirm_label("Find"),
            cx,
        );
    }

    /// Updates the other side with what's new or changed here (recursive,
    /// only-if-newer; nothing is deleted).
    fn fm_sync(&mut self, from: Side, cx: &mut Context<Self>) {
        let src = self.fm_pane(from);
        let names: Vec<String> = src.view.iter().map(|e| e.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let (count, dst_path) = (names.len(), self.fm_pane(from.other()).path.clone());
        self.confirm(
            Confirm::new(
                "Update the other side?",
                format!(
                    "Copies what's new or changed in these {count} items to {dst_path}, folders included. Files that are the same or newer there are left alone, and nothing is deleted."
                ),
            )
            .confirm_label("Update"),
            move |this, _, cx| {
                let prev = this.fm().conflict;
                this.fm_mut().conflict = Conflict::Newer;
                this.fm_transfer(from, Some(names.clone()), None, false, cx);
                this.fm_mut().conflict = prev;
            },
            cx,
        );
    }

    fn fm_cycle_conflict(&mut self, cx: &mut Context<Self>) {
        let next = match self.fm().conflict {
            Conflict::Overwrite => Conflict::Resume,
            Conflict::Resume => Conflict::Newer,
            Conflict::Newer => Conflict::Skip,
            Conflict::Skip => Conflict::Overwrite,
        };
        self.fm_mut().conflict = next;
        crate::kv::set(CONFLICT_KEY, conflict_str(next));
        cx.notify();
    }
}

fn local_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| local_size(&e.path())).sum())
        .unwrap_or(0)
}

#[cfg(unix)]
fn local_chmod(path: &Path, mode: u32, file_mode: u32, recursive: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let set = |p: &Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    set(path, mode)?;
    if recursive {
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir)
                .map_err(|e| e.to_string())?
                .flatten()
            {
                let ft = e.file_type().map_err(|e| e.to_string())?;
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    set(&e.path(), mode)?;
                    stack.push(e.path());
                } else {
                    set(&e.path(), file_mode)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn local_chmod(_: &Path, _: u32, _: u32, _: bool) -> Result<(), String> {
    Err("Permissions are a Unix thing; Windows files don't have them".into())
}

fn search_local(root: &Path, needle: &str, max: usize) -> Vec<(String, bool, u64, Option<i64>)> {
    let needle = needle.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut seen = 0usize;
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > crate::pages::files::WALK_CAP || out.len() >= max {
                return out;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if name.to_lowercase().contains(&needle) {
                let meta = e.metadata().ok();
                out.push((
                    child.clone(),
                    ft.is_dir(),
                    meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    meta.and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64),
                ));
            }
            if ft.is_dir() {
                stack.push((e.path(), child));
            }
        }
    }
    out
}

pub const WALK_CAP: usize = 200_000;

// ---------------------------------------------------------------- view

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    state.fm_ensure(cx);
    state.fm_render(window, cx)
}

impl AppState {
    fn fm_inputs(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        let make = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe(&e, |_, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            })
            .detach();
            e
        };
        if self.fm_pane(side).path_input.is_none() {
            let e = make("Path", window, cx);
            cx.subscribe(&e, move |this, e, ev: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let v = e.read(cx).value().trim().to_string();
                    if !v.is_empty() {
                        this.fm_load(side, Some(v), true, cx);
                    }
                }
            })
            .detach();
            self.fm_pane_mut(side).path_input = Some(e);
        }
        if self.fm_pane(side).filter.is_none() {
            let e = make("Filter", window, cx);
            self.fm_pane_mut(side).filter = Some(e);
        }
        let pane = self.fm_pane_mut(side);
        let (path_input, filter) = (
            pane.path_input.clone().unwrap(),
            pane.filter.clone().unwrap(),
        );
        if std::mem::take(&mut pane.sync_path) {
            let p = pane.path.clone();
            set_value(&path_input, p, window, cx);
        }
        if std::mem::take(&mut pane.clear_filter) {
            set_value(&filter, "", window, cx);
        }
        (path_input, filter)
    }

    fn fm_render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        // A disconnected server pane says so instead of showing stale files.
        for side in [Side::Left, Side::Right] {
            if let Loc::Remote(sid) = &self.fm_pane(side).loc {
                if !self.fm_sessions().iter().any(|(s, _)| s == sid) {
                    let pane = self.fm_pane_mut(side);
                    pane.error =
                        Some("This server's connection closed. Pick it again to reconnect.".into());
                    pane.entries.clear();
                }
            }
        }
        if let Some(text) = self.fm_mut().pending_preview_text.take() {
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
            cx.subscribe(&state, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    if let Some(pv) = this.pages.files.as_mut().and_then(|f| f.preview.as_mut()) {
                        pv.dirty = true;
                    }
                    cx.notify();
                }
            })
            .detach();
            if let Some(pv) = self.fm_mut().preview.as_mut() {
                pv.editor = Some(state);
            }
        }
        let left = self.fm_render_pane(Side::Left, window, cx);
        let right = self.fm_render_pane(Side::Right, window, cx);
        let center = self.fm_render_center(cx);
        let queue = self.fm_render_queue(cx);
        let props = self.fm_render_props(cx);
        let preview = self.fm_render_preview(cx);
        let focus = self.fm().focus.clone();

        div()
            .id("files-page")
            .track_focus(&focus)
            .key_context("FileManager")
            .on_action(cx.listener(|this, _: &FmCopy, _, cx| {
                let s = this.fm().active;
                this.fm_transfer(s, None, None, false, cx)
            }))
            .on_action(cx.listener(|this, _: &FmMove, _, cx| {
                let s = this.fm().active;
                this.fm_transfer(s, None, None, true, cx)
            }))
            .on_action(cx.listener(|this, _: &FmMkdir, _, cx| {
                let s = this.fm().active;
                this.fm_mkdir(s, false, cx)
            }))
            .on_action(cx.listener(|this, _: &FmRename, _, cx| {
                let s = this.fm().active;
                this.fm_rename(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmDelete, _, cx| {
                let s = this.fm().active;
                this.fm_delete(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmProperties, _, cx| {
                let s = this.fm().active;
                this.fm_open_props(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmOpen, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane(s);
                if let Some(e) = pane.cursor.and_then(|c| pane.view.get(c).cloned()) {
                    this.fm_open(s, e, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FmPreview, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane(s);
                if let Some(e) = pane.cursor.and_then(|c| pane.view.get(c).cloned()) {
                    this.fm_preview(s, e, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FmUp, _, cx| {
                let s = this.fm().active;
                this.fm_up(s, cx)
            }))
            .on_action(cx.listener(|this, _: &FmRefresh, _, cx| {
                this.fm_refresh(Side::Left, cx);
                this.fm_refresh(Side::Right, cx);
            }))
            .on_action(cx.listener(|this, _: &FmSelectAll, _, cx| {
                let s = this.fm().active;
                let pane = this.fm_pane_mut(s);
                pane.selected = pane.view.iter().map(|e| e.name.clone()).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FmCursorUp, _, cx| this.fm_move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &FmCursorDown, _, cx| this.fm_move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &FmEscape, _, cx| {
                let fm = this.fm_mut();
                if fm.props.take().is_none() && fm.preview.take().is_none() {
                    let s = fm.active;
                    let pane = this.fm_pane_mut(s);
                    pane.selected.clear();
                    pane.search = None;
                }
                cx.notify();
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(t.bg_base)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(6.))
                    .p(px(8.))
                    .child(left)
                    .child(center)
                    .child(right)
                    .children(preview),
            )
            .children(queue)
            .children(props)
            .into_any_element()
    }

    fn fm_icon_btn(
        &self,
        id: impl Into<SharedString>,
        name: IconName,
        tip: impl Into<SharedString>,
        enabled: bool,
        cx: &mut Context<Self>,
        f: impl Fn(&mut AppState, &gpui::ClickEvent, &mut Window, &mut Context<AppState>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let t = cx.az().clone();
        let tip: SharedString = tip.into();
        div()
            .id(id.into())
            .flex_none()
            .rounded_md_tw()
            .p(px(5.))
            .text_color(if enabled {
                t.text_muted
            } else {
                with_alpha(t.text_muted, 0.4)
            })
            .when(enabled, |d| {
                d.hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
                    .on_click(cx.listener(move |this, ev, w, cx| f(this, ev, w, cx)))
            })
            .tooltip(crate::ui::tooltip::text(tip))
            .child(icon(name).size(14.))
    }

    fn fm_render_pane(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let (path_input, filter) = self.fm_inputs(side, window, cx);
        let filter_text = value(&filter, cx);
        let hidden = self.fm().hidden;
        let active = self.fm().active == side;
        let compare_on = self.fm().compare;
        // What the list shows: search results, or the folder.
        let (view, searching) = {
            let pane = self.fm_pane(side);
            match &pane.search {
                Some(s) => (s.items.clone(), Some((s.query.clone(), s.running))),
                None => (
                    visible(&pane.entries, &filter_text, hidden, pane.sort, pane.asc),
                    None,
                ),
            }
        };
        let diffs = if compare_on && searching.is_none() {
            let other = self.fm_pane(side.other());
            compare(&view, &other.entries)
        } else {
            HashMap::new()
        };
        {
            let pane = self.fm_pane_mut(side);
            pane.view = view.clone();
            if let Some(c) = pane.cursor {
                if c >= view.len() {
                    pane.cursor = view.len().checked_sub(1);
                }
            }
        }
        let pane = self.fm_pane(side);
        let loc = pane.loc.clone();
        let remote = matches!(loc, Loc::Remote(_));
        let label = self.fm_loc_label(&loc);
        let (loading, error) = (pane.loading, pane.error.clone());
        let (can_back, can_fwd, can_up) = (
            !pane.back.is_empty(),
            !pane.fwd.is_empty(),
            pane.parent().is_some(),
        );
        let selected = pane.selected.clone();
        let sel_size: u64 = view
            .iter()
            .filter(|e| selected.contains(&e.name) && !e.is_dir)
            .map(|e| e.size)
            .sum();
        let (dirs, files) = (
            view.iter().filter(|e| e.is_dir).count(),
            view.iter().filter(|e| !e.is_dir).count(),
        );
        let disk = pane.disk;
        let (sort, asc) = (pane.sort, pane.asc);
        let has_loc = loc != Loc::None;
        let starred = self
            .fm_bookmark_key(&loc)
            .and_then(|k| read_bookmarks().get(&k).cloned())
            .is_some_and(|l| l.contains(&pane.path));
        let scroll = pane.scroll.clone();
        let tag = side.tag();

        // Location switcher.
        let loc_btn = div()
            .id(SharedString::from(format!("fm-loc-{tag}")))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .max_w(px(220.))
            .rounded_md_tw()
            .px(px(8.))
            .py(px(4.))
            .bg(if active {
                t.accent_muted
            } else {
                t.bg_card_hover
            })
            .text_xs_tw()
            .medium()
            .text_color(if active { t.accent } else { t.text })
            .hover(|s| s.opacity(0.9))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                this.fm_location_menu(side, ev.position(), cx)
            }))
            .child(
                icon(if loc == Loc::Local {
                    IconName::Home
                } else {
                    IconName::Server
                })
                .size(13.),
            )
            .child(div().truncate().child(label))
            .child(icon(IconName::ChevronDown).size(12.));

        let nav = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(self.fm_icon_btn(
                format!("fm-back-{tag}"),
                IconName::ArrowLeft,
                "Back",
                can_back,
                cx,
                move |this, _, _, cx| this.fm_back(side, cx),
            ))
            .when(can_fwd, |d| {
                d.child(self.fm_icon_btn(
                    format!("fm-fwd-{tag}"),
                    IconName::ArrowLeftRight,
                    "Forward",
                    true,
                    cx,
                    move |this, _, _, cx| this.fm_forward(side, cx),
                ))
            })
            .child(self.fm_icon_btn(
                format!("fm-up-{tag}"),
                IconName::ArrowUp,
                "Up a folder (Backspace)",
                can_up,
                cx,
                move |this, _, _, cx| this.fm_up(side, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-home-{tag}"),
                IconName::Home,
                "Home",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_load(side, None, true, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-refresh-{tag}"),
                IconName::RefreshCw,
                "Refresh (Ctrl+R)",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_refresh(side, cx),
            ));

        let path_bar = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(4.))
            .rounded_md_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .px(px(6.))
            .h(px(28.))
            .child(
                crate::ui::field::input_slot(bare_input(&path_input, true).text_xs_tw())
                    .flex_1()
                    .min_w_0(),
            )
            .child(
                div()
                    .id(SharedString::from(format!("fm-star-{tag}")))
                    .flex_none()
                    .px(px(4.))
                    .text_sm_tw()
                    .text_color(if starred { t.accent } else { t.text_muted })
                    .hover(|s| s.opacity(0.8))
                    .tooltip(crate::ui::tooltip::text("Bookmarks"))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        this.fm_bookmarks_menu(side, ev.position(), cx)
                    }))
                    .child(if starred { "★" } else { "☆" }),
            );

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(if active { t.nav_active } else { t.bg_panel })
            .border_b_1()
            .border_color(t.border_subtle)
            .child(loc_btn)
            .child(nav)
            .child(path_bar);

        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(t.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md_tw()
                    .bg(t.bg_input)
                    .border_1()
                    .border_color(if crate::ui::field::is_focused(&filter, window, cx) {
                        t.accent
                    } else {
                        t.border_subtle
                    })
                    .child(icon(IconName::Search).size(13.).color(t.text_muted))
                    .child(
                        crate::ui::field::input_slot(bare_input(&filter, false).text_xs_tw())
                            .flex_1(),
                    ),
            )
            .child(self.fm_icon_btn(
                format!("fm-find-{tag}"),
                IconName::Search,
                "Find in subfolders…",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_search(side, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-mkdir-{tag}"),
                IconName::Folder,
                "New folder (F7)",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_mkdir(side, false, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-touch-{tag}"),
                IconName::Plus,
                "New file",
                has_loc,
                cx,
                move |this, _, _, cx| this.fm_mkdir(side, true, cx),
            ))
            .child(self.fm_icon_btn(
                format!("fm-term-{tag}"),
                IconName::SquareTerminal,
                "Open a terminal in this folder",
                has_loc,
                cx,
                move |this, _, w, cx| this.fm_terminal_here(side, w, cx),
            ))
            .child(
                div()
                    .id(SharedString::from(format!("fm-hidden-{tag}")))
                    .flex_none()
                    .rounded_md_tw()
                    .px(px(6.))
                    .py(px(3.))
                    .text_xs_tw()
                    .font_family("monospace")
                    .bg(if hidden {
                        t.accent_muted
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if hidden { t.accent } else { t.text_muted })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(if hidden {
                        "Hide dotfiles"
                    } else {
                        "Show dotfiles"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let h = !this.fm().hidden;
                        this.fm_mut().hidden = h;
                        crate::kv::set(HIDDEN_KEY, if h { "1" } else { "0" });
                        cx.notify();
                    }))
                    .child(".*"),
            );

        // Column header (click to sort).
        let col = |id: &'static str,
                   label: &'static str,
                   key: SortKey,
                   w: Option<f32>,
                   cx: &mut Context<Self>| {
            let on = sort == key;
            let arrow = if on {
                if asc {
                    " ↑"
                } else {
                    " ↓"
                }
            } else {
                ""
            };
            let d = div()
                .id(SharedString::from(format!("{id}-{tag}")))
                .text_xs_tw()
                .text_color(if on { t.text } else { t.text_muted })
                .hover(|s| s.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let p = this.fm_pane_mut(side);
                    if p.sort == key {
                        p.asc = !p.asc;
                    } else {
                        p.sort = key;
                        p.asc = !matches!(key, SortKey::Modified | SortKey::Size);
                    }
                    cx.notify();
                }))
                .child(format!("{label}{arrow}"));
            match w {
                Some(w) => d.flex_none().w(px(w)),
                None => d.flex_1().min_w_0(),
            }
        };
        let columns = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(4.))
            .border_b_1()
            .border_color(t.border_subtle)
            .child(div().w(px(16.)).flex_none())
            .child(col("fm-col-name", "Name", SortKey::Name, None, cx))
            .child(col("fm-col-size", "Size", SortKey::Size, Some(72.), cx))
            .child(col(
                "fm-col-mod",
                "Modified",
                SortKey::Modified,
                Some(124.),
                cx,
            ))
            .when(remote || cfg!(unix), |d| {
                d.child(col(
                    "fm-col-kind",
                    "Permissions",
                    SortKey::Kind,
                    Some(86.),
                    cx,
                ))
            });

        // The list itself.
        let count = view.len();
        let diffs = Arc::new(diffs);
        let list: AnyElement = if loc == Loc::None {
            let sessions = self.fm_sessions();
            div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .p(px(20.))
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(icon(IconName::Server).size(28.).color(t.text_muted))
                .child(if sessions.is_empty() {
                    "Connect to a server to see its files here."
                } else {
                    "Pick a server for this side."
                })
                .child(
                    crate::ui::controls::button(SharedString::from(format!("fm-pick-{tag}")))
                        .primary()
                        .sm()
                        .label("Choose…")
                        .on_click({
                            let weak = cx.entity().downgrade();
                            move |ev, _, cx| {
                                let pos = ev.position();
                                let _ = weak
                                    .update(cx, |this, cx| this.fm_location_menu(side, pos, cx));
                            }
                        }),
                )
                .into_any_element()
        } else if let Some(e) = &error {
            div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.danger)
                .child(e.clone())
                .into_any_element()
        } else if count == 0 {
            div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(if loading {
                    "Loading…"
                } else if searching.as_ref().is_some_and(|s| s.1) {
                    "Searching…"
                } else if searching.is_some() {
                    "Nothing found"
                } else if !filter_text.trim().is_empty() {
                    "No matches"
                } else {
                    "Empty folder"
                })
                .into_any_element()
        } else {
            let diffs = diffs.clone();
            uniform_list(
                SharedString::from(format!("fm-list-{tag}")),
                count,
                cx.processor(
                    move |this: &mut AppState, range: std::ops::Range<usize>, _w, cx| {
                        range
                            .map(|ix| this.fm_render_row(side, ix, &diffs, cx))
                            .collect::<Vec<_>>()
                    },
                ),
            )
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };

        let accent = t.accent;
        let search_bar = searching.map(|(q, running)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .px(px(10.))
                .py(px(4.))
                .bg(t.accent_muted)
                .text_xs_tw()
                .text_color(t.accent)
                .child(if running {
                    format!("Searching for “{q}”…")
                } else {
                    format!("{count} found for “{q}” · double-click opens the folder")
                })
                .child(
                    div()
                        .id(SharedString::from(format!("fm-search-close-{tag}")))
                        .hover(|s| s.opacity(0.7))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fm_pane_mut(side).search = None;
                            cx.notify();
                        }))
                        .child(icon(IconName::X).size(12.)),
                )
        });

        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(10.))
            .py(px(4.))
            .border_t_1()
            .border_color(t.border_subtle)
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(if selected.is_empty() {
                format!(
                    "{dirs} {}, {files} {}",
                    if dirs == 1 { "folder" } else { "folders" },
                    if files == 1 { "file" } else { "files" }
                )
            } else {
                format!("{} selected · {}", selected.len(), format_size(sel_size))
            })
            .when_some(disk, |d, (free, total)| {
                d.child(format!(
                    "{} free of {}",
                    format_size(free),
                    format_size(total)
                ))
            });

        div()
            .id(SharedString::from(format!("fm-pane-{tag}")))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .rounded_lg_tw()
            .border_1()
            .border_color(if active {
                with_alpha(t.accent, 0.6)
            } else {
                t.border_subtle
            })
            .bg(t.bg_panel)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.fm_mut().active = side;
                    let f = this.fm().focus.clone();
                    if !window
                        .focused(cx)
                        .is_some_and(|h| h != f && h.contains_focused(window, cx))
                    {
                        window.focus(&f, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    // Empty space: the folder menu.
                    this.fm_mut().active = side;
                    this.fm_pane_mut(side).selected.clear();
                    this.fm_row_menu(side, ev.position, cx);
                }),
            )
            .drag_over::<DraggedFiles>(move |s, d, _, _| {
                if d.side != side {
                    s.border_color(accent).bg(with_alpha(accent, 0.06))
                } else {
                    s
                }
            })
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.border_color(accent).bg(with_alpha(accent, 0.06))
            })
            .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                if d.side != side {
                    this.fm_transfer(d.side, Some(d.names.clone()), None, false, cx);
                }
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.fm_drop_external(side, paths.paths().to_vec(), None, cx);
            }))
            .child(header)
            .child(tools)
            .children(search_bar)
            .child(columns)
            .child(div().flex().flex_col().flex_1().min_h_0().child(list))
            .child(footer)
            .into_any_element()
    }

    fn fm_render_row(
        &mut self,
        side: Side,
        ix: usize,
        diffs: &HashMap<String, Diff>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let pane = self.fm_pane(side);
        let Some(e) = pane.view.get(ix).cloned() else {
            return div().into_any_element();
        };
        let selected = pane.selected.contains(&e.name);
        let cursor = pane.cursor == Some(ix) && self.fm().active == side;
        let searching = pane.search.is_some();
        let diff = diffs.get(&e.name).copied();
        let (green, amber) = (crate::theme::css("#4ade80"), crate::theme::css("#fbbf24"));
        let tint = match diff {
            Some(Diff::OnlyHere) => Some((green, "only on this side")),
            Some(Diff::NewerHere) => Some((amber, "newer on this side")),
            Some(Diff::SizeDiffers) => Some((amber, "different size")),
            Some(Diff::OlderHere) => Some((t.text_muted, "older on this side")),
            _ => None,
        };
        let drag_names: Vec<String> = if selected {
            pane.selected.iter().cloned().collect()
        } else {
            vec![e.name.clone()]
        };
        let drag = DraggedFiles {
            side,
            names: drag_names.clone(),
        };
        let drag_label = if drag_names.len() == 1 {
            drag_names[0].clone()
        } else {
            format!("{} items", drag_names.len())
        };
        let accent = t.accent;
        let is_dir = e.is_dir;
        let name_for_drop = e.name.clone();
        let name_for_drop2 = e.name.clone();
        let entry = e.clone();
        let mut row = div()
            .id(SharedString::from(format!("fm-row-{}-{ix}", side.tag())))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(ROW_H))
            .px(px(10.))
            .text_xs_tw()
            .border_1()
            .border_color(if cursor {
                with_alpha(t.accent, 0.5)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |d| d.bg(with_alpha(t.accent, 0.16)))
            .when(!selected, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let f = this.fm().focus.clone();
                    window.focus(&f, cx);
                    if this.fm_pane(side).search.is_some() && ev.click_count >= 2 {
                        // A search hit: go to its folder and select it.
                        let pane = this.fm_pane(side);
                        let full = pane.join(&entry.name);
                        let (dir, name) = match pane.loc {
                            Loc::Local => (
                                Path::new(&full)
                                    .parent()
                                    .map(|p| p.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                                Path::new(&full)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            ),
                            _ => (
                                remote_parent(&full),
                                full.rsplit('/').next().unwrap_or("").to_string(),
                            ),
                        };
                        this.fm_load(side, Some(dir), true, cx);
                        this.fm_pane_mut(side).selected = [name].into();
                        return;
                    }
                    this.fm_click(side, ix, ev, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.fm_mut().active = side;
                    let pane = this.fm_pane_mut(side);
                    if !pane.selected.contains(&name_for_drop2) {
                        pane.selected = [name_for_drop2.clone()].into();
                    }
                    pane.cursor = Some(ix);
                    this.fm_row_menu(side, ev.position, cx);
                }),
            )
            .when(!searching, |d| {
                d.on_drag(drag, move |_, _, _, cx| {
                    let label = drag_label.clone();
                    cx.new(|_| DragFilesPreview { label })
                })
            })
            .child(icon(file_icon(&e)).size(15.).color(if e.is_dir {
                t.accent
            } else {
                t.text_muted
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(div().truncate().text_color(t.text).child(e.name.clone()))
                    .when(e.is_link, |d| {
                        d.child(div().flex_none().text_color(t.text_muted).child("↪"))
                    })
                    .when_some(tint, |d, (c, why)| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("fm-diff-{}-{ix}", side.tag())))
                                .flex_none()
                                .size(px(7.))
                                .rounded_full()
                                .bg(c)
                                .tooltip(crate::ui::tooltip::text(why)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(72.))
                    .whitespace_nowrap()
                    .text_color(t.text_muted)
                    .child(if e.is_dir {
                        String::new()
                    } else {
                        format_size(e.size)
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(124.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(t.text_muted)
                    .child(format_time(e.mtime)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(86.))
                    .font_family("monospace")
                    .text_color(t.text_muted)
                    .child(e.mode.map(|m| mode_string(m, e.is_dir)).unwrap_or_default()),
            );
        // Folders take drops: from the other pane or the desktop.
        if is_dir && !searching {
            row = row
                .drag_over::<DraggedFiles>(move |s, _, _, _| s.bg(with_alpha(accent, 0.22)))
                .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(with_alpha(accent, 0.22)))
                .on_drop(cx.listener(move |this, d: &DraggedFiles, _, cx| {
                    cx.stop_propagation();
                    if d.names.contains(&name_for_drop) && d.side == side {
                        return;
                    }
                    // Into this folder: same side moves it in, the other copies.
                    if d.side == side {
                        let names = d.names.clone();
                        let pane = this.fm_pane(side);
                        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
                        let target = pane.join(&name_for_drop);
                        let core = bridge::core(cx);
                        cx.spawn(async move |this, cx| {
                            for n in names {
                                let from = match &loc {
                                    Loc::Local => {
                                        Path::new(&dir).join(&n).to_string_lossy().to_string()
                                    }
                                    _ => api_join(&dir, &n),
                                };
                                let to = match &loc {
                                    Loc::Local => {
                                        Path::new(&target).join(&n).to_string_lossy().to_string()
                                    }
                                    _ => api_join(&target, &n),
                                };
                                let r = match &loc {
                                    Loc::Local => {
                                        std::fs::rename(&from, &to).map_err(|e| e.to_string())
                                    }
                                    Loc::Remote(sid) => {
                                        let (c, s) = (core.clone(), sid.clone());
                                        bridge::run(
                                            async move { api::fm_rename(&c, s, from, to).await },
                                        )
                                        .await
                                    }
                                    Loc::None => Ok(()),
                                };
                                if let Err(e) = r {
                                    let _ = this.update(cx, |this, cx| {
                                        this.set_status(format!("Move failed: {e}"), cx)
                                    });
                                }
                            }
                            let _ =
                                this.update(cx, |this, cx| this.fm_refresh_where(&loc, &dir, cx));
                        })
                        .detach();
                    } else {
                        // The other pane's folder: copy into it.
                        let into = Some(name_for_drop.clone());
                        let names = Some(d.names.clone());
                        // fm_transfer copies from d.side into the other side,
                        // which is this one.
                        this.fm_transfer(d.side, names, into, false, cx);
                    }
                }))
                .on_drop(cx.listener({
                    let n = e.name.clone();
                    move |this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        this.fm_drop_external(side, paths.paths().to_vec(), Some(n.clone()), cx);
                    }
                }));
        }
        row.into_any_element()
    }

    /// The column between the panes: copy and move either way, compare,
    /// update.
    fn fm_render_center(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let ready = self.fm().left.loc != Loc::None && self.fm().right.loc != Loc::None;
        let compare_on = self.fm().compare;
        let btn = |this: &AppState,
                   id: &'static str,
                   label: &'static str,
                   tip: &'static str,
                   enabled: bool,
                   on: bool,
                   cx: &mut Context<AppState>,
                   f: Box<dyn Fn(&mut AppState, &mut Context<AppState>)>| {
            let _ = this;
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(44.))
                .h(px(32.))
                .rounded_md_tw()
                .text_sm_tw()
                .medium()
                .bg(if on { t.accent_muted } else { t.bg_card })
                .border_1()
                .border_color(if on { t.accent } else { t.border_subtle })
                .text_color(if !enabled {
                    with_alpha(t.text_muted, 0.4)
                } else if on {
                    t.accent
                } else {
                    t.text
                })
                .when(enabled, |d| {
                    d.hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
                })
                .tooltip(crate::ui::tooltip::text(tip))
                .child(label)
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(btn(
                self,
                "fm-c-copy-r",
                "→",
                "Copy selection to the right (F5)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Left, None, None, false, cx)),
            ))
            .child(btn(
                self,
                "fm-c-copy-l",
                "←",
                "Copy selection to the left (F5)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Right, None, None, false, cx)),
            ))
            .child(div().h(px(8.)))
            .child(btn(
                self,
                "fm-c-move-r",
                "⇒",
                "Move selection to the right (F6)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Left, None, None, true, cx)),
            ))
            .child(btn(
                self,
                "fm-c-move-l",
                "⇐",
                "Move selection to the left (F6)",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_transfer(Side::Right, None, None, true, cx)),
            ))
            .child(div().h(px(8.)))
            .child(btn(
                self,
                "fm-c-compare",
                "≠",
                "Compare the two folders: dots mark what's only on one side or newer",
                ready,
                compare_on,
                cx,
                Box::new(|this, cx| {
                    let c = !this.fm().compare;
                    this.fm_mut().compare = c;
                    cx.notify();
                }),
            ))
            .child(btn(
                self,
                "fm-c-sync-r",
                "»",
                "Update the right side with what's new or changed on the left",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_sync(Side::Left, cx)),
            ))
            .child(btn(
                self,
                "fm-c-sync-l",
                "«",
                "Update the left side with what's new or changed on the right",
                ready,
                false,
                cx,
                Box::new(|this, cx| this.fm_sync(Side::Right, cx)),
            ))
            .into_any_element()
    }

    fn fm_render_queue(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let fm = self.fm();
        if fm.jobs.is_empty() {
            return None;
        }
        let open = fm.queue_open;
        let running = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .count();
        let queued = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Queued)
            .count();
        let failed = fm
            .jobs
            .iter()
            .filter(|j| matches!(j.status, JobStatus::Failed(_)))
            .count();
        let speed: f64 = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .map(|j| j.speed)
            .sum();
        let conflict = fm.conflict;
        let summary = if running + queued > 0 {
            format!(
                "{running} running{}{} · {}/s",
                if queued > 0 {
                    format!(", {queued} waiting")
                } else {
                    String::new()
                },
                if failed > 0 {
                    format!(", {failed} failed")
                } else {
                    String::new()
                },
                format_size(speed as u64)
            )
        } else if failed > 0 {
            format!("{failed} failed")
        } else {
            "All transfers done".to_string()
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(6.))
            .text_xs_tw()
            .child(
                div()
                    .id("fm-q-toggle")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .medium()
                    .text_color(t.text)
                    .hover(|s| s.opacity(0.8))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let o = !this.fm().queue_open;
                        this.fm_mut().queue_open = o;
                        cx.notify();
                    }))
                    .child(
                        icon(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ArrowUp
                        })
                        .size(12.),
                    )
                    .child(format!("Transfers · {summary}")),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("fm-q-conflict")
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(2.))
                    .bg(t.bg_card)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(
                        "What to do when a file already exists. Click to change.",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.fm_cycle_conflict(cx)))
                    .child(format!("If it exists: {}", conflict_label(conflict))),
            )
            .child(
                div()
                    .id("fm-q-clear")
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(2.))
                    .text_color(t.text_muted)
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.fm_mut()
                            .jobs
                            .retain(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued));
                        cx.notify();
                    }))
                    .child("Clear finished"),
            );
        let mut list = div()
            .id("fm-q-list")
            .flex()
            .flex_col()
            .max_h(px(180.))
            .overflow_y_scroll();
        if open {
            for job in self.fm().jobs.iter().rev() {
                let p = job.progress.lock().clone();
                let frac = if p.total > 0 {
                    (p.done as f64 / p.total as f64).clamp(0., 1.)
                } else {
                    0.
                };
                let id = job.id;
                let (status, color) = match &job.status {
                    JobStatus::Queued => ("Waiting".to_string(), t.text_muted),
                    JobStatus::Running => {
                        let eta = if job.speed > 0. {
                            (p.total.saturating_sub(p.done)) as f64 / job.speed
                        } else {
                            f64::NAN
                        };
                        (
                            format!(
                                "{} of {}{} · {}/s · {}",
                                format_size(p.done),
                                format_size(p.total),
                                if p.files_total > 1 {
                                    format!(
                                        " · file {}/{}",
                                        (p.files_done + 1).min(p.files_total),
                                        p.files_total
                                    )
                                } else {
                                    String::new()
                                },
                                format_size(job.speed as u64),
                                format_eta(eta)
                            ),
                            t.text_secondary,
                        )
                    }
                    JobStatus::Done => {
                        let secs = job
                            .started
                            .zip(job.finished)
                            .map(|(a, b)| b.duration_since(a).as_secs_f64())
                            .unwrap_or(0.);
                        (
                            format!("Done · {} in {:.1}s", format_size(p.done), secs),
                            crate::theme::css("#4ade80"),
                        )
                    }
                    JobStatus::Failed(e) => (format!("Failed: {e}"), t.danger),
                    JobStatus::Cancelled => ("Cancelled".to_string(), t.text_muted),
                };
                let running = job.status == JobStatus::Running;
                let retry = matches!(job.status, JobStatus::Failed(_) | JobStatus::Cancelled);
                let cancel = job.cancel.clone();
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(5.))
                        .border_t_1()
                        .border_color(t.border_subtle)
                        .text_xs_tw()
                        .child(
                            div()
                                .w(px(220.))
                                .flex_none()
                                .truncate()
                                .text_color(t.text)
                                .child(if running && !p.current.is_empty() && p.files_total > 1 {
                                    format!("{} — {}", job.label, p.current)
                                } else {
                                    job.label.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(160.))
                                .h(px(5.))
                                .rounded_full()
                                .bg(t.bg_card_hover)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui::relative(if job.status == JobStatus::Done {
                                            1.
                                        } else {
                                            frac as f32
                                        }))
                                        .bg(match job.status {
                                            JobStatus::Failed(_) => t.danger,
                                            JobStatus::Done => crate::theme::css("#4ade80"),
                                            _ => t.accent,
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(color)
                                .child(status),
                        )
                        .when(running || job.status == JobStatus::Queued, |d| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("fm-q-cancel-{id}")))
                                    .flex_none()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.text_color(t.danger))
                                    .tooltip(crate::ui::tooltip::text(
                                        "Cancel (a partial file can be resumed)",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cancel.store(true, Ordering::SeqCst);
                                        if let Some(j) =
                                            this.fm_mut().jobs.iter_mut().find(|j| j.id == id)
                                        {
                                            if j.status == JobStatus::Queued {
                                                j.status = JobStatus::Cancelled;
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(IconName::X).size(13.)),
                            )
                        })
                        .when(retry, |d| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("fm-q-retry-{id}")))
                                    .flex_none()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.text_color(t.text))
                                    .tooltip(crate::ui::tooltip::text(
                                        "Try again (resumes where it stopped)",
                                    ))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.fm_retry(id, cx)),
                                    )
                                    .child(icon(IconName::RefreshCw).size(13.)),
                            )
                        }),
                );
            }
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .mx(px(8.))
                .mb(px(8.))
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .child(header)
                .when(open, |d| d.child(list))
                .into_any_element(),
        )
    }

    fn fm_render_props(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let props = self.fm().props.as_ref()?;
        let side = props.side;
        let pane = self.fm_pane(side);
        let remote = matches!(pane.loc, Loc::Remote(_));
        let entries = props.entries.clone();
        let (mode, recursive, busy) = (props.mode, props.recursive, props.busy);
        let size = props.size.clone();
        let any_dir = entries.iter().any(|e| e.is_dir);
        let title = if entries.len() == 1 {
            entries[0].name.clone()
        } else {
            format!("{} items", entries.len())
        };
        let path = if entries.len() == 1 {
            pane.join(&entries[0].name)
        } else {
            pane.path.clone()
        };
        let first = entries[0].clone();
        let files_size: u64 = entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();

        let info = |k: &'static str, v: String| {
            div()
                .flex()
                .gap(px(10.))
                .text_xs_tw()
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_color(t.text_muted)
                        .child(k),
                )
                .child(div().min_w_0().flex_1().text_color(t.text).child(v))
        };
        let mut grid = div().flex().flex_col().gap(px(4.));
        let labels = ["Owner", "Group", "Others"];
        for (row, shift) in [6u32, 3, 0].into_iter().enumerate() {
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .text_xs_tw()
                .child(div().w(px(60.)).text_color(t.text_muted).child(labels[row]));
            for (bit, name) in [(4u32, "Read"), (2, "Write"), (1, "Execute")] {
                let mask = bit << shift;
                let on = mode & mask != 0;
                line = line.child(
                    div()
                        .id(SharedString::from(format!("fm-perm-{shift}-{bit}")))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = this.fm_mut().props.as_mut() {
                                p.mode ^= mask;
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(14.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(if on { t.accent } else { t.border_subtle })
                                .bg(if on {
                                    t.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(on, |d| {
                                    d.child(icon(IconName::Check).size(10.).color(t.accent_fg))
                                }),
                        )
                        .child(div().text_color(t.text).child(name)),
                );
            }
            grid = grid.child(line);
        }
        let presets = [
            (0o644, "644 file"),
            (0o755, "755 folder / script"),
            (0o600, "600 private"),
            (0o700, "700 private dir"),
        ];
        let mut preset_row = div().flex().flex_wrap().gap(px(6.));
        for (m, label) in presets {
            preset_row = preset_row.child(
                div()
                    .id(SharedString::from(format!("fm-preset-{m:o}")))
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(3.))
                    .text_xs_tw()
                    .bg(if mode == m { t.accent_muted } else { t.bg_card })
                    .text_color(if mode == m {
                        t.accent
                    } else {
                        t.text_secondary
                    })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = this.fm_mut().props.as_mut() {
                            p.mode = m;
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let size_line = match &size {
            None if any_dir => "—".to_string(),
            None => format_size(files_size),
            Some(Ok(n)) => format_size(*n),
            Some(Err(e)) => e.clone(),
        };
        let can_chmod = remote || cfg!(unix);
        let panel = crate::ui::overlay::dialog_panel(30., cx)
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_base()
                    .medium()
                    .text_color(t.text)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(info("Location", path))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(info("Size", size_line))
                            .when(any_dir && size.is_none(), |d| {
                                d.child(
                                    div()
                                        .id("fm-props-size")
                                        .text_xs_tw()
                                        .text_color(t.accent)
                                        .hover(|s| s.opacity(0.8))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.fm_props_size(cx)),
                                        )
                                        .child("Calculate"),
                                )
                            }),
                    )
                    .when(entries.len() == 1, |d| {
                        d.child(info("Modified", format_time(first.mtime)))
                    })
                    .when_some(
                        first.owner.clone().filter(|_| entries.len() == 1),
                        |d, o| d.child(info("Owner (uid:gid)", o)),
                    ),
            )
            .when(can_chmod, |d| {
                d.child(
                    div()
                        .text_xs_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child(format!(
                            "Permissions  ·  {:o}  ·  {}",
                            mode,
                            mode_string(mode, first.is_dir)
                        )),
                )
                .child(grid)
                .child(preset_row)
                .when(any_dir, |d| {
                    d.child(
                        crate::ui::controls::checkbox(
                            "fm-props-rec",
                            "Apply to everything inside",
                            recursive,
                        )
                        .description(
                            "Folders get these bits; files inside get them without execute.",
                        )
                        .on_change({
                            let weak = cx.entity().downgrade();
                            move |on, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    if let Some(p) = this.fm_mut().props.as_mut() {
                                        p.recursive = on;
                                    }
                                    cx.notify();
                                });
                            }
                        }),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        crate::ui::controls::button("fm-props-close")
                            .ghost()
                            .sm()
                            .label("Close")
                            .on_click({
                                let weak = cx.entity().downgrade();
                                move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.fm_mut().props = None;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .when(can_chmod, |d| {
                        d.child(
                            crate::ui::controls::button("fm-props-apply")
                                .primary()
                                .sm()
                                .disabled(busy)
                                .label(if busy {
                                    "Applying…"
                                } else {
                                    "Apply permissions"
                                })
                                .on_click({
                                    let weak = cx.entity().downgrade();
                                    move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| this.fm_props_apply(cx));
                                    }
                                }),
                        )
                    }),
            );
        Some(
            div()
                .id("fm-props-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.35))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.fm_mut().props = None;
                        cx.notify();
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }

    fn fm_render_preview(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let pv = self.fm().preview.as_ref()?;
        let (name, dirty, saving, truncated) = (pv.name.clone(), pv.dirty, pv.saving, pv.truncated);
        let editor = pv.editor.clone();
        let body: AnyElement = match &pv.kind {
            PreviewKind::Loading => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Loading…")
                .into_any_element(),
            PreviewKind::Error(e) => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.danger)
                .child(e.clone())
                .into_any_element(),
            PreviewKind::Binary(size) => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(format!(
                    "No preview for this kind of file ({}). Copy it to the other side to open it.",
                    format_size(*size)
                ))
                .into_any_element(),
            PreviewKind::Image(img) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p(px(10.))
                .child(
                    gpui::img(img.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(gpui::ObjectFit::Contain),
                )
                .into_any_element(),
            PreviewKind::Text(text) => match &editor {
                Some(ed) => div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p(px(6.))
                    .child(
                        Textarea::new(ed)
                            .h_full()
                            .font_family("monospace")
                            .text_xs_tw(),
                    )
                    .into_any_element(),
                None => div()
                    .id("fm-pv-text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(10.))
                    .font_family("monospace")
                    .text_xs_tw()
                    .text_color(t.text)
                    .child(text.chars().take(200_000).collect::<String>())
                    .into_any_element(),
            },
        };
        Some(
            div()
                .flex()
                .flex_col()
                .w(px(420.))
                .flex_none()
                .min_h_0()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .child(name),
                        )
                        .when(truncated, |d| {
                            d.child(
                                div()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child("first part only"),
                            )
                        })
                        .when(editor.is_some(), |d| {
                            d.child(
                                crate::ui::controls::button("fm-pv-save")
                                    .primary()
                                    .xs()
                                    .disabled(!dirty || saving)
                                    .label(if saving { "Saving…" } else { "Save" })
                                    .on_click({
                                        let weak = cx.entity().downgrade();
                                        move |_, _, cx| {
                                            let _ = weak
                                                .update(cx, |this, cx| this.fm_save_preview(cx));
                                        }
                                    }),
                            )
                        })
                        .child(self.fm_icon_btn(
                            "fm-pv-close",
                            IconName::X,
                            "Close (Esc)",
                            true,
                            cx,
                            |this, _, _, cx| {
                                this.fm_mut().preview = None;
                                cx.notify();
                            },
                        )),
                )
                .child(body)
                .into_any_element(),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, dir: bool, size: u64, mtime: i64) -> Entry {
        Entry {
            name: name.into(),
            is_dir: dir,
            is_link: false,
            size,
            mtime: Some(mtime),
            mode: Some(0o644),
            owner: None,
        }
    }

    #[test]
    fn folders_first_and_natural_order() {
        let list = vec![
            e("file10", false, 1, 0),
            e("b", true, 0, 0),
            e("file2", false, 1, 0),
            e(".x", false, 1, 0),
        ];
        let v = visible(&list, "", false, SortKey::Name, true);
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["b", "file2", "file10"]);
        let v = visible(&list, "", true, SortKey::Name, false);
        assert_eq!(v[0].name, "b");
        assert_eq!(v.last().unwrap().name, ".x");
        assert_eq!(visible(&list, "10", true, SortKey::Name, true).len(), 1);
    }

    #[test]
    fn compare_sides() {
        let here = vec![
            e("a", false, 1, 100),
            e("b", false, 1, 200),
            e("c", false, 1, 100),
            e("d", false, 5, 100),
        ];
        let there = vec![
            e("b", false, 1, 100),
            e("c", false, 1, 300),
            e("d", false, 6, 100),
        ];
        let d = compare(&here, &there);
        assert_eq!(d["a"], Diff::OnlyHere);
        assert_eq!(d["b"], Diff::NewerHere);
        assert_eq!(d["c"], Diff::OlderHere);
        assert_eq!(d["d"], Diff::SizeDiffers);
    }

    #[test]
    fn modes_and_sizes() {
        assert_eq!(mode_string(0o755, true), "drwxr-xr-x");
        assert_eq!(mode_string(0o640, false), "-rw-r-----");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(remote_parent("/a/b"), "/a");
        assert_eq!(remote_parent("/a"), "/");
    }

    #[test]
    fn local_copy_keeps_tree() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("s");
        std::fs::create_dir_all(src.join("x/y")).unwrap();
        std::fs::write(src.join("x/y/f.txt"), b"hi").unwrap();
        let progress = std::sync::Arc::new(parking_lot::Mutex::new(TransferProgress::default()));
        let n = copy_local(
            &src,
            &dir.path().join("d"),
            Conflict::Overwrite,
            &AtomicBool::new(false),
            &progress,
        )
        .unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            std::fs::read(dir.path().join("d/x/y/f.txt")).unwrap(),
            b"hi"
        );
    }
}
