//! Quick connect, open sessions and saved workspaces.

use azalea_core::models::Host;
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, ElementId, IntoElement, MouseButton,
    SharedString, Window,
};

use crate::app::AppState;
use crate::components::context_menu::{item, MenuItem, MenuSection};
use crate::components::host_status::{host_avatar, host_color_edge, host_tags_text};
use crate::components::tour::{mark, Mark};
use crate::pages::NavPage;
use crate::prefs;
use crate::theme::{home_action_primary, ActiveAz};
use crate::ui::field::{bare_input, keyed_input, placeholder_color, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::row_in;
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

/// Puts the hosts in `order` first, as they are there.
fn keep_order(hosts: &mut [Host], order: &[String]) {
    hosts.sort_by_key(|h| {
        let place = order.iter().position(|id| *id == h.id);
        place.unwrap_or(order.len())
    });
}

/// Connects without leaving the page. A middle click does the same.
pub fn new_tab_item(host: &Host) -> MenuItem {
    let h = host.clone();
    item(
        "new-tab",
        "Open in a new tab",
        IconName::ExternalLink,
        move |this, _, cx| this.connect_host_behind(h.clone(), cx),
    )
}

/// For `on_aux_click` of whatever stands for a host.
pub fn open_on_middle_click(
    host: &Host,
    cx: &Context<AppState>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let (state, host) = (cx.weak_entity(), host.clone());
    move |ev, _, cx| {
        if ev.is_middle_click() {
            let _ = state.update(cx, |this, cx| this.connect_host_behind(host.clone(), cx));
        }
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
    first.push(new_tab_item(host));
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

/// The home page before the first host: what other SSH clients on this
/// computer already know, one click away.
fn first_hosts(state: &AppState, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let found = state.import_found();
    let total: usize = found.iter().map(|(_, n)| n).sum();
    let busy = state.import_scan_running();
    let choose = crate::ui::controls::button("home-import")
        .secondary()
        .sm()
        .icon(IconName::Folder, 15.)
        .label(if total > 0 {
            "Choose…"
        } else {
            "Import hosts"
        })
        .on_click(cx.listener(|this, _, window, cx| this.open_import_from_ssh(window, cx)));
    if total == 0 {
        return div()
            .flex()
            .flex_col()
            .gap_3()
            .child(if busy {
                "Looking for hosts saved by other SSH clients…"
            } else {
                "Add a host, or import from an SSH config, PuTTY, WinSCP, MobaXterm or Termius."
            })
            .child(div().flex().child(choose))
            .into_any_element();
    }
    let from = found
        .iter()
        .map(|(name, n)| format!("{name} ({n})"))
        .collect::<Vec<_>>()
        .join(", ");
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().medium().text_color(t.text).child(if total == 1 {
            "1 host found on this computer".to_string()
        } else {
            format!("{total} hosts found on this computer")
        }))
        .child(from)
        .child(
            div()
                .mt_2()
                .flex()
                .gap_2()
                .child(
                    crate::ui::controls::button("home-import-all")
                        .sm()
                        .disabled(busy)
                        .icon(IconName::Upload, 15.)
                        .label("Import all")
                        .on_click(cx.listener(|this, _, _, cx| this.import_everything_found(cx))),
                )
                .child(choose),
        )
        .into_any_element()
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
        .on_aux_click(open_on_middle_click(host, cx))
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
                    .label("Save tabs")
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
                    .p_4()
                    .rounded_lg_tw()
                    .bg(t.bg_panel)
                    .text_sm_tw()
                    .text_color(t.text_secondary)
                    .child("Save your open tabs together to reopen them as a workspace."),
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
                                        item("open", "Open", IconName::Play, move |this, _, cx| {
                                            this.open_workspace(a.clone(), cx)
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_workspace(w1.clone(), cx)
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
    let mut sorted = by_recency(&state.hosts);
    keep_order(&mut sorted, &state.pages.home_order);
    let shown: Vec<Host> = if searching {
        sorted
            .into_iter()
            .filter(|h| matches_query(h, &trimmed))
            .collect()
    } else {
        sorted.into_iter().take(RECENT_LIMIT).collect()
    };
    let host_count = state.hosts.len();
    if host_count == 0 && !state.hosts_loading {
        state.import_scan_once(cx);
    }
    let open_sessions = state.tabs.len();
    let subtitle = format!(
        "{host_count} saved {} · {open_sessions} open {}",
        if host_count == 1 { "host" } else { "hosts" },
        if open_sessions == 1 { "tab" } else { "tabs" }
    );
    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);

    let header = super::page_header("Connections", subtitle, cx).child(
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
                    .on_click(cx.listener(|this, _, _, cx| this.open_add_drawer(None, None, cx)))
                    .child(icon(IconName::Plus).size(16.))
                    .child("New host")
                    .child(mark(Mark::NewHost)),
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
                ))
                .child(mark(Mark::Search)),
        );
    let _ = placeholder_color(cx);

    let mut list_header = div()
        .mb_2()
        .flex()
        .min_h_8()
        .items_center()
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
                } else if host_count == 0 {
                    "SSH connections"
                } else {
                    "Recent hosts"
                }),
        );
    if !searching && host_count > 0 {
        list_header = list_header.child(
            div()
                .id("home-all-hosts")
                .cursor_pointer()
                .hover(|s| s.underline())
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
            .bg(t.bg_panel)
            .px_4()
            .py_4()
            .text_sm_tw()
            .border_color(t.border_subtle)
            .text_color(t.text_secondary)
            .map(|d| {
                if searching {
                    d.child("No saved host matches. Press Enter to add it as a new host.")
                } else {
                    d.child(first_hosts(state, cx))
                }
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
            let id = SharedString::from(format!("home-host-in-{}", host.id));
            let row = div().child(host_row(state, host, i, cx));
            ul = ul.child(row_in(id, i, row));
        }
        ul.into_any_element()
    };

    let mut side = div().min_w_0().flex_grow(1.).flex_basis(gpui::rems(24.));
    if open_sessions > 0 {
        let rows = state.tabs.iter().enumerate().map(|(index, tab)| {
            let id = tab.id.clone();
            let row = div()
                .id(SharedString::from(format!("home-tab-{id}")))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2p5()
                .when(index > 0, |d| d.border_t_1().border_color(t.border_subtle))
                .text_sm_tw()
                .text_color(t.text)
                .cursor_pointer()
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.select_tab(&id, cx)))
                .child(icon(IconName::SquareTerminal).size(16.))
                .child(div().min_w_0().truncate().child(tab.title.clone()));
            let id = SharedString::from(format!("home-tab-in-{}", tab.id));
            row_in(id, index, row)
        });
        side = side
            .child(
                div()
                    .mb_2()
                    .min_h_8()
                    .flex()
                    .items_center()
                    .px_1()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child("Open tabs"),
            )
            .child(
                div()
                    .mb_5()
                    .rounded_lg_tw()
                    .overflow_hidden()
                    .bg(t.bg_panel)
                    .border_1()
                    .border_color(t.border_subtle)
                    .children(rows),
            );
    }
    side = side.child(workspaces_section(state, cx));
    let content = div()
        .mx_auto()
        .w_full()
        .max_w(crate::ui::r(68.))
        .child(header)
        .child(search_box)
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_5()
                .child(
                    div()
                        .min_w_0()
                        .flex_grow(2.)
                        .flex_basis(gpui::rems(30.))
                        .child(list_header)
                        .child(list),
                )
                .child(side),
        );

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

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, connected: i64) -> Host {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "hostname": id, "port": 22, "username": "root",
            "auth_type": "key", "key_id": null, "group_id": null,
            "last_connected_at": connected, "created_at": 0, "updated_at": 0,
        }))
        .unwrap()
    }

    fn ids(hosts: &[Host]) -> Vec<&str> {
        hosts.iter().map(|h| h.id.as_str()).collect()
    }

    #[test]
    fn the_list_stays_while_hosts_open_behind_it() {
        let order = ["a".to_string(), "b".to_string()];
        let mut hosts = by_recency(&[host("a", 2), host("b", 9), host("new", 5)]);
        assert_eq!(ids(&hosts), ["b", "new", "a"]);
        keep_order(&mut hosts, &order);
        assert_eq!(ids(&hosts), ["a", "b", "new"]);
        // Nothing kept: the latest first.
        let mut hosts = by_recency(&hosts);
        keep_order(&mut hosts, &[]);
        assert_eq!(ids(&hosts), ["b", "new", "a"]);
    }
}
