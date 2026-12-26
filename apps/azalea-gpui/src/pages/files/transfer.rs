//! Copying and moving: what goes where, the queue and its workers.

use super::conflicts::{count, Choice, Clash};
use super::*;

/// Something to copy or move.
#[derive(Clone, Debug)]
pub(super) struct Parcel {
    pub entry: Entry,
    pub path: String,
}

impl AppState {
    /// The selection of a pane (or the named entries of it), ready to go.
    pub(super) fn fm_parcels(&self, side: Side, names: Option<&[String]>) -> Vec<Parcel> {
        let pane = self.fm_pane(side);
        let entries = match names {
            Some(names) => pane
                .entries
                .iter()
                .filter(|e| names.contains(&e.name))
                .cloned()
                .collect(),
            None => pane.targets(),
        };
        entries
            .into_iter()
            .map(|entry| Parcel {
                path: pane.join(&entry.name),
                // A search finds things deeper down; they arrive by name.
                entry: Entry {
                    name: pane.loc.name_of(&entry.name),
                    ..entry
                },
            })
            .collect()
    }

    /// Copies (or moves) from one pane to the other, or into the folder
    /// `into` there.
    pub(super) fn fm_transfer(
        &mut self,
        from: Side,
        names: Option<Vec<String>>,
        into: Option<String>,
        moving: bool,
        cx: &mut Context<Self>,
    ) {
        let there = self.fm_pane(from.other());
        if !there.ready() {
            self.fm_say("Open a folder on the other side first", cx);
            return;
        }
        let (to, dir) = (there.loc.clone(), there.path.clone());
        let dir = into.map_or(dir.clone(), |sub| to.join(&dir, &sub));
        let parcels = self.fm_parcels(from, names.as_deref());
        let loc = self.fm_pane(from).loc.clone();
        self.fm_send(loc, parcels, to, dir, moving, cx);
    }

