//! Live folders: a folder on this computer whose changes go to the server as
//! they are saved. They keep going while other pages show, until stopped or
//! the server's tab closes.

use super::*;

use crate::api::LiveEvent;
use crate::ui::controls::button;

pub struct LiveFolder {
    pub sid: String,
    pub host: String,
    pub local: PathBuf,
    pub remote: String,
    pub uploaded: usize,
    /// "Uploaded index.html", or what went wrong.
    pub note: Option<(bool, String)>,
    pub cancel: Arc<AtomicBool>,
}

impl AppState {
    /// This computer's folder and the server's, when the panes show one each.
    fn live_pair(&self) -> Option<(String, PathBuf, String)> {
        let (l, r) = (&self.fm().left, &self.fm().right);
        let (here, there) = match (&l.loc, &r.loc) {
            (Loc::Local, Loc::Remote(_)) => (l, r),
            (Loc::Remote(_), Loc::Local) => (r, l),
            _ => return None,
        };
        let Loc::Remote(sid) = &there.loc else {
            return None;
        };
        (!here.path.is_empty() && !there.path.is_empty())
            .then(|| (sid.clone(), PathBuf::from(&here.path), there.path.clone()))
    }

    pub(super) fn live_ready(&self) -> bool {
        self.live_pair().is_some()
    }

    pub(super) fn live_on(&self) -> bool {
        self.live_pair().is_some_and(|(sid, local, remote)| {
            self.live_folders
                .iter()
                .any(|f| f.sid == sid && f.local == local && f.remote == remote)
        })
    }

    /// The button between the panes: starts, or stops the pair shown.
    pub(super) fn live_toggle(&mut self, cx: &mut Context<Self>) {
        let Some((sid, local, remote)) = self.live_pair() else {
            return;
        };
        if let Some(i) = self
            .live_folders
            .iter()
            .position(|f| f.sid == sid && f.local == local && f.remote == remote)
        {
            self.live_stop(i, cx);
            return;
        }
        let host = self.fm_loc_label(&Loc::Remote(sid.clone()));
        self.confirm(
            Confirm::new(
                "Upload changes as you save?",
                format!(
                    "From now on, files you save or add in {} go to {remote} on {host}, over what is there. Nothing is deleted on the server, and files that are already different stay until you change them.",
                    local.display()
                ),
            )
            .confirm_label("Start"),
            move |this, _, cx| {
                this.live_start(sid.clone(), host.clone(), local.clone(), remote.clone(), cx)
            },
            cx,
        );
    }

    fn live_start(
        &mut self,
        sid: String,
        host: String,
        local: PathBuf,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.live_folders.push(LiveFolder {
            sid: sid.clone(),
            host,
            local: local.clone(),
            remote: remote.clone(),
            uploaded: 0,
            note: None,
            cancel: cancel.clone(),
        });
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let core = bridge::core(cx);
        bridge::spawn_detached(api::live_folder_run(
            core,
            sid,
            local,
            remote,
            cancel.clone(),
            move |event| {
                let _ = tx.unbounded_send(event);
            },
        ));
        cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(event) = rx.next().await {
                let alive = this.update(cx, |this, cx| this.live_event(&cancel, event, cx));
                if alive.is_err() {
                    cancel.store(true, Ordering::SeqCst);
                    break;
                }
            }
        })
        .detach();
    }

    fn live_event(&mut self, id: &Arc<AtomicBool>, event: LiveEvent, cx: &mut Context<Self>) {
        let Some(i) = self
            .live_folders
            .iter()
            .position(|f| Arc::ptr_eq(&f.cancel, id))
        else {
            return;
        };
        let f = &mut self.live_folders[i];
        match event {
            LiveEvent::Uploading(path) => f.note = Some((false, format!("Uploading {path}…"))),
            LiveEvent::Uploaded(path) => {
                f.uploaded += 1;
                f.note = Some((false, format!("Uploaded {path}")));
                let sub = path.rfind('/').map(|at| &path[..at]);
                let (remote, local) = match sub {
                    Some(sub) => (api_join(&f.remote, sub), f.local.join(sub)),
                    None => (f.remote.clone(), f.local.clone()),
                };
                let loc = Loc::Remote(f.sid.clone());
                self.fm_refresh_where(&loc, &remote, cx);
                self.fm_refresh_where(&Loc::Local, &local.to_string_lossy(), cx);
                // A new folder shows up in the one above it.
                if let (Some(_), Some((above, _))) = (sub, remote.rsplit_once('/')) {
                    self.fm_refresh_where(&loc, above, cx);
                }
            }
            LiveEvent::Failed(path, why) => {
                f.note = Some((true, format!("{path} not uploaded, trying again: {why}")))
            }
            LiveEvent::Stopped(why) => {
                self.live_folders.remove(i);
                self.set_status(format!("Live folder stopped: {why}"), cx);
            }
        }
        cx.notify();
    }

    fn live_stop(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.live_folders.len() {
            let f = self.live_folders.remove(i);
            f.cancel.store(true, Ordering::SeqCst);
            self.set_status(
                format!(
                    "Changes in {} stay on this computer again",
                    f.local.display()
                ),
                cx,
            );
        }
        cx.notify();
    }

    /// The server's tab closed.
    pub fn live_stop_session(&mut self, sid: &str) {
        self.live_folders.retain(|f| {
            if f.sid == sid {
                f.cancel.store(true, Ordering::SeqCst);
            }
            f.sid != sid
        });
    }

    pub(super) fn live_render(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.live_folders.is_empty() {
            return None;
        }
        let t = cx.az().clone();
        let rows = self.live_folders.iter().enumerate().map(|(i, f)| {
            let failed = f.note.as_ref().is_some_and(|n| n.0);
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(6.))
                .text_xs_tw()
                .child(div().flex_none().size(px(8.)).rounded_full().bg(if failed {
                    t.danger
                } else {
                    t.host_green
                }))
                .child(div().min_w_0().truncate().text_color(t.text).child(format!(
                    "{} → {}:{}",
                    f.local.display(),
                    f.host,
                    f.remote
                )))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_color(if failed { t.danger } else { t.text_muted })
                        .child(match (&f.note, f.uploaded) {
                            (Some((_, note)), n) if n > 0 => format!("{note} · {n} in total"),
                            (Some((_, note)), _) => note.clone(),
                            (None, _) => "Waiting for changes".into(),
                        }),
                )
                .child(
                    button(("fm-live-stop", i))
                        .ghost()
                        .xs()
                        .label("Stop")
                        .on_click(cx.listener(move |this, _, _, cx| this.live_stop(i, cx))),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .border_t_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .children(rows.collect::<Vec<_>>())
                .into_any_element(),
        )
    }
}
