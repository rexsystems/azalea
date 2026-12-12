//! components/ui/SelectHostDialog.tsx.

use std::rc::Rc;

use gpui::{
    div, prelude::*, px, AnyElement, App, ElementId, Focusable, KeyDownEvent, SharedString, Window,
};

use crate::api::Host;
use crate::components::host_status::host_avatar;
use crate::prefs;
use crate::theme::ActiveAz;
use crate::ui::controls::button;
use crate::ui::field::{bare_input, field_frame, keyed_input, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::overlay::backdrop;
use crate::ui::scroll::vscroll;
use crate::ui::style::{r, Tw};
use crate::util::{format_host_endpoint, format_relative_time};

#[derive(Clone)]
pub struct OpenSessionOption {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub local: bool,
}

pub struct SelectHostProps {
    pub id: &'static str,
    pub title: SharedString,
    pub message: Option<SharedString>,
    pub hosts: Vec<Host>,
    pub sessions: Vec<OpenSessionOption>,
    pub busy: bool,
    /// (ok, message) once an install finished.
    pub result: Option<(bool, String)>,
    pub on_select: Rc<dyn Fn(Host, &mut Window, &mut App)>,
    pub on_select_session: Option<Rc<dyn Fn(String, &mut Window, &mut App)>>,
    pub on_cancel: Rc<dyn Fn(&mut Window, &mut App)>,
}

#[derive(Clone)]
enum Entry {
    Session(OpenSessionOption),
    Host(Host),
}

const SEARCH_THRESHOLD: usize = 6;

pub fn select_host_dialog(p: SelectHostProps, window: &mut Window, cx: &mut App) -> AnyElement {
    let t = cx.az().clone();
    let hide = prefs::hide_host_addresses();
    let query_state = keyed_input(
        ElementId::Name(format!("{}-q", p.id).into()),
        window,
        cx,
        |s| s.placeholder("Search by name, user or address"),
    );
    let active_state = window.use_keyed_state(
        ElementId::Name(format!("{}-active", p.id).into()),
        cx,
        |_, _| 0usize,
    );
    let opened = window.use_keyed_state(
        ElementId::Name(format!("{}-opened", p.id).into()),
        cx,
        |_, _| false,
    );

    let show_sessions = !p.sessions.is_empty() && p.on_select_session.is_some();
    let total = if show_sessions { p.sessions.len() } else { 0 } + p.hosts.len();
    let searchable = total >= SEARCH_THRESHOLD;
    // useDialogFocus: the dialog takes the keyboard while it is open, so
    // arrows, Enter and Escape reach it and nothing types into the terminal
    // underneath.
    let panel_focus = window
        .use_keyed_state(
            ElementId::Name(format!("{}-focus", p.id).into()),
            cx,
            |_, cx| cx.focus_handle(),
        )
        .read(cx)
        .clone();
    if !*opened.read(cx) {
        opened.update(cx, |o, _| *o = true);
        if searchable {
            let h = query_state.read(cx).focus_handle(cx);
            window.focus(&h, cx);
        } else {
            window.focus(&panel_focus, cx);
        }
    }
    let q = value(&query_state, cx).trim().to_lowercase();
    let inc = |v: &str| v.to_lowercase().contains(&q);
    let session_entries: Vec<Entry> = if show_sessions {
        p.sessions.clone()
    } else {
        Vec::new()
    }
    .into_iter()
    .filter(|s| q.is_empty() || inc(&s.title) || inc(&s.subtitle))
    .map(Entry::Session)
    .collect();
    let mut hosts: Vec<Host> = p
        .hosts
        .iter()
        .filter(|h| {
            q.is_empty()
                || inc(&h.name)
                || inc(&h.hostname)
                || inc(&h.username)
                || h.options.tags.iter().any(|tag| inc(tag))
        })
        .cloned()
        .collect();
    hosts.sort_by(|a, b| {
        b.last_connected_at
            .unwrap_or(0)
            .cmp(&a.last_connected_at.unwrap_or(0))
            .then_with(|| crate::util::locale_cmp(&a.name, &b.name))
    });
    let n_sessions = session_entries.len();
    let entries: Vec<Entry> = session_entries
        .into_iter()
        .chain(hosts.into_iter().map(Entry::Host))
        .collect();
    let mut active = *active_state.read(cx);
    if active >= entries.len().max(1) {
        active = entries.len().saturating_sub(1);
        active_state.update(cx, |a, _| *a = active);
    }

    let on_select = p.on_select.clone();
    let on_session = p.on_select_session.clone();
    let busy = p.busy;
    let choose: Rc<dyn Fn(&Entry, &mut Window, &mut App)> =
        Rc::new(move |e: &Entry, window, cx| {
            if busy {
                return;
            }
            match e {
                Entry::Session(s) => {
                    if let Some(f) = &on_session {
                        f(s.id.clone(), window, cx)
                    }
                }
                Entry::Host(h) => on_select(h.clone(), window, cx),
            }
        });

    let heading: SharedString = match &p.result {
        Some((true, _)) => "Key installed".into(),
        Some((false, _)) => "Install failed".into(),
        None => p.title.clone(),
    };

    let render_entry = |entry: &Entry, index: usize| -> AnyElement {
        let is_active = index == active;
        let (name, detail, meta, avatar): (String, String, Option<String>, AnyElement) = match entry
        {
            Entry::Session(s) => (
                s.title.clone(),
                if s.local {
                    s.subtitle.clone()
                } else if hide {
                    s.subtitle.split('@').next().unwrap_or("").to_string()
                } else {
                    s.subtitle.clone()
                },
                Some("Open".into()),
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size_8()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border_subtle)
                    .text_color(t.text_secondary)
                    .child(icon(IconName::SquareTerminal).size(16.))
                    .into_any_element(),
            ),
            Entry::Host(h) => (
                h.name.clone(),
                format_host_endpoint(&h.username, &h.hostname, hide),
                h.last_connected_at.map(format_relative_time),
                host_avatar(h, None, 32., 8., cx),
            ),
        };
        let e = entry.clone();
        let choose = choose.clone();
        let hover_state = active_state.clone();
        div()
            .id(ElementId::NamedInteger(
                "select-host-row".into(),
                index as u64,
            ))
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(r(0.75))
            .rounded_lg_tw()
            .px(r(0.625))
            .py(r(0.5))
            .cursor_pointer()
            .bg(if is_active {
                t.bg_card_hover
            } else {
                gpui::transparent_black()
            })
            .on_mouse_move(move |_, _, cx| {
                if *hover_state.read(cx) != index {
                    hover_state.update(cx, |a, cx| {
                        *a = index;
                        cx.notify();
                    });
                }
            })
            .on_click(move |_, window, cx| choose(&e, window, cx))
            .child(avatar)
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
                            .text_color(t.text_muted)
                            .child(detail),
                    ),
            )
            .children(meta.map(|m| {
                div()
                    .flex_none()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(m)
            }))
            .into_any_element()
    };

    let section = |label: &'static str| {
        div()
            .px(r(0.625))
            .pb(r(0.25))
            .pt(r(0.5))
            .text_xs_tw()
            .medium()
            .text_color(t.text_muted)
            .child(label)
    };

    let mut panel = div()
        .id(ElementId::Name(format!("{}-panel", p.id).into()))
        .occlude()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .max_w(r(28.))
        .max_h(px(36. * 18.).min(window.viewport_size().height * 0.85))
        .overflow_hidden()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border)
        .bg(t.bg_panel)
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex_none()
                .px_5()
                .pb_3()
                .pt_5()
                .child(
                    div()
                        .text_base_tw()
                        .semibold()
                        .text_color(t.text)
                        .child(heading.clone()),
                )
                .when(p.result.is_none(), |d| {
                    d.children(
                        p.message
                            .clone()
                            .map(|m| div().mt_1().text_sm_tw().text_color(t.text_muted).child(m)),
                    )
                }),
        );

    let cancel = p.on_cancel.clone();
    if let Some((ok, msg)) = p.result.clone() {
        panel = panel
            .child(
                div()
                    .px_5()
                    .text_sm_tw()
                    .text_color(if ok { t.text_secondary } else { t.danger })
                    .child(msg),
            )
            .child(
                div().flex().justify_end().px_5().py_4().child(
                    button(ElementId::Name(format!("{}-ok", p.id).into()))
                        .label("OK")
                        .on_click(move |_, window, cx| cancel(window, cx)),
                ),
            );
    } else if p.busy {
        panel = panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_5()
                    .pb_2()
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child(icon(IconName::Loader2).size(16.).spin())
                    .child("Connecting and installing key…"),
            )
            .child(
                div().flex().justify_end().px_5().py_4().child(
                    button(ElementId::Name(format!("{}-cancel-busy", p.id).into()))
                        .secondary()
                        .disabled(true)
                        .label("Cancel"),
                ),
            );
    } else {
        if searchable {
            panel = panel.child(
                div().relative().mx_5().mb_2().flex_none().child(
                    field_frame(&query_state, window, cx)
                        .relative()
                        .py_2()
                        .pl_9()
                        .pr_3()
                        .child(
                            div()
                                .absolute()
                                .left_3()
                                .top_0()
                                .bottom_0()
                                .flex()
                                .items_center()
                                .text_color(t.text_muted)
                                .child(icon(IconName::Search).size(15.)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(bare_input(&query_state, false).text_sm_tw()),
                        ),
                ),
            );
        }
        let list_inner = div()
            .id(ElementId::Name(format!("{}-list", p.id).into()))
            .px(r(0.625))
            .py(r(0.375));
        let list_inner = if total == 0 {
            list_inner.child(
                div()
                    .px(r(0.625))
                    .py_6()
                    .text_center()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child("No saved hosts yet. Add one from Hosts first."),
            )
        } else if entries.is_empty() {
            list_inner.child(
                div()
                    .px(r(0.625))
                    .py_6()
                    .text_center()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child(format!("Nothing matches “{q}”.")),
            )
        } else {
            let mut l = list_inner;
            if n_sessions > 0 {
                l = l.child(section("Open terminals"));
                for (i, e) in entries.iter().take(n_sessions).enumerate() {
                    l = l.child(render_entry(e, i));
                }
            }
            if entries.len() > n_sessions {
                if n_sessions > 0 {
                    l = l.child(section("New session on"));
                }
                for (i, e) in entries.iter().enumerate().skip(n_sessions) {
                    l = l.child(render_entry(e, i));
                }
            }
            l
        };
        panel = panel
            .child(
                vscroll(
                    ElementId::Name(format!("{}-scroll", p.id).into()),
                    list_inner,
                    window,
                    cx,
                )
                .flex_1()
                .border_t_1()
                .border_b_1()
                .border_color(t.border_subtle),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_5()
                    .py_3()
                    .child(div().text_xs_tw().text_color(t.text_muted).child(
                        if entries.len() > 1 {
                            "↑ ↓ to move, Enter to pick"
                        } else {
                            ""
                        },
                    ))
                    .child(
                        button(ElementId::Name(format!("{}-cancel", p.id).into()))
                            .secondary()
                            .label("Cancel")
                            .on_click({
                                let c = p.on_cancel.clone();
                                move |_, window, cx| c(window, cx)
                            }),
                    ),
            );
    }

    let keys_state = active_state.clone();
    let key_entries = entries.clone();
    let key_choose = choose.clone();
    let key_cancel = p.on_cancel.clone();
    let panel =
        panel
            .track_focus(&panel_focus)
            .capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                let len = key_entries.len();
                match ev.keystroke.key.as_str() {
                    "down" | "up" if len > 0 => {
                        cx.stop_propagation();
                        let delta: isize = if ev.keystroke.key == "down" { 1 } else { -1 };
                        keys_state.update(cx, |a, cx| {
                            *a = ((*a as isize + delta + len as isize) % len as isize) as usize;
                            cx.notify();
                        });
                    }
                    "enter" => {
                        cx.stop_propagation();
                        let i = *keys_state.read(cx);
                        if let Some(e) = key_entries.get(i) {
                            key_choose(e, window, cx);
                        }
                    }
                    "escape" => {
                        cx.stop_propagation();
                        if !busy {
                            key_cancel(window, cx);
                        }
                    }
                    _ => {}
                }
            });

    let dismiss = p.on_cancel.clone();
    backdrop(
        ElementId::Name(format!("{}-backdrop", p.id).into()),
        0.5,
        Some(Box::new(move |window, cx| {
            if !busy {
                dismiss(window, cx)
            }
        })),
        panel,
    )
}