    /// Copies or moves things into a folder, asking about those that are
    /// there already.
    pub(super) fn fm_send(
        &mut self,
        from: Loc,
        parcels: Vec<Parcel>,
        to: Loc,
        dir: String,
        moving: bool,
        cx: &mut Context<Self>,
    ) {
        if parcels.is_empty() || from == Loc::None || to == Loc::None {
            return;
        }
        let same_place = from == to;
        let inside_itself = |p: &Parcel| {
            same_place && p.entry.is_dir && Path::new(&dir).starts_with(Path::new(&p.path))
        };
        if parcels.iter().any(inside_itself) {
            self.fm_say("A folder can't go into itself", cx);
            return;
        }
        let at_home = |p: &Parcel| same_place && to.join(&dir, &p.entry.name) == p.path;
        if moving && parcels.iter().all(at_home) {
            return;
        }
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (loc, path) = (to.clone(), dir.clone());
            let listing = match loc {
                Loc::Remote(sid) => {
                    bridge::run(async move { api::fm_list(&core, sid, Some(path)).await })
                        .await
                        .map(|(_, list)| list.into_iter().map(Entry::from).collect::<Vec<_>>())
                        .map_err(|e| e.message)
                }
                _ => bridge::blocking(move || list_local(&path).map(|(_, list)| list)).await,
            };
            let _ = this.update(cx, |this, cx| {
                let there: HashMap<String, Entry> = match listing {
                    Ok(list) => list.into_iter().map(|e| (e.name.clone(), e)).collect(),
                    Err(err) => return this.fm_say(err, cx),
                };
                let clashes: Vec<Clash> = parcels
                    .iter()
                    .filter_map(|p| {
                        Some(Clash {
                            old: there.get(&p.entry.name)?.clone(),
                            new: p.entry.clone(),
                        })
                    })
                    .collect();
                let taken: BTreeSet<String> = there.into_keys().collect();
                if clashes.is_empty() {
                    let choice = Choice::Replace;
                    this.fm_send_now(from, parcels, to, dir, moving, &taken, choice, cx);
                } else if from == to && !moving && clashes.len() == parcels.len() && {
                    let at_home = |p: &Parcel| to.join(&dir, &p.entry.name) == p.path;
                    parcels.iter().all(at_home)
                } {
                    // Pasted where it was copied: a second one, clearly.
                    let choice = Choice::KeepBoth;
                    this.fm_send_now(from, parcels, to, dir, moving, &taken, choice, cx);
                } else {
                    let place = format!("{} on {}", dir, this.fm_loc_label(&to));
                    this.fm_ask(
                        clashes,
                        place,
                        move |this, choice, cx| {
                            let Some(choice) = choice else {
                                return;
                            };
                            this.fm_send_now(from, parcels, to, dir, moving, &taken, choice, cx)
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn fm_send_now(
        &mut self,
        from: Loc,
        parcels: Vec<Parcel>,
        to: Loc,
        dir: String,
        moving: bool,
        taken: &BTreeSet<String>,
        choice: Choice,
        cx: &mut Context<Self>,
    ) {
        let mut taken = taken.clone();
        for parcel in parcels {
            let clash = taken.contains(&parcel.entry.name);
            let mut name = parcel.entry.name.clone();
            let mut conflict = Conflict::Overwrite;
            if clash {
                match choice {
                    Choice::Replace => {}
                    Choice::Continue => conflict = Conflict::Resume,
                    Choice::OnlyNewer => conflict = Conflict::Newer,
                    // A folder still brings the files that aren't there.
                    Choice::Skip if parcel.entry.is_dir => conflict = Conflict::Skip,
                    Choice::Skip => continue,
                    Choice::KeepBoth => {
                        name = crate::clipboard::unique_name(&name, |n| taken.contains(n));
                    }
                }
            }
            taken.insert(name.clone());
            let target = to.join(&dir, &name);
            if from == to && moving && (!clash || choice == Choice::KeepBoth) {
                self.fm_rename_to(from.clone(), parcel.path, target, cx);
                continue;
            }
            let kind = match (&from, &to) {
                (Loc::Local, Loc::Remote(sid)) => JobKind::Upload {
                    sid: sid.clone(),
                    local: PathBuf::from(&parcel.path),
                    remote: target,
                },
                (Loc::Remote(sid), Loc::Local) => JobKind::Download {
                    sid: sid.clone(),
                    remote: parcel.path.clone(),
                    local: PathBuf::from(target),
                },
                (Loc::Local, Loc::Local) => JobKind::LocalCopy {
                    from: PathBuf::from(&parcel.path),
                    to: PathBuf::from(target),
                },
                (Loc::Remote(a), Loc::Remote(b)) if a == b => JobKind::RemoteCopy {
                    sid: a.clone(),
                    from: parcel.path.clone(),
                    to: target,
                },
                (Loc::Remote(a), Loc::Remote(b)) => JobKind::Relay {
                    from_sid: a.clone(),
                    from: parcel.path.clone(),
                    to_sid: b.clone(),
                    to: target,
                },
                _ => continue,
            };
            let delete = moving.then(|| (from.clone(), parcel.path));
            self.fm_queue(kind, name, conflict, delete, cx);
        }
    }

    /// A move within one place: instant, nothing is copied.
    pub(super) fn fm_rename_to(
        &mut self,
        loc: Loc,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (place, a, b) = (loc.clone(), from.clone(), to.clone());
            let done = match place {
                Loc::Remote(sid) => {
                    bridge::run(async move { api::fm_rename(&core, sid, a, b).await }).await
                }
                _ => bridge::blocking(move || rename_local(&a, &b)).await,
            };
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = done {
                    this.fm_say(format!("Couldn't move it: {err}"), cx);
                }
                for path in [&from, &to] {
                    if let Some(dir) = loc.parent(path) {
                        this.fm_refresh_where(&loc, &dir, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Files dropped from the desktop, pasted, or picked in a dialog, into a
    /// pane's folder (or the folder `into` in it).
    pub(super) fn fm_bring_in(
        &mut self,
        side: Side,
        paths: Vec<PathBuf>,
        into: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        if !pane.ready() {
            return;
        }
        let dir = into.map_or(pane.path.clone(), |sub| pane.join(&sub));
        let to = pane.loc.clone();
        let parcels = paths
            .into_iter()
            .filter_map(|path| {
                let meta = std::fs::metadata(&path).ok()?;
                let modified = meta.modified().ok()?;
                let mtime = modified.duration_since(std::time::UNIX_EPOCH).ok();
                Some(Parcel {
                    entry: Entry {
                        name: path.file_name()?.to_string_lossy().to_string(),
                        is_dir: meta.is_dir(),
                        size: meta.len(),
                        mtime: mtime.map(|d| d.as_secs() as i64),
                        ..Entry::default()
                    },
                    path: path.to_string_lossy().to_string(),
                })
            })
            .collect();
        self.fm_send(Loc::Local, parcels, to, dir, false, cx);
    }

    // ---------- the two big buttons ----------

    /// The pane showing a server: the active one, or the other.
    pub(super) fn fm_server_side(&self) -> Option<Side> {
        let active = self.fm().active;
        [active, active.other()].into_iter().find(|side| {
            let pane = self.fm_pane(*side);
            matches!(pane.loc, Loc::Remote(_)) && pane.ready()
        })
    }

    /// This computer's folder on screen beside `server`.
    fn fm_computer_beside(&self, server: Side) -> Option<Side> {
        let side = server.other();
        let pane = self.fm_pane(side);
        (self.fm().two_panes && pane.loc == Loc::Local && pane.ready()).then_some(side)
    }

    /// Sends what is selected on this computer to the server, or lets the
    /// user pick files when nothing is.
    pub(super) fn fm_upload(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.fm_server_side() else {
            self.fm_say("Open a server's folder first", cx);
            return;
        };
        if let Some(here) = self.fm_computer_beside(server) {
            if !self.fm_pane(here).selected.is_empty() {
                return self.fm_transfer(here, None, None, false, cx);
            }
        }
        self.fm_pick_files(server, false, cx);
    }

    /// Asks for files (or a folder) of this computer to bring into a pane.
    pub(super) fn fm_pick_files(&mut self, side: Side, folder: bool, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| this.fm_bring_in(side, paths, None, cx));
            }
        })
        .detach();
    }

    /// Brings what is selected on the server to this computer: into the
    /// folder beside it, or one the user picks.
    pub(super) fn fm_download(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.fm_server_side() else {
            return;
        };
        let parcels = self.fm_parcels(server, None);
        if parcels.is_empty() {
            self.fm_say("Click the files you want on the server first", cx);
            return;
        }
        if self.fm_computer_beside(server).is_some() {
            return self.fm_transfer(server, None, None, false, cx);
        }
        let from = self.fm_pane(server).loc.clone();
        self.fm_download_to(from, parcels, cx);
    }

    /// Asks for a folder on this computer, and brings things there.
    pub(super) fn fm_download_to(
        &mut self,
        from: Loc,
        parcels: Vec<Parcel>,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let Some(dir) = paths.first() else { return };
                let dir = dir.to_string_lossy().to_string();
                let _ = this.update(cx, |this, cx| {
                    this.fm_send(from, parcels, Loc::Local, dir, false, cx)
                });
            }
        })
        .detach();
    }

    // ---------- the queue ----------

    pub(super) fn fm_queue(
        &mut self,
        kind: JobKind,
        label: String,
        conflict: Conflict,
        delete_after: Option<(Loc, String)>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let fm = self.fm_mut();
        fm.next_job += 1;
        let id = fm.next_job;
        fm.jobs.push(Job {
            id,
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
        id
    }

    /// Starts queued jobs up to the limit, and the progress ticker.
    pub(super) fn fm_pump(&mut self, cx: &mut Context<Self>) {
        let jobs = &self.fm().jobs;
        let running = |j: &&Job| j.status == JobStatus::Running;
        let free = PARALLEL.saturating_sub(jobs.iter().filter(running).count());
        let starts: Vec<u64> = jobs
            .iter()
            .filter(|j| j.status == JobStatus::Queued)
            .take(free)
            .map(|j| j.id)
            .collect();
        for id in starts {
            self.fm_start(id, cx);
        }
        let fm = self.fm_mut();
        if fm.polling || !fm.jobs.iter().any(|j| running(&j)) {
            return;
        }
        fm.polling = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let busy = this.update(cx, |this, cx| {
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
                    if let Some((then, before)) = job.last_sample {
                        let secs = now.duration_since(then).as_secs_f64();
                        if secs > 0. {
                            let speed = done.saturating_sub(before) as f64 / secs;
                            job.speed = if job.speed == 0. {
                                speed
                            } else {
                                job.speed * 0.8 + speed * 0.2
                            };
                        }
                    }
                    job.last_sample = Some((now, done));
                }
                fm.polling = any;
                cx.notify();
                any
            });
            if !busy.unwrap_or(false) {
                break;
            }
        })
        .detach();
    }

    fn fm_start(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.fm_mut().jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        job.status = JobStatus::Running;
        job.started = Some(Instant::now());
        job.cancel.store(false, Ordering::SeqCst);
        *job.progress.lock() = TransferProgress::default();
        let (kind, conflict) = (job.kind.clone(), job.conflict);
        let (cancel, progress) = (job.cancel.clone(), job.progress.clone());
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = run_job(core, kind, conflict, cancel, progress).await;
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
        let took = job.started.map_or(0, |t| t.elapsed().as_secs());
        let label = job.label.clone();
        let (loc, path) = job.kind.target();
        let delete_after = job.delete_after.take_if(|_| result.is_ok());
        let cleanup = job.cleanup_remote.take_if(|_| result.is_ok() || cancelled);
        let is_folder = matches!(job.kind, JobKind::Sync { .. });
        // Refresh where the files landed.
        let dir = if is_folder {
            Some(path)
        } else {
            loc.parent(&path)
        };
        if let Some(dir) = dir {
            self.fm_refresh_where(&loc, &dir, cx);
        }
        if let Some((loc, path)) = delete_after {
            self.fm_put_away(loc, vec![path], true, cx);
        }
        if let Some((sid, path)) = cleanup {
            let core = bridge::core(cx);
            let go: Arc<AtomicBool> = Default::default();
            bridge::spawn_detached(async move {
                let _ = api::fm_remove(&core, sid, path, go).await;
            });
        }
        self.fm_pump(cx);
        // A long one that ended while the user looks elsewhere.
        let busy = self
            .fm()
            .jobs
            .iter()
            .any(|j| matches!(j.status, JobStatus::Queued | JobStatus::Running));
        if took >= 20 && !busy && !cancelled && !self.window_active {
            let place = self.fm_loc_label(&loc);
            let text = match &result {
                Ok(_) => format!("{label} is on {place}"),
                Err(err) => format!("{label} didn't make it to {place}: {err}"),
            };
            crate::app::shell_events::system_note("Files", text);
        }
        cx.notify();
    }

    pub(super) fn fm_retry(&mut self, id: u64, cx: &mut Context<Self>) {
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

    /// Shows a finished copy in the pane it landed in.
    pub(super) fn fm_show_job(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.fm().jobs.iter().find(|j| j.id == id) else {
            return;
        };
        let (loc, path) = job.kind.target();
        let whole = matches!(job.kind, JobKind::Sync { .. });
        let (dir, name) = if whole {
            (Some(path), String::new())
        } else {
            (loc.parent(&path), loc.name_of(&path))
        };
        if loc == Loc::Local && !self.fm().two_panes {
            cx.reveal_path(Path::new(&job.kind.target().1));
            return;
        }
        let shows = |side: &Side| self.fm_pane(*side).loc == loc;
        let side = [Side::Left, Side::Right].into_iter().find(shows);
        let side = side.unwrap_or(match loc {
            Loc::Local => Side::Left,
            _ => Side::Right,
        });
        if self.fm_pane(side).loc == loc {
            self.fm_show(side, dir, name, cx);
        } else {
            self.fm_set_loc(side, loc, dir, cx);
            self.fm_pane_mut(side).land = Some(name);
        }
        self.fm_mut().active = side;
    }

    /// "Upload 3 files to Dev box": what the button under a selection says.
    pub(super) fn fm_send_label(&self, from: Side) -> Option<String> {
        let pane = self.fm_pane(from);
        let there = self.fm_pane(from.other());
        if !self.fm().two_panes || pane.selected.is_empty() || !there.ready() {
            return None;
        }
        let items: Vec<&Entry> = pane
            .view
            .iter()
            .filter(|e| pane.selected.contains(&e.name))
            .collect();
        if items.is_empty() {
            return None;
        }
        let what = if items.iter().all(|e| !e.is_dir) {
            count(items.len(), "file")
        } else if items.iter().all(|e| e.is_dir) {
            count(items.len(), "folder")
        } else {
            count(items.len(), "item")
        };
        let place = self.fm_loc_label(&there.loc);
        Some(match (&pane.loc, &there.loc) {
            (Loc::Local, Loc::Remote(_)) => format!("Upload {what} to {place}"),
            (Loc::Remote(_), Loc::Local) => format!("Download {what}"),
            (a, b) if a == b => format!("Copy {what} across"),
            _ => format!("Copy {what} to {place}"),
        })
    }
}

async fn run_job(
    core: azalea_core::host::AppHandle,
    kind: JobKind,
    conflict: Conflict,
    cancel: Arc<AtomicBool>,
    progress: api::Shared<TransferProgress>,
) -> Result<u64, String> {
    bridge::run(async move {
        match kind {
            JobKind::Upload { sid, local, remote } => {
                api::fm_upload(&core, sid, local, remote, conflict, cancel, progress).await
            }
            JobKind::Download { sid, remote, local } => {
                api::fm_download(&core, sid, remote, local, conflict, cancel, progress).await
            }
            JobKind::Sync {
                sid,
                items,
                direction,
                ..
            } => api::fm_copy_items(&core, sid, items, direction, cancel, progress).await,
            JobKind::LocalCopy { from, to } => {
                bridge::blocking(move || copy_local(&from, &to, conflict, &cancel, &progress)).await
            }
            JobKind::RemoteCopy { sid, from, to } => {
                api::fm_remote_copy(&core, sid, from, to, conflict)
                    .await
                    .map(|_| 0)
            }
            JobKind::Relay {
                from_sid,
                from,
                to_sid,
                to,
            } => {
                let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let local = tmp.path().join("item");
                let whole = Conflict::Overwrite;
                let (c, p) = (cancel.clone(), progress.clone());
                api::fm_download(&core, from_sid, from, local.clone(), whole, c, p).await?;
                api::fm_upload(&core, to_sid, local, to, conflict, cancel, progress).await
            }
        }
    })
    .await
}
