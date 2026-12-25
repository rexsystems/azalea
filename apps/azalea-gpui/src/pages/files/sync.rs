//! Making one folder like the other: looks first, shows what would change,
//! and copies only after a yes.

use super::conflicts::count;
use super::*;

use crate::api::{ChangeKind, Direction, SyncPlan};

pub struct SyncDialog {
    sid: String,
    local: String,
    remote: String,
    direction: Direction,
    skip_tools: bool,
    /// Also delete what only the other side has.
    delete: bool,
    /// Also copy over files that are newer over there.
    backwards: bool,
    /// Paths the user unticked.
    left_out: BTreeSet<String>,
    /// None while looking.
    plan: Option<Result<SyncPlan, String>>,
    asked: u64,
}

impl SyncDialog {
    fn items(&self) -> Vec<api::Item> {
        let Some(Ok(plan)) = &self.plan else {
            return Vec::new();
        };
        plan.changes
            .iter()
            .filter(|c| c.kind != ChangeKind::Backwards || self.backwards)
            .filter(|c| !self.left_out.contains(&c.path))
            .map(|c| c.item.clone())
            .collect()
    }

    /// What is only on the other side and goes away.
    fn extra(&self) -> Vec<&String> {
        match &self.plan {
            Some(Ok(plan)) if self.delete => {
                let ticked = |path: &&String| !self.left_out.contains(*path);
                plan.extra.iter().filter(ticked).collect()
            }
            _ => Vec::new(),
        }
    }
}

impl AppState {
    /// This computer's folder and the server's, when the panes show one each.
    pub(super) fn fm_pair(&self) -> Option<(String, String, String)> {
        let (l, r) = (&self.fm().left, &self.fm().right);
        let (here, there) = match (&l.loc, &r.loc) {
            (Loc::Local, Loc::Remote(_)) => (l, r),
            (Loc::Remote(_), Loc::Local) => (r, l),
            _ => return None,
        };
        let Loc::Remote(sid) = &there.loc else {
            return None;
        };
        (here.ready() && there.ready() && self.fm().two_panes)
            .then(|| (sid.clone(), here.path.clone(), there.path.clone()))
    }

    pub(super) fn fm_open_sync(&mut self, cx: &mut Context<Self>) {
        let Some((sid, local, remote)) = self.fm_pair() else {
            return self.fm_say(
                "Open the folder on this computer on one side and the server's on the other",
                cx,
            );
        };
        self.fm_mut().sync = Some(SyncDialog {
            sid,
            local,
            remote,
            direction: Direction::ToServer,
            skip_tools: true,
            delete: false,
            backwards: false,
            left_out: BTreeSet::new(),
            plan: None,
            asked: 0,
        });
        self.fm_plan_sync(cx);
    }

    fn fm_change_sync(&mut self, change: impl FnOnce(&mut SyncDialog), cx: &mut Context<Self>) {
        let Some(sync) = self.fm_mut().sync.as_mut() else {
            return;
        };
        let before = (sync.direction, sync.skip_tools);
        change(sync);
        if before != (sync.direction, sync.skip_tools) {
            self.fm_plan_sync(cx);
        }
        cx.notify();
    }

