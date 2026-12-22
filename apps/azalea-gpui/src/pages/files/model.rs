//! What the file manager knows: panes, entries, jobs, and small helpers.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub(super) fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
    pub(super) fn tag(self) -> &'static str {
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
    pub(super) fn new(loc: Loc) -> Self {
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

    pub(super) fn join(&self, name: &str) -> String {
        match self.loc {
            Loc::Local => Path::new(&self.path)
                .join(name)
                .to_string_lossy()
                .to_string(),
            _ => api_join(&self.path, name),
        }
    }

    pub(super) fn parent(&self) -> Option<String> {
        match self.loc {
            Loc::Local => Path::new(&self.path)
                .parent()
                .map(|p| p.to_string_lossy().to_string()),
            _ => (self.path != "/").then(|| remote_parent(&self.path)),
        }
    }

    /// The selected entries, or the one under the cursor.
    pub(super) fn targets(&self) -> Vec<Entry> {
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

pub(super) fn loc_join(loc: &Loc, base: &str, name: &str) -> String {
    match loc {
        Loc::Local => Path::new(base).join(name).to_string_lossy().to_string(),
        _ => api_join(base, name),
    }
}

pub(super) fn api_join(base: &str, name: &str) -> String {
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

pub(super) fn remote_parent(path: &str) -> String {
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
    pub(super) last_sample: Option<(Instant, u64)>,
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
    pub(super) next_job: u64,
    pub(super) polling: bool,
    pub conflict: Conflict,
    pub hidden: bool,
    pub compare: bool,
    pub props: Option<Props>,
    pub preview: Option<Preview>,
    pub focus: FocusHandle,
    pub queue_open: bool,
    pub(super) pending_preview_text: Option<String>,
}

/// What is dragged when rows are picked up.
#[derive(Clone)]
pub struct DraggedFiles {
    pub side: Side,
    pub names: Vec<String>,
}

pub struct DragFilesPreview {
    pub(super) label: String,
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

pub(super) fn conflict_from(s: &str) -> Conflict {
    match s {
        "skip" => Conflict::Skip,
        "resume" => Conflict::Resume,
        "newer" => Conflict::Newer,
        _ => Conflict::Overwrite,
    }
}

pub(super) fn conflict_str(c: Conflict) -> &'static str {
    match c {
        Conflict::Overwrite => "overwrite",
        Conflict::Skip => "skip",
        Conflict::Resume => "resume",
        Conflict::Newer => "newer",
    }
}

pub(super) fn conflict_label(c: Conflict) -> &'static str {
    match c {
        Conflict::Overwrite => "Overwrite",
        Conflict::Skip => "Skip",
        Conflict::Resume => "Resume partial",
        Conflict::Newer => "Only if newer",
    }
}

pub fn format_size(size: u64) -> String {
    pub(super) const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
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

pub(super) fn format_time(mtime: Option<i64>) -> String {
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

pub(super) fn format_eta(secs: f64) -> String {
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

pub(super) fn natural_lt(a: &str, b: &str) -> std::cmp::Ordering {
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

pub(super) fn extension(name: &str) -> String {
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

pub(super) fn is_text_name(name: &str) -> bool {
    pub(super) const TEXT: &[&str] = &[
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

pub(super) fn image_format(name: &str) -> Option<gpui::ImageFormat> {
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

pub(super) fn is_archive(name: &str) -> bool {
    let l = name.to_lowercase();
    [
        ".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst",
        ".gz",
    ]
    .iter()
    .any(|e| l.ends_with(e))
}

pub(super) fn file_icon(e: &Entry) -> IconName {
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

pub(super) fn read_bookmarks() -> HashMap<String, Vec<String>> {
    crate::kv::get(BOOKMARKS_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub(super) fn write_bookmarks(map: &HashMap<String, Vec<String>>) {
    if let Ok(s) = serde_json::to_string(map) {
        crate::kv::set(BOOKMARKS_KEY, &s);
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
