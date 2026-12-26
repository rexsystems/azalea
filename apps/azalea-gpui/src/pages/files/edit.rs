//! Changes in place: delete and bring back, new, rename, archives.

use super::conflicts::{count, Choice, Clash};
use super::*;
use crate::clipboard::unique_name;

/// Moves files of this computer to its trash. Returns those that couldn't go.
fn trash_local(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| bin::trash(Path::new(path)).is_err() && Path::new(path).exists())
        .collect()
}

fn delete_local(path: &str) -> Result<(), String> {
    let path = Path::new(path);
    if path.is_dir() && !path.is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
    .map_err(|e| e.to_string())
}

impl AppState {
    fn fm_what(paths: &[String], loc: &Loc) -> String {
        match paths {
            [one] => format!("“{}”", loc.name_of(one)),
            many => count(many.len(), "item"),
        }
    }

    fn fm_refresh_around(&mut self, loc: &Loc, paths: &[String], cx: &mut Context<Self>) {
        let mut dirs: Vec<String> = paths.iter().filter_map(|p| loc.parent(p)).collect();
        dirs.sort();
        dirs.dedup();
        for dir in dirs {
            self.fm_refresh_where(loc, &dir, cx);
        }
    }

    /// The Delete key and button.
    pub(super) fn fm_delete(&mut self, side: Side, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .fm_parcels(side, None)
            .into_iter()
            .map(|p| p.path)
            .collect();
        if paths.is_empty() {
            return;
        }
        let loc = self.fm_pane(side).loc.clone();
        let what = Self::fm_what(&paths, &loc);
        let message = if loc == Loc::Local {
            format!("{what} goes to this computer's trash.")
        } else {
            format!(
                "{what} on {}. It waits in a trash folder on the server for {} days, so you can still bring it back.",
                self.fm_loc_label(&loc),
                azalea_core::sessions::sftp_ops::TRASH_DAYS
            )
        };
        self.confirm(
            Confirm::new("Delete?", message)
                .confirm_label("Delete")
                .danger(),
            move |this, _, cx| this.fm_put_away(loc.clone(), paths.clone(), false, cx),
            cx,
        );
    }

