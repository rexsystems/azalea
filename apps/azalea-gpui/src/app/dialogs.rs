//! The dialogs App.tsx renders over everything.

use gpui::{div, prelude::*, AnyElement, Context, Window};

use crate::app::{AppState, SignIn};
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, field_frame, keyed_input, value};
use crate::ui::overlay::{backdrop, confirm_dialog, dialog_panel};
use crate::ui::style::Tw;

pub fn render_dialogs(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    // BatchCommandDialog comes first in the web tree, so later dialogs sit above it.
    if let Some(el) = crate::components::batch_command::render(state, window, cx) {
        out.push(el);
    }
    // Page dialogs (`fixed inset-0` in the web app), only while their page shows.
    if state.nav_page == crate::pages::NavPage::Keys {
        out.extend(crate::pages::keys::dialogs(state, window, cx));
    }
    let hosts_shown = state.nav_page == crate::pages::NavPage::Hosts
        || (state.nav_page == crate::pages::NavPage::Home
            && crate::prefs::layout() == crate::prefs::LayoutId::Columns);
    if state.nav_page != crate::pages::NavPage::Logs && state.pages.logs.is_loaded() {
        state.pages.logs.reset();
    }
    if state.nav_page != crate::pages::NavPage::Snippets {
        state.pages.snippets.reset();
    }
    if !hosts_shown {
        state.pages.hosts.close_transient();
    } else if let Some(el) = crate::pages::hosts::render_select_group(state, cx) {
        out.push(el);
    }
    out.extend(state.settings_dialogs(window, cx));
    out.extend(state.render_recordings(window, cx));
    if let Some(el) = crate::components::command_palette::render(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_prompt(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = crate::app::split::render_split_picker(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = render_select_key(state, window, cx) {
        out.push(el);
    }
    let key = render_key_mismatch(state, window, cx);
    let key = key.or_else(|| render_unknown_host_key(state, window, cx));
    if key.is_none() {
        state.pages.key_question = None;
    }
    out.extend(key);
    if let Some(el) = render_auth_prompt(state, window, cx) {
        out.push(el);
    }
    if let Some(el) = crate::app::snippet_vars::render(state, window, cx) {
        out.push(el);
    }
    out.extend(render_confirm(state, window, cx));
    // PostConnectSyncDialog (z-70), AutoSyncPrompt, SyncResolutionDialog and the consent dialogs (z-120).
    out.extend(crate::app::sync_dialogs::render(state, window, cx));
    out
}

/// The question that is open. Enter says yes, unless that would destroy
/// something; Escape says no.
fn render_confirm(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    state.pending_confirm.as_ref()?;
    let focus = state.pages.confirm_focus.clone();
    let focus = focus.unwrap_or_else(|| cx.focus_handle());
    state.pages.confirm_focus = Some(focus.clone());
    if std::mem::take(&mut state.pages.confirm_opened) {
        let before = window.focused(cx).filter(|before| *before != focus);
        state.pages.confirm_before = before.or(state.pages.confirm_before.take());
        window.focus(&focus, cx);
    }
    let confirm = &state.pending_confirm.as_ref()?.confirm;
    let danger = confirm.danger;
    let weak = cx.entity().downgrade();
    let seq = state.pages.confirm_seq;
    // The dialog closes itself after a yes, which may have asked the next
    // question already.
    let answer = move |yes: bool, window: &mut Window, cx: &mut gpui::App| {
        let _ = weak.update(cx, |this, cx| {
            if this.pages.confirm_seq == seq {
                this.answer_confirm(yes, window, cx)
            }
        });
    };
    let no = answer.clone();
    let dialog = confirm_dialog(
        confirm,
        move |window, cx| answer(true, window, cx),
        move |window, cx| no(false, window, cx),
        cx,
    );
    Some(
        div()
            .absolute()
            .inset_0()
            .track_focus(&focus)
            .on_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    let yes = match ev.keystroke.key.as_str() {
                        // Still down from what brought the question up.
                        "enter" if ev.is_held => return cx.stop_propagation(),
                        "escape" => false,
                        "enter" if !danger => true,
                        _ => return,
                    };
                    cx.stop_propagation();
                    this.answer_confirm(yes, window, cx);
                }),
            )
            .child(dialog)
            .into_any_element(),
    )
}

