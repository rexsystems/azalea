//! HomePage.tsx: greeting, quick find and recent hosts.

use azalea_core::models::Host;
use gpui::{
    div, prelude::*, px, AnyElement, Context, ElementId, IntoElement, MouseButton, SharedString,
    Window,
};

use crate::app::AppState;
use crate::components::context_menu::{item, MenuSection};
use crate::components::host_status::{host_avatar, host_color_edge, host_tags_text};
use crate::pages::NavPage;
use crate::prefs;
use crate::theme::{home_action_primary, ActiveAz};
use crate::ui::field::{bare_input, keyed_input, placeholder_color, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::Tw;
use crate::util::{format_host_endpoint, format_relative_time};

pub const RECENT_LIMIT: usize = 6;

pub fn matches_query(host: &Host, q: &str) -> bool {
    host.name.to_lowercase().contains(q)
        || host.hostname.to_lowercase().contains(q)
        || host.username.to_lowercase().contains(q)
        || host
            .options
            .tags
            .iter()
            .any(|t| t.to_lowercase().contains(q))
}

pub fn by_recency(hosts: &[Host]) -> Vec<Host> {
    let mut sorted = hosts.to_vec();
    sorted.sort_by(|a, b| {
        let ac = a.last_connected_at.unwrap_or(0);
        let bc = b.last_connected_at.unwrap_or(0);
        bc.cmp(&ac).then(b.updated_at.cmp(&a.updated_at))
    });
    sorted
}

fn greeting() -> &'static str {
    use chrono::Timelike;
    let h = chrono::Local::now().hour();
    if (5..12).contains(&h) {
        "Good morning"
    } else if (12..18).contains(&h) {
        "Good afternoon"
    } else if (18..22).contains(&h) {
        "Good evening"
    } else {
        "Good night"
    }
}

pub fn host_menu(host: &Host, connecting: bool) -> Vec<MenuSection> {
    let mut first = Vec::new();
    let h = host.clone();
    first.push(
        item("connect", "Connect", IconName::Play, move |this, _, cx| {
            this.connect_host(h.clone(), cx)
        })
        .disabled(connecting),
    );
    if host.mac_address.as_deref().is_some_and(|m| !m.is_empty()) {
        let h = host.clone();
        first.push(item(
            "wake",
            "Wake up",
            IconName::Zap,
            move |this, _, cx| this.wake_host(&h, cx),
        ));
    }
    let h = host.clone();
    first.push(item(
        "run-command",
        "Run command…",
        IconName::SquareTerminal,
        move |this, _, cx| this.run_command_on(vec![h.clone()], cx),
    ));
    let h1 = host.clone();
    let h2 = host.clone();
    let h3 = host.clone();
    vec![
        MenuSection(first),
        MenuSection(vec![
            item("edit", "Edit", IconName::Pencil, move |this, _, cx| {
                this.open_edit_drawer(h1.clone(), cx)
            }),
            item(
                "copy-ssh",
                "Copy SSH command",
                IconName::Copy,
                move |_, _, cx| AppState::copy_ssh_command(&h2, cx),
            ),
        ]),
        MenuSection(vec![item(
            "delete",
            "Delete",
            IconName::Trash2,
            move |this, _, cx| this.request_delete_host(h3.clone(), cx),
        )
        .danger()]),
    ]
}

fn page_menu() -> Vec<MenuSection> {
    vec![
        MenuSection(vec![
            item("add-server", "New host", IconName::Plus, |this, _, cx| {
                this.open_add_drawer(None, None, cx)
            }),
            item("add-group", "New group", IconName::Folder, |this, _, cx| {
                this.add_group(cx)
            }),
            item(
                "local-terminal",
                "Local terminal",
                IconName::SquareTerminal,
                |this, _, cx| {
                    this.open_local_terminal(cx);
                },
            ),
        ]),
        MenuSection(vec![item(
            "all-hosts",
            "All hosts",
            IconName::Server,
            |this, window, cx| this.navigate(NavPage::Hosts, window, cx),
        )]),
    ]
}

