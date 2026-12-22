//! Changes in place: delete, rename, archives, permissions, preview and edit.

use super::*;

impl AppState {
    pub(super) fn fm_delete_paths(&mut self, loc: Loc, paths: Vec<String>, cx: &mut Context<Self>) {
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

    pub(super) fn fm_delete(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_mkdir(&mut self, side: Side, file: bool, cx: &mut Context<Self>) {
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

    pub(super) fn fm_rename(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_compress(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_extract(&mut self, side: Side, cx: &mut Context<Self>) {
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
    pub(super) fn fm_download_archive(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_open_props(&mut self, side: Side, cx: &mut Context<Self>) {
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

    pub(super) fn fm_props_size(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn fm_props_apply(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn fm_preview(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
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

    pub(super) fn fm_save_preview(&mut self, cx: &mut Context<Self>) {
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
}
