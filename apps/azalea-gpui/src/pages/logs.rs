//! LogsPage.tsx: connections, commands and file changes on this device.

use std::time::Duration;

use chrono::{Datelike, Local, TimeZone};
use gpui::{
    div, prelude::*, px, AnyElement, ClipboardItem, Context, ElementId, Entity, IntoElement,
    MouseButton, Window,
};
use gpui_component::input::InputState;

use crate::api::{self, ActivityEntry, ActivityQuery, Host};
use crate::app::AppState;
use crate::bridge;
use crate::components::context_menu::{item, MenuSection};
use crate::theme::ActiveAz;
use crate::ui::field::{bare_input, input_slot, is_focused, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::Confirm;
use crate::ui::scroll::vscroll;
use crate::ui::select::{opt, select};
use crate::ui::style::{r, Tw};
use crate::util::format_relative_time;

const PAGE_SIZE: i64 = 200;

#[derive(Clone, Copy, PartialEq, Default)]
enum Filter {
    #[default]
    All,
    Connections,
    Commands,
    Files,
}

const FILTERS: &[(Filter, &str, &[&str])] = &[
    (Filter::All, "All", &[]),
    (
        Filter::Connections,
        "Connections",
        &["connect", "connect_failed", "disconnect"],
    ),
    (Filter::Commands, "Commands", &["command"]),
    (Filter::Files, "Files", &["file"]),
];

fn source_label(source: &str) -> String {
    match source {
        "typed" => "Typed",
        "snippet" => "Snippet",
        "batch" => "Batch",
        "ai" => "AI",
        "voice" => "Voice",
        "mcp" => "MCP",
        "broadcast" => "Broadcast",
        "palette" => "Palette",
        "startup" => "Startup",
        other => other,
    }
    .to_string()
}

fn format_duration(seconds: i64) -> String {
    if seconds < 60 {
        return format!("{seconds} s");
    }
    let minutes = (seconds as f64 / 60.).round() as i64;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let hours = minutes / 60;
    let rest = minutes % 60;
    if rest > 0 {
        format!("{hours} h {rest} min")
    } else {
        format!("{hours} h")
    }
}

fn day_label(at: i64) -> String {
    let Some(date) = Local.timestamp_opt(at, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let d = date.date_naive();
    if d == today {
        return "Today".into();
    }
    if Some(d) == today.pred_opt() {
        return "Yesterday".into();
    }
    if d.year() == today.year() {
        date.format("%A, %B %-d").to_string()
    } else {
        date.format("%A, %B %-d, %Y").to_string()
    }
}

fn time_label(at: i64) -> String {
    Local
        .timestamp_opt(at, 0)
        .single()
        .map(|d| d.format("%I:%M %p").to_string())
        .unwrap_or_default()
}

fn full_time(at: i64) -> String {
    Local
        .timestamp_opt(at, 0)
        .single()
        .map(|d| d.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string())
        .unwrap_or_default()
}

fn summary(entry: &ActivityEntry) -> String {
    match entry.kind.as_str() {
        "connect_failed" => format!("Could not connect: {}", entry.detail),
        "disconnect" => match entry.duration_secs {
            Some(d) => format!("{} after {}", entry.detail, format_duration(d)),
            None => entry.detail.clone(),
        },
        _ => entry.detail.clone(),
    }
}

fn is_failure(entry: &ActivityEntry) -> bool {
    entry.kind == "connect_failed"
        || entry
            .status
            .as_deref()
            .is_some_and(|s| s.starts_with("failed") || s == "error")
}

fn kind_icon(entry: &ActivityEntry, cx: &Context<AppState>) -> AnyElement {
    let t = cx.az();
    let name = match entry.kind.as_str() {
        "command" => IconName::SquareTerminal,
        "file" => IconName::FileText,
        _ => IconName::Server,
    };
    div()
        .flex_none()
        .text_color(if is_failure(entry) {
            t.danger
        } else {
            t.text_muted
        })
        .child(icon(name).size(15.))
        .into_any_element()
}

fn last_connection_text(entry: &ActivityEntry) -> String {
    match entry.kind.as_str() {
        "connect_failed" => format!("Failed {}", format_relative_time(entry.at)),
        "connect" => format!("Connected {}", format_relative_time(entry.at)),
        _ => {
            let length = entry
                .duration_secs
                .map(|d| format!(" for {}", format_duration(d)))
                .unwrap_or_default();
            format!(
                "Connected{length}, ended {}",
                format_relative_time(entry.at)
            )
        }
    }
}

#[derive(Default)]
pub struct LogsUi {
    loaded_once: bool,
    entries: Vec<ActivityEntry>,
    recent: Vec<ActivityEntry>,
    filter: Filter,
    host_id: String,
    search: Option<Entity<InputState>>,
    query: String,
    loading: bool,
    has_more: bool,
    error: Option<String>,
    generation: u64,
}

impl LogsUi {
    /// LogsPage keeps its rows in component state, so leaving the page
    /// starts it fresh next time.
    pub fn is_loaded(&self) -> bool {
        self.loaded_once
    }

    pub fn reset(&mut self) {
        let search = self.search.take();
        *self = Self::default();
        self.search = search;
    }
}

impl AppState {
    fn logs_load(&mut self, before_id: Option<i64>, cx: &mut Context<Self>) {
        let ui = &mut self.pages.logs;
        ui.loading = true;
        ui.error = None;
        let kinds = FILTERS
            .iter()
            .find(|f| f.0 == ui.filter)
            .map(|f| f.2)
            .unwrap_or(&[]);
        let query = ActivityQuery {
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            host_id: (!ui.host_id.is_empty()).then(|| ui.host_id.clone()),
            search: Some(ui.query.trim().to_string()).filter(|s| !s.is_empty()),
            before_id,
            limit: Some(PAGE_SIZE),
        };
        let core = bridge::core(cx);
        match api::list_activity(&core, query) {
            Ok(page) => {
                ui.has_more = page.len() as i64 == PAGE_SIZE;
                if before_id.is_some() {
                    ui.entries.extend(page);
                } else {
                    ui.entries = page;
                }
            }
            Err(err) => ui.error = Some(err),
        }
        ui.loading = false;
        cx.notify();
    }

    fn logs_load_recent(&mut self, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        let query = ActivityQuery {
            kinds: vec![
                "connect".into(),
                "connect_failed".into(),
                "disconnect".into(),
            ],
            limit: Some(300),
            ..Default::default()
        };
        if let Ok(rows) = api::list_activity(&core, query) {
            self.pages.logs.recent = rows;
        }
        cx.notify();
    }

    /// Reloads after a filter change; a search waits 200 ms for typing to settle.
    fn logs_schedule_load(&mut self, debounce: bool, cx: &mut Context<Self>) {
        self.pages.logs.generation += 1;
        let generation = self.pages.logs.generation;
        if !debounce {
            self.logs_load(None, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pages.logs.generation == generation {
                    this.logs_load(None, cx);
                }
            });
        })
        .detach();
    }

    fn logs_request_clear(&mut self, cx: &mut Context<Self>) {
        self.confirm(
            Confirm::new(
                "Clear all logs?",
                "Removes every connection, command and file entry on this device. This cannot be undone.",
            )
            .confirm_label("Clear logs")
            .danger(),
            |this, _, cx| {
                let core = bridge::core(cx);
                if api::clear_activity(&core).is_ok() {
                    this.pages.logs.entries.clear();
                    this.pages.logs.recent.clear();
                    cx.notify();
                }
            },
            cx,
        );
    }
}