/// One row of a host list (`<li><button>` in HomePage).
pub fn host_row(
    state: &AppState,
    host: &Host,
    index: usize,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let connecting = state.connecting_host_id.as_deref() == Some(host.id.as_str());
    let hide = prefs::hide_host_addresses();
    let tags = host_tags_text(host);
    let mut endpoint = format_host_endpoint(&host.username, &host.hostname, hide);
    if !tags.is_empty() {
        endpoint.push_str(" · ");
        endpoint.push_str(&tags);
    }
    let right: SharedString = if connecting {
        "Connecting…".into()
    } else if let Some(ts) = host.last_connected_at {
        format_relative_time(ts).into()
    } else {
        "Never connected".into()
    };
    let menu_host = host.clone();
    let click_host = host.clone();
    let probe = state.host_probe(&host.id).cloned();
    div()
        .id(ElementId::Name(format!("home-host-{}", host.id).into()))
        .when(index > 0, |d| d.border_t_1().border_color(t.border_subtle))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let connecting = this.connecting_host_id.as_deref() == Some(menu_host.id.as_str());
                this.open_menu(ev.position, host_menu(&menu_host, connecting), cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .id(ElementId::Name(format!("home-host-btn-{}", host.id).into()))
                .relative()
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .px_3p5()
                .py_3()
                .when(connecting, |d| d.opacity(0.5))
                .when(!connecting, |d| {
                    d.hover(move |s| s.bg(t.bg_card_hover)).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.connect_host(click_host.clone(), cx)
                        }),
                    )
                })
                .children(host_color_edge(host, cx))
                .child(host_avatar(host, probe.as_ref(), 36., 9., cx))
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
                                .child(host.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(endpoint),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs_tw()
                        .text_color(if connecting { t.accent } else { t.text_muted })
                        .child(right),
                ),
        )
        .into_any_element()
}

