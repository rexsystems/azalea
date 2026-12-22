//! The transfer queue, properties and preview panels.

use super::*;

impl AppState {
    pub(super) fn fm_render_queue(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let fm = self.fm();
        if fm.jobs.is_empty() {
            return None;
        }
        let open = fm.queue_open;
        let running = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .count();
        let queued = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Queued)
            .count();
        let failed = fm
            .jobs
            .iter()
            .filter(|j| matches!(j.status, JobStatus::Failed(_)))
            .count();
        let speed: f64 = fm
            .jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .map(|j| j.speed)
            .sum();
        let conflict = fm.conflict;
        let summary = if running + queued > 0 {
            format!(
                "{running} running{}{} · {}/s",
                if queued > 0 {
                    format!(", {queued} waiting")
                } else {
                    String::new()
                },
                if failed > 0 {
                    format!(", {failed} failed")
                } else {
                    String::new()
                },
                format_size(speed as u64)
            )
        } else if failed > 0 {
            format!("{failed} failed")
        } else {
            "All transfers done".to_string()
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(6.))
            .text_xs_tw()
            .child(
                div()
                    .id("fm-q-toggle")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .medium()
                    .text_color(t.text)
                    .hover(|s| s.opacity(0.8))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let o = !this.fm().queue_open;
                        this.fm_mut().queue_open = o;
                        cx.notify();
                    }))
                    .child(
                        icon(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ArrowUp
                        })
                        .size(12.),
                    )
                    .child(format!("Transfers · {summary}")),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("fm-q-conflict")
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(2.))
                    .bg(t.bg_card)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .tooltip(crate::ui::tooltip::text(
                        "What to do when a file already exists. Click to change.",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.fm_cycle_conflict(cx)))
                    .child(format!("If it exists: {}", conflict_label(conflict))),
            )
            .child(
                div()
                    .id("fm-q-clear")
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(2.))
                    .text_color(t.text_muted)
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.fm_mut()
                            .jobs
                            .retain(|j| matches!(j.status, JobStatus::Running | JobStatus::Queued));
                        cx.notify();
                    }))
                    .child("Clear finished"),
            );
        let mut list = div()
            .id("fm-q-list")
            .flex()
            .flex_col()
            .max_h(px(180.))
            .overflow_y_scroll();
        if open {
            for job in self.fm().jobs.iter().rev() {
                let p = job.progress.lock().clone();
                let frac = if p.total > 0 {
                    (p.done as f64 / p.total as f64).clamp(0., 1.)
                } else {
                    0.
                };
                let id = job.id;
                let (status, color) = match &job.status {
                    JobStatus::Queued => ("Waiting".to_string(), t.text_muted),
                    JobStatus::Running => {
                        let eta = if job.speed > 0. {
                            (p.total.saturating_sub(p.done)) as f64 / job.speed
                        } else {
                            f64::NAN
                        };
                        (
                            format!(
                                "{} of {}{} · {}/s · {}",
                                format_size(p.done),
                                format_size(p.total),
                                if p.files_total > 1 {
                                    format!(
                                        " · file {}/{}",
                                        (p.files_done + 1).min(p.files_total),
                                        p.files_total
                                    )
                                } else {
                                    String::new()
                                },
                                format_size(job.speed as u64),
                                format_eta(eta)
                            ),
                            t.text_secondary,
                        )
                    }
                    JobStatus::Done => {
                        let secs = job
                            .started
                            .zip(job.finished)
                            .map(|(a, b)| b.duration_since(a).as_secs_f64())
                            .unwrap_or(0.);
                        (
                            format!("Done · {} in {:.1}s", format_size(p.done), secs),
                            crate::theme::css("#4ade80"),
                        )
                    }
                    JobStatus::Failed(e) => (format!("Failed: {e}"), t.danger),
                    JobStatus::Cancelled => ("Cancelled".to_string(), t.text_muted),
                };
                let running = job.status == JobStatus::Running;
                let retry = matches!(job.status, JobStatus::Failed(_) | JobStatus::Cancelled);
                let cancel = job.cancel.clone();
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(12.))
                        .py(px(5.))
                        .border_t_1()
                        .border_color(t.border_subtle)
                        .text_xs_tw()
                        .child(
                            div()
                                .w(px(220.))
                                .flex_none()
                                .truncate()
                                .text_color(t.text)
                                .child(if running && !p.current.is_empty() && p.files_total > 1 {
                                    format!("{} — {}", job.label, p.current)
                                } else {
                                    job.label.clone()
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(160.))
                                .h(px(5.))
                                .rounded_full()
                                .bg(t.bg_card_hover)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui::relative(if job.status == JobStatus::Done {
                                            1.
                                        } else {
                                            frac as f32
                                        }))
                                        .bg(match job.status {
                                            JobStatus::Failed(_) => t.danger,
                                            JobStatus::Done => crate::theme::css("#4ade80"),
                                            _ => t.accent,
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(color)
                                .child(status),
                        )
                        .when(running || job.status == JobStatus::Queued, |d| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("fm-q-cancel-{id}")))
                                    .flex_none()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.text_color(t.danger))
                                    .tooltip(crate::ui::tooltip::text(
                                        "Cancel (a partial file can be resumed)",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cancel.store(true, Ordering::SeqCst);
                                        if let Some(j) =
                                            this.fm_mut().jobs.iter_mut().find(|j| j.id == id)
                                        {
                                            if j.status == JobStatus::Queued {
                                                j.status = JobStatus::Cancelled;
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child(icon(IconName::X).size(13.)),
                            )
                        })
                        .when(retry, |d| {
                            d.child(
                                div()
                                    .id(SharedString::from(format!("fm-q-retry-{id}")))
                                    .flex_none()
                                    .text_color(t.text_muted)
                                    .hover(move |s| s.text_color(t.text))
                                    .tooltip(crate::ui::tooltip::text(
                                        "Try again (resumes where it stopped)",
                                    ))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.fm_retry(id, cx)),
                                    )
                                    .child(icon(IconName::RefreshCw).size(13.)),
                            )
                        }),
                );
            }
        }
        Some(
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
                .child(header)
                .when(open, |d| d.child(list))
                .into_any_element(),
        )
    }

    pub(super) fn fm_render_props(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let props = self.fm().props.as_ref()?;
        let side = props.side;
        let pane = self.fm_pane(side);
        let remote = matches!(pane.loc, Loc::Remote(_));
        let entries = props.entries.clone();
        let (mode, recursive, busy) = (props.mode, props.recursive, props.busy);
        let size = props.size.clone();
        let any_dir = entries.iter().any(|e| e.is_dir);
        let title = if entries.len() == 1 {
            entries[0].name.clone()
        } else {
            format!("{} items", entries.len())
        };
        let path = if entries.len() == 1 {
            pane.join(&entries[0].name)
        } else {
            pane.path.clone()
        };
        let first = entries[0].clone();
        let files_size: u64 = entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();

        let info = |k: &'static str, v: String| {
            div()
                .flex()
                .gap(px(10.))
                .text_xs_tw()
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_color(t.text_muted)
                        .child(k),
                )
                .child(div().min_w_0().flex_1().text_color(t.text).child(v))
        };
        let mut grid = div().flex().flex_col().gap(px(4.));
        let labels = ["Owner", "Group", "Others"];
        for (row, shift) in [6u32, 3, 0].into_iter().enumerate() {
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(12.))
                .text_xs_tw()
                .child(div().w(px(60.)).text_color(t.text_muted).child(labels[row]));
            for (bit, name) in [(4u32, "Read"), (2, "Write"), (1, "Execute")] {
                let mask = bit << shift;
                let on = mode & mask != 0;
                line = line.child(
                    div()
                        .id(SharedString::from(format!("fm-perm-{shift}-{bit}")))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(p) = this.fm_mut().props.as_mut() {
                                p.mode ^= mask;
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(14.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(if on { t.accent } else { t.border_subtle })
                                .bg(if on {
                                    t.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(on, |d| {
                                    d.child(icon(IconName::Check).size(10.).color(t.accent_fg))
                                }),
                        )
                        .child(div().text_color(t.text).child(name)),
                );
            }
            grid = grid.child(line);
        }
        let presets = [
            (0o644, "644 file"),
            (0o755, "755 folder / script"),
            (0o600, "600 private"),
            (0o700, "700 private dir"),
        ];
        let mut preset_row = div().flex().flex_wrap().gap(px(6.));
        for (m, label) in presets {
            preset_row = preset_row.child(
                div()
                    .id(SharedString::from(format!("fm-preset-{m:o}")))
                    .rounded_md_tw()
                    .px(px(8.))
                    .py(px(3.))
                    .text_xs_tw()
                    .bg(if mode == m { t.accent_muted } else { t.bg_card })
                    .text_color(if mode == m {
                        t.accent
                    } else {
                        t.text_secondary
                    })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = this.fm_mut().props.as_mut() {
                            p.mode = m;
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let size_line = match &size {
            None if any_dir => "—".to_string(),
            None => format_size(files_size),
            Some(Ok(n)) => format_size(*n),
            Some(Err(e)) => e.clone(),
        };
        let can_chmod = remote || cfg!(unix);
        let panel = crate::ui::overlay::dialog_panel(30., cx)
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_base()
                    .medium()
                    .text_color(t.text)
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(info("Location", path))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(info("Size", size_line))
                            .when(any_dir && size.is_none(), |d| {
                                d.child(
                                    div()
                                        .id("fm-props-size")
                                        .text_xs_tw()
                                        .text_color(t.accent)
                                        .hover(|s| s.opacity(0.8))
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.fm_props_size(cx)),
                                        )
                                        .child("Calculate"),
                                )
                            }),
                    )
                    .when(entries.len() == 1, |d| {
                        d.child(info("Modified", format_time(first.mtime)))
                    })
                    .when_some(
                        first.owner.clone().filter(|_| entries.len() == 1),
                        |d, o| d.child(info("Owner (uid:gid)", o)),
                    ),
            )
            .when(can_chmod, |d| {
                d.child(
                    div()
                        .text_xs_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child(format!(
                            "Permissions  ·  {:o}  ·  {}",
                            mode,
                            mode_string(mode, first.is_dir)
                        )),
                )
                .child(grid)
                .child(preset_row)
                .when(any_dir, |d| {
                    d.child(
                        crate::ui::controls::checkbox(
                            "fm-props-rec",
                            "Apply to everything inside",
                            recursive,
                        )
                        .description(
                            "Folders get these bits; files inside get them without execute.",
                        )
                        .on_change({
                            let weak = cx.entity().downgrade();
                            move |on, _, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    if let Some(p) = this.fm_mut().props.as_mut() {
                                        p.recursive = on;
                                    }
                                    cx.notify();
                                });
                            }
                        }),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        crate::ui::controls::button("fm-props-close")
                            .ghost()
                            .sm()
                            .label("Close")
                            .on_click({
                                let weak = cx.entity().downgrade();
                                move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.fm_mut().props = None;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .when(can_chmod, |d| {
                        d.child(
                            crate::ui::controls::button("fm-props-apply")
                                .primary()
                                .sm()
                                .disabled(busy)
                                .label(if busy {
                                    "Applying…"
                                } else {
                                    "Apply permissions"
                                })
                                .on_click({
                                    let weak = cx.entity().downgrade();
                                    move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| this.fm_props_apply(cx));
                                    }
                                }),
                        )
                    }),
            );
        Some(
            div()
                .id("fm-props-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.35))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.fm_mut().props = None;
                        cx.notify();
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }

    pub(super) fn fm_render_preview(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.az().clone();
        let pv = self.fm().preview.as_ref()?;
        let (name, dirty, saving, truncated) = (pv.name.clone(), pv.dirty, pv.saving, pv.truncated);
        let editor = pv.editor.clone();
        let body: AnyElement = match &pv.kind {
            PreviewKind::Loading => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Loading…")
                .into_any_element(),
            PreviewKind::Error(e) => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.danger)
                .child(e.clone())
                .into_any_element(),
            PreviewKind::Binary(size) => div()
                .p(px(14.))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(format!(
                    "No preview for this kind of file ({}). Copy it to the other side to open it.",
                    format_size(*size)
                ))
                .into_any_element(),
            PreviewKind::Image(img) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p(px(10.))
                .child(
                    gpui::img(img.clone())
                        .max_w_full()
                        .max_h_full()
                        .object_fit(gpui::ObjectFit::Contain),
                )
                .into_any_element(),
            PreviewKind::Text(text) => match &editor {
                Some(ed) => div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p(px(6.))
                    .child(
                        Textarea::new(ed)
                            .h_full()
                            .font_family("monospace")
                            .text_xs_tw(),
                    )
                    .into_any_element(),
                None => div()
                    .id("fm-pv-text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(10.))
                    .font_family("monospace")
                    .text_xs_tw()
                    .text_color(t.text)
                    .child(text.chars().take(200_000).collect::<String>())
                    .into_any_element(),
            },
        };
        Some(
            div()
                .flex()
                .flex_col()
                .w(px(420.))
                .flex_none()
                .min_h_0()
                .rounded_lg_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .child(name),
                        )
                        .when(truncated, |d| {
                            d.child(
                                div()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child("first part only"),
                            )
                        })
                        .when(editor.is_some(), |d| {
                            d.child(
                                crate::ui::controls::button("fm-pv-save")
                                    .primary()
                                    .xs()
                                    .disabled(!dirty || saving)
                                    .label(if saving { "Saving…" } else { "Save" })
                                    .on_click({
                                        let weak = cx.entity().downgrade();
                                        move |_, _, cx| {
                                            let _ = weak
                                                .update(cx, |this, cx| this.fm_save_preview(cx));
                                        }
                                    }),
                            )
                        })
                        .child(self.fm_icon_btn(
                            "fm-pv-close",
                            IconName::X,
                            "Close (Esc)",
                            true,
                            cx,
                            |this, _, _, cx| {
                                this.fm_mut().preview = None;
                                cx.notify();
                            },
                        )),
                )
                .child(body)
                .into_any_element(),
        )
    }
}
