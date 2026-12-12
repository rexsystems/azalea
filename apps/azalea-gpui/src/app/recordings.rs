//! Session recordings: the record toggle on the terminal toolbar, the list of
//! saved recordings and a player that replays an asciicast file into a
//! read-only terminal.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::{div, prelude::*, px, relative, AnyElement, Context, Entity, IntoElement, Window};

use crate::api::{self, RecordingInfo};
use crate::app::AppState;
use crate::bridge;
use crate::terminal::TerminalView;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::{backdrop, dialog_panel};
use crate::ui::style::{r, Tw};

/// A pause longer than this plays as this long, like asciinema's idle limit.
const IDLE_LIMIT: f64 = 2.0;
const SPEEDS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];
const TICK: Duration = Duration::from_millis(33);

#[derive(Default)]
pub struct RecordingsUi {
    /// Sessions being recorded now, from `recording-status`.
    pub active: HashSet<String>,
    pub list_open: bool,
    list: Vec<RecordingInfo>,
    list_error: Option<String>,
    player: Option<Player>,
    next_player: u64,
}

enum Step {
    Output(String),
    Resize(usize, usize),
}

struct Player {
    id: String,
    title: String,
    cols: usize,
    rows: usize,
    /// Event times with long pauses shortened.
    steps: Vec<(f64, Step)>,
    duration: f64,
    next: usize,
    /// Seconds of the recording shown so far.
    position: f64,
    playing: bool,
    speed: usize,
    resumed_at: Option<Instant>,
    resumed_from: f64,
    generation: u64,
    view: Entity<TerminalView>,
}

fn parse_size(data: &str) -> Option<(usize, usize)> {
    let (c, r) = data.split_once('x')?;
    Some((c.trim().parse().ok()?, r.trim().parse().ok()?))
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.0} KB", bytes as f64 / (1u64 << 10) as f64)
    } else {
        format!("{bytes} B")
    }
}

