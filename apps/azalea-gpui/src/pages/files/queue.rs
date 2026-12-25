//! The transfers under the panes: how far they are, stop, try again, show.

use super::conflicts::count;
use super::*;

/// "3 min left" and the like; empty when nobody can tell.
fn time_left(bytes: u64, speed: f64) -> String {
    if speed < 1. || bytes == 0 {
        return String::new();
    }
    let secs = (bytes as f64 / speed).ceil() as u64;
    match secs {
        0..=59 => format!("{secs} s left"),
        60..=3599 => format!("{} min left", secs.div_ceil(60)),
        _ => format!("{} h {:02} min left", secs / 3600, (secs % 3600) / 60),
    }
}

impl Job {
    fn fraction(&self, p: &TransferProgress) -> f32 {
        match self.status {
            JobStatus::Done => 1.,
            _ if p.total > 0 => (p.done as f64 / p.total as f64).clamp(0., 1.) as f32,
            _ => 0.,
        }
    }

    /// What it is doing, in words.
    fn state(&self, p: &TransferProgress) -> String {
        match &self.status {
            JobStatus::Queued => "Waiting for the others".into(),
            JobStatus::Cancelled => "Stopped".into(),
            JobStatus::Failed(why) => why.clone(),
            JobStatus::Done => {
                let took = self.started.zip(self.finished);
                let secs = took.map_or(0., |(a, b)| b.duration_since(a).as_secs_f64());
                match (p.done, p.files_total) {
                    (0, _) => "Done".into(),
                    (n, files) if files > 1 => {
                        let files = count(files as usize, "file");
                        format!("{files}, {} in {secs:.1} s", format_size(n))
                    }
                    (n, _) => format!("{} in {secs:.1} s", format_size(n)),
                }
            }
            JobStatus::Running if p.current == "Reconnecting…" => {
                "The connection dropped. Reconnecting, then it goes on where it was…".into()
            }
            JobStatus::Running if p.total == 0 => "Looking at what to copy…".into(),
            JobStatus::Running => {
                let mut parts = vec![format!(
                    "{} of {}",
                    format_size(p.done),
                    format_size(p.total)
                )];
                if p.files_total > 1 {
                    parts.push(format!("file {} of {}", p.files_done + 1, p.files_total));
                }
                parts.push(format!("{}/s", format_size(self.speed as u64)));
                parts.push(time_left(p.total.saturating_sub(p.done), self.speed));
                parts.retain(|part| !part.is_empty());
                parts.join(" · ")
            }
        }
    }
}

impl AppState {
    fn fm_stop_job(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.fm_mut().jobs.iter_mut().find(|j| j.id == id) {
            job.cancel.store(true, Ordering::SeqCst);
            if job.status == JobStatus::Queued {
                job.status = JobStatus::Cancelled;
            }
        }
        cx.notify();
    }