/// `<WorkspacesSection>`.
pub fn workspaces_section(state: &AppState, cx: &mut Context<AppState>) -> AnyElement {
    use crate::ui::controls::button;
    let t = cx.az().clone();
    let busy = state.workspaces.busy;
    let items = state.visible_workspaces().to_vec();
    let mut section = div().mb_6().child(
        div()
            .mb_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_1()
            .child(
                div()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child("Workspaces"),
            )
            .child(
                button("ws-save")
                    .ghost()
                    .sm()
                    .disabled(!state.can_save_workspace() || busy)
                    .label("Save current tabs")
                    .on_click(cx.listener(|this, _, _, cx| this.save_workspace(cx))),
            ),
    );
    if let Some(err) = &state.workspaces.error {
        section = section.child(
            div()
                .mb_2()
                .px_1()
                .text_sm_tw()
                .text_color(t.danger)
                .child(err.clone()),
        );
    }
    if busy {
        section = section.child(
            div()
                .mb_2()
                .px_1()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child("Opening workspace…"),
        );
    }
    if items.is_empty() {
        return section
            .child(
                div()
                    .px_1()
                    .text_sm_tw()
                    .text_color(t.text_muted)
                    .child("No saved workspaces. Open some sessions, then save your tabs here."),
            )
            .into_any_element();
    }
    let mut list = div()
        .overflow_hidden()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel);
    for (index, ws) in items.into_iter().enumerate() {
        let (w1, w2, w3, w4) = (ws.clone(), ws.clone(), ws.clone(), ws.clone());
        let n = ws.tabs.len();
        list =
            list.child(
                div()
                    .id(ElementId::Name(format!("ws-{}", ws.id).into()))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_3p5()
                    .py_2p5()
                    .when(index > 0, |d| d.border_t_1().border_color(t.border_subtle))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            let (a, b, c) = (w4.clone(), w4.clone(), w4.clone());
                            let busy = this.workspaces.busy;
                            this.open_menu(
                                ev.position,
                                vec![
                                    MenuSection(vec![
                                        item("open", "Open", IconName::Play, move |this, w, cx| {
                                            this.open_workspace(a.clone(), w, cx)
                                        })
                                        .disabled(busy),
                                        item(
                                            "rename",
                                            "Rename",
                                            IconName::Pencil,
                                            move |this, _, cx| this.rename_workspace(b.clone(), cx),
                                        )
                                        .disabled(busy),
                                    ]),
                                    MenuSection(vec![item(
                                        "delete",
                                        "Delete",
                                        IconName::Trash2,
                                        move |this, _, cx| this.delete_workspace(c.clone(), cx),
                                    )
                                    .danger()
                                    .disabled(busy)]),
                                ],
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex_basis(px(160.))
                            .child(
                                div()
                                    .text_sm_tw()
                                    .medium()
                                    .text_color(t.text)
                                    .child(ws.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs_tw()
                                    .text_color(t.text_muted)
                                    .child(format!("{n} {}", if n == 1 { "tab" } else { "tabs" })),
                            ),
                    )
                    .child(
                        button(ElementId::Name(format!("ws-open-{}", ws.id).into()))
                            .secondary()
                            .sm()
                            .disabled(busy)
                            .label("Open")
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.open_workspace(w1.clone(), w, cx)
                            })),
                    )
                    .child(
                        button(ElementId::Name(format!("ws-rename-{}", ws.id).into()))
                            .ghost()
                            .sm()
                            .disabled(busy)
                            .label("Rename")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.rename_workspace(w2.clone(), cx)
                            })),
                    )
                    .child(
                        button(ElementId::Name(format!("ws-delete-{}", ws.id).into()))
                            .ghost()
                            .sm()
                            .disabled(busy)
                            .label("Delete")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_workspace(w3.clone(), cx)
                            })),
                    ),
            );
    }
    section.child(list).into_any_element()
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let search = keyed_input("home-search", window, cx, |s| {
        s.placeholder("Find a host or type ssh user@hostname…")
    });
    let query = value(&search, cx);
    let trimmed = query.trim().to_lowercase();
    let searching = !trimmed.is_empty();
    let sorted = by_recency(&state.hosts);
    let shown: Vec<Host> = if searching {
        sorted
            .into_iter()
            .filter(|h| matches_query(h, &trimmed))
            .collect()
    } else {
        sorted.into_iter().take(RECENT_LIMIT).collect()
    };
    let host_count = state.hosts.len();
    let open_sessions = state.tabs.len();
    let subtitle = if host_count == 0 {
        "Add an SSH host to get started.".to_string()
    } else if open_sessions > 0 {
        format!(
            "{open_sessions} open {}",
            if open_sessions == 1 {
                "session"
            } else {
                "sessions"
            }
        )
    } else {
        format!(
            "{host_count} saved {}",
            if host_count == 1 { "host" } else { "hosts" }
        )
    };
    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);

    let header = div()
        .mb_6()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_end()
        .justify_between()
        .gap_3()
        .child(
            div()
                .min_w_0()
                .child(
                    div()
                        .text_3xl_tw()
                        .semibold()
                        .text_color(t.text)
                        .child(greeting()),
                )
                .child(
                    div()
                        .mt(crate::ui::r(0.375))
                        .text_sm_tw()
                        .text_color(t.text_muted)
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap_2()
                .child(
                    div()
                        .id("home-local")
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_xl_tw()
                        .border_1()
                        .px_3p5()
                        .py_2p5()
                        .text_sm_tw()
                        .medium()
                        .border_color(t.border_subtle)
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_local_terminal(cx);
                        }))
                        .child(icon(IconName::SquareTerminal).size(16.))
                        .child("Local terminal"),
                )
                .child(
                    div()
                        .id("home-new-host")
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_xl_tw()
                        .px_3p5()
                        .py_2p5()
                        .text_sm_tw()
                        .medium()
                        .bg(primary_bg)
                        .text_color(primary_fg)
                        .hover(move |s| s.bg(primary_hover))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_add_drawer(None, None, cx)),
                        )
                        .child(icon(IconName::Plus).size(16.))
                        .child("New host"),
                ),
        );

    let focused = crate::ui::field::is_focused(&search, window, cx);
    let search_state = search.clone();
    let search_box = div()
        .id("home-search-box")
        .relative()
        .mb_6()
        .flex_none()
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .capture_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "enter" => {
                        let q = value(&search_state, cx);
                        let trimmed = q.trim().to_lowercase();
                        if trimmed.is_empty() {
                            return;
                        }
                        let matches: Vec<Host> = this
                            .hosts
                            .iter()
                            .filter(|h| matches_query(h, &trimmed))
                            .cloned()
                            .collect();
                        if matches.len() == 1 {
                            this.connect_host(matches[0].clone(), cx);
                        } else if matches.is_empty() {
                            this.quick_connect(&q, cx);
                        }
                        cx.stop_propagation();
                    }
                    "escape" => {
                        crate::ui::field::set_value(&search_state, "", window, cx);
                    }
                    _ => {}
                }
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .rounded_xl_tw()
                .border_1()
                .py_3()
                .pl_10()
                .pr_3p5()
                .text_sm_tw()
                .bg(t.bg_input)
                .border_color(if focused { t.accent } else { t.border_subtle })
                .text_color(t.text)
                .child(
                    div()
                        .absolute()
                        .left_3p5()
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .text_color(t.text_muted)
                        .child(icon(IconName::Search).size(17.)),
                )
                .child(crate::ui::field::input_slot(
                    bare_input(&search, false).text_sm_tw(),
                )),
        );
    let _ = placeholder_color(cx);

    let mut list_header = div()
        .mb_2()
        .flex()
        .items_baseline()
        .justify_between()
        .gap_3()
        .px_1()
        .child(
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .child(if searching {
                    "Matching hosts"
                } else {
                    "Recent"
                }),
        );
    if !searching && host_count > RECENT_LIMIT {
        list_header = list_header.child(
            div()
                .id("home-all-hosts")
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .on_click(
                    cx.listener(|this, _, window, cx| this.navigate(NavPage::Hosts, window, cx)),
                )
                .child(format!("All {host_count} hosts")),
        );
    }
    let list: AnyElement = if shown.is_empty() {
        div()
            .rounded_xl_tw()
            .border_1()
            .border_dashed()
            .px_4()
            .py_8()
            .text_center()
            .text_sm_tw()
            .border_color(t.border_subtle)
            .text_color(t.text_muted)
            .child(if searching {
                "No saved host matches. Press Enter to add it as a new host."
            } else {
                "No hosts yet. Use New host to add your first one."
            })
            .into_any_element()
    } else {
        let mut ul = div()
            .overflow_hidden()
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_panel);
        for (i, host) in shown.iter().enumerate() {
            ul = ul.child(host_row(state, host, i, cx));
        }
        ul.into_any_element()
    };

    let workspaces = workspaces_section(state, cx);
    let content = div()
        .mx_auto()
        .w_full()
        .max_w(crate::ui::r(48.))
        .child(header)
        .child(search_box)
        .child(workspaces)
        .child(div().child(list_header).child(list));

    let inner = div()
        .id("home-scroll")
        .flex()
        .flex_col()
        .px_6()
        .pt_6()
        .pb_6()
        .child(content);
    div()
        .id("home-page")
        .flex()
        .size_full()
        .min_h_0()
        .flex_col()
        .overflow_hidden()
        .bg(t.bg_base)
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                this.open_menu(ev.position, page_menu(), cx)
            }),
        )
        .child(
            crate::ui::scroll::vscroll("home-scroll-area", inner, window, cx)
                .flex_1()
                .size_full(),
        )
        .into_any_element()
}