fn date_label(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

impl AppState {
    pub fn on_recording_status(&mut self, p: &serde_json::Value, cx: &mut Context<Self>) {
        let Some(id) = p["session_id"].as_str() else {
            return;
        };
        let ui = &mut self.pages.recordings;
        if p["recording"].as_bool().unwrap_or(false) {
            ui.active.insert(id.to_string());
        } else if ui.active.remove(id) {
            let name = p["path"]
                .as_str()
                .and_then(|p| std::path::Path::new(p).file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.set_status(format!("Recording saved: {name}"), cx);
        }
        if self.pages.recordings.list_open {
            self.recordings_reload(cx);
        }
        cx.notify();
    }

    pub fn is_tab_recording(&self, id: &str) -> bool {
        self.pages.recordings.active.contains(id)
    }

    /// The toolbar's record button for the active tab.
    pub fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().cloned() else {
            return;
        };
        let core = bridge::core(cx);
        if api::is_recording(&tab.id) {
            api::stop_recording(&core, &tab.id);
            return;
        }
        let (cols, rows) = crate::terminal::shared(&tab.id)
            .map(|s| {
                use alacritty_terminal::grid::Dimensions;
                let term = s.term.lock();
                (term.columns() as u32, term.screen_lines() as u32)
            })
            .unwrap_or((80, 24));
        match api::start_recording(&core, &tab.id, &tab.title, cols, rows) {
            Ok(_) => self.set_status(format!("Recording {}", tab.title), cx),
            Err(err) => self.set_status(format!("Could not start recording: {err}"), cx),
        }
    }

    pub fn open_recordings(&mut self, cx: &mut Context<Self>) {
        self.pages.recordings.list_open = true;
        self.recordings_reload(cx);
        cx.notify();
    }

    fn recordings_reload(&mut self, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        let ui = &mut self.pages.recordings;
        match api::list_recordings(&core) {
            Ok(list) => {
                ui.list = list;
                ui.list_error = None;
            }
            Err(err) => ui.list_error = Some(err),
        }
    }

    fn recordings_delete(&mut self, path: String, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        if let Err(err) = api::delete_recording(&core, &path) {
            self.set_status(err, cx);
        }
        self.recordings_reload(cx);
        cx.notify();
    }

    fn recordings_open_folder(&mut self, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        let Ok(dir) = api::recordings_dir(&core) else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        if let Err(err) = core.opener().open_path(&dir, None) {
            self.set_status(err.0, cx);
        }
    }

    // ---------- player ----------

    fn player_open(&mut self, info: RecordingInfo, cx: &mut Context<Self>) {
        let cast = match api::load_recording(&info.path) {
            Ok(cast) => cast,
            Err(err) => {
                self.set_status(format!("Could not open recording: {err}"), cx);
                return;
            }
        };
        self.player_close();
        let mut steps = Vec::with_capacity(cast.events.len());
        let (mut last, mut at) = (0.0f64, 0.0f64);
        for ev in cast.events {
            at += (ev.time - last).clamp(0., IDLE_LIMIT);
            last = ev.time.max(last);
            let step = match ev.kind.as_str() {
                "o" => Step::Output(ev.data),
                "r" => match parse_size(&ev.data) {
                    Some((c, r)) => Step::Resize(c, r),
                    None => continue,
                },
                _ => continue,
            };
            steps.push((at, step));
        }
        let cols = cast.header.width.max(2) as usize;
        let rows = cast.header.height.max(1) as usize;
        let ui = &mut self.pages.recordings;
        ui.next_player += 1;
        let id = format!("{}{}", crate::terminal::REPLAY_PREFIX, ui.next_player);
        let view = crate::terminal::mount_replay(&id, cols, rows, cx);
        let title = cast
            .header
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(info.title);
        ui.player = Some(Player {
            id,
            title,
            cols,
            rows,
            duration: steps.last().map(|s| s.0).unwrap_or(0.),
            steps,
            next: 0,
            position: 0.,
            playing: false,
            speed: 0,
            resumed_at: None,
            resumed_from: 0.,
            generation: 0,
            view,
        });
        self.player_play(cx);
    }

    fn player_close(&mut self) {
        if let Some(player) = self.pages.recordings.player.take() {
            crate::terminal::unmount_replay(&player.id);
        }
    }

    fn player_play(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.pages.recordings.player.as_mut() else {
            return;
        };
        if player.next >= player.steps.len() {
            // At the end: start over.
            crate::terminal::reset_replay(&player.id, player.cols, player.rows);
            player.next = 0;
            player.position = 0.;
        }
        player.playing = true;
        player.resumed_at = Some(Instant::now());
        player.resumed_from = player.position;
        player.generation += 1;
        let generation = player.generation;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            let go_on = this
                .update(cx, |this, cx| this.player_tick(generation, cx))
                .unwrap_or(false);
            if !go_on {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn player_pause(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.pages.recordings.player.as_mut() {
            player.playing = false;
            player.resumed_at = None;
            player.generation += 1;
        }
        cx.notify();
    }

    fn player_restart(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.pages.recordings.player.as_mut() {
            crate::terminal::reset_replay(&player.id, player.cols, player.rows);
            player.next = 0;
            player.position = 0.;
            player.resumed_from = 0.;
            player.resumed_at = player.playing.then(Instant::now);
            let view = player.view.clone();
            view.update(cx, |v, cx| v.on_output(cx));
        }
        cx.notify();
    }

    fn player_speed(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = self.pages.recordings.player.as_mut() {
            if player.playing {
                player.resumed_from = player.position;
                player.resumed_at = Some(Instant::now());
            }
            player.speed = (player.speed + 1) % SPEEDS.len();
        }
        cx.notify();
    }

    /// Feeds every event due by now. Returns false when the loop should stop.
    fn player_tick(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        let Some(player) = self.pages.recordings.player.as_mut() else {
            return false;
        };
        if !player.playing || player.generation != generation {
            return false;
        }
        let elapsed = player
            .resumed_at
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.);
        player.position =
            (player.resumed_from + elapsed * SPEEDS[player.speed]).min(player.duration);
        let mut out = String::new();
        while let Some((at, step)) = player.steps.get(player.next) {
            if *at > player.position {
                break;
            }
            match step {
                Step::Output(data) => out.push_str(data),
                Step::Resize(c, r) => {
                    if !out.is_empty() {
                        crate::terminal::feed_replay(&player.id, out.as_bytes());
                        out.clear();
                    }
                    crate::terminal::resize_replay(&player.id, *c, *r);
                }
            }
            player.next += 1;
        }
        if !out.is_empty() {
            crate::terminal::feed_replay(&player.id, out.as_bytes());
        }
        let done = player.next >= player.steps.len();
        if done {
            player.playing = false;
            player.position = player.duration;
        }
        let view = player.view.clone();
        view.update(cx, |v, cx| v.on_output(cx));
        cx.notify();
        !done
    }

    // ---------- views ----------

    pub fn render_recordings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if self.pages.recordings.list_open && self.pages.recordings.player.is_none() {
            out.push(self.render_recordings_list(window, cx));
        }
        if self.pages.recordings.player.is_some() {
            out.push(self.render_player(cx));
        }
        out
    }

    fn render_recordings_list(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let ui = &self.pages.recordings;
        let mut rows = div()
            .id("recordings-list")
            .mt_3()
            .flex()
            .flex_col()
            .gap(r(0.25))
            .max_h(r(24.))
            .overflow_y_scroll();
        if let Some(err) = &ui.list_error {
            rows = rows.child(div().text_sm_tw().text_color(t.danger).child(err.clone()));
        } else if ui.list.is_empty() {
            rows = rows.child(
                div()
                    .py_4()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child("No recordings yet. Use the record button on a terminal, or turn on \"Record sessions\" for a host."),
            );
        }
        for info in ui.list.clone() {
            let key = info.file_name.clone();
            let (play_info, del_path) = (info.clone(), info.path.clone());
            let meta = format!(
                "{} · {} · {}{}",
                date_label(info.created_at),
                clock(info.duration_secs),
                size_label(info.size),
                if info.active { " · recording now" } else { "" }
            );
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md_tw()
                    .px_2()
                    .py(r(0.375))
                    .hover(move |s| s.bg(t.bg_card_hover))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(info.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs_tw()
                                    .text_color(if info.active { t.danger } else { t.text_muted })
                                    .child(meta),
                            ),
                    )
                    .child(
                        button(gpui::ElementId::Name(format!("rec-play-{key}").into()))
                            .secondary()
                            .sm()
                            .icon(IconName::Play, 14.)
                            .label("Play")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.player_open(play_info.clone(), cx)
                            })),
                    )
                    .when(!info.active, |d| {
                        d.child(
                            div()
                                .id(gpui::ElementId::Name(format!("rec-del-{key}").into()))
                                .rounded(r(0.25))
                                .p_1()
                                .cursor_pointer()
                                .text_color(t.danger)
                                .tooltip(crate::ui::tooltip::text("Delete"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let path = del_path.clone();
                                    this.pending_confirm =
                                        Some(crate::app::state::PendingConfirm {
                                            confirm: crate::ui::overlay::Confirm::new(
                                                "Delete recording?",
                                                "The file is removed from this computer.",
                                            )
                                            .confirm_label("Delete")
                                            .danger(),
                                            on_confirm: Box::new(move |this, _, cx| {
                                                this.recordings_delete(path.clone(), cx)
                                            }),
                                        });
                                    cx.notify();
                                }))
                                .child(icon(IconName::Trash2).size(14.)),
                        )
                    }),
            );
        }
        let panel = dialog_panel(36., cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base_tw()
                            .semibold()
                            .text_color(t.text)
                            .child("Session recordings"),
                    )
                    .child(
                        div()
                            .id("recordings-close")
                            .p_1()
                            .rounded(r(0.25))
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pages.recordings.list_open = false;
                                cx.notify();
                            }))
                            .child(icon(IconName::X).size(15.)),
                    ),
            )
            .child(
                div()
                    .mt_1()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child("Asciicast files, playable here or with asciinema."),
            )
            .child(rows)
            .child(
                div().mt_4().flex().justify_end().child(
                    button("recordings-folder")
                        .secondary()
                        .sm()
                        .icon(IconName::Folder, 14.)
                        .label("Open folder")
                        .on_click(cx.listener(|this, _, _, cx| this.recordings_open_folder(cx))),
                ),
            );
        let weak = cx.entity().downgrade();
        backdrop(
            "recordings-backdrop",
            0.5,
            Some(Box::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.pages.recordings.list_open = false;
                    cx.notify();
                });
            })),
            panel,
        )
    }

    fn render_player(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let Some(p) = self.pages.recordings.player.as_ref() else {
            return div().into_any_element();
        };
        let progress = if p.duration > 0. {
            (p.position / p.duration) as f32
        } else {
            1.
        };
        let playing = p.playing;
        let speed = SPEEDS[p.speed];
        let time = format!("{} / {}", clock(p.position), clock(p.duration));
        let close = |this: &mut AppState, cx: &mut Context<AppState>| {
            this.player_close();
            cx.notify();
        };
        let panel = div()
            .id("player-panel")
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(relative(0.94))
            .h(relative(0.9))
            .flex()
            .flex_col()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border)
            .bg(t.bg_panel)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(icon(IconName::Play).size(14.))
                            .child(
                                div()
                                    .truncate()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(p.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(format!("{}×{}", p.cols, p.rows)),
                            ),
                    )
                    .child(
                        div()
                            .id("player-close")
                            .p_1()
                            .rounded(r(0.25))
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .tooltip(crate::ui::tooltip::text("Close"))
                            .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                            .child(icon(IconName::X).size(15.)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .p_2()
                    .child(p.view.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .child(
                        div()
                            .id("player-toggle")
                            .p_1()
                            .rounded(r(0.25))
                            .cursor_pointer()
                            .text_color(t.accent)
                            .tooltip(crate::ui::tooltip::text(if playing {
                                "Pause"
                            } else {
                                "Play"
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if playing {
                                    this.player_pause(cx)
                                } else {
                                    this.player_play(cx)
                                }
                            }))
                            .child(
                                icon(if playing {
                                    IconName::Pause
                                } else {
                                    IconName::Play
                                })
                                .size(16.),
                            ),
                    )
                    .child(
                        div()
                            .id("player-restart")
                            .p_1()
                            .rounded(r(0.25))
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .tooltip(crate::ui::tooltip::text("Restart"))
                            .on_click(cx.listener(|this, _, _, cx| this.player_restart(cx)))
                            .child(icon(IconName::RefreshCw).size(15.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded_full()
                            .bg(t.border_subtle)
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(t.accent)
                                    .w(relative(progress.clamp(0., 1.))),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mono()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(time),
                    )
                    .child(
                        div()
                            .id("player-speed")
                            .flex_none()
                            .rounded_md_tw()
                            .border_1()
                            .border_color(t.border_subtle)
                            .px_2()
                            .text_xs_tw()
                            .medium()
                            .cursor_pointer()
                            .text_color(t.text)
                            .tooltip(crate::ui::tooltip::text("Playback speed"))
                            .on_click(cx.listener(|this, _, _, cx| this.player_speed(cx)))
                            .child(format!("{speed}×")),
                    ),
            );
        let weak = cx.entity().downgrade();
        backdrop(
            "player-backdrop",
            0.6,
            Some(Box::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.player_close();
                    cx.notify();
                });
            })),
            panel,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_well() {
        assert_eq!(clock(0.4), "0:00");
        assert_eq!(clock(75.), "1:15");
        assert_eq!(clock(3725.), "1:02:05");
        assert_eq!(size_label(512), "512 B");
        assert_eq!(size_label(4096), "4 KB");
        assert_eq!(parse_size("120x40"), Some((120, 40)));
        assert_eq!(parse_size("bad"), None);
    }
}