    fn fm_plan_sync(&mut self, cx: &mut Context<Self>) {
        let Some(sync) = self.fm_mut().sync.as_mut() else {
            return;
        };
        sync.plan = None;
        sync.left_out.clear();
        sync.asked += 1;
        let asked = sync.asked;
        let (sid, local, remote) = (sync.sid.clone(), sync.local.clone(), sync.remote.clone());
        let (direction, skip) = (sync.direction, sync.skip_tools);
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let plan = bridge::run(async move {
                let local = PathBuf::from(local);
                api::fm_sync_plan(&core, sid, local, remote, direction, skip).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                let sync = this.pages.files.as_mut().and_then(|f| f.sync.as_mut());
                if let Some(sync) = sync.filter(|s| s.asked == asked) {
                    sync.plan = Some(plan);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Enter in the dialog. Never deletes anything: that takes a click.
    pub(super) fn fm_accept_sync(&mut self, cx: &mut Context<Self>) {
        let ready = self.fm().sync.as_ref().is_some_and(|sync| {
            let planned = matches!(&sync.plan, Some(Ok(_)));
            planned && !sync.delete && !sync.items().is_empty()
        });
        if ready {
            self.fm_run_sync(cx);
        }
    }

    fn fm_run_sync(&mut self, cx: &mut Context<Self>) {
        let Some(sync) = self.fm_mut().sync.take() else {
            return;
        };
        let items = sync.items();
        let (loc, into) = match sync.direction {
            Direction::ToServer => (Loc::Remote(sync.sid.clone()), sync.remote.clone()),
            Direction::ToComputer => (Loc::Local, sync.local.clone()),
        };
        let extra = sync.extra();
        if !extra.is_empty() {
            let extra = extra.into_iter().map(|p| loc.join(&into, p)).collect();
            self.fm_put_away(loc, extra, false, cx);
        }
        if !items.is_empty() {
            let label = count(items.len(), "file");
            let kind = JobKind::Sync {
                sid: sync.sid,
                items: Arc::new(items),
                direction: sync.direction,
                into,
            };
            self.fm_queue(kind, label, Conflict::Overwrite, None, cx);
        }
        cx.notify();
    }

    pub(super) fn fm_render_sync(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sync = self.fm().sync.as_ref()?;
        let t = cx.az().clone();
        let server = self.fm_loc_label(&Loc::Remote(sync.sid.clone()));
        let way = |id: &'static str, title: String, detail: String, direction: Direction| {
            let on = sync.direction == direction;
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .rounded_lg_tw()
                .border_1()
                .border_color(if on { t.accent } else { t.border_subtle })
                .bg(if on { t.accent_muted } else { t.bg_card })
                .px_3()
                .py_2()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fm_change_sync(|s| s.direction = direction, cx)
                }))
                .child(div().text_sm_tw().medium().text_color(t.text).child(title))
                .child(
                    div()
                        .truncate()
                        .text_xs_tw()
                        .text_color(t.text_secondary)
                        .child(detail),
                )
        };
        let toggle = |id: &'static str, label: String, on: bool, set: fn(&mut SyncDialog, bool)| {
            let weak = cx.entity().downgrade();
            crate::ui::controls::checkbox(id, label, on).on_change(move |on, _, cx| {
                let _ = weak.update(cx, |this, cx| this.fm_change_sync(|s| set(s, on), cx));
            })
        };
        let items = sync.items();
        let deletes = sync.extra().len();
        let body: AnyElement = match &sync.plan {
            None => div()
                .flex()
                .items_center()
                .gap_2()
                .py_4()
                .text_sm_tw()
                .text_color(t.text_secondary)
                .child(icon(IconName::Loader2).size(15.).color(t.accent).spin())
                .child("Comparing the two folders…")
                .into_any_element(),
            Some(Err(err)) => div()
                .py_4()
                .text_sm_tw()
                .text_color(t.danger)
                .child(err.clone())
                .into_any_element(),
            Some(Ok(plan)) => {
                let of = |kind| plan.changes.iter().filter(|c| c.kind == kind).count();
                let (new, newer) = (of(ChangeKind::New), of(ChangeKind::Newer));
                let backwards = of(ChangeKind::Backwards);
                // With no color, nothing happens to it.
                let mut rows: Vec<(String, &'static str, Option<gpui::Hsla>)> = Vec::new();
                for change in &plan.changes {
                    let (word, color) = match change.kind {
                        ChangeKind::New => ("new", Some(t.host_green)),
                        ChangeKind::Newer => ("changed", Some(t.host_blue)),
                        ChangeKind::Backwards if sync.backwards => {
                            ("put back", Some(t.host_orange))
                        }
                        ChangeKind::Backwards => ("newer there, left alone", None),
                    };
                    rows.push((change.path.clone(), word, color));
                }
                for path in &plan.extra {
                    rows.push(match sync.delete {
                        true => (path.clone(), "deleted", Some(t.danger)),
                        false => (path.clone(), "only there, left alone", None),
                    });
                }
                let total = rows.len();
                let mut list = div()
                    .id("fm-sync-list")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle);
                for (i, (path, word, color)) in rows.into_iter().take(400).enumerate() {
                    let out = sync.left_out.contains(&path);
                    let tick = path.clone();
                    let goes = color.is_some() && !out;
                    list = list.child(
                        div()
                            .id(("fm-sync-row", i))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py(px(3.))
                            .text_xs_tw()
                            .when(color.is_some(), |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(t.bg_card_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.fm_change_sync(
                                            |s| {
                                                if !s.left_out.remove(&tick) {
                                                    s.left_out.insert(tick.clone());
                                                }
                                            },
                                            cx,
                                        )
                                    }))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .size(px(13.))
                                    .when(color.is_some(), |d| {
                                        d.rounded(px(3.)).border_1().border_color(t.text_muted)
                                    })
                                    .when(goes, |d| {
                                        d.border_color(t.accent)
                                            .child(icon(IconName::Tick).size(9.).color(t.accent))
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_color(if goes { t.text } else { t.text_muted })
                                    .child(path),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(color.filter(|_| goes).unwrap_or(t.text_muted))
                                    .child(if out { "left out" } else { word }),
                            ),
                    );
                }
                if total > 400 {
                    list = list.child(
                        div()
                            .px_3()
                            .py_1()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(format!("and {} more", total - 400)),
                    );
                }
                let mut parts = Vec::new();
                for (n, word) in [(new, "new"), (newer, "changed"), (plan.same, "the same")] {
                    if n > 0 {
                        parts.push(format!("{n} {word}"));
                    }
                }
                let summary = if parts.is_empty() {
                    "Nothing in this folder yet".to_string()
                } else {
                    parts.join(", ")
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm_tw()
                            .text_color(t.text_secondary)
                            .child(summary),
                    )
                    .when(total > 0, |d| d.child(list))
                    .when(backwards > 0, |d| {
                        d.child(toggle(
                            "fm-sync-back",
                            format!("Also copy over {}, newer there", count(backwards, "file")),
                            sync.backwards,
                            |s, on| s.backwards = on,
                        ))
                    })
                    .when(!plan.extra.is_empty(), |d| {
                        d.child(toggle(
                            "fm-sync-delete",
                            format!("Also delete {} only there", count(plan.extra.len(), "item")),
                            sync.delete,
                            |s, on| s.delete = on,
                        ))
                    })
                    .into_any_element()
            }
        };
        let go = match (items.len(), deletes) {
            (0, 0) => None,
            (0, n) => Some(format!("Delete {}", count(n, "item"))),
            (n, d) => {
                let verb = match sync.direction {
                    Direction::ToServer => "Upload",
                    Direction::ToComputer => "Download",
                };
                let mut label = format!("{verb} {}", count(n, "file"));
                if d > 0 {
                    label.push_str(&format!(", delete {d}"));
                }
                Some(label)
            }
        };
        let nothing = matches!(sync.plan, Some(Ok(_))) && go.is_none();
        let panel = crate::ui::overlay::dialog_panel(38., cx)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_base_tw()
                    .semibold()
                    .text_color(t.text)
                    .child("Make the two folders the same"),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(way(
                        "fm-sync-up",
                        format!("Bring {server} up to date"),
                        format!("{} → {}", sync.local, sync.remote),
                        Direction::ToServer,
                    ))
                    .child(way(
                        "fm-sync-down",
                        "Bring this computer up to date".into(),
                        format!("{} → {}", sync.remote, sync.local),
                        Direction::ToComputer,
                    )),
            )
            .child(toggle(
                "fm-sync-skip",
                "Leave out what tools make: .git, node_modules, caches".into(),
                sync.skip_tools,
                |s, on| s.skip_tools = on,
            ))
            .child(body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when(nothing, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .text_sm_tw()
                                .text_color(t.host_green)
                                .child("Nothing to do: they are the same."),
                        )
                    })
                    .child(
                        button("fm-sync-close")
                            .secondary()
                            .label(if nothing { "Close" } else { "Cancel" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.fm_mut().sync = None;
                                cx.notify();
                            })),
                    )
                    .when_some(go, |d, label| {
                        d.child(
                            button("fm-sync-go")
                                .variant(if deletes > 0 {
                                    crate::ui::controls::Variant::Danger
                                } else {
                                    crate::ui::controls::Variant::Primary
                                })
                                .label(label)
                                .on_click(cx.listener(|this, _, _, cx| this.fm_run_sync(cx))),
                        )
                    }),
            );
        let weak = cx.entity().downgrade();
        Some(crate::ui::overlay::backdrop(
            "fm-sync-backdrop",
            0.5,
            Some(Box::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.fm_mut().sync = None;
                    cx.notify();
                });
            })),
            panel,
        ))
    }
}
