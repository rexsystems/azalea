//! Getting around: which folder each pane shows, selection and search.

use super::*;

impl AppState {
    pub(super) fn fm(&self) -> &FilesUi {
        self.pages.files.as_ref().expect("files page mounted")
    }

    pub(super) fn fm_mut(&mut self) -> &mut FilesUi {
        self.pages.files.as_mut().expect("files page mounted")
    }

    pub(super) fn fm_pane(&self, side: Side) -> &Pane {
        match side {
            Side::Left => &self.fm().left,
            Side::Right => &self.fm().right,
        }
    }

    pub(super) fn fm_pane_mut(&mut self, side: Side) -> &mut Pane {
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

    pub(super) fn fm_loc_label(&self, loc: &Loc) -> String {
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
    pub(super) fn fm_bookmark_key(&self, loc: &Loc) -> Option<String> {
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

    pub(super) fn fm_set_loc(
        &mut self,
        side: Side,
        loc: Loc,
        start: Option<String>,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn fm_refresh(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.fm_pane(side).path.clone();
        if !path.is_empty() {
            self.fm_load(side, Some(path), false, cx);
        }
    }

    /// Refreshes whichever pane shows `loc` at `dir`.
    pub(super) fn fm_refresh_where(&mut self, loc: &Loc, dir: &str, cx: &mut Context<Self>) {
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

    pub(super) fn fm_open(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        if entry.is_dir {
            let target = self.fm_pane(side).join(&entry.name);
            self.fm_load(side, Some(target), true, cx);
        } else {
            self.fm_preview(side, entry, cx);
        }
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

    pub(super) fn fm_move_cursor(&mut self, delta: i32, cx: &mut Context<Self>) {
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

    pub(super) fn fm_terminal_here(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn fm_search(&mut self, side: Side, cx: &mut Context<Self>) {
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
}
