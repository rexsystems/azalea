//! Snippets with blanks: `docker logs -f {{container}}` asks for the
//! container before it runs, `{{lines:100}}` starts from a default. Batch
//! commands take them too.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{div, prelude::*, AnyElement, Context, Entity, Window};
use gpui_component::input::InputState;

use crate::app::AppState;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{focus, text_field, value};
use crate::ui::overlay::{backdrop, dialog_panel};
use crate::ui::style::{r, Tw};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub default: String,
}

/// `{{name}}` or `{{name:default}}` at the start of `s`: the variable and
/// how many bytes it takes. Go templates (`{{.Names}}`, `{{json .}}`,
/// `{{end}}`) are not variables, docker's --format needs them.
fn variable_at(s: &str) -> Option<(Variable, usize)> {
    let inner = s.strip_prefix("{{")?;
    let end = inner.find("}}")?;
    let body = &inner[..end];
    let (name, default) = body.split_once(':').unwrap_or((body, ""));
    let name = name.trim();
    let mut chars = name.chars();
    let ok = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        && !matches!(name, "end" | "else" | "break" | "continue")
        && name.len() <= 40;
    // `{{range x}}` and `{{json x}}` are calls, not names with a space.
    let call = name.split(' ').next().is_some_and(|w| {
        name.contains(' ')
            && matches!(
                w,
                "range"
                    | "if"
                    | "with"
                    | "json"
                    | "len"
                    | "index"
                    | "printf"
                    | "print"
                    | "println"
                    | "define"
                    | "template"
                    | "block"
                    | "else"
                    | "join"
                    | "upper"
                    | "lower"
            )
    });
    (ok && !call).then(|| {
        (
            Variable {
                name: name.to_string(),
                default: default.trim().to_string(),
            },
            end + 4,
        )
    })
}

/// The blanks of a command, each once, in order.
pub fn variables(command: &str) -> Vec<Variable> {
    let mut out: Vec<Variable> = Vec::new();
    walk(command, |part| {
        if let Part::Variable(v) = part {
            match out.iter_mut().find(|o| o.name == v.name) {
                Some(seen) if seen.default.is_empty() => seen.default = v.default,
                Some(_) => {}
                None => out.push(v),
            }
        }
    });
    out
}

/// The command with the blanks filled in, as typed (no quoting).
pub fn fill(command: &str, values: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(command.len());
    walk(command, |part| match part {
        Part::Text(c) => out.push(c),
        Part::Variable(v) => out.push_str(values.get(&v.name).unwrap_or(&v.default)),
    });
    out
}

enum Part {
    Text(char),
    Variable(Variable),
}

fn walk(command: &str, mut each: impl FnMut(Part)) {
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        if let Some((v, len)) = variable_at(rest) {
            each(Part::Variable(v));
            rest = &rest[len..];
        } else {
            each(Part::Text(c));
            rest = &rest[c.len_utf8()..];
        }
    }
}

type Then = Rc<dyn Fn(String, &mut AppState, &mut Window, &mut Context<AppState>)>;

pub struct VarsDialog {
    command: String,
    fields: Vec<(String, Entity<InputState>)>,
    then: Then,
}

