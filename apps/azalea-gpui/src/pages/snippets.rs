//! SnippetsPage.tsx: saved commands, run in the open terminal tab.

use std::time::Duration;

use gpui::{
    div, prelude::*, AnyElement, ClipboardItem, Context, ElementId, Entity, IntoElement, Window,
};
use gpui_component::input::InputState;

use crate::api::{self, CreateSnippetInput, Snippet};
use crate::app::AppState;
use crate::bridge;
use crate::theme::{css, home_action_primary, ActiveAz};
use crate::ui::controls::button;
use crate::ui::field::{focus, set_value, text_field, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::scroll::vscroll;
use crate::ui::style::{r, Tw};

/// The editor is open for a new snippet or for one by id.
#[derive(Clone, PartialEq)]
enum Editing {
    New,
    Id(String),
}

#[derive(Default)]
pub struct SnippetsUi {
    search: Option<Entity<InputState>>,
    editing: Option<Editing>,
    name: Option<Entity<InputState>>,
    command: Option<Entity<InputState>>,
    error: Option<String>,
    copied_id: Option<String>,
    focus_name: bool,
    reset_fields: Option<(String, String)>,
}

impl SnippetsUi {
    /// SnippetsPage's editor lives in component state, so leaving the page closes it.
    pub fn reset(&mut self) {
        if self.editing.is_some() || self.error.is_some() {
            self.editing = None;
            self.error = None;
            self.reset_fields = Some((String::new(), String::new()));
        }
    }
}

impl AppState {
    fn snippet_start_edit(&mut self, snippet: Option<Snippet>, cx: &mut Context<Self>) {
        let ui = &mut self.pages.snippets;
        ui.editing = Some(match &snippet {
            Some(s) => Editing::Id(s.id.clone()),
            None => Editing::New,
        });
        ui.reset_fields = Some((
            snippet.as_ref().map(|s| s.name.clone()).unwrap_or_default(),
            snippet
                .as_ref()
                .map(|s| s.command.clone())
                .unwrap_or_default(),
        ));
        ui.focus_name = true;
        ui.error = None;
        cx.notify();
    }

    fn snippet_cancel(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.snippets;
        ui.editing = None;
        ui.reset_fields = Some((String::new(), String::new()));
        cx.notify();
    }

    fn snippet_save(&mut self, cx: &mut Context<Self>) {
        let ui = &self.pages.snippets;
        let (Some(n), Some(c)) = (&ui.name, &ui.command) else {
            return;
        };
        let input = CreateSnippetInput {
            name: value(n, cx).trim().to_string(),
            command: value(c, cx).trim().to_string(),
        };
        if input.name.is_empty() || input.command.is_empty() {
            self.pages.snippets.error = Some("A snippet needs a name and a command.".into());
            cx.notify();
            return;
        }
        let core = bridge::core(cx);
        let result = match ui.editing.clone() {
            Some(Editing::Id(id)) => api::update_snippet(&core, id, input),
            _ => api::create_snippet(&core, input).map(|_| ()),
        };
        match result {
            Ok(()) => {
                self.snippet_cancel(cx);
                self.refresh_snippets(cx);
            }
            Err(err) => {
                self.pages.snippets.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn snippet_remove(&mut self, snippet: Snippet, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        match api::delete_snippet(&core, snippet.id.clone()) {
            Ok(()) => {
                if self.pages.snippets.editing == Some(Editing::Id(snippet.id.clone())) {
                    self.snippet_cancel(cx);
                }
                self.refresh_snippets(cx);
            }
            Err(err) => {
                self.pages.snippets.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn snippet_copy(&mut self, snippet: &Snippet, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(snippet.command.clone()));
        let id = snippet.id.clone();
        self.pages.snippets.copied_id = Some(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pages.snippets.copied_id.as_deref() == Some(id.as_str()) {
                    this.pages.snippets.copied_id = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn snippet_run(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab_id) = self.active_tab().map(|t| t.id.clone()) {
            self.run_snippet_in(tab_id, command, window, cx);
        }
    }
}

fn editor(
    name: &Entity<InputState>,
    command: &Entity<InputState>,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    div()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel)
        .p_4()
        .child(text_field(name).label("Name"))
        .child(
            div()
                .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                    match ev.keystroke.key.as_str() {
                        "enter" => {
                            cx.stop_propagation();
                            this.snippet_save(cx);
                        }
                        "escape" => {
                            cx.stop_propagation();
                            this.snippet_cancel(cx);
                        }
                        _ => {}
                    }
                }))
                .child(text_field(command).label("Command").mono().hint(
                    "{{name}} asks for a value when it runs, {{lines:100}} starts from 100.",
                )),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    button("snippet-save")
                        .label("Save")
                        .on_click(cx.listener(|this, _, _, cx| this.snippet_save(cx))),
                )
                .child(
                    button("snippet-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.snippet_cancel(cx))),
                ),
        )
        .into_any_element()
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let name = state
        .pages
        .snippets
        .name
        .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("Disk usage")))
        .clone();
    let command = state
        .pages
        .snippets
        .command
        .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("df -h")))
        .clone();
    if let Some((n, c)) = state.pages.snippets.reset_fields.take() {
        set_value(&name, n, window, cx);
        set_value(&command, c, window, cx);
    }
    if std::mem::take(&mut state.pages.snippets.focus_name) {
        focus(&name, window, cx);
    }

    let run_target = state.active_tab().map(|t| t.title.clone());
    let search = state
        .pages
        .snippets
        .search
        .get_or_insert_with(|| {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name or command…"));
            cx.subscribe(
                &input,
                |_, _, event: &gpui_component::input::InputEvent, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        cx.notify();
                    }
                },
            )
            .detach();
            input
        })
        .clone();
    let query = value(&search, cx).trim().to_lowercase();
    let ui = &state.pages.snippets;
    let editing = ui.editing.clone();
    let snippets: Vec<_> = state
        .snippets
        .iter()
        .filter(|s| {
            query.is_empty()
                || editing.is_some()
                || s.name.to_lowercase().contains(&query)
                || s.command.to_lowercase().contains(&query)
        })
        .collect();

    let subtitle = match &run_target {
        Some(title) => format!("Run sends commands to {title}."),
        None => "Open a terminal tab to run saved commands.".to_string(),
    };

    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);
    let mut header = super::page_header("Snippets", subtitle, cx);
    if editing.is_none() {
        header = header.child(
            div()
                .id("snippets-new")
                .flex()
                .items_center()
                .gap_2()
                .rounded_xl_tw()
                .px(r(0.875))
                .py_2p5()
                .text_sm_tw()
                .medium()
                .cursor_pointer()
                .bg(primary_bg)
                .text_color(primary_fg)
                .hover(move |s| s.bg(primary_hover))
                .on_click(cx.listener(|this, _, _, cx| this.snippet_start_edit(None, cx)))
                .child(icon(IconName::Plus).size(16.))
                .child("New snippet"),
        );
    }

    let mut column = div().mx_auto().w_full().max_w(r(68.)).child(header);
    if editing.is_none() && !state.snippets.is_empty() {
        column = column.child(
            div()
                .mb_4()
                .child(text_field(&search).icon(IconName::Search)),
        );
    }
    if let Some(err) = ui.error.clone() {
        column = column.child(div().mb_4().text_sm_tw().text_color(t.danger).child(err));
    }
    if editing == Some(Editing::New) {
        column = column.child(div().mb_4().child(editor(&name, &command, cx)));
    }

    if snippets.is_empty() && editing.is_none() {
        column = column.child(
            div()
                .rounded_xl_tw()
                .border_1()
                .border_dashed()
                .border_color(t.border_subtle)
                .px_4()
                .py_8()
                .text_center()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(if state.snippets.is_empty() {
                    "Save a command you use often, like df -h."
                } else {
                    "No matches. Try another name or command."
                }),
        );
    } else if !snippets.is_empty() {
        let copied_id = ui.copied_id.clone();
        let action = |id: String, danger: bool| {
            let d = div()
                .id(ElementId::Name(id.into()))
                .flex()
                .min_w_0()
                .items_center()
                .justify_center()
                .gap(r(0.35))
                .px(r(0.6))
                .py(r(0.4))
                .rounded(r(0.4375))
                .text_size(r(0.8125))
                .line_height(r(0.8125 * 1.2))
                .medium()
                .cursor_pointer()
                .text_color(if danger {
                    t.text_muted
                } else {
                    t.text_secondary
                });
            if danger {
                d.hover(|s| s.bg(css("rgba(248, 113, 113, 0.1)")).text_color(t.danger))
            } else {
                d.hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
            }
        };
        let rows = snippets.into_iter().enumerate().map(|(index, snippet)| {
            let row = div().when(index > 0, |d| d.border_t_1().border_color(t.border_subtle));
            if editing == Some(Editing::Id(snippet.id.clone())) {
                return row.child(div().p_3().child(editor(&name, &command, cx)));
            }
            let copied = copied_id.as_deref() == Some(snippet.id.as_str());
            let mut actions = div().flex().items_center().gap(r(0.125));
            if let Some(title) = &run_target {
                let cmd = snippet.command.clone();
                actions = actions.child(
                    action(format!("snippet-run-{}", snippet.id), false)
                        .tooltip(crate::ui::tooltip::text(format!("Run in {title}")))
                        .child(icon(IconName::Play).size(14.))
                        .child(div().truncate().child("Run"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.snippet_run(cmd.clone(), window, cx)
                        })),
                );
            }
            let (s1, s2, s3) = (snippet.clone(), snippet.clone(), snippet.clone());
            actions = actions
                .child(
                    action(format!("snippet-copy-{}", snippet.id), false)
                        .child(
                            icon(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(14.),
                        )
                        .child(
                            div()
                                .truncate()
                                .child(if copied { "Copied" } else { "Copy" }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.snippet_copy(&s1, cx))),
                )
                .child(
                    action(format!("snippet-edit-{}", snippet.id), false)
                        .child(icon(IconName::Pencil).size(14.))
                        .child(div().truncate().child("Edit"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.snippet_start_edit(Some(s2.clone()), cx)
                        })),
                )
                .child(
                    action(format!("snippet-delete-{}", snippet.id), true)
                        .tooltip(crate::ui::tooltip::text("Delete snippet"))
                        .child(icon(IconName::Trash2).size(14.))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.snippet_remove(s3.clone(), cx)),
                        ),
                );
            row.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_4()
                    .gap_y_2()
                    .px_3p5()
                    .py_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex_basis(r(14.))
                            .child(
                                div()
                                    .truncate()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(snippet.name.clone()),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(
                                        format!("snippet-cmd-{}", snippet.id).into(),
                                    ))
                                    .truncate()
                                    .mono()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .tooltip(crate::ui::tooltip::text(snippet.command.clone()))
                                    .child(snippet.command.clone()),
                            ),
                    )
                    .child(actions),
            )
        });
        column = column.child(
            div()
                .overflow_hidden()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .children(rows),
        );
    }

    let inner = div()
        .id("snippets-shell")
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
        .child(vscroll("snippets-scroll", inner, window, cx).flex_1())
        .into_any_element()
}
