//! "Logs": pick a service, a file or a container and watch what it writes,
//! with errors in red, a filter, and the older lines above.

use std::rc::Rc;

use gpui::{list, Entity, FollowMode, ListAlignment, ListState};
use gpui_component::input::InputState;

use super::*;
use crate::api::{LogEvent, LogLevel, LogLine, LogSource, LogSources};
use crate::components::context_menu::{item, MenuSection};
use crate::ui::controls::button;
use crate::ui::field::{set_value, text_field, value};

/// Lines asked for at the start, and kept at most.
const FIRST: usize = 500;
const KEPT: usize = 5000;

/// Which lines: the ones of the "Logs" tab, or a game's console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum View {
    Tab,
    Game,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Show {
    #[default]
    All,
    Warnings,
    Errors,
}

impl Show {
    fn has(self, level: LogLevel) -> bool {
        match self {
            Show::All => true,
            Show::Warnings => matches!(level, LogLevel::Warning | LogLevel::Error),
            Show::Errors => level == LogLevel::Error,
        }
    }
}

#[derive(Default)]
pub(super) struct Logs {
    sources: Option<LogSources>,
    looking: bool,
    search: Option<Entity<InputState>>,
    source: Option<LogSource>,
    root: bool,
    lines: Vec<LogLine>,
    /// Which of them the filter lets through.
    shown: Vec<usize>,
    /// What `shown` was made for.
    shown_for: (String, Show),
    list: Option<ListState>,
    filter: Option<Entity<InputState>>,
    show: Show,
    /// Empty those two fields with the next frame.
    clear: bool,
    /// A task is following; it stops when this number moves on.
    following: bool,
    turn: u64,
    needs_root: bool,
    ended: Option<String>,
}

impl Logs {
    /// Nothing comes anymore, like when there was no such file yet.
    pub(super) fn has_ended(&self) -> bool {
        self.ended.is_some()
    }

    /// Without a filter again.
    pub(super) fn show_all(&mut self) {
        self.clear = true;
    }

    pub(super) fn source(&self) -> Option<&LogSource> {
        self.source.as_ref()
    }

    /// Adds lines, and drops the oldest ones.
    pub(super) fn take_in(&mut self, new: Vec<LogLine>) {
        let from = self.lines.len();
        self.lines.extend(new);
        let (query, show) = self.shown_for.clone();
        let passes = |line: &LogLine| {
            show.has(line.level) && (query.is_empty() || line.text.to_lowercase().contains(&query))
        };
        let before = self.shown.len();
        let more = (from..self.lines.len()).filter(|i| passes(&self.lines[*i]));
        self.shown.extend(more);
        if let Some(list) = &self.list {
            list.splice(before..before, self.shown.len() - before);
        }
        // Not with every line: that would move all of them each time.
        if self.lines.len() > KEPT + KEPT / 5 {
            let gone = self.lines.len() - KEPT;
            self.lines.drain(..gone);
            let hidden = self.shown.iter().take_while(|i| **i < gone).count();
            self.shown.drain(..hidden);
            self.shown.iter_mut().for_each(|i| *i -= gone);
            if let Some(list) = &self.list {
                list.splice(0..hidden, 0);
            }
        }
    }

    fn filter_by(&mut self, query: String) {
        let wanted = (query, self.show);
        if self.shown_for == wanted {
            return;
        }
        self.shown_for = wanted;
        self.shown.clear();
        let lines = std::mem::take(&mut self.lines);
        if let Some(list) = &self.list {
            list.reset(0);
        }
        self.take_in(lines);
        if let Some(list) = &self.list {
            list.scroll_to_end();
        }
    }
}

/// `nginx`, or the end of a file's path.
fn short_name(source: &LogSource) -> String {
    match source {
        LogSource::File(path) => path.rsplit('/').next().unwrap_or(path).to_string(),
        source => source.name().to_string(),
    }
}

