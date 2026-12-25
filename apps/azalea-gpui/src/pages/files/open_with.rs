//! Files of a server in the user's own programs: a copy opens here, and goes
//! back whenever it is saved.

use super::*;

/// Bigger ones are for a download.
const MAX: u64 = 300 << 20;
/// How often a copy is looked at.
const EVERY: Duration = Duration::from_millis(1000);

pub struct Opened {
    pub(super) loc: Loc,
    pub(super) path: String,
    copy: PathBuf,
    /// The file on the server as this copy knows it.
    stamp: Option<api::Stamp>,
    pub(super) uploads: usize,
    /// What happened last, and whether it went wrong.
    pub(super) note: Option<(bool, String)>,
    stop: Arc<AtomicBool>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(dir) = self.copy.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Opening these would run them.
fn is_program(name: &str) -> bool {
    const KINDS: &[&str] = &[
        "exe", "bat", "cmd", "com", "scr", "msi", "msp", "js", "jse", "vbs", "vbe", "wsf", "hta",
        "ps1", "lnk", "reg", "jar", "cpl", "desktop", "appimage", "run", "app", "command",
        "terminal", "pkg", "scpt", "workflow",
    ];
    KINDS.contains(&extension(name).as_str())
}

fn look(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Where the copies are. Emptied when the first one is made: what is there
/// then is from a run that didn't end well.
fn copies() -> Result<PathBuf, String> {
    static FRESH: std::sync::Once = std::sync::Once::new();
    let dir = dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("azalea")
        .join("open");
    FRESH.call_once(|| {
        let _ = std::fs::remove_dir_all(&dir);
    });
    let dir = dir.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

impl AppState {
    pub(super) fn fm_open_with(&mut self, side: Side, entry: Entry, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let (loc, path) = (pane.loc.clone(), pane.join(&entry.name));
        self.open_with(loc, path, entry.size, cx);
    }

    /// Opens a file in the program the system has for it.
    pub(super) fn open_with(&mut self, loc: Loc, path: String, size: u64, cx: &mut Context<Self>) {
        let name = loc.name_of(&path);
        let Loc::Remote(sid) = loc.clone() else {
            return cx.open_with_system(Path::new(&path));
        };
        if is_program(&name) {
            return self.fm_say(
                format!("{name} is a program, and opening it would run it here. Download it if that is what you want."),
                cx,
            );
        }
        if size > MAX {
            let size = format_size(size);
            return self.fm_say(format!("{name} is {size}. Download it instead."), cx);
        }
        let known = self
            .fm()
            .opened
            .iter()
            .find(|o| o.loc == loc && o.path == path);
        if let Some(known) = known {
            return cx.open_with_system(&known.copy.clone());
        }
        self.fm_say(format!("Getting {name}…"), cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let (s, p, n) = (sid.clone(), path.clone(), name.clone());
            let got: Result<(PathBuf, Option<api::Stamp>), String> = bridge::run(async move {
                let copy = copies()?.join(api_local_name(&n));
                let stamp = api::fm_stamp(&core, s.clone(), p.clone()).await?;
                let (go, seen) = (Arc::default(), Default::default());
                let whole = Conflict::Overwrite;
                api::fm_download(&core, s, p, copy.clone(), whole, go, seen).await?;
                #[cfg(unix)]
                {
                    // Never something a double click could run.
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::Permissions::from_mode(0o600);
                    let _ = std::fs::set_permissions(&copy, mode);
                }
                Ok((copy, stamp))
            })
            .await;
            let started = this.update(cx, |this, cx| {
                let (copy, stamp) = match got {
                    Ok(got) => got,
                    Err(err) => {
                        this.fm_say(format!("Couldn't open {name}: {err}"), cx);
                        return None;
                    }
                };
                cx.open_with_system(&copy);
                this.fm_mut().notice = None;
                let stop: Arc<AtomicBool> = Default::default();
                this.fm_mut().opened.push(Opened {
                    loc: loc.clone(),
                    path: path.clone(),
                    copy: copy.clone(),
                    stamp,
                    uploads: 0,
                    note: None,
                    stop: stop.clone(),
                });
                cx.notify();
                Some((copy, stop))
            });
            let Ok(Some((copy, stop))) = started else {
                return;
            };
            Self::watch_copy(this, copy, stop, cx).await;
        })
        .detach();
    }

    /// Sends a copy back each time it was saved.
    async fn watch_copy(
        this: gpui::WeakEntity<Self>,
        copy: PathBuf,
        stop: Arc<AtomicBool>,
        cx: &mut gpui::AsyncApp,
    ) {
        let mut sent = look(&copy);
        let mut last = sent;
        loop {
            cx.background_executor().timer(EVERY).await;
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let now = look(&copy);
            // Still for a moment, so a half-written one waits.
            let due = now.is_some() && now != sent && now == last;
            last = now;
            if !due {
                continue;
            }
            sent = now;
            let copy = copy.clone();
            if this
                .update(cx, |this, cx| this.send_copy(&copy, false, cx))
                .is_err()
            {
                return;
            }
        }
    }

    fn opened(&mut self, copy: &Path) -> Option<&mut Opened> {
        let files = self.pages.files.as_mut()?;
        files.opened.iter_mut().find(|o| o.copy == copy)
    }

    /// Puts a saved copy on the server. `over`: even over a change somebody
    /// else made there.
    fn send_copy(&mut self, copy: &Path, over: bool, cx: &mut Context<Self>) {
        let Some(opened) = self.opened(copy) else {
            return;
        };
        let Loc::Remote(sid) = opened.loc.clone() else {
            return;
        };
        let (loc, path, known) = (opened.loc.clone(), opened.path.clone(), opened.stamp);
        opened.note = Some((false, "Uploading…".into()));
        cx.notify();
        let core = bridge::core(cx);
        let copy = copy.to_path_buf();
        cx.spawn(async move |this, cx| {
            let (p, c) = (path.clone(), copy.clone());
            // Ok(None): it changed there in the meantime.
            let sent: Result<Option<Option<api::Stamp>>, String> = bridge::run(async move {
                let there = api::fm_stamp(&core, sid.clone(), p.clone()).await?;
                if !over && there.is_some() && there != known {
                    return Ok(None);
                }
                let (go, seen) = (Arc::default(), Default::default());
                let whole = Conflict::Overwrite;
                api::fm_upload(&core, sid.clone(), c, p.clone(), whole, go, seen).await?;
                api::fm_stamp(&core, sid, p).await.map(Some)
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let name = loc.name_of(&path);
                let Some(opened) = this.opened(&copy) else {
                    return;
                };
                match sent {
                    Ok(Some(stamp)) => {
                        opened.stamp = stamp;
                        opened.uploads += 1;
                        let now = chrono::Local::now().format("%H:%M:%S");
                        opened.note = Some((false, format!("Saved on the server at {now}")));
                        if let Some(dir) = loc.parent(&path) {
                            this.fm_refresh_where(&loc, &dir, cx);
                        }
                    }
                    Ok(None) => {
                        opened.note = Some((true, "Changed on the server too".into()));
                        this.confirm(
                            Confirm::new(
                                format!("Somebody else changed {name}"),
                                "It isn't the file you opened anymore. Put your version over theirs?",
                            )
                            .confirm_label("Use mine")
                            .danger(),
                            move |this, _, cx| this.send_copy(&copy, true, cx),
                            cx,
                        );
                    }
                    Err(err) => opened.note = Some((true, format!("Not uploaded: {err}"))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The files open in other programs, listed under the panes.
    pub(super) fn fm_render_opened(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let opened = &self.fm().opened;
        if opened.is_empty() {
            return None;
        }
        let t = cx.az().clone();
        let rows = opened.iter().enumerate().map(|(i, o)| {
            let failed = o.note.as_ref().is_some_and(|n| n.0);
            let note = match &o.note {
                Some((_, note)) => note.clone(),
                None => "Changes you save go back to the server".into(),
            };
            let copy = o.copy.clone();
            strip_row(
                if failed { t.danger } else { t.host_blue },
                format!(
                    "{} is open in your app · {}",
                    o.loc.name_of(&o.path),
                    self.fm_loc_label(&o.loc)
                ),
                note,
                failed,
                cx,
            )
            .when(failed, |d| {
                d.child(
                    button(("fm-opened-again", i))
                        .ghost()
                        .bar()
                        .label("Upload again")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.send_copy(&copy, false, cx)),
                        ),
                )
            })
            .child(
                button(("fm-opened-stop", i))
                    .ghost()
                    .bar()
                    .label("Done")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if i < this.fm().opened.len() {
                            this.fm_mut().opened.remove(i);
                        }
                        cx.notify();
                    })),
            )
        });
        let rows: Vec<_> = rows.collect();
        Some(strip(rows, cx))
    }
}

/// A name this computer can hold for a file of a server.
fn api_local_name(name: &str) -> String {
    azalea_core::sessions::transfer::local_name(name)
}

/// The strip under the panes for things that keep running.
pub(super) fn strip(rows: Vec<gpui::Div>, cx: &gpui::App) -> AnyElement {
    let t = cx.az();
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
        .children(rows)
        .into_any_element()
}

pub(super) fn strip_row(
    dot: gpui::Hsla,
    title: String,
    note: String,
    failed: bool,
    cx: &gpui::App,
) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py(px(5.))
        .text_xs_tw()
        .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
        .child(div().min_w_0().truncate().text_color(t.text).child(title))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(if failed { t.danger } else { t.text_muted })
                .child(note),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_not_opened() {
        assert!(is_program("Setup.EXE"));
        assert!(is_program("x.desktop"));
        assert!(!is_program("photo.psd"));
        assert!(!is_program("exe"));
    }
}
