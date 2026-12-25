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
    /// A server's files: `api::files_session`.
    Remote(String),
    /// Not chosen yet.
    None,
}

impl Loc {
    /// The server, by host id.
    pub(super) fn host(&self) -> Option<&str> {
        match self {
            Loc::Remote(sid) => api::files_host(sid).map(|(host, _)| host),
            _ => None,
        }
    }

    pub(super) fn is_root(&self) -> bool {
        matches!(self, Loc::Remote(sid) if api::files_host(sid).is_some_and(|(_, root)| root))
    }

    pub(super) fn join(&self, base: &str, name: &str) -> String {
        match self {
            Loc::Local => Path::new(base).join(name).to_string_lossy().to_string(),
            _ => api::remote_join(base, name),
        }
    }

    pub(super) fn parent(&self, path: &str) -> Option<String> {
        match self {
            Loc::Local => Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().to_string()),
            _ => (path != "/").then(|| api::remote_parent(path)),
        }
    }

    /// The last part of a path.
    pub(super) fn name_of(&self, path: &str) -> String {
        match self {
            Loc::Local => Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| path.to_string()),
            _ => path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string(),
        }
    }

    /// The folders a path goes through, outermost first: what to show, and
    /// where a click leads.
    pub(super) fn crumbs(&self, path: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut at = Some(path.to_string());
        while let Some(path) = at.filter(|p| !p.is_empty()) {
            let up = self.parent(&path);
            let name = match &up {
                Some(_) => self.name_of(&path),
                None => path.trim_end_matches('\\').to_string(),
            };
            out.push((name, path));
            at = up;
        }
        out.reverse();
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mode: Option<u32>,
    /// User and group, by number.
    pub owner: Option<(u32, u32)>,
    /// Found inside the file: the line and what it says.
    pub hit: Option<(u32, String)>,
}

impl From<api::RemoteEntry> for Entry {
    fn from(e: api::RemoteEntry) -> Self {
        Entry {
            name: e.name,
            is_dir: e.is_dir,
            is_link: e.is_link,
            size: e.size,
            mtime: e.mtime,
            mode: e.mode,
            owner: e.uid.zip(e.gid),
            hit: None,
        }
    }
}