/// `<PromptDialog>`.
fn render_prompt(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let prompt = state.pending_prompt.as_ref()?;
    let t = cx.az().clone();
    let default = prompt.default_value.clone();
    let placeholder = prompt.placeholder.clone().unwrap_or_default();
    let password = prompt.password;
    // Typing replaces what is suggested, but not a file's extension.
    let stem = prompt.default_value.rfind('.').filter(|at| *at > 0);
    let replaced = stem
        .filter(|_| prompt.file_name)
        .unwrap_or(prompt.default_value.len());
    let input_id = ("prompt-input", state.pages.prompt_seq);
    let input = keyed_input(input_id, window, cx, move |s| {
        let s = s.placeholder(placeholder).default_value(default);
        if password {
            s.masked(true)
        } else {
            s
        }
    });
    if std::mem::take(&mut state.pages.prompt_opened) {
        crate::ui::field::focus(&input, window, cx);
        input.update(cx, |input, cx| input.set_selected_range(0..replaced, cx));
    }
    let current = value(&input, cx);
    let enabled = !current.trim().is_empty();
    let title = prompt.title.clone();
    let message = prompt.message.clone();
    let confirm_label = prompt
        .confirm_label
        .clone()
        .unwrap_or_else(|| "Save".into());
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
        .capture_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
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
            }),
        )
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(title),
        )
        .children(message.map(|m| div().mt_1().text_sm_tw().text_color(t.text_muted).child(m)))
        .child(
            div().mt_4().child(
                field_frame(&input, window, cx)
                    .px_3p5()
                    .py_3()
                    .child(bare_input(&input, false).text_sm_tw()),
            ),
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
    fn resolve_key_picker(&mut self, answer: Option<SignIn>, cx: &mut Context<Self>) {
        if let Some(p) = self.key_picker.take() {
            let _ = p.resolve.send(answer);
        }
        cx.notify();
    }
}

/// Asks for a password or a key when a host has neither.
fn render_select_key(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    use crate::ui::icon::{icon, IconName};
    let picker = state.key_picker.as_mut()?;
    let t = cx.az().clone();
    let host = picker.host.clone();
    let focus_password = std::mem::take(&mut picker.focus_password);
    let only_keys = picker.only_keys;
    let password = keyed_input(
        gpui::ElementId::Name(format!("sign-in-password-{}", host.id).into()),
        window,
        cx,
        |s| s.masked(true).placeholder("Password"),
    );
    if focus_password {
        crate::ui::field::focus(&password, window, cx);
    }
    let keys = state.keys.clone();
    let list = (!keys.is_empty()).then(|| {
        let list = div()
            .id("select-key-list")
            .flex()
            .flex_col()
            .gap_2()
            .children(keys.iter().map(|key| {
                let id = key.id.clone();
                div()
                    .id(gpui::ElementId::Name(
                        format!("select-key-{}", key.id).into(),
                    ))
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
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.resolve_key_picker(Some(SignIn::Key(id.clone())), cx)
                    }))
                    .child(icon(IconName::KeyRound).size(18.).color(t.accent))
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(key.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(key.fingerprint.clone()),
                            ),
                    )
            }));
        div()
            .mt_4()
            .child(
                div()
                    .mb_2()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child(if only_keys {
                        "Your keys"
                    } else {
                        "Or use a key"
                    }),
            )
            .child(div().max_h(crate::ui::r(16.)).flex().flex_col().child(
                crate::ui::scroll::vscroll("select-key-scroll", list, window, cx),
            ))
    });
    let use_password = {
        let password = password.clone();
        move |this: &mut AppState, cx: &mut Context<AppState>| {
            let typed = value(&password, cx);
            if !typed.is_empty() {
                this.resolve_key_picker(Some(SignIn::Password(typed)), cx);
            }
        }
    };
    let on_enter = use_password.clone();
    let password_row = field_frame(&password, window, cx)
        .mt_4()
        .px_3p5()
        .py_2p5()
        .child(crate::ui::field::input_slot(
            bare_input(&password, false).text_sm_tw(),
        ));
    let panel = dialog_panel(28., cx)
        .rounded_2xl_tw()
        .border_color(t.border_subtle)
        .shadow(crate::ui::overlay::shadow_2xl(gpui::black().opacity(0.25)))
        .capture_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            match ev.keystroke.key.as_str() {
                "enter" => {
                    cx.stop_propagation();
                    on_enter(this, cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.resolve_key_picker(None, cx);
                }
                _ => {}
            }
        }))
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(format!("Sign in to {}", host.name)),
        )
        .child(
            div()
                .mt_1()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(format!(
                    "How does {} sign in? Azalea keeps it with this host, so you're asked once.",
                    host.username
                )),
        )
        .when(!only_keys, |d| d.child(password_row))
        .when(only_keys && list.is_none(), |d| {
            d.child(
                div()
                    .mt_4()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child("You have no keys yet. Make one in Keychain, then add its public half to ~/.ssh/authorized_keys on the server."),
            )
        })
        .children(list)
        .child(
            div()
                .mt_5()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("select-key-cancel")
                        .secondary()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.resolve_key_picker(None, cx))),
                )
                .when(!only_keys, |d| {
                    d.child(
                        button("sign-in-connect")
                            .primary()
                            .label("Connect")
                            .on_click(cx.listener(move |this, _, _, cx| use_password(this, cx))),
                    )
                }),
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