fn clock(time: Option<i64>) -> String {
    use chrono::TimeZone;
    let at = time.and_then(|t| chrono::Local.timestamp_millis_opt(t).single());
    let today = chrono::Local::now().date_naive();
    at.map(|at| {
        if at.date_naive() == today {
            at.format("%H:%M:%S").to_string()
        } else {
            at.format("%-d %b %H:%M").to_string()
        }
    })
    .unwrap_or_default()
}

impl AppState {
    fn log_view(&mut self, sid: &str, view: View) -> &mut Logs {
        let server = self.server(sid);
        match view {
            View::Tab => &mut server.logs,
            View::Game => &mut server.minecraft.console,
        }
    }

    /// Opens the panel with a log in it.
    pub fn open_server_log(&mut self, source: LogSource, cx: &mut Context<Self>) {
        let Some(sid) = self.server_sid() else { return };
        self.open_server_panel(ServerTab::Logs, cx);
        self.logs_open(&sid, View::Tab, source, false, cx);
    }

    fn logs_look(&mut self, sid: &str, cx: &mut Context<Self>) {
        let logs = &mut self.server(sid).logs;
        if std::mem::replace(&mut logs.looking, true) {
            return;
        }
        let (core, s) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let sid = s.clone();
            let sources = bridge::run(async move { api::log_sources(&core, s).await }).await;
            let _ = this.update(cx, |this, cx| {
                let logs = &mut this.server(&sid).logs;
                logs.sources = Some(sources);
                logs.looking = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn logs_open(
        &mut self,
        sid: &str,
        view: View,
        source: LogSource,
        root: bool,
        cx: &mut Context<Self>,
    ) {
        let logs = self.log_view(sid, view);
        logs.clear |= logs.source.as_ref() != Some(&source);
        logs.source = Some(source);
        logs.root = root;
        self.logs_follow(sid, view, cx);
    }

    fn logs_close(&mut self, sid: &str, cx: &mut Context<Self>) {
        let logs = &mut self.server(sid).logs;
        logs.source = None;
        logs.following = false;
        logs.turn += 1;
        logs.clear = true;
        cx.notify();
    }

    /// Follows the log from its last lines on.
    pub(super) fn logs_follow(&mut self, sid: &str, view: View, cx: &mut Context<Self>) {
        let host = self.server_host(sid).unwrap_or_default();
        let logs = self.log_view(sid, view);
        let Some(source) = logs.source.clone() else {
            return;
        };
        logs.turn += 1;
        let turn = logs.turn;
        logs.following = true;
        logs.needs_root = false;
        logs.ended = None;
        logs.lines.clear();
        logs.shown.clear();
        if let Some(list) = &logs.list {
            list.reset(0);
        }
        let whose = if logs.root {
            api::files_session(&host, true)
        } else {
            sid.to_string()
        };
        let (events, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let core = bridge::core(cx);
        bridge::spawn_detached(async move {
            api::log_follow(&core, whose, source, FIRST, events).await
        });
        let sid = sid.to_string();
        cx.spawn(async move |this, cx| {
            while let Some(event) = seen.recv().await {
                let mut events = vec![event];
                while let Ok(event) = seen.try_recv() {
                    events.push(event);
                }
                let go_on = this.update(cx, |this, cx| {
                    let tab = match view {
                        View::Tab => ServerTab::Logs,
                        View::Game => ServerTab::Minecraft,
                    };
                    let shown = this.server_shown(&sid, tab);
                    this.server_panel.servers.get(&sid)?;
                    let logs = this.log_view(&sid, view);
                    if logs.turn != turn {
                        return None;
                    }
                    for event in events {
                        match event {
                            LogEvent::Lines(mut lines) => {
                                // That is Azalea itself, coming and going.
                                let ours = |l: &LogLine| l.text.contains("Thread RCON Client");
                                lines.retain(|l| view == View::Tab || !ours(l));
                                logs.take_in(lines)
                            }
                            LogEvent::NeedsRoot => logs.needs_root = true,
                            LogEvent::Ended(why) => logs.ended = Some(why),
                        }
                    }
                    // Nobody looks: it starts over when somebody does.
                    logs.following = shown;
                    cx.notify();
                    shown.then_some(())
                });
                if !matches!(go_on, Ok(Some(()))) {
                    break;
                }
                // A busy log is drawn a few times a second, not per line.
                let pause = std::time::Duration::from_millis(80);
                cx.background_executor().timer(pause).await;
            }
        })
        .detach();
        cx.notify();
    }

    fn logs_as_root(&mut self, sid: &str, cx: &mut Context<Self>) {
        let s = sid.to_string();
        self.server_as_root(
            sid,
            move |this, _, cx| {
                if let Some(source) = this.server(&s).logs.source.clone() {
                    this.logs_open(&s, View::Tab, source, true, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn render_logs(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.logs_ready(sid, View::Tab, window, cx);
        let logs = &mut self.server(sid).logs;
        if logs.source.is_none() {
            if logs.sources.is_none() {
                self.logs_look(sid, cx);
            }
            return self.render_log_sources(sid, window, cx);
        }
        self.render_log(sid, cx)
    }

    /// Makes the fields, and follows what is on screen.
    pub(super) fn logs_ready(
        &mut self,
        sid: &str,
        view: View,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.log_view(sid, view).search.is_none() {
            let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                input
            };
            let search = field("Search, or type a path", window, cx);
            let filter = field("Show only lines with…", window, cx);
            let logs = self.log_view(sid, view);
            (logs.search, logs.filter) = (Some(search), Some(filter));
        }
        let logs = self.log_view(sid, view);
        if std::mem::take(&mut logs.clear) {
            logs.show = Show::All;
            for input in [logs.search.clone(), logs.filter.clone()]
                .into_iter()
                .flatten()
            {
                set_value(&input, "", window, cx);
            }
        }
        let logs = self.log_view(sid, view);
        let idle = !logs.following && !logs.needs_root && logs.ended.is_none();
        if idle && logs.source.is_some() {
            self.logs_follow(sid, view, cx);
        }
    }

    fn render_log_sources(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let logs = &self.server(sid).logs;
        let search = logs.search.clone().unwrap();
        let looking = logs.sources.is_none();
        let sources = logs.sources.clone().unwrap_or_default();
        let query = value(&search, cx).trim().to_lowercase();
        let fits = |name: &str| query.is_empty() || name.to_lowercase().contains(&query);
        let row = |source: LogSource, name: String, detail: String, glyph: IconName, bad: bool| {
            let s = sid.to_string();
            div()
                .id(SharedString::from(format!("log-{source:?}")))
                .flex()
                .items_center()
                .gap_2()
                .rounded_md_tw()
                .px_2()
                .h(crate::ui::spx(32.))
                .cursor_pointer()
                .text_sm_tw()
                .hover(|d| d.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.logs_open(&s, View::Tab, source.clone(), false, cx)
                }))
                .child(
                    icon(glyph)
                        .size(14.)
                        .color(if bad { t.host_red } else { t.text_muted }),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .truncate()
                        .text_color(t.text)
                        .child(name),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_xs_tw()
                        .text_color(if bad { t.host_red } else { t.text_muted })
                        .child(detail),
                )
        };
        let mut groups: Vec<(&'static str, Vec<gpui::Stateful<gpui::Div>>)> = Vec::new();
        if sources.journal && fits("everything journal system") {
            let all = row(
                LogSource::Journal,
                "Everything".into(),
                "the whole system's log".into(),
                IconName::Logs,
                false,
            );
            groups.push(("", vec![all]));
        }
        let services = sources.services.iter().filter(|(name, _)| fits(name));
        let services = services
            .map(|(name, failed)| {
                let detail = if *failed { "failed" } else { "" };
                let source = LogSource::Service(name.clone());
                row(
                    source,
                    name.clone(),
                    detail.into(),
                    IconName::Activity,
                    *failed,
                )
            })
            .collect::<Vec<_>>();
        groups.push(("Services", services));
        let containers = sources.containers.iter().filter(|(_, name)| fits(name));
        let containers = containers
            .map(|(engine, name)| {
                let source = LogSource::Container(*engine, name.clone());
                let detail = engine.label().to_string();
                row(source, name.clone(), detail, IconName::Container, false)
            })
            .collect();
        groups.push(("Containers", containers));
        let mut files: Vec<_> = sources
            .files
            .iter()
            .filter(|path| fits(path))
            .take(if query.is_empty() { 25 } else { 100 })
            .map(|path| {
                let source = LogSource::File(path.clone());
                let folder = path.rsplit_once('/').map_or("", |(dir, _)| dir);
                let name = short_name(&source);
                row(source, name, folder.into(), IconName::FileText, false)
            })
            .collect();
        let typed = value(&search, cx).trim().to_string();
        if typed.starts_with('/') && !sources.files.contains(&typed) {
            let source = LogSource::File(typed.clone());
            let name = format!("Follow {typed}");
            files.insert(
                0,
                row(source, name, String::new(), IconName::FileText, false),
            );
        }
        groups.push(("Files", files));

        let mut content = div()
            .id("server-log-sources")
            .flex()
            .flex_col()
            .px_2()
            .pb_4();
        let nothing = groups.iter().all(|(_, rows)| rows.is_empty());
        for (title, rows) in groups {
            if rows.is_empty() {
                continue;
            }
            if !title.is_empty() {
                content = content.child(
                    div()
                        .px_2()
                        .pt_3()
                        .pb_1()
                        .text_xs_tw()
                        .medium()
                        .text_color(t.text_muted)
                        .child(title),
                );
            }
            content = content.children(rows);
        }
        if nothing {
            let text = match (looking, query.is_empty()) {
                (true, _) => "Looking for logs…",
                (_, true) => "No logs found here.",
                _ => "Nothing called that. A path that starts with / can be followed too.",
            };
            content = content.child(self.server_note(text, cx));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px_3()
                    .pb_1()
                    .child(text_field(&search).icon(IconName::Search).small()),
            )
            .child(
                crate::ui::scroll::vscroll("server-log-sources-scroll", content, window, cx)
                    .flex_1(),
            )
            .into_any_element()
    }

    fn render_log(&mut self, sid: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let logs = &self.server(sid).logs;
        let source = logs.source.clone().unwrap();
        let (root, needs_root) = (logs.root, logs.needs_root);
        let s = sid.to_string();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pb_2()
            .child(
                button("log-back")
                    .secondary()
                    .bar()
                    .icon(IconName::ArrowLeft, 14.)
                    .label("Logs")
                    .on_click(cx.listener(move |this, _, _, cx| this.logs_close(&s, cx))),
            )
            .child(
                div()
                    .id("log-name")
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text)
                    .tooltip(crate::ui::tooltip::text(source.name().to_string()))
                    .child(short_name(&source)),
            )
            .when(root, |d| {
                d.child(div().text_xs_tw().text_color(t.host_red).child("as root"))
            });
        let body = if needs_root {
            let s = sid.to_string();
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                .px_3()
                .py_3()
                .text_sm_tw()
                .text_color(t.text_secondary)
                .child("Your user isn't allowed to read this log. Root is.")
                .child(
                    button("log-root")
                        .primary()
                        .bar()
                        .icon(IconName::Shield, 14.)
                        .label("Read it as root")
                        .on_click(cx.listener(move |this, _, _, cx| this.logs_as_root(&s, cx))),
                )
                .into_any_element()
        } else {
            self.render_log_lines(sid, View::Tab, "Nothing yet. New lines show up here.", cx)
        };
        let bar = self.render_log_bar(sid, View::Tab, cx);

        let logs = &self.server(sid).logs;
        let (dot, words) = match &logs.ended {
            Some(why) => (t.text_muted, why.clone()),
            None if logs.needs_root => (t.text_muted, String::new()),
            None => (t.host_green, "Following".into()),
        };
        let again = logs.ended.is_some();
        let s = sid.to_string();
        let foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .border_t_1()
            .border_color(t.border_subtle)
            .px_3()
            .h(crate::ui::spx(38.))
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .when(!words.is_empty(), |d| {
                        d.child(div().flex_none().size(px(6.)).rounded_full().bg(dot))
                    })
                    .child(div().min_w_0().truncate().child(words)),
            )
            .when(again, |d| {
                d.child(
                    button("log-again")
                        .secondary()
                        .bar()
                        .label("Follow again")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.logs_follow(&s, View::Tab, cx)),
                        ),
                )
            })
            .children(self.render_newest(sid, View::Tab, cx).filter(|_| !again));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(head)
            .child(bar)
            .child(body)
            .child(foot)
            .into_any_element()
    }

    /// The filter, and which lines to show.
    pub(super) fn render_log_bar(
        &mut self,
        sid: &str,
        view: View,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let logs = self.log_view(sid, view);
        let bad = |l: &&LogLine| l.level == LogLevel::Error;
        let errors = logs.lines.iter().filter(bad).count();
        let (filter, shown) = (logs.filter.clone(), logs.show);
        let mut levels = div().flex().flex_none().gap_1();
        for (show, label) in [
            (Show::All, "All".to_string()),
            (Show::Warnings, "Warnings".into()),
            (Show::Errors, format!("Errors {errors}")),
        ] {
            let on = shown == show;
            let s = sid.to_string();
            levels = levels.child(
                div()
                    .id(SharedString::from(format!("log-show-{show:?}")))
                    .rounded_md_tw()
                    .px_1p5()
                    .py(px(3.))
                    .cursor_pointer()
                    .text_xs_tw()
                    .bg(if on {
                        t.accent_muted
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(match (on, show) {
                        (_, Show::Errors) if errors > 0 => t.host_red,
                        (true, _) => t.text,
                        _ => t.text_muted,
                    })
                    .hover(|d| d.bg(t.bg_card_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.log_view(&s, view).show = show;
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_3()
            .pb_2()
            .children(filter.map(|f| text_field(&f).icon(IconName::Filter).small()))
            .child(levels)
            .into_any_element()
    }

    /// Back to the end of the log, after scrolling up.
    pub(super) fn render_newest(
        &mut self,
        sid: &str,
        view: View,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let logs = self.log_view(sid, view);
        let list = logs.list.clone().filter(|_| !logs.shown.is_empty())?;
        if list.is_following_tail() {
            return None;
        }
        let newest = button("log-end").secondary().bar().label("Newest lines");
        Some(
            newest
                .on_click(cx.listener(move |_, _, _, cx| {
                    list.set_follow_mode(FollowMode::Tail);
                    list.scroll_to_end();
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The lines themselves. `nothing` says that there are none.
    pub(super) fn render_log_lines(
        &mut self,
        sid: &str,
        view: View,
        nothing: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let filter = self.log_view(sid, view).filter.clone();
        let query = filter.map(|f| value(&f, cx).trim().to_lowercase());
        let logs = self.log_view(sid, view);
        logs.filter_by(query.unwrap_or_default());
        let count = logs.shown.len();
        let state = logs
            .list
            .get_or_insert_with(|| {
                let state = ListState::new(count, ListAlignment::Bottom, px(400.));
                state.set_follow_mode(FollowMode::Tail);
                state
            })
            .clone();
        let words = logs.shown_for.0.clone();
        let body = if logs.shown.is_empty() {
            let text = if logs.lines.is_empty() {
                nothing
            } else {
                "No line fits the filter."
            };
            self.server_note(text, cx)
        } else {
            let this = cx.entity();
            let s: Rc<str> = sid.into();
            list(state, move |i, _, cx| {
                let line = this.update(cx, |this, _| {
                    let logs = this.log_view(&s, view);
                    logs.lines.get(*logs.shown.get(i)?).cloned()
                });
                match line {
                    Some(line) => log_row(&this, &s, view, i, line, &words, cx),
                    None => div().into_any_element(),
                }
            })
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(t.border_subtle)
            .bg(t.terminal_bg)
            .child(body)
            .into_any_element()
    }

    fn log_menu(
        &mut self,
        sid: &str,
        view: View,
        text: String,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let sid = sid.to_string();
        let copy = |text: String, cx: &mut Context<Self>| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        };
        let one = move |_: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            copy(text.clone(), cx);
        };
        let all = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            let logs = this.log_view(&sid, view);
            let lines = logs.shown.iter().filter_map(|i| logs.lines.get(*i));
            let lines: Vec<&str> = lines.map(|l| l.text.as_str()).collect();
            copy(lines.join("\n"), cx);
        };
        let items = vec![
            item("log-copy", "Copy this line", IconName::Copy, one),
            item("log-copy-all", "Copy all lines shown", IconName::Copy, all),
        ];
        self.open_menu(position, vec![MenuSection(items)], cx);
    }
}

fn log_row(
    app: &Entity<AppState>,
    sid: &Rc<str>,
    view: View,
    i: usize,
    line: LogLine,
    words: &str,
    cx: &mut gpui::App,
) -> AnyElement {
    let t = cx.az().clone();
    let color = match line.level {
        LogLevel::Error => t.host_red,
        LogLevel::Warning => t.host_yellow,
        LogLevel::Normal => t.text_secondary,
        LogLevel::Own => t.host_blue,
    };
    let time = clock(line.time);
    let mut text = gpui::StyledText::new(line.text.clone());
    if let Some(at) = (!words.is_empty())
        .then(|| line.text.to_lowercase().find(words))
        .flatten()
        .filter(|at| {
            line.text.is_char_boundary(*at) && line.text.is_char_boundary(at + words.len())
        })
    {
        let mark = gpui::HighlightStyle {
            background_color: Some(t.host_yellow.opacity(0.3)),
            ..Default::default()
        };
        text = text.with_highlights([(at..at + words.len(), mark)]);
    }
    let (app, sid, copied) = (app.clone(), sid.clone(), line.text);
    div()
        .id(("log-line", i))
        .flex()
        .w_full()
        .gap_2()
        .px_3()
        .py(px(1.))
        .text_xs_tw()
        .mono()
        .when(line.level == LogLevel::Error, |d| {
            d.bg(t.host_red.opacity(0.07))
        })
        .hover(|d| d.bg(t.bg_card_hover))
        .on_mouse_down(gpui::MouseButton::Right, move |ev, _, cx| {
            app.update(cx, |this, cx| {
                this.log_menu(&sid, view, copied.clone(), ev.position, cx)
            })
        })
        .when(!time.is_empty(), |d| {
            d.child(div().flex_none().text_color(t.text_muted).child(time))
        })
        .child(div().min_w_0().flex_1().text_color(color).child(text))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, level: LogLevel) -> LogLine {
        LogLine {
            time: None,
            level,
            text: text.into(),
        }
    }

    #[test]
    fn the_filter_holds_for_new_lines_too() {
        let mut logs = Logs::default();
        logs.take_in(vec![
            line("GET /a", LogLevel::Normal),
            line("Broken pipe", LogLevel::Error),
        ]);
        assert_eq!(logs.shown, [0, 1]);
        logs.filter_by("get".into());
        assert_eq!(logs.shown, [0]);
        logs.take_in(vec![line("GET /b", LogLevel::Normal)]);
        assert_eq!(logs.shown, [0, 2]);
        logs.show = Show::Errors;
        logs.filter_by(String::new());
        assert_eq!(logs.shown, [1]);
    }

    #[test]
    fn old_lines_go() {
        let mut logs = Logs::default();
        logs.take_in(vec![line("bad", LogLevel::Error)]);
        logs.show = Show::Errors;
        logs.filter_by(String::new());
        for _ in 0..7 {
            logs.take_in(vec![line("fine", LogLevel::Normal); 1000]);
        }
        logs.take_in(vec![line("worse", LogLevel::Error)]);
        assert!(logs.lines.len() <= KEPT + KEPT / 5);
        let shown: Vec<&str> = logs
            .shown
            .iter()
            .map(|i| logs.lines[*i].text.as_str())
            .collect();
        assert_eq!(shown, ["worse"]);
    }
}
