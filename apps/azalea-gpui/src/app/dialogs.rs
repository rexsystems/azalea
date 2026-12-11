//! The dialogs App.tsx renders over everything.

use gpui::{div, prelude::*, AnyElement, Context, IntoElement, Window};

use crate::app::AppState;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, field_frame, keyed_input, value};
use crate::ui::overlay::{backdrop, confirm_dialog, dialog_panel};
use crate::ui::style::Tw;

pub fn render_dialogs(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if let Some(el) = render_prompt(state, window, cx) {
        out.push(el);
    }
    if let Some(pending) = &state.pending_confirm {
        let weak = cx.entity().downgrade();
        let weak2 = weak.clone();
        out.push(confirm_dialog(
            &pending.confirm,
            move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(p) = this.pending_confirm.take() {
                        (p.on_confirm)(this, window, cx);
                        cx.notify();
                    }
                });
            },
            move |_, cx| {
                let _ = weak2.update(cx, |this, cx| {
                    this.pending_confirm = None;
                    cx.notify();
                });
            },
            cx,
        ));
    }
    out
}

/// `<PromptDialog>`.
fn render_prompt(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let prompt = state.pending_prompt.as_ref()?;
    let t = cx.az().clone();
    let default = prompt.default_value.clone();
    let placeholder = prompt.placeholder.clone().unwrap_or_default();
    let password = prompt.password;
    let input = keyed_input("prompt-input", window, cx, move |s| {
        let s = s.placeholder(placeholder).default_value(default);
        if password { s.masked(true) } else { s }
    });
    if std::mem::take(&mut state.pages.prompt_opened) {
        crate::ui::field::focus(&input, window, cx);
    }
    let current = value(&input, cx);
    let enabled = !current.trim().is_empty();
    let title = prompt.title.clone();
    let message = prompt.message.clone();
    let confirm_label = prompt.confirm_label.clone().unwrap_or_else(|| "Save".into());
    let submit_input = input.clone();
    let submit = move |this: &mut AppState, window: &mut Window, cx: &mut Context<AppState>| {
        let v = value(&submit_input, cx).trim().to_string();
        if let Some(p) = this.pending_prompt.take() {
            if !v.is_empty() {
                (p.on_confirm)(v, this, window, cx);
            }
        }
        cx.notify();
    };
    let submit = std::rc::Rc::new(submit);
    let s1 = submit.clone();
    let s2 = submit.clone();
    let panel = dialog_panel(24., cx)
        .capture_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
            match ev.keystroke.key.as_str() {
                "enter" => {
                    cx.stop_propagation();
                    s1(this, window, cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.pending_prompt = None;
                    cx.notify();
                }
                _ => {}
            }
        }))
        .child(div().text_base_tw().semibold().text_color(t.text).child(title))
        .children(message.map(|m| div().mt_1().text_sm_tw().text_color(t.text_muted).child(m)))
        .child(
            div()
                .mt_4()
                .child(field_frame(&input, window, cx).px_3p5().py_3().child(bare_input(&input, false).text_sm_tw())),
        )
        .child(
            div()
                .mt_5()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("prompt-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_prompt = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("prompt-ok")
                        .primary()
                        .disabled(!enabled)
                        .label(confirm_label)
                        .on_click(cx.listener(move |this, _, window, cx| s2(this, window, cx))),
                ),
        );
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "prompt-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.pending_prompt = None;
                cx.notify();
            });
        })),
        panel,
    ))
}
