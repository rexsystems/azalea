//! Getting around: which folder each pane shows, selection and search.

use super::transfer::Parcel;
use super::*;

fn last_folders() -> HashMap<String, String> {
    crate::kv::get(LAST_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn remember_folder(host_id: &str, path: &str) {
    let mut all = last_folders();
    if all.get(host_id).map(String::as_str) != Some(path) {
        all.insert(host_id.to_string(), path.to_string());
        if let Ok(s) = serde_json::to_string(&all) {
            crate::kv::set(LAST_KEY, &s);
        }
    }
}

impl AppState {
    pub(super) fn fm(&self) -> &FilesUi {
        self.pages.files.as_ref().expect("files page mounted")
    }

    pub(super) fn fm_mut(&mut self) -> &mut FilesUi {
        self.pages.files.as_mut().expect("files page mounted")
    }

    pub(super) fn fm_pane(&self, side: Side) -> &Pane {
        self.fm().pane(side)
    }

    pub(super) fn fm_pane_mut(&mut self, side: Side) -> &mut Pane {
        self.fm_mut().pane_mut(side)
    }

    pub(super) fn fm_loc_label(&self, loc: &Loc) -> String {
        match (loc, loc.host()) {
            (Loc::Local, _) => "This computer".into(),
            (_, Some(host_id)) => self
                .hosts
                .iter()
                .find(|h| h.id == host_id)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| "Deleted host".into()),
            _ => "Choose a place".into(),
        }
    }

    /// The bookmark key: a server's host id, or "local".
    pub(super) fn fm_bookmark_key(&self, loc: &Loc) -> Option<String> {
        match loc {
            Loc::Local => Some("local".into()),
            _ => loc.host().map(str::to_string),
        }
    }

    pub fn fm_ensure(&mut self, cx: &mut Context<Self>) {
        if self.pages.files.is_some() {
            return;
        }
        self.pages.files = Some(FilesUi {
            left: Pane::new(Loc::Local),
            right: Pane::new(Loc::None),
            active: Side::Right,
            two_panes: crate::kv::get(PANES_KEY).as_deref() != Some("0"),
            links: HashMap::new(),
            jobs: Vec::new(),
            next_job: 0,
            polling: false,
            hidden: crate::kv::get(HIDDEN_KEY).as_deref() == Some("1"),
            compare: false,
            props: None,
            look: None,
            asking: None,
            sync: None,
            docs: Default::default(),
            opened: Vec::new(),
            clip: None,
            notice: None,
            notices: 0,
            width: 0.,
            focus: cx.focus_handle(),
            refocus: true,
            queue_open: true,
        });
        self.fm_load(Side::Left, None, false, cx);
        // The server side starts with the terminal you were just using.
        let from_tab = self
            .active_tab_id
            .clone()
            .and_then(|id| Some((self.fm_host_of_tab(&id)?, self.tab_cwd(&id))));
        if let Some((host_id, folder)) = from_tab {
            self.fm_open_server(Side::Right, &host_id, folder, cx);
        }
    }

    /// The host of a connected SSH tab.
    fn fm_host_of_tab(&self, tab_id: &str) -> Option<String> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        self.hosts
            .iter()
            .find(|h| h.id == tab.host_id && Self::fm_has_files(h))
            .map(|h| h.id.clone())
    }

    /// Telnet and serial consoles have no files.
    pub(super) fn fm_has_files(host: &api::Host) -> bool {
        !host.options.telnet && host.options.serial.is_none()
    }

    /// Opens the Files page, with the server of tab `tab_id` in it: at
    /// `folder`, or where its shell is.
    pub fn open_files_for(
        &mut self,
        tab_id: Option<String>,
        folder: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fm_ensure(cx);
        self.fm_mut().docs.hide();
        self.fm_mut().refocus = true;
        if let Some(tab_id) = tab_id {
            if let Some(host_id) = self.fm_host_of_tab(&tab_id) {
                let folder = folder.or_else(|| self.tab_cwd(&tab_id));
                let sid = api::files_session(&host_id, false);
                let shown = [Side::Right, Side::Left]
                    .into_iter()
                    .find(|side| self.fm_pane(*side).loc == Loc::Remote(sid.clone()));
                match (shown, folder) {
                    (Some(side), Some(folder)) => {
                        self.fm_mut().active = side;
                        self.fm_load(side, Some(folder), true, cx);
                    }
                    (Some(side), None) => self.fm_mut().active = side,
                    (None, folder) => self.fm_open_server(Side::Right, &host_id, folder, cx),
                }
            }
        }
        self.navigate(crate::pages::NavPage::Files, window, cx);
    }

    /// Opens a file of tab `tab_id`'s server in the editor.
    pub fn edit_server_file(
        &mut self,
        tab_id: &str,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_id) = self.fm_host_of_tab(tab_id) else {
            return;
        };
        let loc = Loc::Remote(api::files_session(&host_id, false));
        let folder = loc.parent(&path);
        self.open_files_for(Some(tab_id.to_string()), folder, window, cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let open = bridge::run(async move { api::files_open(&core, host_id).await }).await;
            // When it failed, the page says why.
            if open.is_ok() {
                let _ = this.update(cx, |this, cx| this.doc_open(loc, path, None, cx));
            }
        })
        .detach();
    }

    /// Brings a file of tab `tab_id`'s server here, into a folder the user
    /// picks. The page shows how it goes.
    pub fn download_server_file(
        &mut self,
        tab_id: &str,
        path: String,
        size: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_id) = self.fm_host_of_tab(tab_id) else {
            return;
        };
        let from = Loc::Remote(api::files_session(&host_id, false));
        let folder = from.parent(&path);
        self.open_files_for(Some(tab_id.to_string()), folder, window, cx);
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let entry = Entry {
            name,
            is_dir: false,
            is_link: false,
            size,
            mtime: None,
            mode: None,
            owner: None,
            hit: None,
        };
        self.fm_download_to(from, vec![Parcel { entry, path }], cx);
    }

    /// Shows a server in `side`, in `folder` or where it was left last time.
    pub(super) fn fm_open_server(
        &mut self,
        side: Side,
        host_id: &str,
        folder: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let folder = folder.or_else(|| last_folders().remove(host_id));
        let loc = Loc::Remote(api::files_session(host_id, false));
        self.fm_mut().active = side;
        self.fm_set_loc(side, loc, folder, cx);
    }

    pub(super) fn fm_set_loc(
        &mut self,
        side: Side,
        loc: Loc,
        start: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane_mut(side);
        let gen = pane.gen + 1;
        let (path_input, filter, chooser) = (
            pane.path_input.take(),
            pane.filter.take(),
            pane.chooser.take(),
        );
        *pane = Pane {
            path_input,
            filter,
            chooser,
            clear_filter: true,
            gen,
            sort: pane.sort,
            asc: pane.asc,
            ..Pane::new(loc)
        };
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
        pane.choosing = false;
        pane.typing_path = false;
        let loc = pane.loc.clone();
        // First look at this place: a remembered folder may be gone.
        let first = pane.path.is_empty();
        let connected = loc.host().map(str::to_string);
        let connected = connected.map(|host_id| self.files_connect(&host_id, cx));
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            if let Some(connected) = connected {
                if !connected.await {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(fm) = this.pages.files.as_mut() {
                            if fm.pane(side).gen == gen {
                                fm.pane_mut(side).loading = false;
                            }
                        }
                        cx.notify();
                    });
                    return;
                }
            }
            let list = |path: Option<String>| {
                let (core, loc) = (core.clone(), loc.clone());
                async move {
                    match loc {
                        Loc::Remote(sid) => {
                            let listed =
                                bridge::run(async move { api::fm_list(&core, sid, path).await });
                            listed.await.map(|(path, list)| {
                                (path, list.into_iter().map(Entry::from).collect())
                            })
                        }
                        _ => {
                            let path = path.unwrap_or_else(local_home);
                            bridge::blocking(move || list_local(&path))
                                .await
                                .map_err(|message| api::FilesError {
                                    message,
                                    trouble: None,
                                })
                        }
                    }
                }
            };
            let mut result: Result<(String, Vec<Entry>), api::FilesError> =
                list(target.clone()).await;
            if first && target.is_some() && result.as_ref().is_err_and(|e| e.trouble.is_none()) {
                if let Ok(home) = list(None).await {
                    result = Ok(home);
                }
            }
            let path = result.as_ref().ok().map(|(path, _)| path.clone());
            let shown = this.update(cx, |this, cx| {
                this.fm_loaded(side, gen, target, history, result, cx)
            });
            let (Ok(true), Loc::Remote(sid), Some(path)) = (shown, loc, path) else {
                return;
            };
            let disk = bridge::run(async move { api::fm_disk_space(&core, sid, path).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(fm) = this.pages.files.as_mut() {
                    if fm.pane(side).gen == gen {
                        fm.pane_mut(side).disk = disk;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Takes in a listing. False when the pane has moved on since.
    fn fm_loaded(
        &mut self,
        side: Side,
        gen: u64,
        target: Option<String>,
        history: bool,
        result: Result<(String, Vec<Entry>), api::FilesError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(fm) = self.pages.files.as_mut() else {
            return false;
        };
        let pane = fm.pane_mut(side);
        if pane.gen != gen {
            return false;
        }
        pane.loading = false;
        cx.notify();
        let (path, entries) = match result {
            Ok(listing) => listing,
            Err(err) if err.trouble.is_some() => {
                // The connection is gone and couldn't be made again.
                if let Some(host_id) = pane.loc.host().map(str::to_string) {
                    self.files_failed(&host_id, err.message, err.trouble, cx);
                }
                return false;
            }
            Err(err) => {
                let path = target.unwrap_or_else(|| pane.path.clone());
                pane.error = Some(if err.message.contains(api::DENIED) {
                    PaneError::Denied { path }
                } else {
                    PaneError::Other(err.message)
                });
                return false;
            }
        };
        pane.error = None;
        let prev = std::mem::replace(&mut pane.path, path.clone());
        let moved = path != prev;
        if target.is_none() && pane.home.is_none() {
            pane.home = Some(path.clone());
        }
        if moved {
            if history && !prev.is_empty() {
                pane.back.push(prev.clone());
                pane.fwd.clear();
            }
            pane.selected.clear();
            pane.cursor = None;
            pane.search = None;
            pane.clear_filter = true;
            // Coming up out of a folder: land on it.
            let inside = prev
                .strip_prefix(&path)
                .map(|rest| rest.trim_start_matches(['/', '\\']));
            let child = inside.and_then(|rest| rest.split(['/', '\\']).next());
            if pane.land.is_none() {
                pane.land = child.filter(|c| !c.is_empty()).map(str::to_string);
            }
        } else {
            // A refresh keeps the selection that still exists.
            let names: BTreeSet<&String> = entries.iter().map(|e| &e.name).collect();
            pane.selected.retain(|n| names.contains(n));
        }
        pane.entries = entries;
        pane.news += 1;
        if let Some(host_id) = pane.loc.host() {
            remember_folder(host_id, &path);
        }
        true
    }

    pub(super) fn fm_refresh(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.fm_pane(side).path.clone();
        if !path.is_empty() {
            self.fm_load(side, Some(path), false, cx);
        }
    }

    /// Refreshes whichever pane shows `dir` of `loc`, as root or not.
    pub(super) fn fm_refresh_where(&mut self, loc: &Loc, dir: &str, cx: &mut Context<Self>) {
        if self.pages.files.is_none() {
            return;
        }
        for side in [Side::Left, Side::Right] {
            let p = self.fm_pane(side);
            let same_place = match (&p.loc, loc) {
                (Loc::Local, Loc::Local) => true,
                (a, b) => a.host().is_some() && a.host() == b.host(),
            };
            let same_dir = Path::new(&p.path) == Path::new(dir)
                || p.path.trim_end_matches('/') == dir.trim_end_matches('/');
            if same_place && same_dir && p.error.is_none() && !p.choosing {
                self.fm_refresh(side, cx);
            }
        }
    }

    pub(super) fn fm_up(&mut self, side: Side, cx: &mut Context<Self>) {
        if let Some(parent) = self.fm_pane(side).parent() {
            self.fm_load(side, Some(parent), true, cx);
        }
    }

    pub(super) fn fm_back(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        if let Some(prev) = pane.back.pop() {
            let cur = pane.path.clone();
            pane.fwd.push(cur);
            self.fm_load(side, Some(prev), false, cx);
        }
    }

    pub(super) fn fm_forward(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        if let Some(next) = pane.fwd.pop() {
            let cur = pane.path.clone();
            pane.back.push(cur);
            self.fm_load(side, Some(next), false, cx);
        }
    }

    /// Double click or Enter: into a folder, or the file in whatever suits it.
    pub(super) fn fm_open(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        let path = self.fm_pane(side).join(&entry.name);
        if entry.is_dir {
            self.fm_load(side, Some(path), true, cx);
        } else if image_format(&entry.name).is_some() || is_archive(&entry.name) {
            self.fm_look(side, entry, cx);
        } else if for_other_programs(&entry.name) {
            self.fm_open_with(side, entry, cx);
        } else {
            let line = entry.hit.as_ref().map(|(line, _)| *line);
            self.doc_open(self.fm_pane(side).loc.clone(), path, line, cx);
        }
    }

    /// The one entry under the cursor.
    pub(super) fn fm_current(&self, side: Side) -> Option<Entry> {
        let pane = self.fm_pane(side);
        pane.cursor
            .and_then(|c| pane.view.get(c).cloned())
            .or_else(|| pane.targets().into_iter().next())
    }

    /// Goes to the folder a search found something in, and selects it there.
    pub(super) fn fm_reveal(&mut self, side: Side, entry: &Entry, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let full = pane.join(&entry.name);
        let (dir, name) = (pane.loc.parent(&full), pane.loc.name_of(&full));
        self.fm_show(side, dir, name, cx);
    }

    /// Opens `dir` with `name` selected in it.
    pub(super) fn fm_show(
        &mut self,
        side: Side,
        dir: Option<String>,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane_mut(side);
        pane.search = None;
        pane.land = Some(name);
        self.fm_load(side, dir, true, cx);
    }

    // ---------- selection ----------

    pub(super) fn fm_click(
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
            let from = pane.anchor.unwrap_or(ix).min(pane.view.len() - 1);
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
                pane.selected = [entry.name.clone()].into();
            }
            pane.anchor = Some(ix);
        }
        pane.cursor = Some(ix);
        if ev.click_count >= 2 && !ctrl && !shift {
            self.fm_open(side, entry, cx);
        } else {
            self.fm_look_follows(side, cx);
        }
        cx.notify();
    }

    pub(super) fn fm_move_cursor(&mut self, delta: i32, extend: bool, cx: &mut Context<Self>) {
        let side = self.fm().active;
        let pane = self.fm_pane_mut(side);
        if pane.view.is_empty() {
            return;
        }
        let cur = pane.cursor.map(|c| c as i32).unwrap_or(-1);
        let next = (cur + delta).clamp(0, pane.view.len() as i32 - 1) as usize;
        pane.cursor = Some(next);
        if extend {
            let from = pane.anchor.unwrap_or(cur.max(0) as usize);
            pane.anchor = Some(from);
            let (a, b) = if from <= next {
                (from, next)
            } else {
                (next, from)
            };
            let b = b.min(pane.view.len() - 1);
            pane.selected = pane.view[a..=b].iter().map(|e| e.name.clone()).collect();
        } else {
            pane.anchor = Some(next);
            pane.selected = [pane.view[next].name.clone()].into();
        }
        pane.scroll.scroll_to_item(next, ScrollStrategy::Center);
        self.fm_look_follows(side, cx);
        cx.notify();
    }

    /// Opens a terminal in the pane's folder: the server's own tab when it has
    /// one, a new one otherwise.
    pub(super) fn fm_terminal_here(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let path = pane.path.clone();
        if let Some(host_id) = pane.loc.host().map(str::to_string) {
            let open = self
                .tabs
                .iter()
                .find(|t| t.host_id == host_id && t.status == crate::app::TabStatus::Connected)
                .map(|t| t.id.clone());
            if let Some(sid) = open {
                let cd = format!("cd {}", crate::app::shell_events::quote_path(&path));
                crate::terminal::send_command(&sid, &cd, "typed", cx);
                self.select_tab(&sid, cx);
                return;
            }
            let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() else {
                return;
            };
            let task = self.connect_to_host(host, cx);
            cx.spawn(async move |this, cx| {
                if let Some(sid) = task.await {
                    let _ = this.update(cx, |this, cx| this.cd_when_ready(&sid, path, cx));
                }
            })
            .detach();
        } else if pane.loc == Loc::Local {
            let sid = self.open_local_terminal(cx);
            self.cd_when_ready(&sid, path, cx);
        }
    }

    // ---------- search ----------

    /// Asks for words to look for, in names or inside the files, in the pane's
    /// folder and everything below it.
    pub(super) fn fm_search(&mut self, side: Side, inside: bool, cx: &mut Context<Self>) {
        if !self.fm_pane(side).ready() {
            return;
        }
        let place = self.fm_pane(side).path.clone();
        let (title, message, example) = if inside {
            (
                "Find text inside files",
                format!("Lines that contain this, in every text file under {place}."),
                "listen 80",
            )
        } else {
            (
                "Find files",
                format!("Names that contain this, in {place} and every folder under it."),
                "nginx.conf",
            )
        };
        self.prompt(
            PendingPrompt::new(title, move |query, this, _, cx| {
                let query = query.trim().to_string();
                if !query.is_empty() {
                    this.fm_run_search(side, query, inside, cx);
                }
            })
            .message(message)
            .placeholder(example)
            .confirm_label("Find"),
            cx,
        );
    }

    fn fm_run_search(&mut self, side: Side, query: String, inside: bool, cx: &mut Context<Self>) {
        let pane = self.fm_pane_mut(side);
        pane.selected.clear();
        pane.cursor = None;
        pane.search = Some(SearchResults {
            query: query.clone(),
            inside,
            running: true,
            items: Vec::new(),
        });
        pane.news += 1;
        let (loc, root) = (pane.loc.clone(), pane.path.clone());
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let q = query.clone();
            let found: Result<Vec<Entry>, String> = match loc {
                Loc::Remote(sid) if inside => {
                    bridge::run(async move { api::fm_search_text(&core, sid, root, q).await })
                        .await
                        .map(|hits| {
                            let hit = |h: api::Hit| Entry {
                                name: h.path,
                                hit: Some((h.line, h.text)),
                                ..Entry::default()
                            };
                            hits.into_iter().map(hit).collect()
                        })
                }
                Loc::Remote(sid) => {
                    bridge::run(async move { api::fm_search(&core, sid, root, q).await })
                        .await
                        .map(|found| {
                            let entry = |(name, is_dir, size, mtime)| Entry {
                                name,
                                is_dir,
                                size,
                                mtime,
                                ..Entry::default()
                            };
                            found.into_iter().map(entry).collect()
                        })
                }
                _ => {
                    bridge::blocking(move || {
                        let root = Path::new(&root);
                        Ok(if inside {
                            search_local_text(root, &q, 1000)
                        } else {
                            search_local(root, &q, 2000)
                        })
                    })
                    .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                let Some(fm) = this.pages.files.as_mut() else {
                    return;
                };
                let search = fm.pane_mut(side).search.as_mut();
                let Some(s) = search.filter(|s| s.query == query && s.inside == inside) else {
                    return;
                };
                s.running = false;
                let failed = match found {
                    Ok(items) => {
                        s.items = items;
                        None
                    }
                    Err(why) => Some(why),
                };
                fm.pane_mut(side).news += 1;
                if let Some(why) = failed {
                    this.fm_say(format!("Search failed: {why}"), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---------- notices ----------

    /// Says something at the bottom of the page for a while.
    pub(super) fn fm_say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.fm_offer(text, None, cx);
    }

    /// Like [`Self::fm_say`], with something to click: "Undo".
    pub(super) fn fm_offer(
        &mut self,
        text: impl Into<String>,
        action: Option<(SharedString, crate::components::context_menu::MenuAction)>,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        let long = if action.is_some() { 15 } else { 7 };
        let Some(fm) = self.pages.files.as_mut() else {
            return;
        };
        fm.notices += 1;
        let seq = fm.notices;
        fm.notice = Some(Notice { text, action, seq });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(long))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(fm) = this.pages.files.as_mut() {
                    if fm.notice.as_ref().is_some_and(|n| n.seq == seq) {
                        fm.notice = None;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}
