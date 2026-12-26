//! components/BatchCommandDialog.tsx: run one command on several hosts.

use std::collections::HashMap;

use futures::{channel::mpsc, StreamExt};
use gpui::Focusable;
use gpui::{
    deferred, div, prelude::*, px, svg, AnyElement, Context, Entity, HighlightStyle, IntoElement,
    SharedString, StyledText, Window,
};
use gpui_component::input::{Textarea, TextareaState};

use crate::api::{self, BatchEvent, Host, Snippet};
use crate::app::AppState;
use crate::bridge;
use crate::prefs;
use crate::theme::{rgba8, ActiveAz};
use crate::ui::controls::{button, checkbox, BtnSize};
use crate::ui::overlay::shadow_2xl;
use crate::ui::scroll::vscroll;
use crate::ui::select::{opt, select};
use crate::ui::style::{r, Tw};

/// lib/batch.ts BatchResult.
#[derive(Clone)]
pub struct BatchResult {
    pub status: String,
    pub output: Vec<(String, bool)>,
    pub exit_code: Option<u32>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SnippetState {
    #[default]
    Loading,
    Ready,
    Failed,
}

#[derive(Default)]
pub struct BatchUi {
    /// Insertion-ordered like the web `Set`.
    selected: Vec<String>,
    command: Option<Entity<TextareaState>>,
    snippet_id: String,
    run_timeout: Option<u64>,
    snippets: Vec<Snippet>,
    snippet_state: SnippetState,
    snippet_generation: u64,
    results: Option<HashMap<String, BatchResult>>,
    running: bool,
    stopping: bool,
    error: Option<String>,
    active_batch: Option<String>,
    /// `<details>` the user closed.
    collapsed: Vec<String>,
    /// The dialog itself, focused when the progress view replaces the form
    /// (the web focuses the progress line) so Escape keeps working.
    panel_focus: Option<gpui::FocusHandle>,
}

/// batchStatusLabel
fn status_label(status: &str) -> &'static str {
    match status {
        "queued" => "Queued",
        "running" => "Running",
        "succeeded" => "Succeeded",
        "failed" => "Failed",
        "timed_out" => "Timed out",
        "cancelled" => "Cancelled",
        _ => "Failed",
    }
}

/// applyBatchEvent
fn apply_event(results: &mut HashMap<String, BatchResult>, event: BatchEvent) {
    match event {
        BatchEvent::Complete => {}
        BatchEvent::Started { host_id } => {
            if let Some(r) = results.get_mut(&host_id) {
                if r.status == "queued" {
                    r.status = "running".into();
                }
            }
        }
        BatchEvent::Output {
            host_id,
            text,
            stderr,
        } => {
            if let Some(r) = results.get_mut(&host_id) {
                match r.output.last_mut() {
                    Some(last) if last.1 == stderr && last.0.encode_utf16().count() < 16384 => {
                        last.0.push_str(&text)
                    }
                    _ => r.output.push((text, stderr)),
                }
            }
        }
        BatchEvent::Finished {
            host_id,
            status,
            exit_code,
            error,
        } => {
            if let Some(r) = results.get_mut(&host_id) {
                r.status = status;
                r.exit_code = exit_code;
                r.error = error;
            }
        }
    }
}

impl AppState {
    fn batch_hosts_list(&self) -> Vec<Host> {
        self.batch_hosts.clone().unwrap_or_default()
    }