/// How long a question about a key is there before Enter means yes: until
/// then it was meant for something else.
const TIME_TO_READ: std::time::Duration = std::time::Duration::from_millis(600);

/// A question about a server's key. It has the keyboard while it is open:
/// Escape says no, Enter says yes unless that is dangerous. `answer` can be
/// called twice, and only the first time counts.
fn key_question(
    state: &mut AppState,
    session: &str,
    confirm: &crate::ui::overlay::Confirm,
    answer: impl Fn(bool, &mut AppState, &mut Context<AppState>) + 'static,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let focus = state.pages.key_focus.clone();
    let focus = focus.unwrap_or_else(|| cx.focus_handle());
    state.pages.key_focus = Some(focus.clone());
    let new = !matches!(&state.pages.key_question, Some((asked, _)) if asked == session);
    if new {
        let before = window.focused(cx).filter(|before| *before != focus);
        state.pages.key_before = before.or(state.pages.key_before.take());
        state.pages.key_question = Some((session.to_string(), std::time::Instant::now()));
        window.focus(&focus, cx);
    }
    let asked = state.pages.key_question.as_ref().map(|(_, at)| *at);
    let (weak, before) = (cx.entity().downgrade(), state.pages.key_before.clone());
    let answer = std::rc::Rc::new(move |yes: bool, window: &mut Window, cx: &mut gpui::App| {
        let _ = weak.update(cx, |this, cx| answer(yes, this, cx));
        if let Some(before) = &before {
            window.focus(before, cx);
        }
    });
    let (yes, no, key) = (answer.clone(), answer.clone(), answer);
    let danger = confirm.danger;
    let dialog = confirm_dialog(
        confirm,
        move |window, cx| yes(true, window, cx),
        move |window, cx| no(false, window, cx),
        cx,
    );
    div()
        .absolute()
        .inset_0()
        .track_focus(&focus)
        .on_key_down(move |ev, window, cx| {
            let read = asked.is_some_and(|at| at.elapsed() > TIME_TO_READ);
            match ev.keystroke.key.as_str() {
                "escape" => key(false, window, cx),
                "enter" if read && !ev.is_held && !danger => key(true, window, cx),
                "enter" => {}
                _ => return,
            }
            cx.stop_propagation();
        })
        .child(dialog)
        .into_any_element()
}

/// The "Server key changed" confirm.
fn render_key_mismatch(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let m = state.key_mismatches.first()?.clone();
    let confirm = crate::ui::overlay::Confirm::new(
        "Server key changed",
        format!(
            "The host key for {}:{} has changed.\n\nOld: {}\nNew: {}\n\nThis can mean the server was reinstalled, or that someone is intercepting the connection. Replace the saved key and connect?",
            m.hostname, m.port, m.old_fingerprint, m.new_fingerprint
        ),
    )
    .confirm_label("Replace & connect")
    .danger();
    let session = m.session_id.clone();
    let answer = move |yes: bool, this: &mut AppState, cx: &mut Context<AppState>| {
        this.key_mismatches.retain(|k| k.session_id != session);
        cx.notify();
        if yes {
            let core = crate::bridge::core(cx);
            match crate::api::trust_host_key(&core, session.clone()) {
                Ok(_) => this.restart_session(&session, cx),
                Err(e) => this.set_status(e, cx),
            }
        }
    };
    Some(key_question(
        state,
        &m.session_id,
        &confirm,
        answer,
        window,
        cx,
    ))
}

