//! Copies: the queue, its workers, conflicts, and updating the other side.

use super::*;

impl AppState {
    pub(super) fn fm_queue(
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
    pub(super) fn fm_pump(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn fm_start(&mut self, id: u64, cx: &mut Context<Self>) {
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

    pub(super) fn fm_finished(
        &mut self,
        id: u64,
        result: Result<u64, String>,
        cx: &mut Context<Self>,
    ) {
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

    /// Copies (or moves) the selection in `from` to the other pane's folder,
    /// or into `into` (a folder name in the other pane).
    pub(super) fn fm_transfer(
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
    pub(super) fn fm_drop_external(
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

    /// Updates the other side with what's new or changed here (recursive,
    /// only-if-newer; nothing is deleted).
    pub(super) fn fm_sync(&mut self, from: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_cycle_conflict(&mut self, cx: &mut Context<Self>) {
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
