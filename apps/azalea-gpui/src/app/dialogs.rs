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
    if let Some(el) = render_select_key(state, window, cx) {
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

impl AppState {
    fn resolve_key_picker(&mut self, key_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(p) = self.key_picker.take() {
            let _ = p.resolve.send(key_id);
        }
        cx.notify();
    }
}

/// `<SelectKeyDialog>`.
fn render_select_key(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> Option<AnyElement> {
    use crate::ui::icon::{icon, IconName};
    let picker = state.key_picker.as_ref()?;
    let t = cx.az().clone();
    let host_name = picker.host.name.clone();
    let keys = state.keys.clone();
    let body: AnyElement = if keys.is_empty() {
        div()
            .mt_4()
            .text_sm_tw()
            .text_color(t.text_secondary)
            .child("No SSH keys in Keychain. Add a key, then connect again.")
            .into_any_element()
    } else {
        let list = div().id("select-key-list").flex().flex_col().gap_2().children(keys.iter().map(|key| {
            let id = key.id.clone();
            div()
                .id(gpui::ElementId::Name(format!("select-key-{}", key.id).into()))
                .flex()
                .w_full()
                .items_center()
                .gap_3()
                .rounded_xl_tw()
                .border_1()
                .px_4()
                .py_3()
                .border_color(t.border_subtle)
                .bg(t.bg_card)
                .cursor_pointer()
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.resolve_key_picker(Some(id.clone()), cx)))
                .child(icon(IconName::KeyRound).size(18.).color(t.accent))
                .child(
                    div()
                        .min_w_0()
                        .child(div().truncate().text_sm_tw().medium().text_color(t.text).child(key.name.clone()))
                        .child(div().truncate().text_xs_tw().text_color(t.text_muted).child(key.fingerprint.clone())),
                )
        }));
        div()
            .mt_4()
            .max_h(crate::ui::r(16.))
            .flex()
            .flex_col()
            .child(crate::ui::scroll::vscroll("select-key-scroll", list, window, cx))
            .into_any_element()
    };
    let panel = dialog_panel(28., cx)
        .rounded_2xl_tw()
        .border_color(t.border_subtle)
        .shadow(crate::ui::overlay::shadow_2xl(gpui::black().opacity(0.25)))
        .child(div().text_base_tw().semibold().text_color(t.text).child("Choose SSH key"))
        .child(div().mt_1().text_sm_tw().text_color(t.text_muted).child(format!(
            "{host_name} has no key saved. Pick one to connect - it will be saved on this host."
        )))
        .child(body)
        .child(
            div().mt_5().flex().justify_end().child(
                button("select-key-cancel")
                    .secondary()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.resolve_key_picker(None, cx))),
            ),
        );
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "select-key-backdrop",
        0.6,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.resolve_key_picker(None, cx));
        })),
        panel,
    ))
}