    /// Moves things to the trash. `quietly` when it is the end of a move.
    pub(super) fn fm_put_away(
        &mut self,
        loc: Loc,
        paths: Vec<String>,
        quietly: bool,
        cx: &mut Context<Self>,
    ) {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let all = paths.clone();
            let done: Result<api::Trashed, String> = match loc.clone() {
                Loc::Remote(sid) => {
                    bridge::run(async move { api::fm_trash(&core, sid, all).await }).await
                }
                _ => {
                    let left = bridge::blocking(move || trash_local(all)).await;
                    Ok(api::Trashed {
                        left,
                        ..Default::default()
                    })
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.fm_refresh_around(&loc, &paths, cx);
                let done = match done {
                    Ok(done) => done,
                    Err(err) => return this.fm_say(format!("Not deleted: {err}"), cx),
                };
                if !done.left.is_empty() {
                    let why = "There is no trash they could wait in (another disk, or no room).";
                    return this.fm_delete_for_good(loc, done.left, why, cx);
                }
                if quietly {
                    return;
                }
                let text = format!("Deleted {}", Self::fm_what(&paths, &loc));
                if done.moved.is_empty() {
                    return this.fm_say(format!("{text}. It is in this computer's trash."), cx);
                }
                let undo = std::rc::Rc::new(
                    move |this: &mut AppState, _: &mut Window, cx: &mut Context<AppState>| {
                        this.fm_bring_back(loc.clone(), done.moved.clone(), cx)
                    },
                );
                this.fm_offer(text, Some(("Undo".into(), undo)), cx);
            });
        })
        .detach();
    }

    fn fm_bring_back(&mut self, loc: Loc, moved: Vec<(String, String)>, cx: &mut Context<Self>) {
        let Loc::Remote(sid) = loc.clone() else {
            return;
        };
        self.fm_mut().notice = None;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let paths: Vec<String> = moved.iter().map(|(from, _)| from.clone()).collect();
            let done = bridge::run(async move { api::fm_untrash(&core, sid, moved).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.fm_refresh_around(&loc, &paths, cx);
                match done {
                    Ok(()) => {
                        let what = Self::fm_what(&paths, &loc);
                        this.fm_say(format!("Brought back {what}"), cx)
                    }
                    Err(err) => this.fm_say(format!("Couldn't bring it back: {err}"), cx),
                }
            });
        })
        .detach();
    }

    /// Shift+Delete.
    pub(super) fn fm_delete_now(&mut self, side: Side, cx: &mut Context<Self>) {
        let parcels = self.fm_parcels(side, None);
        let paths: Vec<String> = parcels.into_iter().map(|p| p.path).collect();
        if !paths.is_empty() {
            let loc = self.fm_pane(side).loc.clone();
            self.fm_delete_for_good(loc, paths, "This skips the trash.", cx);
        }
    }

    fn fm_delete_for_good(
        &mut self,
        loc: Loc,
        paths: Vec<String>,
        why: &str,
        cx: &mut Context<Self>,
    ) {
        let what = Self::fm_what(&paths, &loc);
        let place = self.fm_loc_label(&loc);
        self.confirm(
            Confirm::new(
                "Delete for good?",
                format!("{what} on {place}. {why} You can't bring it back."),
            )
            .confirm_label("Delete for good")
            .danger(),
            move |_, _, cx| {
                let core = bridge::core(cx);
                let (loc, paths) = (loc.clone(), paths.clone());
                cx.spawn(async move |this, cx| {
                    let mut failed = None;
                    for path in paths.clone() {
                        let done = match loc.clone() {
                            Loc::Remote(sid) => {
                                let (core, go) = (core.clone(), Arc::default());
                                bridge::run(async move {
                                    api::fm_remove(&core, sid, path, go).await.map(|_| ())
                                })
                                .await
                            }
                            _ => bridge::blocking(move || delete_local(&path)).await,
                        };
                        failed = failed.or(done.err());
                    }
                    let _ = this.update(cx, |this, cx| {
                        this.fm_refresh_around(&loc, &paths, cx);
                        if let Some(err) = failed {
                            this.fm_say(format!("Not all of it was deleted: {err}"), cx);
                        }
                    });
                })
                .detach();
            },
            cx,
        );
    }

    pub(super) fn fm_create(&mut self, side: Side, file: bool, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        if !pane.ready() {
            return;
        }
        let (loc, dir) = (pane.loc.clone(), pane.path.clone());
        let title = if file { "New file" } else { "New folder" };
        self.prompt(
            PendingPrompt::new(title, move |name, _, _, cx| {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                let core = bridge::core(cx);
                let (loc, dir) = (loc.clone(), dir.clone());
                cx.spawn(async move |this, cx| {
                    let path = loc.join(&dir, &name);
                    let new = path.clone();
                    let done: Result<(), String> = match loc.clone() {
                        Loc::Remote(sid) => {
                            bridge::run(async move {
                                if file {
                                    api::fm_touch(&core, sid, new).await
                                } else {
                                    api::fm_mkdir(&core, sid, new).await
                                }
                            })
                            .await
                        }
                        _ => {
                            bridge::blocking(move || {
                                if file {
                                    let mut open = std::fs::OpenOptions::new();
                                    open.write(true).create_new(true).open(new).map(|_| ())
                                } else {
                                    std::fs::create_dir(new)
                                }
                                .map_err(|e| e.to_string())
                            })
                            .await
                        }
                    };
                    let _ = this.update(cx, |this, cx| match done {
                        Err(e) => this.fm_say(format!("Couldn't make {name}: {e}"), cx),
                        Ok(()) => {
                            this.fm_pane_mut(side).land = Some(name);
                            this.fm_refresh_where(&loc, &dir, cx);
                            if file {
                                this.doc_open(loc, path, None, cx);
                            }
                        }
                    });
                })
                .detach();
            })
            .placeholder(if file { "notes.txt" } else { "new-folder" })
            .confirm_label("Create"),
            cx,
        );
    }

    pub(super) fn fm_rename(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(parcel) = self.fm_parcels(side, None).into_iter().next() else {
            return;
        };
        let loc = self.fm_pane(side).loc.clone();
        let old = parcel.entry.name.clone();
        self.prompt(
            PendingPrompt::new("Rename", move |name, this, _, cx| {
                let name = name.trim().to_string();
                if name.is_empty() || name == parcel.entry.name {
                    return;
                }
                if name.contains('/') {
                    return this.fm_say("A name can't have a / in it", cx);
                }
                let Some(dir) = loc.parent(&parcel.path) else {
                    return;
                };
                this.fm_pane_mut(side).land = Some(name.clone());
                this.fm_rename_to(loc.clone(), parcel.path.clone(), loc.join(&dir, &name), cx);
            })
            .file_name(old)
            .confirm_label("Rename"),
            cx,
        );
    }

    pub(super) fn fm_compress(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let names: Vec<String> = pane.targets().iter().map(|e| e.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let dir = pane.path.clone();
        let stem = match names.as_slice() {
            [one] => one.clone(),
            _ => "archive".into(),
        };
        // An archive that is there already keeps its name.
        let there: BTreeSet<String> = pane.entries.iter().map(|e| e.name.clone()).collect();
        let default = (1..)
            .map(|n| match n {
                1 => format!("{stem}.tar.gz"),
                n => format!("{stem}-{n}.tar.gz"),
            })
            .find(|name| !there.contains(name))
            .expect("a free name");
        self.prompt(
            PendingPrompt::new("Pack into one file", move |archive, this, _, cx| {
                let archive = archive.trim().to_string();
                if archive.is_empty() {
                    return;
                }
                if there.contains(&archive) {
                    let why =
                        format!("“{archive}” is already there. Give the new one another name");
                    return this.fm_say(why, cx);
                }
                this.fm_say(format!("Packing {archive} on the server…"), cx);
                let core = bridge::core(cx);
                let (sid, dir, names) = (sid.clone(), dir.clone(), names.clone());
                let loc = Loc::Remote(sid.clone());
                cx.spawn(async move |this, cx| {
                    let path = api::remote_join(&dir, &archive);
                    let d = dir.clone();
                    let done =
                        bridge::run(
                            async move { api::fm_compress(&core, sid, d, names, path).await },
                        )
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        match done {
                            Ok(()) => {
                                this.fm_say(format!("Packed {archive}"), cx);
                                this.fm_pane_mut(side).land = Some(archive);
                            }
                            Err(e) => this.fm_say(format!("Packing failed: {e}"), cx),
                        }
                        this.fm_refresh_where(&loc, &dir, cx);
                    });
                })
                .detach();
            })
            .message("A .tar.gz or a .zip, made on the server: nothing is downloaded.")
            .default_value(default)
            .confirm_label("Pack"),
            cx,
        );
    }

    /// Unpacks an archive where it is on the server. Nothing there is
    /// replaced without asking.
    pub(super) fn fm_unpack(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let Some(entry) = pane.targets().into_iter().find(|e| is_archive(&e.name)) else {
            return;
        };
        let (path, loc) = (pane.join(&entry.name), pane.loc.clone());
        let Some(dir) = loc.parent(&path) else {
            return;
        };
        let core = bridge::core(cx);
        self.fm_say(format!("Unpacking {} on the server…", entry.name), cx);
        cx.spawn(async move |this, cx| {
            let (sid, to) = (sid.clone(), dir.clone());
            let done = bridge::run(async move {
                let unpacked = api::fm_unpack(&core, sid.clone(), path).await?;
                let there = api::fm_list(&core, sid, Some(to)).await;
                let (_, there) = there.map_err(|e| e.message)?;
                Ok::<_, String>((unpacked, there))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let (unpacked, there) = match done {
                    Ok(done) => done,
                    Err(e) => return this.fm_say(format!("Unpacking failed: {e}"), cx),
                };
                let there: HashMap<String, Entry> = there
                    .into_iter()
                    .map(|e| (e.name.clone(), Entry::from(e)))
                    .collect();
                let new: Vec<Entry> = unpacked.entries.into_iter().map(Entry::from).collect();
                let clashes: Vec<Clash> = new
                    .iter()
                    .filter_map(|new| {
                        Some(Clash {
                            old: there.get(&new.name)?.clone(),
                            new: new.clone(),
                        })
                    })
                    .collect();
                let (name, folder) = (entry.name, unpacked.folder);
                if clashes.is_empty() {
                    let how = Some((Vec::new(), Conflict::Overwrite));
                    return this.fm_put_unpacked(name, loc, folder, dir, how, cx);
                }
                let place = format!("{} on {}", dir, this.fm_loc_label(&loc));
                let clashing: Vec<String> = clashes.iter().map(|c| c.new.name.clone()).collect();
                this.fm_ask(
                    clashes,
                    place,
                    move |this, choice, cx| {
                        let mut taken: BTreeSet<String> = there.into_keys().collect();
                        taken.extend(new.into_iter().map(|e| e.name));
                        let mut both = || {
                            let names = clashing.iter().map(|name| {
                                let new = unique_name(name, |n| taken.contains(n));
                                taken.insert(new.clone());
                                (name.clone(), new)
                            });
                            names.collect()
                        };
                        let how = choice.map(|choice| match choice {
                            Choice::KeepBoth => (both(), Conflict::Overwrite),
                            Choice::OnlyNewer => (Vec::new(), Conflict::Newer),
                            Choice::Skip => (Vec::new(), Conflict::Skip),
                            Choice::Replace | Choice::Continue => (Vec::new(), Conflict::Overwrite),
                        });
                        this.fm_put_unpacked(name, loc, folder, dir, how, cx);
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Brings what was unpacked into `folder` to its place in `dir`, or
    /// forgets it. `how`: the names that change, and what gives way.
    fn fm_put_unpacked(
        &mut self,
        name: String,
        loc: Loc,
        folder: String,
        dir: String,
        how: Option<(Vec<(String, String)>, Conflict)>,
        cx: &mut Context<Self>,
    ) {
        let Loc::Remote(sid) = loc.clone() else {
            return;
        };
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (to, wanted) = (dir.clone(), how.is_some());
            let done = bridge::run(async move {
                match how {
                    Some((renames, conflict)) => {
                        let from = folder.clone();
                        let (at, core) = (sid.clone(), core.clone());
                        let put = api::fm_put_unpacked(&core, at, from, to, renames, conflict);
                        put.await
                            .map_err(|e| format!("{e}. What was unpacked is in {folder}"))
                    }
                    None => api::fm_drop_unpacked(&core, sid, folder).await,
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match done {
                    Ok(()) if wanted => this.fm_say(format!("Unpacked {name}"), cx),
                    Ok(()) => this.fm_say(format!("Didn't unpack {name}"), cx),
                    Err(e) => this.fm_say(format!("Unpacking failed: {e}"), cx),
                }
                this.fm_refresh_where(&loc, &dir, cx);
            });
        })
        .detach();
    }

    /// Packs on the server, downloads the one archive, deletes it there:
    /// much faster than thousands of small files one by one.
    pub(super) fn fm_download_archive(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Loc::Remote(sid) = pane.loc.clone() else {
            return;
        };
        let names: Vec<String> = pane.targets().iter().map(|e| e.name.clone()).collect();
        if names.is_empty() {
            return;
        }
        let dir = pane.path.clone();
        let other = self.fm_pane(side.other());
        let here = if other.loc == Loc::Local && other.ready() {
            PathBuf::from(&other.path)
        } else {
            dirs::download_dir().unwrap_or_else(|| PathBuf::from(local_home()))
        };
        let base = match names.as_slice() {
            [one] => pane.loc.name_of(one),
            _ => "files".into(),
        };
        let archive = format!("{base}.tar.gz");
        let core = bridge::core(cx);
        self.fm_say(format!("Packing {archive} on the server…"), cx);
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let packed =
                bridge::run(async move { api::fm_pack_apart(&core, s, dir, names).await }).await;
            let _ = this.update(cx, |this, cx| {
                let tmp = match packed {
                    Ok(tmp) => tmp,
                    Err(e) => return this.fm_say(format!("Packing failed: {e}"), cx),
                };
                this.fm_mut().notice = None;
                let free = |n: &str| here.join(n).exists();
                let archive = crate::clipboard::unique_name(&archive, free);
                let kind = JobKind::Download {
                    sid: sid.clone(),
                    remote: tmp.clone(),
                    local: here.join(&archive),
                };
                let id = this.fm_queue(kind, archive, Conflict::Overwrite, None, cx);
                if let Some(job) = this.fm_mut().jobs.iter_mut().find(|j| j.id == id) {
                    job.cleanup_remote = Some((sid, tmp));
                }
            });
        })
        .detach();
    }
}