/// The "Unknown server key" confirm.
fn render_unknown_host_key(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    let k = state.unknown_host_keys.first()?.clone();
    let confirm = crate::ui::overlay::Confirm::new(
        format!("First time on {}", k.hostname),
        format!(
            "This is how {}:{} identifies itself:\n\n{}\n{}\n\nOn a first connection this is normal. If you know the server's fingerprint, check that it is this one. Azalea remembers it and warns you if it ever changes.",
            k.hostname, k.port, k.key_type, k.fingerprint
        ),
    )
    .confirm_label("Trust & connect");
    let session = k.session_id.clone();
    let answer = move |yes: bool, this: &mut AppState, cx: &mut Context<AppState>| {
        let before = this.unknown_host_keys.len();
        this.unknown_host_keys.retain(|x| x.session_id != session);
        if this.unknown_host_keys.len() != before {
            let told = crate::api::respond_host_key(session.clone(), yes);
            if let (Err(e), true) = (told, yes) {
                this.set_status(e, cx);
            }
        }
        cx.notify();
    };
    Some(key_question(
        state,
        &k.session_id,
        &confirm,
        answer,
        window,
        cx,
    ))
}

impl AppState {
    fn answer_auth_prompt(&mut self, answers: Option<Vec<String>>, cx: &mut Context<Self>) {
        if self.auth_prompts.is_empty() {
            return;
        }
        let current = self.auth_prompts.remove(0);
        let _ = crate::api::respond_auth_prompt(current.session_id, answers);
        self.pages.auth_prompt_changed = true;
        cx.notify();
    }
}

/// `<AuthPromptDialog>`.
fn render_auth_prompt(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if !state.unknown_host_keys.is_empty() {
        return None;
    }
    let prompt = state.auth_prompts.first()?.clone();
    let t = cx.az().clone();
    let title = if prompt.name.trim().is_empty() {
        format!("Sign in to {}", prompt.host_name)
    } else {
        prompt.name.trim().to_string()
    };
    let instructions = if prompt.instructions.trim().is_empty() {
        format!("{} asks for more before letting you in.", prompt.host_name)
    } else {
        prompt.instructions.trim().to_string()
    };
    let inputs: Vec<_> = prompt
        .prompts
        .iter()
        .enumerate()
        .map(|(i, field)| {
            let echo = field.echo;
            keyed_input(
                gpui::ElementId::Name(format!("auth-prompt-{}-{}", prompt.seq, i).into()),
                window,
                cx,
                move |s| if echo { s } else { s.masked(true) },
            )
        })
        .collect();
    if std::mem::take(&mut state.pages.auth_prompt_changed) {
        if let Some(first) = inputs.first() {
            crate::ui::field::focus(first, window, cx);
        }
    }
    let collect = {
        let inputs = inputs.clone();
        move |cx: &gpui::App| inputs.iter().map(|s| value(s, cx)).collect::<Vec<_>>()
    };
    let collect = std::rc::Rc::new(collect);
    let c1 = collect.clone();
    let c2 = collect.clone();
    let mut form = div().mt_4().flex().flex_col().gap_3();
    for (i, field) in prompt.prompts.iter().enumerate() {
        let label = field
            .prompt
            .trim()
            .trim_end_matches(|c: char| c == ':' || c.is_whitespace())
            .to_string();
        let label = if label.is_empty() {
            "Answer".to_string()
        } else {
            label
        };
        form = form.child(
            div()
                .flex()
                .flex_col()
                .gap(gpui::px(6.75))
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child(label),
                )
                .child(field_frame(&inputs[i], window, cx).px_3p5().py_2p5().child(
                    crate::ui::field::input_slot(bare_input(&inputs[i], false).text_sm_tw()),
                )),
        );
    }
    form = form.child(
        div()
            .flex()
            .justify_end()
            .gap_2()
            .pt_2()
            .child(
                button("auth-prompt-cancel")
                    .secondary()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.answer_auth_prompt(None, cx))),
            )
            .child(
                button("auth-prompt-ok")
                    .primary()
                    .label("Continue")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let answers = c2(cx);
                        this.answer_auth_prompt(Some(answers), cx)
                    })),
            ),
    );
    let panel = dialog_panel(24., cx)
        .capture_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, _, cx| {
            match ev.keystroke.key.as_str() {
                "enter" => {
                    cx.stop_propagation();
                    let answers = c1(cx);
                    this.answer_auth_prompt(Some(answers), cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.answer_auth_prompt(None, cx);
                }
                _ => {}
            }
        }))
        .child(
            div()
                .text_base_tw()
                .semibold()
                .text_color(t.text)
                .child(title),
        )
        .child(
            div()
                .mt_1()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(instructions),
        )
        .child(form);
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "auth-prompt-backdrop",
        0.5,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.answer_auth_prompt(None, cx));
        })),
        panel,
    ))
}