impl AppState {
    /// Asks for the command's blanks, if it has any, then goes on with the
    /// filled command.
    pub fn with_variables(
        &mut self,
        command: String,
        then: impl Fn(String, &mut AppState, &mut Window, &mut Context<AppState>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let vars = variables(&command);
        if vars.is_empty() {
            then(command, self, window, cx);
            return;
        }
        let fields: Vec<(String, Entity<InputState>)> = vars
            .into_iter()
            .map(|v| {
                // What was typed last time beats the written default.
                let start = self
                    .snippet_values
                    .get(&v.name)
                    .cloned()
                    .unwrap_or(v.default);
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(v.name.clone())
                        .default_value(start)
                });
                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                (v.name, input)
            })
            .collect();
        if let Some((_, first)) = fields.first() {
            focus(first, window, cx);
        }
        self.vars_dialog = Some(VarsDialog {
            command,
            fields,
            then: Rc::new(then),
        });
        cx.notify();
    }

    fn vars_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.vars_dialog.take() else {
            return;
        };
        let values: HashMap<String, String> = dialog
            .fields
            .iter()
            .map(|(name, input)| (name.clone(), value(input, cx)))
            .collect();
        let command = fill(&dialog.command, &values);
        self.snippet_values.extend(values);
        (dialog.then)(command, self, window, cx);
        cx.notify();
    }

    /// Runs a snippet in a terminal: blanks first, then the check protected
    /// hosts ask for.
    pub fn run_snippet_in(
        &mut self,
        tab_id: String,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_variables(
            command,
            move |command, this, window, cx| {
                let host = this.protected_host(&tab_id).into_iter().collect();
                let (tab, cmd) = (tab_id.clone(), command.clone());
                this.ask_if_risky(
                    &command,
                    host,
                    move |this, _, cx| {
                        crate::terminal::send_command(&tab, &cmd, "snippet", cx);
                        this.select_tab(&tab, cx);
                    },
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }
}

pub(super) fn render(
    state: &mut AppState,
    _window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let dialog = state.vars_dialog.as_ref()?;
    let t = cx.az().clone();
    let values: HashMap<String, String> = dialog
        .fields
        .iter()
        .map(|(name, input)| (name.clone(), value(input, cx)))
        .collect();
    let preview = fill(&dialog.command, &values);
    let last = dialog.fields.len() - 1;
    let fields: Vec<_> = dialog.fields.clone();
    let mut panel = dialog_panel(28., cx)
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child("Fill in the command"),
        )
        .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                this.vars_dialog = None;
                cx.notify();
            }
        }));
    for (i, (name, input)) in fields.iter().enumerate() {
        let next = fields.get(i + 1).map(|(_, f)| f.clone());
        panel = panel.child(
            div()
                .mt_3()
                .capture_key_down(
                    cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        match ev.keystroke.key.as_str() {
                            "enter" => {
                                cx.stop_propagation();
                                this.vars_submit(window, cx);
                            }
                            "tab" if !ev.keystroke.modifiers.shift && i < last => {
                                cx.stop_propagation();
                                if let Some(next) = &next {
                                    focus(next, window, cx);
                                }
                            }
                            _ => {}
                        }
                    }),
                )
                .child(text_field(input).label(name.clone()).mono()),
        );
    }
    let panel = panel
        .child(
            div()
                .mt_4()
                .rounded_lg_tw()
                .bg(t.bg_base)
                .px_3()
                .py_2()
                .max_h(r(10.))
                .overflow_hidden()
                .text_xs_tw()
                .mono()
                .text_color(t.text_secondary)
                .child(preview),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("vars-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.vars_dialog = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("vars-run")
                        .label("Run")
                        .on_click(cx.listener(|this, _, window, cx| this.vars_submit(window, cx))),
                ),
        );
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "vars-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.vars_dialog = None;
                cx.notify();
            });
        })),
        panel,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(s: &str) -> Vec<(String, String)> {
        variables(s)
            .into_iter()
            .map(|v| (v.name, v.default))
            .collect()
    }

    #[test]
    fn finds_blanks_once_each() {
        assert_eq!(
            names("docker logs --tail {{lines:100}} {{container}} && echo {{ container }}"),
            [
                ("lines".into(), "100".into()),
                ("container".into(), String::new())
            ]
        );
        assert_eq!(names("curl {{url:http://x:80/}}")[0].1, "http://x:80/");
    }

    #[test]
    fn go_templates_stay() {
        for s in [
            "docker ps --format '{{.Names}}'",
            "docker inspect -f '{{json .State}}' x",
            "docker inspect -f '{{range .Mounts}}{{.Name}}{{end}}' x",
            "echo {{}} {{ 1 }} {{unclosed",
        ] {
            assert!(names(s).is_empty(), "{s}");
            assert_eq!(fill(s, &HashMap::new()), s);
        }
    }

    #[test]
    fn fills_in() {
        let values = HashMap::from([("c".to_string(), "web țară".to_string())]);
        assert_eq!(
            fill("a {{c}} b {{c:x}} {{n:5}}", &values),
            "a web țară b web țară 5"
        );
    }
}