    fn batch_load_snippets(&mut self, cx: &mut Context<Self>) {
        let b = &mut self.pages.batch;
        b.snippet_generation += 1;
        let generation = b.snippet_generation;
        b.snippet_state = SnippetState::Loading;
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let res = bridge::blocking(move || api::list_snippets(&core)).await;
            let _ = this.update(cx, |this, cx| {
                let b = &mut this.pages.batch;
                if b.snippet_generation != generation {
                    return;
                }
                match res {
                    Ok(items) => {
                        b.snippets = items;
                        b.snippet_state = SnippetState::Ready;
                    }
                    Err(_) => b.snippet_state = SnippetState::Failed,
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// close: only while no batch runs.
    pub fn batch_close(&mut self, cx: &mut Context<Self>) {
        if self.pages.batch.active_batch.is_some() {
            return;
        }
        self.batch_hosts = None;
        self.after_tabs_changed(cx);
        cx.notify();
    }

    fn batch_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = match &self.pages.batch.command {
            Some(c) => c.read(cx).value().to_string(),
            None => return,
        };
        let b = &self.pages.batch;
        if b.active_batch.is_some() || command.trim().is_empty() || b.selected.is_empty() {
            return;
        }
        self.with_variables(
            command,
            |command, this, window, cx| {
                let selected = &this.pages.batch.selected;
                let protected: Vec<String> = this
                    .batch_hosts
                    .iter()
                    .flatten()
                    .filter(|h| h.options.protect && selected.contains(&h.id))
                    .map(|h| h.name.clone())
                    .collect();
                let cmd = command.clone();
                this.ask_if_risky(
                    &command,
                    protected,
                    move |this, window, cx| this.batch_start(cmd.clone(), window, cx),
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }

    fn batch_start(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let b = &mut self.pages.batch;
        if b.active_batch.is_some() || b.selected.is_empty() {
            return;
        }
        let timeout = prefs::batch_timeout_seconds(prefs::batch_settings());
        let batch_id = uuid::Uuid::new_v4().to_string();
        b.active_batch = Some(batch_id.clone());
        b.error = None;
        b.run_timeout = timeout;
        b.running = true;
        b.stopping = false;
        b.collapsed.clear();
        let hosts = self.batch_hosts.clone().unwrap_or_default();
        let b = &mut self.pages.batch;
        b.results = Some(
            hosts
                .iter()
                .filter(|h| b.selected.contains(&h.id))
                .map(|h| {
                    (
                        h.id.clone(),
                        BatchResult {
                            status: "queued".into(),
                            output: Vec::new(),
                            exit_code: None,
                            error: None,
                        },
                    )
                })
                .collect(),
        );
        let host_ids = b.selected.clone();
        if let Some(f) = b.panel_focus.clone() {
            window.focus(&f, cx);
        }
        let (tx, mut rx) = mpsc::unbounded::<BatchEvent>();
        let core = bridge::core(cx);
        let id_for_run = batch_id.clone();
        let run = bridge::run(async move {
            api::run_batch_command(
                &core,
                id_for_run,
                host_ids,
                command,
                timeout,
                move |event| {
                    let _ = tx.unbounded_send(event);
                },
            )
            .await
        });
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                if matches!(event, BatchEvent::Complete) {
                    break;
                }
                let id = batch_id.clone();
                let alive = this
                    .update(cx, |this, cx| {
                        let b = &mut this.pages.batch;
                        if b.active_batch.as_deref() == Some(id.as_str()) {
                            if let Some(results) = b.results.as_mut() {
                                apply_event(results, event);
                            }
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
            let failure = run.await.err();
            let _ = this.update(cx, |this, cx| {
                let b = &mut this.pages.batch;
                b.active_batch = None;
                if let Some(f) = &failure {
                    b.error = Some(f.clone());
                }
                b.running = false;
                b.stopping = false;
                if let Some(results) = b.results.as_mut() {
                    for r in results.values_mut() {
                        if r.status == "queued" || r.status == "running" {
                            r.status = "failed".into();
                            r.error = Some(failure.clone().unwrap_or_else(|| {
                                "No final result received. Execution outcome is unknown.".into()
                            }));
                        }
                    }
                }
                this.after_tabs_changed(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn batch_stop(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.pages.batch.active_batch.clone() else {
            return;
        };
        self.pages.batch.stopping = true;
        if let Err(e) = api::cancel_batch_command(id) {
            self.pages.batch.error = Some(e);
            self.pages.batch.stopping = false;
        }
        cx.notify();
    }
}

/// The disclosure triangle of a `<details>` summary.
fn disclosure(open: bool, color: gpui::Hsla) -> impl IntoElement {
    svg()
        .path(if open {
            "icons/ui/disclosure-open.svg"
        } else {
            "icons/ui/disclosure-closed.svg"
        })
        .size(px(9.))
        .flex_none()
        .text_color(color)
}

pub fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let hosts = state.batch_hosts_list();
    state.batch_hosts.as_ref()?;
    let t = cx.az().clone();
    let command = state
        .pages
        .batch
        .command
        .get_or_insert_with(|| {
            cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("uptime"))
        })
        .clone();
    if std::mem::take(&mut state.pages.batch_opened) {
        // A fresh dialog (the component mounts again in the web app).
        let b = &mut state.pages.batch;
        b.selected = hosts.iter().map(|h| h.id.clone()).collect();
        b.snippet_id.clear();
        b.results = None;
        b.running = false;
        b.stopping = false;
        b.error = None;
        b.collapsed.clear();
        command.update(cx, |s, cx| s.set_value("", window, cx));
        let handle = command.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        state.batch_load_snippets(cx);
    }

    let b = &state.pages.batch;
    let sm = window.viewport_size().width >= px(640.);
    let running = b.running;
    let stopping = b.stopping;
    let selected_count = b.selected.len();
    let command_value = command.read(cx).value().to_string();
    let timeout = prefs::batch_timeout_seconds(prefs::batch_settings());
    let hide_address = prefs::hide_host_addresses();

    // Header
    let header = div()
        .flex()
        .flex_none()
        .items_start()
        .justify_between()
        .gap_3()
        .border_b_1()
        .border_color(t.border_subtle)
        .p(if sm { r(1.25) } else { r(1.0) })
        .child(
            div()
                .child(div().text_lg_tw().semibold().child("Run command on hosts"))
                .child(
                    div()
                        .mt_1()
                        .text_sm_tw()
                        .text_color(t.text_secondary)
                        .child("Separate SSH sessions, up to 4 hosts at a time."),
                ),
        )
        .child(
            button("batch-close")
                .secondary()
                .disabled(running)
                .label("Close")
                .on_click(cx.listener(|this, _, _, cx| this.batch_close(cx))),
        );

    // Body
    let mut body = div().id("batch-body").p(if sm { r(1.25) } else { r(1.0) });
    match &b.results {
        None => {
            let mut targets = div().id("batch-targets").flex().flex_col();
            for host in &hosts {
                let id = host.id.clone();
                let checked = b.selected.contains(&host.id);
                let mut cb = checkbox(
                    SharedString::from(format!("batch-host-{}", host.id)),
                    host.name.clone(),
                    checked,
                )
                .muted(t.text_secondary)
                .styled(|d| d.min_h_11().rounded_lg_tw().px_3().py_2())
                .on_change({
                    let weak = cx.entity().downgrade();
                    move |checked, _, cx| {
                        let id = id.clone();
                        let _ = weak.update(cx, |this, cx| {
                            let sel = &mut this.pages.batch.selected;
                            if checked {
                                if !sel.contains(&id) {
                                    sel.push(id);
                                }
                            } else {
                                sel.retain(|s| *s != id);
                            }
                            cx.notify();
                        });
                    }
                });
                if !hide_address {
                    cb = cb
                        .description(format!("{}@{}:{}", host.username, host.hostname, host.port));
                }
                targets = targets.child(cb);
            }
            let mut fieldset = div()
                .child(
                    div()
                        .mb_2()
                        .text_sm_tw()
                        .medium()
                        .child(format!("Targets ({selected_count})")),
                )
                .child(
                    div()
                        .rounded_lg_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .overflow_hidden()
                        .child(vscroll("batch-targets-scroll", targets, window, cx).max_h(r(12.))),
                );
            if hosts.is_empty() {
                fieldset = fieldset.child(
                    div()
                        .mt_2()
                        .text_sm_tw()
                        .child("Select hosts from the Hosts page first."),
                );
            }
            if selected_count > 100 {
                fieldset = fieldset.child(
                    div()
                        .mt_2()
                        .text_sm_tw()
                        .child("Select at most 100 hosts per batch."),
                );
            }

            let placeholder: SharedString = match b.snippet_state {
                SnippetState::Loading => "Loading snippets…".into(),
                SnippetState::Failed => "Snippets unavailable".into(),
                SnippetState::Ready if b.snippets.is_empty() => "No saved snippets".into(),
                SnippetState::Ready => "Choose a snippet".into(),
            };
            let mut options = vec![opt("", placeholder)];
            options.extend(b.snippets.iter().map(|s| opt(s.id.clone(), s.name.clone())));
            let snippet_lookup: Vec<(String, String)> = b
                .snippets
                .iter()
                .map(|s| (s.id.clone(), s.command.clone()))
                .collect();
            let weak = cx.entity().downgrade();
            let snippet_select = select("batch-snippet", b.snippet_id.clone(), options)
                .label("Saved snippet")
                .muted(t.text_secondary)
                .disabled(b.snippet_state != SnippetState::Ready || b.snippets.is_empty())
                .on_change(move |value: SharedString, window, cx| {
                    let lookup = snippet_lookup.clone();
                    let _ = weak.update(cx, |this, cx| {
                        this.pages.batch.snippet_id = value.to_string();
                        if let Some((_, cmd)) =
                            lookup.iter().find(|(id, _)| id.as_str() == value.as_ref())
                        {
                            if let Some(c) = this.pages.batch.command.clone() {
                                let cmd = cmd.clone();
                                c.update(cx, |s, cx| s.set_value(cmd, window, cx));
                            }
                        }
                        cx.notify();
                    });
                });
            let mut snippet_block = div().child(snippet_select);
            if b.snippet_state == SnippetState::Failed {
                snippet_block = snippet_block.child(
                    div()
                        .mt_2()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(r(0.25))
                        .text_sm_tw()
                        .child("Could not load snippets.")
                        .child(
                            button("batch-retry-snippets")
                                .secondary()
                                .size(BtnSize::Sm)
                                .label("Retry snippets")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.batch_load_snippets(cx)),
                                ),
                        ),
                );
            }

            let focused = command.read(cx).focus_handle(cx).is_focused(window);
            let command_block = div()
                .child(div().mb_1().text_sm_tw().medium().child("Command"))
                .child(
                    div()
                        .w_full()
                        .rounded_lg_tw()
                        .border_1()
                        .px_3()
                        .py_2()
                        .text_sm_tw()
                        .bg(t.bg_input)
                        .border_color(if focused { t.accent } else { t.border_subtle })
                        .text_color(t.text)
                        .child(
                            Textarea::new(&command)
                                .appearance(false)
                                .bordered(false)
                                .p_0()
                                .text_sm_tw()
                                .font_family("JetBrains Mono"),
                        ),
                );

            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(fieldset)
                    .child(div().text_sm_tw().text_color(t.text_secondary).child(
                        "Connect normally to each host first to accept its server key. Commands run without an interactive terminal; prompts for passwords or input are unsupported.",
                    ))
                    .child(snippet_block)
                    .child(command_block)
                    .child(div().text_sm_tw().text_color(t.text_secondary).child(format!(
                        "Timeout: {}. Change in Settings → Terminal → Batch commands.",
                        prefs::batch_timeout_label(timeout)
                    ))),
            );
        }
        Some(results) => {
            let finished = results
                .values()
                .filter(|r| r.status != "running" && r.status != "queued")
                .count();
            let mut col = div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .w_full()
                        .rounded_lg_tw()
                        .border_1()
                        .p_3()
                        .text_sm_tw()
                        .mono()
                        .bg(t.bg_input)
                        .border_color(t.border_subtle)
                        .text_color(t.text)
                        .child(command_value.clone()),
                )
                .child(div().text_sm_tw().child(format!(
                    "{finished} / {} hosts finished{}",
                    results.len(),
                    if stopping {
                        " · Stopping…"
                    } else if running {
                        " · Running…"
                    } else {
                        ""
                    }
                )))
                .child(
                    div()
                        .text_sm_tw()
                        .text_color(t.text_secondary)
                        .child(format!(
                            "Timeout: {}.",
                            prefs::batch_timeout_label(b.run_timeout)
                        )),
                );
            for host in hosts.iter().filter(|h| results.contains_key(&h.id)) {
                let result = &results[&host.id];
                let open = !b.collapsed.contains(&host.id);
                let hid = host.id.clone();
                let summary = div()
                    .id(SharedString::from(format!("batch-summary-{}", host.id)))
                    .min_h_11()
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .text_sm_tw()
                    .flex()
                    .items_start()
                    .child(
                        div()
                            .h(r(1.25))
                            .flex()
                            .items_center()
                            .mr(px(5.))
                            .child(disclosure(open, t.text)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .min_w_0()
                            .child(div().medium().child(host.name.clone()))
                            .child(div().ml_3().child(format!(
                                "{}{}",
                                status_label(&result.status),
                                result.exit_code.map(|c| format!(" · Exit {c}")).unwrap_or_default()
                            ))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let c = &mut this.pages.batch.collapsed;
                        if let Some(i) = c.iter().position(|x| *x == hid) {
                            c.remove(i);
                        } else {
                            c.push(hid.clone());
                        }
                        cx.notify();
                    }));
                let mut details = div()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .child(summary);
                if open {
                    let mut inner = div().px_3().pb_3();
                    if !result.output.is_empty() {
                        let mut text = String::new();
                        let mut highlights = Vec::new();
                        for (chunk, stderr) in &result.output {
                            if *stderr {
                                let start = text.len();
                                text.push_str("[stderr] ");
                                highlights.push((
                                    start..text.len(),
                                    HighlightStyle {
                                        color: Some(t.text_secondary),
                                        ..Default::default()
                                    },
                                ));
                            }
                            text.push_str(chunk);
                        }
                        let pre = div()
                            .id(SharedString::from(format!("batch-output-{}", host.id)))
                            .p_3()
                            .child(StyledText::new(text).with_highlights(highlights));
                        inner = inner.child(
                            div()
                                .rounded_md_tw()
                                .overflow_hidden()
                                .mono()
                                .text_xs_tw()
                                .bg(t.bg_base)
                                .text_color(t.text)
                                .child(
                                    vscroll(
                                        format!("batch-output-scroll-{}", host.id),
                                        pre,
                                        window,
                                        cx,
                                    )
                                    .max_h(r(18.)),
                                ),
                        );
                    } else {
                        inner = inner.child(div().text_sm_tw().text_color(t.text_secondary).child(
                            match result.status.as_str() {
                                "queued" => "Waiting for a free slot.",
                                "running" => "Waiting for output…",
                                _ => "No output.",
                            },
                        ));
                    }
                    if let Some(e) = &result.error {
                        inner = inner.child(div().mt_2().text_sm_tw().child(e.clone()));
                    }
                    details = details.child(inner);
                }
                col = col.child(details);
            }
            body = body.child(col);
        }
    }
    if let Some(e) = &b.error {
        body = body.child(div().mt_3().text_sm_tw().child(e.clone()));
    }

    // Footer
    let has_results = b.results.is_some();
    let action: AnyElement = if running {
        button("batch-stop")
            .secondary()
            .disabled(stopping)
            .label(if stopping {
                "Stopping…"
            } else {
                "Stop batch"
            })
            .on_click(cx.listener(|this, _, _, cx| this.batch_stop(cx)))
            .into_any_element()
    } else if has_results {
        button("batch-edit")
            .secondary()
            .label("Edit command")
            .on_click(cx.listener(|this, _, window, cx| {
                this.pages.batch.results = None;
                this.pages.batch.error = None;
                if let Some(c) = this.pages.batch.command.clone() {
                    let handle = c.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
                cx.notify();
            }))
            .into_any_element()
    } else {
        button("batch-run")
            .disabled(
                command_value.trim().is_empty() || selected_count == 0 || selected_count > 100,
            )
            .label(format!(
                "Run on {selected_count} host{}",
                if selected_count == 1 { "" } else { "s" }
            ))
            .on_click(cx.listener(|this, _, window, cx| this.batch_run(window, cx)))
            .into_any_element()
    };
    let footer = div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .border_t_1()
        .border_color(t.border_subtle)
        .p_4()
        .when(sm, |d| d.px(r(1.25)))
        .child(div().max_w(r(28.)).text_xs_tw().text_color(t.text_secondary).child(if has_results {
            "Stopping or timing out closes SSH connections. Remote processes may continue."
        } else {
            "Review the command and targets before running. Output is limited to 1 MiB per host."
        }))
        .child(action);

    let viewport_h = window.viewport_size().height;
    let panel_focus = state
        .pages
        .batch
        .panel_focus
        .get_or_insert_with(|| cx.focus_handle())
        .clone();
    let panel = div()
        .id("batch-dialog")
        .track_focus(&panel_focus)
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .max_w(r(48.))
        .max_h(viewport_h * 0.9)
        .overflow_hidden()
        .rounded_2xl_tw()
        .border_1()
        .bg(t.bg_panel)
        .border_color(t.border_subtle)
        .text_color(t.text)
        .shadow(shadow_2xl(rgba8(0, 0, 0, 0.25)))
        .occlude()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                this.batch_close(cx);
            }
        }))
        .child(header)
        .child(vscroll("batch-body-scroll", body, window, cx).flex_1())
        .child(footer);

    let backdrop = div()
        .id("batch-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(if sm { r(1.5) } else { r(0.75) })
        .bg(rgba8(0, 0, 0, 0.6))
        .occlude()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, _, _, cx| this.batch_close(cx)),
        )
        .child(panel);
    let padding = if sm { 1.5 } else { 0.75 };
    let backdrop = crate::ui::motion::dialog_in("batch-in", crate::ui::rpx(padding), backdrop);
    Some(deferred(backdrop).with_priority(2).into_any_element())
}