    pub(super) fn fm_render_queue(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let fm = self.fm();
        let of = |status: fn(&JobStatus) -> bool| fm.jobs.iter().filter(move |j| status(&j.status));
        let active = of(|s| matches!(s, JobStatus::Queued | JobStatus::Running)).count();
        let failed = of(|s| matches!(s, JobStatus::Failed(_))).count();
        // The editor needs the room: there, only what still runs.
        if fm.jobs.is_empty() || (active == 0 && fm.docs.visible()) {
            return None;
        }
        let t = cx.az().clone();
        let open = fm.queue_open && !fm.docs.visible();
        let running = || of(|s| matches!(s, JobStatus::Running));
        let speed: f64 = running().map(|j| j.speed).sum();
        let left: u64 = running()
            .map(|j| {
                let p = j.progress.lock();
                p.total.saturating_sub(p.done)
            })
            .sum();
        let summary = if active > 0 {
            let mut parts = vec![count(active, "transfer")];
            if speed >= 1. {
                parts.push(format!("{}/s", format_size(speed as u64)));
            }
            let eta = time_left(left, speed);
            if !eta.is_empty() {
                parts.push(eta);
            }
            parts.join(" · ")
        } else if failed > 0 {
            format!("{failed} didn't work out")
        } else {
            "All transfers are done".into()
        };
        let header =
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(5.))
                .text_xs_tw()
                .child(
                    div()
                        .id("fm-q-toggle")
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .medium()
                        .cursor_pointer()
                        .text_color(if failed > 0 && active == 0 {
                            t.danger
                        } else {
                            t.text
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let open = !this.fm().queue_open;
                            this.fm_mut().queue_open = open;
                            cx.notify();
                        }))
                        .child(
                            icon(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronUp
                            })
                            .size(12.),
                        )
                        .child(div().truncate().child(summary)),
                )
                .when(active > 1, |d| {
                    d.child(
                        button("fm-q-stop")
                            .ghost()
                            .bar()
                            .label("Stop all")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let ids: Vec<u64> = this.fm().jobs.iter().map(|j| j.id).collect();
                                for id in ids {
                                    this.fm_stop_job(id, cx);
                                }
                            })),
                    )
                })
                .when(active < fm.jobs.len(), |d| {
                    d.child(button("fm-q-clear").ghost().bar().label("Clear").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.fm_mut().jobs.retain(|j| {
                                matches!(j.status, JobStatus::Running | JobStatus::Queued)
                            });
                            cx.notify();
                        }),
                    ))
                });
        let mut list = div()
            .id("fm-q-list")
            .flex()
            .flex_col()
            .max_h(px(190.))
            .overflow_y_scroll();
        if open {
            for job in fm.jobs.iter().rev() {
                list = list.child(self.fm_render_job(job, cx));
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

    fn fm_render_job(&self, job: &Job, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let p = job.progress.lock().clone();
        let id = job.id;
        let (loc, path) = job.kind.target();
        let sync = matches!(job.kind, JobKind::Sync { .. });
        let dir = if sync {
            path
        } else {
            loc.parent(&path).unwrap_or(path)
        };
        let glyph = match (&job.kind, &loc) {
            (JobKind::RemoteCopy { .. } | JobKind::LocalCopy { .. }, _) => IconName::Copy,
            (_, Loc::Local) => IconName::Download,
            _ => IconName::Upload,
        };
        let color = match job.status {
            JobStatus::Failed(_) => t.danger,
            JobStatus::Done => t.host_green,
            JobStatus::Cancelled => t.text_muted,
            _ => t.accent,
        };
        let failed = matches!(job.status, JobStatus::Failed(_));
        let busy = matches!(job.status, JobStatus::Queued | JobStatus::Running);
        let act = |id: String, name: IconName, tip: &'static str| {
            div()
                .id(SharedString::from(id))
                .flex_none()
                .rounded_md_tw()
                .p(px(2.))
                .cursor_pointer()
                .text_color(t.text_muted)
                .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                .tooltip(crate::ui::tooltip::text(tip))
                .child(icon(name).size(13.))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(5.))
            .border_t_1()
            .border_color(t.border_subtle)
            .text_xs_tw()
            .child(icon(glyph).size(13.).color(color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(320.))
                                    .truncate()
                                    .text_color(t.text)
                                    .child(job.label.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text_muted)
                                    .child(format!("to {dir} on {}", self.fm_loc_label(&loc))),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_color(if failed { t.danger } else { t.text_secondary })
                            .child(job.state(&p)),
                    ),
            )
            .when(busy, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(150.))
                        .h(px(5.))
                        .rounded_full()
                        .bg(t.bg_card_hover)
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(gpui::relative(job.fraction(&p)))
                                .bg(color),
                        ),
                )
                .child(
                    act(
                        format!("fm-q-cancel-{id}"),
                        IconName::X,
                        "Stop (it can go on later from where it is)",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.fm_stop_job(id, cx))),
                )
            })
            .when(job.status == JobStatus::Done, |d| {
                d.child(
                    act(
                        format!("fm-q-show-{id}"),
                        IconName::Folder,
                        "Show it in its folder",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.fm_show_job(id, cx))),
                )
            })
            .when(failed || job.status == JobStatus::Cancelled, |d| {
                d.child(
                    act(
                        format!("fm-q-retry-{id}"),
                        IconName::RefreshCw,
                        "Try again, from where it stopped",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.fm_retry(id, cx))),
                )
            })
            .into_any_element()
    }

    /// What was just done, with a way to undo it.
    pub(super) fn fm_render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.fm().notice.as_ref()?;
        let t = cx.az().clone();
        let action = notice.action.clone();
        Some(
            div()
                .absolute()
                .bottom(px(16.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("fm-notice")
                        .occlude()
                        .flex()
                        .items_center()
                        .gap_3()
                        .max_w(px(640.))
                        .pl_4()
                        .pr_2()
                        .py_2()
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(t.border)
                        .bg(t.bg_panel)
                        .shadow(crate::ui::overlay::shadow_xl(cx))
                        .text_sm_tw()
                        .text_color(t.text)
                        .child(div().min_w_0().child(notice.text.clone()))
                        .when_some(action, |d, (label, act)| {
                            d.child(
                                button("fm-notice-act")
                                    .primary()
                                    .bar()
                                    .label(label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        act(this, window, cx)
                                    })),
                            )
                        })
                        .child(self.fm_icon_btn(
                            "fm-notice-close",
                            IconName::X,
                            "Close",
                            true,
                            cx,
                            |this, _, _, cx| {
                                this.fm_mut().notice = None;
                                cx.notify();
                            },
                        )),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_in_words() {
        assert_eq!(time_left(1000, 100.), "10 s left");
        assert_eq!(time_left(100_000, 1000.), "2 min left");
        assert_eq!(time_left(36_600_000, 10_000.), "1 h 01 min left");
        assert_eq!(time_left(1000, 0.), "");
        assert_eq!(time_left(0, 100.), "");
    }
}