fn entry_menu(entry: &ActivityEntry, host: Option<Host>) -> Vec<MenuSection> {
    let detail = entry.detail.clone();
    let mut items = vec![item(
        "copy",
        if entry.kind == "command" {
            "Copy command"
        } else {
            "Copy text"
        },
        IconName::Copy,
        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(detail.clone())),
    )];
    if let Some(host) = host {
        let (h1, id) = (host.clone(), host.id.clone());
        items.push(item(
            "connect",
            format!("Connect to {}", host.name),
            IconName::Play,
            move |this, _, cx| this.connect_host(h1.clone(), cx),
        ));
        items.push(item(
            "filter-host",
            "Only this host",
            IconName::Server,
            move |this, _, cx| {
                this.pages.logs.host_id = id.clone();
                this.logs_schedule_load(false, cx);
            },
        ));
    }
    vec![MenuSection(items)]
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let search = state
        .pages
        .logs
        .search
        .get_or_insert_with(|| {
            cx.new(|cx| InputState::new(window, cx).placeholder("Search commands, files, errors"))
        })
        .clone();
    if !state.pages.logs.loaded_once {
        state.pages.logs.loaded_once = true;
        set_value(&search, "", window, cx);
        state.logs_load_recent(cx);
        state.logs_load(None, cx);
    }
    // Typing in the search box reloads after a short pause.
    let typed = value(&search, cx);
    if typed != state.pages.logs.query {
        state.pages.logs.query = typed.clone();
        state.logs_schedule_load(!typed.is_empty(), cx);
    }

    let viewport = window.viewport_size().width;
    let sm = viewport >= px(640.);
    let md = viewport >= px(768.);

    let hosts = state.hosts.clone();
    let host_by_id = |id: &Option<String>| -> Option<Host> {
        let id = id.as_ref()?;
        hosts.iter().find(|h| &h.id == id).cloned()
    };
    let ui = &state.pages.logs;
    let log_typed = crate::terminal::log_typed();

    // The newest connection event per host.
    let mut seen = std::collections::HashSet::new();
    let last_connections: Vec<ActivityEntry> = ui
        .recent
        .iter()
        .filter(|e| e.host_id.as_ref().is_some_and(|id| seen.insert(id.clone())))
        .take(6)
        .cloned()
        .collect();

    let mut days: Vec<(String, Vec<ActivityEntry>)> = Vec::new();
    for entry in &ui.entries {
        let label = day_label(entry.at);
        match days.last_mut() {
            Some((l, items)) if *l == label => items.push(entry.clone()),
            _ => days.push((label, vec![entry.clone()])),
        }
    }

    let clear_disabled = ui.entries.is_empty() && ui.recent.is_empty();
    let header = div()
        .mb_6()
        .flex()
        .flex_wrap()
        .items_end()
        .justify_between()
        .gap_3()
        .child(
            div()
                .min_w_0()
                .child(
                    div()
                        .when(sm, |d| d.text_3xl_tw())
                        .when(!sm, |d| d.text_2xl_tw())
                        .semibold()
                        .text_color(t.text)
                        .child("Logs"),
                )
                .child(
                    div()
                        .mt(r(0.375))
                        .text_sm_tw()
                        .text_color(t.text_muted)
                        .child("Connections, commands and file changes on this device. Kept for 90 days, never synced."),
                ),
        )
        .child(
            div()
                .id("logs-clear")
                .flex()
                .items_center()
                .gap_2()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .px(r(0.875))
                .py_2p5()
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .when(clear_disabled, |d| d.opacity(0.4))
                .when(!clear_disabled, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(|this, _, _, cx| this.logs_request_clear(cx)))
                })
                .child(icon(IconName::Trash2).size(15.))
                .child("Clear logs"),
        );

    let mut column = div().mx_auto().w_full().max_w(r(56.)).child(header);

    if !last_connections.is_empty() {
        let n = last_connections.len();
        let cells = last_connections.iter().enumerate().map(|(i, entry)| {
            let host = host_by_id(&entry.host_id);
            let name = host
                .as_ref()
                .map(|h| h.name.clone())
                .or_else(|| entry.host_name.clone())
                .unwrap_or_else(|| "Deleted host".into());
            // `border-b sm:[&:nth-last-child(-n+2)]:border-b-0 sm:odd:border-r`
            let no_bottom = sm && i + 2 >= n;
            let (entry_c, host_c) = (entry.clone(), host.clone());
            div()
                .id(ElementId::Name(format!("logs-last-{}", entry.id).into()))
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .border_color(t.border_subtle)
                .when(!no_bottom, |d| d.border_b_1())
                .when(sm && i % 2 == 0, |d| d.border_r_1())
                .when(host.is_some(), |d| {
                    d.cursor_pointer().hover(move |s| s.bg(t.bg_card_hover))
                })
                .tooltip(crate::ui::tooltip::text(match &host {
                    Some(h) => format!("Connect to {}", h.name),
                    None => "This host was deleted".to_string(),
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(h) = host_c.clone() {
                        this.connect_host(h, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        let host = this
                            .hosts
                            .iter()
                            .find(|h| Some(&h.id) == entry_c.host_id.as_ref())
                            .cloned();
                        this.open_menu(ev.position, entry_menu(&entry_c, host), cx);
                    }),
                )
                .child(kind_icon(entry, cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .truncate()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs_tw()
                                .text_color(if entry.kind == "connect_failed" {
                                    t.danger
                                } else {
                                    t.text_muted
                                })
                                .child(last_connection_text(entry)),
                        ),
                )
                .into_any_element()
        });
        let grid = if sm {
            let cells: Vec<AnyElement> = cells.collect();
            let mut rows = Vec::new();
            let mut it = cells.into_iter();
            while let Some(a) = it.next() {
                let b = it.next();
                rows.push(
                    div()
                        .flex()
                        .child(div().flex_1().min_w_0().flex().child(a))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .when_some(b, |d, b| d.child(b)),
                        ),
                );
            }
            div().flex().flex_col().children(rows).into_any_element()
        } else {
            div().flex().flex_col().children(cells).into_any_element()
        };
        column = column.child(
            div()
                .mb_8()
                .child(
                    div()
                        .mb_2()
                        .px_1()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child("Last connections"),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .rounded_xl_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.bg_panel)
                        .child(grid),
                ),
        );
    }

    // Search, kind filter and host filter.
    let focused = is_focused(&search, window, cx);
    let search_box = div()
        .relative()
        .min_w_0()
        .when(md, |d| d.flex_1())
        .flex()
        .items_center()
        .rounded_xl_tw()
        .border_1()
        .py_2p5()
        .pl_10()
        .pr(r(0.875))
        .text_sm_tw()
        .bg(t.bg_input)
        .border_color(if focused { t.accent } else { t.border_subtle })
        .text_color(t.text)
        .capture_key_down({
            let search = search.clone();
            cx.listener(move |_, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    set_value(&search, "", window, cx);
                    cx.notify();
                }
            })
        })
        .child(
            div()
                .absolute()
                .left(r(0.875))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .text_color(t.text_muted)
                .child(icon(IconName::Search).size(16.)),
        )
        .child(input_slot(bare_input(&search, false).text_sm_tw()));

    let current_filter = ui.filter;
    let radios = div()
        .flex()
        .flex_none()
        .gap_1()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel)
        .p_1()
        .children(FILTERS.iter().map(|(f, label, _)| {
            let selected = *f == current_filter;
            let f = *f;
            div()
                .id(ElementId::Name(format!("logs-filter-{label}").into()))
                .flex_none()
                .rounded_lg_tw()
                .px_3()
                .py(r(0.375))
                .text_sm_tw()
                .medium()
                .cursor_pointer()
                .when(selected, |d| d.bg(t.nav_active).text_color(t.text))
                .when(!selected, |d| {
                    d.text_color(t.text_muted)
                        .hover(move |s| s.bg(t.bg_card_hover))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.pages.logs.filter != f {
                        this.pages.logs.filter = f;
                        this.logs_schedule_load(false, cx);
                    }
                }))
                .child(*label)
        }));

    let mut host_opts = vec![opt("", "All hosts").icon(IconName::Server)];
    host_opts.extend(
        state
            .hosts
            .iter()
            .map(|h| opt(h.id.clone(), h.name.clone()).icon(IconName::Server)),
    );
    let host_select = div()
        .when(md, |d| d.w(r(13.)))
        .when(!md, |d| d.w_full())
        .child(
            select("logs-host", ui.host_id.clone(), host_opts).on_change({
                let view = cx.entity();
                move |v, _, cx| {
                    view.update(cx, |this, cx| {
                        this.pages.logs.host_id = v.to_string();
                        this.logs_schedule_load(false, cx);
                    })
                }
            }),
        );

    column = column.child(
        div()
            .mb_4()
            .flex()
            .when(md, |d| d.flex_row().items_center())
            .when(!md, |d| d.flex_col())
            .gap(r(0.625))
            .child(search_box)
            .child(radios)
            .child(host_select),
    );

    if !log_typed {
        column = column.child(
            div()
                .mb_4()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_1()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Typed commands are not being recorded.")
                .child(
                    div()
                        .id("logs-turn-on")
                        .medium()
                        .cursor_pointer()
                        .text_color(t.text_secondary)
                        .hover(|s| s.underline())
                        .on_click(cx.listener(|_, _, _, cx| crate::prefs::set_log_typed(true, cx)))
                        .child("Turn it on"),
                ),
        );
    }

    if let Some(err) = ui.error.clone() {
        column = column.child(
            div()
                .mb_4()
                .px_1()
                .text_sm_tw()
                .text_color(t.danger)
                .child(err),
        );
    }

    if !ui.loading && ui.entries.is_empty() {
        let filtered = !ui.query.is_empty() || !ui.host_id.is_empty() || ui.filter != Filter::All;
        column = column.child(
            div()
                .rounded_xl_tw()
                .border_1()
                .border_dashed()
                .border_color(t.border_subtle)
                .px_4()
                .py_10()
                .text_center()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(if filtered {
                    "Nothing matches these filters."
                } else {
                    "Nothing logged yet. Connect to a host and it shows up here."
                }),
        );
    } else {
        for (label, items) in days {
            let rows = items.iter().enumerate().map(|(index, entry)| {
                let host_name = entry
                    .host_name
                    .clone()
                    .unwrap_or_else(|| "Unknown host".into());
                let mut meta = Vec::new();
                if let Some(src) = &entry.source {
                    meta.push(source_label(src));
                }
                if let Some(status) = entry.status.as_ref().filter(|s| s.as_str() != "ok") {
                    meta.push(status.clone());
                }
                let entry_c = entry.clone();
                let mut text_col = div().min_w_0().flex_1();
                if !sm {
                    text_col = text_col.child(
                        div()
                            .truncate()
                            .text_xs_tw()
                            .text_color(t.text_secondary)
                            .child(host_name.clone()),
                    );
                }
                text_col = text_col.child(
                    div()
                        .text_sm_tw()
                        .when(entry.kind == "command", |d| d.mono())
                        .text_color(if entry.kind == "connect_failed" {
                            t.danger
                        } else {
                            t.text
                        })
                        .child(summary(entry)),
                );
                if !meta.is_empty() {
                    text_col = text_col.child(
                        div()
                            .mt(r(0.125))
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(meta.join(" · ")),
                    );
                }
                div()
                    .id(ElementId::Name(format!("logs-row-{}", entry.id).into()))
                    .flex()
                    .items_start()
                    .gap_x_3()
                    .px_4()
                    .py_2p5()
                    .when(index > 0, |d| d.border_t_1().border_color(t.border_subtle))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            let host = this
                                .hosts
                                .iter()
                                .find(|h| Some(&h.id) == entry_c.host_id.as_ref())
                                .cloned();
                            this.open_menu(ev.position, entry_menu(&entry_c, host), cx);
                        }),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(format!("logs-time-{}", entry.id).into()))
                            .flex_none()
                            .w(r(3.25))
                            .whitespace_nowrap()
                            .pt(px(1.))
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .tooltip(crate::ui::tooltip::text(full_time(entry.at)))
                            .child(time_label(entry.at)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(r(1.25))
                            .pt(r(0.125))
                            .child(kind_icon(entry, cx)),
                    )
                    .when(sm, |d| {
                        d.child(
                            div()
                                .id(ElementId::Name(format!("logs-host-{}", entry.id).into()))
                                .flex_none()
                                .w(r(10.))
                                .truncate()
                                .text_sm_tw()
                                .text_color(t.text_secondary)
                                .when_some(entry.host_name.clone(), |d, n| {
                                    d.tooltip(crate::ui::tooltip::text(n))
                                })
                                .child(host_name.clone()),
                        )
                    })
                    .child(text_col)
            });
            column = column.child(
                div()
                    .mb_6()
                    .child(
                        div()
                            .mb_2()
                            .px_1()
                            .text_sm_tw()
                            .medium()
                            .text_color(t.text_secondary)
                            .child(label),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .rounded_xl_tw()
                            .border_1()
                            .border_color(t.border_subtle)
                            .bg(t.bg_panel)
                            .children(rows),
                    ),
            );
        }
    }

    if ui.has_more {
        let loading = ui.loading;
        let last_id = ui.entries.last().map(|e| e.id);
        column = column.child(
            div().flex().justify_center().child(
                div()
                    .id("logs-older")
                    .rounded_xl_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .px_4()
                    .py_2p5()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .when(loading, |d| d.opacity(0.5))
                    .when(!loading, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.logs_load(last_id, cx)),
                            )
                    })
                    .child(if loading { "Loading…" } else { "Show older" }),
            ),
        );
    }

    let inner = div()
        .id("logs-shell")
        .flex()
        .flex_col()
        .pt_6()
        .px_6()
        .pb_6()
        .child(column);
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .bg(t.bg_base)
        .child(vscroll("logs-scroll", inner, window, cx).flex_1())
        .into_any_element()
}