/// Whether `me` (user and groups) may open an entry and change it, as far as
/// its permissions say.
pub(super) fn access(e: &Entry, me: &(u32, Vec<u32>)) -> (bool, bool) {
    let (Some(mode), Some((uid, gid))) = (e.mode, e.owner) else {
        return (true, true);
    };
    let (user, groups) = me;
    if *user == 0 || e.is_link {
        return (true, true);
    }
    let shift = if uid == *user {
        6
    } else if groups.contains(&gid) {
        3
    } else {
        0
    };
    let bits = mode >> shift;
    // A folder is opened with its execute bit.
    let read = if e.is_dir { 0o5 } else { 0o4 };
    (bits & read == read, bits & 0o2 != 0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Modified,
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
    /// Looked inside the files, not at their names.
    pub inside: bool,
    pub running: bool,
    pub items: Vec<Entry>,
}

/// Why a folder can't be shown.
#[derive(Clone, Debug, PartialEq)]
pub enum PaneError {
    /// This user may not look into `path`.
    Denied {
        path: String,
    },
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ViewKey {
    news: u64,
    filter: String,
    hidden: bool,
    sort: SortKey,
    asc: bool,
    searching: bool,
    /// The other pane's news, when comparing with it.
    beside: Option<u64>,
}

pub struct Pane {
    pub loc: Loc,
    pub path: String,
    pub entries: Vec<Entry>,
    /// What the list shows: filtered, sorted, or found.
    pub view: Vec<Entry>,
    /// What `view` was made from, to make it again only when that changed.
    pub(super) view_of: Option<ViewKey>,
    /// Counts what came in, listings and search results.
    pub(super) news: u64,
    /// How the entries compare with the other pane's.
    pub(super) diffs: HashMap<String, Diff>,
    pub loading: bool,
    pub error: Option<PaneError>,
    pub selected: BTreeSet<String>,
    /// Select this and bring it into view, once it is in the list.
    pub land: Option<String>,
    pub cursor: Option<usize>,
    pub anchor: Option<usize>,
    pub sort: SortKey,
    pub asc: bool,
    pub back: Vec<String>,
    pub fwd: Vec<String>,
    pub path_input: Option<Entity<InputState>>,
    /// The path is being typed instead of clicked.
    pub typing_path: bool,
    pub filter: Option<Entity<InputState>>,
    pub clear_filter: bool,
    pub gen: u64,
    pub scroll: UniformListScrollHandle,
    pub search: Option<SearchResults>,
    pub disk: Option<(u64, u64)>,
    pub home: Option<String>,
    /// Search field of the chooser.
    pub chooser: Option<Entity<InputState>>,
    /// Empty that field and give it the keyboard with the next frame.
    pub(super) chooser_focus: bool,
    /// Choosing another place, with the one from before to go back to.
    pub choosing: bool,
}

impl Pane {
    pub(super) fn new(loc: Loc) -> Self {
        Self {
            choosing: loc == Loc::None,
            loc,
            path: String::new(),
            entries: Vec::new(),
            view: Vec::new(),
            view_of: None,
            news: 0,
            diffs: HashMap::new(),
            loading: false,
            error: None,
            selected: BTreeSet::new(),
            land: None,
            cursor: None,
            anchor: None,
            sort: SortKey::Name,
            asc: true,
            back: Vec::new(),
            fwd: Vec::new(),
            path_input: None,
            typing_path: false,
            filter: None,
            clear_filter: false,
            gen: 0,
            scroll: UniformListScrollHandle::new(),
            search: None,
            disk: None,
            home: None,
            chooser: None,
            chooser_focus: false,
        }
    }

    pub(super) fn join(&self, name: &str) -> String {
        self.loc.join(&self.path, name)
    }

    pub(super) fn parent(&self) -> Option<String> {
        self.loc.parent(&self.path)
    }

    /// A folder is on screen, so things can be done in it.
    pub(super) fn ready(&self) -> bool {
        self.loc != Loc::None && !self.path.is_empty() && self.error.is_none() && !self.choosing
    }

    /// Brings `view` up to date with the filter and the sorting. `beside` is
    /// the other pane, when comparing with it.
    pub(super) fn arrange(&mut self, filter: &str, hidden: bool, beside: Option<&Pane>) {
        let key = ViewKey {
            news: self.news,
            filter: filter.trim().to_lowercase(),
            hidden,
            sort: self.sort,
            asc: self.asc,
            searching: self.search.is_some(),
            beside: beside.map(|b| b.news),
        };
        if self.view_of.as_ref() != Some(&key) {
            // The cursor stays on its entry, wherever that is now.
            let at = self.cursor.and_then(|c| self.view.get(c));
            let at = at.map(|e| e.name.clone());
            self.view = match &self.search {
                Some(search) => search.items.clone(),
                None => visible(&self.entries, filter, hidden, self.sort, self.asc),
            };
            self.diffs = beside
                .filter(|_| self.search.is_none())
                .map(|beside| compare(&self.view, &beside.entries))
                .unwrap_or_default();
            self.cursor = at.and_then(|name| self.view.iter().position(|e| e.name == name));
            self.view_of = Some(key);
        }
        let Some(name) = self.land.clone().filter(|_| !self.loading) else {
            return;
        };
        self.land = None;
        if let Some(at) = self.view.iter().position(|e| e.name == name) {
            self.selected = [name].into();
            self.cursor = Some(at);
            self.anchor = Some(at);
            self.scroll.scroll_to_item(at, ScrollStrategy::Center);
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
    /// Files one by one, to bring a folder up to date.
    Sync {
        sid: String,
        items: Arc<Vec<api::Item>>,
        direction: api::Direction,
        /// The folder they go to.
        into: String,
    },
}

impl JobKind {
    /// Where the copies end up: the place, and the path there.
    pub(super) fn target(&self) -> (Loc, String) {
        match self {
            JobKind::Upload { sid, remote, .. } => (Loc::Remote(sid.clone()), remote.clone()),
            JobKind::RemoteCopy { sid, to, .. } => (Loc::Remote(sid.clone()), to.clone()),
            JobKind::Relay { to_sid, to, .. } => (Loc::Remote(to_sid.clone()), to.clone()),
            JobKind::Download { local, .. } | JobKind::LocalCopy { to: local, .. } => {
                (Loc::Local, local.to_string_lossy().to_string())
            }
            JobKind::Sync {
                sid,
                direction,
                into,
                ..
            } => match direction {
                api::Direction::ToServer => (Loc::Remote(sid.clone()), into.clone()),
                api::Direction::ToComputer => (Loc::Local, into.clone()),
            },
        }
    }
}

pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    /// What is copied.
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

/// The connection to one server.
pub struct ServerLink {
    pub state: LinkState,
    pub logs: Vec<String>,
    pub names: api::Names,
    /// Which attempt this is; an answer for an earlier one is dropped.
    pub(super) attempt: u64,
    /// Who else waits for it.
    pub(super) waiting: Vec<futures::channel::oneshot::Sender<bool>>,
}

#[derive(Clone, Debug)]
pub enum LinkState {
    Connecting,
    Ready,
    Failed {
        error: String,
        trouble: Option<azalea_core::sessions::trouble::Trouble>,
    },
}

/// Something that was just done, shown for a while, with a way to undo it.
pub struct Notice {
    pub text: String,
    pub action: Option<(SharedString, crate::components::context_menu::MenuAction)>,
    pub(super) seq: u64,
}

pub struct FilesUi {
    pub left: Pane,
    pub right: Pane,
    pub active: Side,
    /// Both panes, or only the active one.
    pub two_panes: bool,
    pub links: HashMap<String, ServerLink>,
    pub jobs: Vec<Job>,
    pub(super) next_job: u64,
    pub(super) polling: bool,
    pub hidden: bool,
    pub compare: bool,
    pub props: Option<props::Props>,
    pub look: Option<look::Look>,
    pub asking: Option<conflicts::Asking>,
    pub sync: Option<sync::SyncDialog>,
    pub docs: editor::Docs,
    pub opened: Vec<open_with::Opened>,
    pub clip: Option<clip::Clip>,
    pub notice: Option<Notice>,
    /// How many there were, to tell them apart.
    pub(super) notices: u64,
    pub focus: FocusHandle,
    /// Give the keyboard to the list with the next frame.
    pub(super) refocus: bool,
    pub queue_open: bool,
    /// The window's, as of the last frame.
    pub(super) width: f32,
}

impl FilesUi {
    pub(super) fn pane(&self, side: Side) -> &Pane {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    pub(super) fn pane_mut(&mut self, side: Side) -> &mut Pane {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }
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

/// When something changed, the way people say it.
pub(super) fn format_time(mtime: Option<i64>) -> String {
    use chrono::TimeZone;
    mtime
        .and_then(|t| chrono::Local.timestamp_opt(t, 0).single())
        .map(|then| say_when(then, chrono::Local::now()))
        .unwrap_or_default()
}

fn say_when<Tz: chrono::TimeZone>(then: chrono::DateTime<Tz>, now: chrono::DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike;
    let days = now
        .date_naive()
        .signed_duration_since(then.date_naive())
        .num_days();
    match days {
        0 => then.format("Today %H:%M").to_string(),
        1 => then.format("Yesterday %H:%M").to_string(),
        _ if then.year() == now.year() => then.format("%-d %b %H:%M").to_string(),
        _ => then.format("%-d %b %Y").to_string(),
    }
}

/// [`format_time`] in the middle of a sentence.
pub(super) fn format_time_in(mtime: Option<i64>) -> String {
    let text = format_time(mtime);
    for word in ["Today", "Yesterday"] {
        if let Some(rest) = text.strip_prefix(word) {
            return format!("{}{rest}", word.to_lowercase());
        }
    }
    text
}

/// The exact time, for a tooltip.
pub(super) fn exact_time(mtime: Option<i64>) -> String {
    use chrono::TimeZone;
    mtime
        .and_then(|t| chrono::Local.timestamp_opt(t, 0).single())
        .map(|then| then.format("%-d %B %Y, %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// What three permission bits let somebody do.
pub(super) fn can(bits: u32, is_dir: bool) -> &'static str {
    match (bits & 7, is_dir) {
        (7, true) => "can open and change it",
        (5, true) => "can open it",
        (1, true) => "can only pass through",
        (0, _) => "can't open it",
        (_, true) => "can't really use it",
        (7, false) => "can read, change and run it",
        (6, false) => "can read and change it",
        (5, false) => "can read and run it",
        (4, false) => "can read it",
        (1 | 3, false) => "can run it",
        (_, false) => "can change but not read it",
    }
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

/// Files other programs are for: opening them here shows nothing useful.
pub(super) fn for_other_programs(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "psd", "ai",
        "mp3", "wav", "flac", "ogg", "mp4", "mkv", "mov", "avi", "webm",
    ];
    NAMES.contains(&extension(name).as_str())
}

/// An icon and its color, by what the entry is.
pub(super) fn file_icon(e: &Entry, t: &crate::theme::Tokens) -> (IconName, gpui::Hsla) {
    if e.is_dir {
        (IconName::Folder, t.accent)
    } else if image_format(&e.name).is_some() {
        (IconName::Image, t.host_purple)
    } else if is_archive(&e.name) {
        (IconName::Archive, t.host_orange)
    } else if e.mode.is_some_and(|m| m & 0o111 != 0) && !e.is_link {
        (IconName::Zap, t.host_green)
    } else if is_text_name(&e.name) {
        (IconName::FileCode, t.host_blue)
    } else if for_other_programs(&e.name) {
        (IconName::FileText, t.text_secondary)
    } else {
        (IconName::File, t.text_muted)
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
            ..Entry::default()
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
    fn the_list_follows_what_comes_in() {
        let mut pane = Pane::new(Loc::Local);
        pane.entries = vec![e("b", false, 1, 0), e("a", false, 1, 0)];
        pane.arrange("", false, None);
        assert_eq!(pane.view[0].name, "a");
        pane.cursor = Some(1);
        pane.asc = false;
        pane.arrange("", false, None);
        assert_eq!((pane.view[0].name.as_str(), pane.cursor), ("b", Some(0)));
        // A new file shows up selected.
        pane.entries.push(e("c", false, 1, 0));
        pane.news += 1;
        pane.land = Some("c".into());
        pane.arrange("", false, None);
        assert_eq!((pane.cursor, pane.selected.len()), (Some(0), 1));
        assert!(pane.selected.contains("c") && pane.land.is_none());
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
    }

    #[test]
    fn times_the_way_people_say_them() {
        use chrono::TimeZone;
        let at = |y, mo, d, h, mi| {
            chrono::FixedOffset::east_opt(0)
                .unwrap()
                .with_ymd_and_hms(y, mo, d, h, mi, 0)
                .unwrap()
        };
        let now = at(2026, 12, 25, 9, 0);
        assert_eq!(say_when(at(2026, 12, 25, 0, 5), now), "Today 00:05");
        assert_eq!(say_when(at(2026, 12, 24, 23, 59), now), "Yesterday 23:59");
        assert_eq!(say_when(at(2026, 3, 1, 8, 7), now), "1 Mar 08:07");
        assert_eq!(say_when(at(2024, 3, 1, 8, 7), now), "1 Mar 2024");
        assert_eq!(say_when(at(2026, 12, 26, 1, 0), now), "26 Dec 01:00");
    }

    #[test]
    fn folders_of_a_path() {
        let server = Loc::Remote("files:x".into());
        let crumbs = server.crumbs("/var/www/site");
        let names: Vec<&str> = crumbs.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, ["/", "var", "www", "site"]);
        assert_eq!(crumbs[2].1, "/var/www");
        assert_eq!(server.crumbs("/").len(), 1);
        assert!(server.crumbs("").is_empty());
    }

    #[test]
    fn who_may_do_what() {
        let mut file = e("a", false, 1, 0);
        file.mode = Some(0o640);
        file.owner = Some((0, 33));
        assert_eq!(access(&file, &(1000, vec![1000])), (false, false));
        assert_eq!(access(&file, &(1000, vec![1000, 33])), (true, false));
        assert_eq!(access(&file, &(0, vec![])), (true, true));
        let mut dir = e("d", true, 0, 0);
        dir.mode = Some(0o754);
        dir.owner = Some((1000, 1000));
        assert_eq!(access(&dir, &(1000, vec![])), (true, true));
        // Seeing names is not opening.
        assert_eq!(access(&dir, &(1001, vec![])), (false, false));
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
