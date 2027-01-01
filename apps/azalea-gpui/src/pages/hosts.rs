//! HostsPage.tsx, HostTile.tsx (HostTile, GroupSection, EmptyHostsState,
//! HostRow, HostListRow) and HostDetail.tsx.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    canvas, div, point, prelude::*, px, relative, AnimationExt, AnyElement, BoxShadow, Context,
    ElementId, Entity, FocusHandle, IntoElement, MouseButton, SharedString, Window,
};
use gpui_component::input::InputState;

use crate::app::AppState;
use crate::components::context_menu::{item, MenuSection};
use crate::components::host_status::{host_avatar, host_color, host_color_edge, host_tags_text};
use crate::pages::home::{new_tab_item, open_on_middle_click};
use crate::prefs;
use crate::theme::{home_action_primary, ActiveAz};
use crate::ui::button;
use crate::ui::field::{bare_input, input_slot, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::row_in;
use crate::ui::scroll::vscroll;
use crate::ui::style::{r, Tw};
use crate::ui::{backdrop, dialog_panel, shadow_2xl};
use crate::util::{format_host_endpoint, format_relative_time, group_hosts_by_group};
use azalea_core::models::{Host, HostGroup};

#[derive(Default)]
pub struct HostsUi {
    list_view: Option<bool>,
    search: Option<Entity<InputState>>,
    focus: Option<FocusHandle>,
    group_pick_host: Option<Host>,
    selected: HashSet<String>,
    focused_id: Option<String>,
    grid_width: Rc<Cell<f32>>,
}

impl HostsUi {
    /// What HostsPage keeps in component state and loses when it unmounts.
    pub fn close_transient(&mut self) {
        self.group_pick_host = None;
        self.selected.clear();
        self.focused_id = None;
    }
}

impl AppState {
    fn hosts_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(s) = &self.pages.hosts.search {
            return s.clone();
        }
        let s = cx
            .new(|cx| InputState::new(window, cx).placeholder("Find a host or ssh user@hostname…"));
        self.pages.hosts.search = Some(s.clone());
        s
    }

    fn filtered_hosts(&self, query: &str) -> Vec<Host> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.hosts.clone();
        }
        self.hosts
            .iter()
            .filter(|h| {
                h.name.to_lowercase().contains(&q)
                    || h.hostname.to_lowercase().contains(&q)
                    || h.username.to_lowercase().contains(&q)
                    || h.options.tags.iter().any(|t| t.to_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }

    fn hosts_toggle_select(&mut self, id: &str, cx: &mut Context<Self>) {
        let sel = &mut self.pages.hosts.selected;
        if !sel.remove(id) {
            sel.insert(id.to_string());
        }
        cx.notify();
    }

    fn selected_hosts(&self) -> Vec<Host> {
        self.hosts
            .iter()
            .filter(|h| self.pages.hosts.selected.contains(&h.id))
            .cloned()
            .collect()
    }

    fn hosts_quick_connect(&mut self, cx: &mut Context<Self>) {
        let q = self
            .pages
            .hosts
            .search
            .as_ref()
            .map(|s| value(s, cx))
            .unwrap_or_default();
        self.quick_connect(&q, cx);
    }
}

fn host_menu(host: &Host, selected: bool) -> Vec<MenuSection> {
    let mut first = Vec::new();
    let h = host.clone();
    first.push(item(
        "connect",
        "Connect",
        IconName::Play,
        move |this, _, cx| this.connect_host(h.clone(), cx),
    ));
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
        "edit",
        "Edit",
        IconName::Pencil,
        move |this, _, cx| this.open_edit_drawer(h.clone(), cx),
    ));
    let id = host.id.clone();
    first.push(item(
        "select",
        if selected { "Deselect" } else { "Select" },
        IconName::Check,
        move |this, _, cx| this.hosts_toggle_select(&id, cx),
    ));
    let h = host.clone();
    first.push(item(
        "add-to-group",
        if host.group_id.is_some() {
            "Move to group…"
        } else {
            "Add to group…"
        },
        IconName::Tag,
        move |this, _, cx| {
            this.pages.hosts.group_pick_host = Some(h.clone());
            cx.notify();
        },
    ));
    let h = host.clone();
    vec![
        MenuSection(first),
        MenuSection(vec![item(
            "delete",
            "Delete",
            IconName::Trash2,
            move |this, _, cx| this.request_delete_host(h.clone(), cx),
        )
        .danger()]),
    ]
}

fn group_menu(group: Option<HostGroup>) -> Vec<MenuSection> {
    let Some(group) = group else {
        return vec![MenuSection(vec![item(
            "add",
            "Add server",
            IconName::Server,
            |this, _, cx| this.open_add_drawer(None, None, cx),
        )])];
    };
    let (g1, g2, g3, g4) = (group.clone(), group.clone(), group.clone(), group.clone());
    let g5 = group.clone();
    vec![
        MenuSection(vec![
            item(
                "open-grid",
                "Connect all in a grid",
                IconName::Columns2,
                move |this, _, cx| {
                    let hosts: Vec<Host> = this
                        .hosts
                        .iter()
                        .filter(|h| h.group_id.as_deref() == Some(g5.id.as_str()))
                        .cloned()
                        .collect();
                    this.open_hosts_in_grid(hosts, cx)
                },
            ),
            item("add", "Add server", IconName::Server, move |this, _, cx| {
                this.open_add_drawer(Some(g1.id.clone()), None, cx)
            }),
            item(
                "run-command",
                "Run command on group…",
                IconName::SquareTerminal,
                move |this, _, cx| {
                    let hosts: Vec<Host> = this
                        .hosts
                        .iter()
                        .filter(|h| h.group_id.as_deref() == Some(g2.id.as_str()))
                        .cloned()
                        .collect();
                    this.run_command_on(hosts, cx)
                },
            ),
            item("rename", "Rename", IconName::Pencil, move |this, _, cx| {
                this.rename_group(g3.clone(), cx)
            }),
        ]),
        MenuSection(vec![item(
            "del",
            "Delete group",
            IconName::Trash2,
            move |this, _, cx| this.delete_group(g4.clone(), cx),
        )
        .danger()]),
    ]
}

fn page_menu() -> Vec<MenuSection> {
    vec![MenuSection(vec![
        item("add-server", "New host", IconName::Server, |this, _, cx| {
            this.open_add_drawer(None, None, cx)
        }),
        item("add-group", "New group", IconName::Folder, |this, _, cx| {
            this.add_group(cx)
        }),
    ])]
}

fn inset_ring(color: gpui::Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }]
}

/// `toLocaleString()` in en-US.
fn locale_date_time(unix_seconds: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(unix_seconds, 0)
        .single()
        .map(|d| d.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string())
        .unwrap_or_default()
}

pub fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let columns = prefs::layout() == prefs::LayoutId::Columns;
    let list = state
        .pages
        .hosts
        .list_view
        .unwrap_or(prefs::layout() == prefs::LayoutId::Command);
    let search = state.hosts_search(window, cx);
    let query = value(&search, cx);
    let filtered = state.filtered_hosts(&query);
    let grouped = group_hosts_by_group(&filtered, &state.groups);

    // Drop selections for hosts that are gone.
    {
        let valid: HashSet<&str> = state.hosts.iter().map(|h| h.id.as_str()).collect();
        state
            .pages
            .hosts
            .selected
            .retain(|id| valid.contains(id.as_str()));
    }
    let focus = state
        .pages
        .hosts
        .focus
        .get_or_insert_with(|| cx.focus_handle())
        .clone();

    let focused_host: Option<Host> = filtered
        .iter()
        .find(|h| Some(&h.id) == state.pages.hosts.focused_id.as_ref())
        .cloned()
        .or_else(|| {
            let mut v = filtered.clone();
            v.sort_by(|a, b| {
                b.last_connected_at
                    .unwrap_or(0)
                    .cmp(&a.last_connected_at.unwrap_or(0))
            });
            v.into_iter().next()
        });
    let flat_ids: Vec<String> = grouped
        .iter()
        .flat_map(|g| g.hosts.iter().map(|h| h.id.clone()))
        .collect();

    let filtered_ids: Vec<String> = filtered.iter().map(|h| h.id.clone()).collect();
    let search_for_keys = search.clone();
    let flat_for_keys = flat_ids.clone();
    let focused_for_keys = focused_host.clone();
    let mut root = div()
        .id("hosts-page")
        .track_focus(&focus)
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .bg(t.bg_base)
        .on_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                let typing = crate::ui::field::is_focused(&search_for_keys, window, cx);
                let key = ev.keystroke.key.as_str();
                let m = &ev.keystroke.modifiers;
                if key == "escape" && !this.pages.hosts.selected.is_empty() {
                    this.pages.hosts.selected.clear();
                    cx.notify();
                    return;
                }
                if (m.control || m.platform) && key == "a" && !typing {
                    this.pages.hosts.selected = filtered_ids.iter().cloned().collect();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if !columns {
                    return;
                }
                let row_focused = this
                    .pages
                    .hosts
                    .focus
                    .as_ref()
                    .is_some_and(|f| f.is_focused(window));
                let mv = |this: &mut AppState,
                          delta: i64,
                          window: &mut Window,
                          cx: &mut Context<AppState>| {
                    if flat_for_keys.is_empty() {
                        return;
                    }
                    let current = focused_for_keys
                        .as_ref()
                        .and_then(|h| flat_for_keys.iter().position(|id| id == &h.id))
                        .map(|i| i as i64)
                        .unwrap_or(-1);
                    let next = (current + delta).clamp(0, flat_for_keys.len() as i64 - 1) as usize;
                    this.pages.hosts.focused_id = Some(flat_for_keys[next].clone());
                    if let Some(f) = &this.pages.hosts.focus {
                        window.focus(f, cx);
                    }
                };
                if typing {
                    if key == "down" {
                        mv(
                            this,
                            if focused_for_keys.is_some() { 0 } else { 1 },
                            window,
                            cx,
                        );
                        cx.notify();
                    }
                    return;
                }
                if !row_focused {
                    return;
                }
                match key {
                    "down" => {
                        mv(this, 1, window, cx);
                        cx.notify();
                    }
                    "up" => {
                        mv(this, -1, window, cx);
                        cx.notify();
                    }
                    "enter" => {
                        if let Some(h) = focused_for_keys.clone() {
                            this.connect_host(h, cx);
                        }
                    }
                    _ => {}
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                this.open_menu(ev.position, page_menu(), cx);
            }),
        );

    if columns {
        root = root.child(render_columns(
            state,
            &search,
            &filtered,
            &grouped,
            focused_host,
            window,
            cx,
        ));
    } else {
        root = root.child(render_grid(
            state, &search, &filtered, &grouped, list, window, cx,
        ));
    }
    root.into_any_element()
}

fn workspaces(state: &AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let columns = prefs::layout() == prefs::LayoutId::Columns;
    if columns || !prefs::show_home() {
        Some(
            div()
                .mt_10()
                .child(crate::pages::home::workspaces_section(state, cx))
                .into_any_element(),
        )
    } else {
        None
    }
}

fn search_box(
    search: &Entity<InputState>,
    rounded_xl: bool,
    py: gpui::Rems,
    pl: gpui::Rems,
    icon_left: gpui::Rems,
    icon_size: f32,
    on_enter: impl Fn(&mut AppState, &mut Window, &mut Context<AppState>) + 'static,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    let focused = crate::ui::field::is_focused(search, window, cx);
    div()
        .id("hosts-search")
        .relative()
        .flex()
        .items_center()
        .w_full()
        .when(rounded_xl, |d| d.rounded_xl_tw())
        .when(!rounded_xl, |d| d.rounded_lg_tw())
        .border_1()
        .py(py)
        .pl(pl)
        .pr(if rounded_xl { r(0.875) } else { r(0.75) })
        .text_sm_tw()
        .bg(t.bg_input)
        .border_color(if focused { t.accent } else { t.border_subtle })
        .text_color(t.text)
        .capture_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "enter" {
                    on_enter(this, window, cx);
                }
            }),
        )
        .child(
            div()
                .absolute()
                .left(icon_left)
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .text_color(t.text_muted)
                .child(icon(IconName::Search).size(icon_size)),
        )
        .child(input_slot(bare_input(search, false).text_sm_tw()))
}

fn render_grid(
    state: &mut AppState,
    search: &Entity<InputState>,
    filtered: &[Host],
    grouped: &[crate::util::GroupedHosts],
    list: bool,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);
    let n_hosts = state.hosts.len();
    let n_groups = state.groups.len();
    let subtitle = if n_hosts == 0 {
        "Hosts, groups, and local sessions".to_string()
    } else {
        let mut s = format!("{n_hosts} host{}", if n_hosts == 1 { "" } else { "s" });
        if n_groups > 0 {
            s.push_str(&format!(
                " · {n_groups} group{}",
                if n_groups == 1 { "" } else { "s" }
            ));
        }
        s
    };

    let header = super::page_header("Hosts", subtitle, cx)
        .child(
            div()
                .id("hosts-new-group")
                .flex()
                .items_center()
                .gap_2()
                .rounded_xl_tw()
                .border_1()
                .px_3()
                .py_2p5()
                .text_sm_tw()
                .medium()
                .cursor_pointer()
                .border_color(t.border_subtle)
                .text_color(t.text_secondary)
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(|this, _, _, cx| this.add_group(cx)))
                .child(icon(IconName::Folder).size(15.))
                .child("New group"),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap_2()
                .child(
                    div()
                        .id("hosts-terminal")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .rounded_xl_tw()
                        .border_1()
                        .px_4()
                        .py_2p5()
                        .text_sm_tw()
                        .medium()
                        .cursor_pointer()
                        .border_color(t.border_subtle)
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .tooltip(crate::ui::tooltip::text("Open a local terminal"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_local_terminal(cx);
                        }))
                        .child(icon(IconName::SquareTerminal).size(16.))
                        .child("Terminal"),
                )
                .child(
                    div()
                        .id("hosts-new-host")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .rounded_xl_tw()
                        .px_4()
                        .py_2p5()
                        .text_sm_tw()
                        .medium()
                        .cursor_pointer()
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

    let search_row =
        div()
            .mb_4()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .child(div().relative().min_w_0().flex_1().child(search_box(
                search,
                true,
                r(0.625),
                r(2.5),
                r(0.875),
                17.,
                |this, _, cx| this.hosts_quick_connect(cx),
                window,
                cx,
            )))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .p_1()
                    .rounded_lg_tw()
                    .bg(t.bg_panel)
                    .border_1()
                    .border_color(t.border_subtle)
                    .children([("List", true), ("Grid", false)].into_iter().map(
                        |(label, mode)| {
                            div()
                                .id(label)
                                .px_3()
                                .py_1p5()
                                .rounded_md_tw()
                                .text_sm_tw()
                                .cursor_pointer()
                                .text_color(t.text_secondary)
                                .when(list == mode, |d| {
                                    d.bg(t.nav_active).text_color(t.text).semibold()
                                })
                                .when(list != mode, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pages.hosts.list_view = Some(mode);
                                    cx.notify();
                                }))
                                .child(label)
                        },
                    )),
            );

    let mut column = div()
        .flex()
        .min_h_0()
        .flex_1()
        .flex_col()
        .mx_auto()
        .w_full()
        .max_w(r(68.));
    column = column.child(header).child(search_row);

    let n_sel = state.pages.hosts.selected.len();
    if n_sel > 0 {
        let selected_hosts = state.selected_hosts();
        let sel2 = selected_hosts.clone();
        let sel_grid = selected_hosts.clone();
        let n_filtered = filtered.len();
        let mut count = div()
            .flex()
            .items_center()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child(format!("{n_sel} selected"));
        if n_filtered > n_sel {
            let ids: Vec<String> = filtered.iter().map(|h| h.id.clone()).collect();
            count = count.child(
                div()
                    .id("hosts-select-all")
                    .ml_2()
                    .cursor_pointer()
                    .text_color(t.text_secondary)
                    .hover(|s| s.underline())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pages.hosts.selected = ids.iter().cloned().collect();
                        cx.notify();
                    }))
                    .child(format!("Select all {n_filtered}")),
            );
        }
        let small = |id: &'static str, color: gpui::Hsla| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(r(0.375))
                .rounded_lg_tw()
                .px(r(0.625))
                .py(r(0.375))
                .text_xs_tw()
                .medium()
                .cursor_pointer()
                .text_color(color)
                .hover(move |s| s.bg(t.bg_card_hover))
        };
        column = column.child(
            div()
                .mb_3()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px(r(0.125))
                .child(count)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(r(0.375))
                        .child(
                            div()
                                .id("hosts-run-selected")
                                .flex()
                                .min_h(r(2.75))
                                .items_center()
                                .gap(r(0.375))
                                .rounded_lg_tw()
                                .px_3()
                                .py_2()
                                .text_sm_tw()
                                .medium()
                                .cursor_pointer()
                                .text_color(t.text)
                                .hover(move |s| s.bg(t.bg_card_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_command_on(selected_hosts.clone(), cx)
                                }))
                                .child(icon(IconName::SquareTerminal).size(15.))
                                .child("Run command"),
                        )
                        .when(n_sel >= 2, |d| {
                            d.child(
                                div()
                                    .id("hosts-grid-selected")
                                    .flex()
                                    .min_h(r(2.75))
                                    .items_center()
                                    .gap(r(0.375))
                                    .rounded_lg_tw()
                                    .px_3()
                                    .py_2()
                                    .text_sm_tw()
                                    .medium()
                                    .cursor_pointer()
                                    .text_color(t.text)
                                    .hover(move |s| s.bg(t.bg_card_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_hosts_in_grid(sel_grid.clone(), cx)
                                    }))
                                    .child(icon(IconName::Columns2).size(15.))
                                    .child("Open in grid"),
                            )
                        })
                        .child(
                            small("hosts-clear-selected", t.text_secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pages.hosts.selected.clear();
                                    cx.notify();
                                }))
                                .child(icon(IconName::X).size(13.))
                                .child("Clear"),
                        )
                        .child(
                            small("hosts-delete-selected", t.danger)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_delete_hosts(sel2.clone(), cx)
                                }))
                                .child(icon(IconName::Trash2).size(13.))
                                .child("Delete"),
                        ),
                ),
        );
    }

    // The list itself.
    let width_cell = state.pages.hosts.grid_width.clone();
    let width = width_cell.get();
    let mut body = div().id("hosts-body").flex().flex_col().pb_4().relative();
    body = body.child({
        let cell = width_cell.clone();
        canvas(
            move |bounds, window, _| {
                let w = f32::from(bounds.size.width);
                if (cell.get() - w).abs() > 0.5 {
                    cell.set(w);
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(1.))
    });
    if state.hosts_loading {
        body = body.child(skeleton_grid(width, cx));
    } else if state.hosts.is_empty() && state.groups.is_empty() {
        body = body.child(empty_hosts_state(cx));
    } else if grouped.is_empty() {
        body = body.child(
            div()
                .py_12()
                .text_center()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child("No matches"),
        );
    } else {
        for entry in grouped {
            body = body.child(group_section(state, entry, list, width, cx));
        }
    }
    if let Some(ws) = workspaces(state, cx) {
        body = body.child(ws);
    }
    column = column.child(
        div()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(vscroll("hosts-scroll", body, window, cx).flex_1()),
    );

    // settings-shell: padding 1.5rem 1.5rem 3rem, with !pb-0.
    div()
        .flex()
        .min_h_0()
        .flex_1()
        .flex_col()
        .pt_6()
        .px_6()
        .child(column)
        .into_any_element()
}

fn skeleton_block(cx: &gpui::App) -> gpui::Div {
    let t = cx.az();
    div()
        .rounded_lg_tw()
        .bg(crate::theme::mix(t.text_muted, t.bg_card, 0.18))
}

fn skeleton_card(ix: usize, pad: gpui::Rems, cx: &gpui::App) -> AnyElement {
    let t = cx.az().clone();
    div()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .p(pad)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(skeleton_block(cx).size_9().flex_none().rounded_full())
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(skeleton_block(cx).h(r(0.875)).w(relative(2. / 3.)))
                        .child(skeleton_block(cx).h_3().w(relative(0.5))),
                ),
        )
        .child(skeleton_block(cx).mt_4().h_16().w_full())
        .with_animation(
            ElementId::NamedInteger("skeleton-pulse".into(), ix as u64),
            gpui::Animation::new(std::time::Duration::from_secs(2)).repeat(),
            |d, delta| d.opacity(1. - 0.5 * (1. - (delta * 2. - 1.).abs())),
        )
        .into_any_element()
}

fn grid_columns(width: f32) -> usize {
    // repeat(auto-fill, minmax(min(100%, 320px), 1fr)) with a 0.625rem gap.
    let gap = f32::from(crate::ui::rpx(0.625));
    if width <= 0. {
        return 1;
    }
    (((width + gap) / (320. * crate::ui::style::scale() + gap)).floor() as usize).max(1)
}

fn grid(width: f32, gap: gpui::Rems, items: Vec<AnyElement>) -> AnyElement {
    let cols = grid_columns(width);
    let mut out = div().flex().flex_col().gap(gap);
    let mut iter = items.into_iter().peekable();
    while iter.peek().is_some() {
        let mut row = div().flex().gap(gap);
        for i in 0..cols {
            let cell = div()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .flex()
                .flex_col();
            row = match iter.next() {
                Some(el) => row.child(cell.child(el)),
                None => {
                    let _ = i;
                    row.child(cell)
                }
            };
        }
        out = out.child(row);
    }
    out.into_any_element()
}

fn skeleton_grid(width: f32, cx: &gpui::App) -> AnyElement {
    // sm:grid-cols-2 xl:grid-cols-3 with gap-3, viewport breakpoints 640/1280.
    grid(
        width.max(1.),
        r(0.75),
        (0..6).map(|i| skeleton_card(i, r(1.), cx)).collect(),
    )
}

/// EmptyHostsState
fn empty_hosts_state(cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap_1()
        .rounded_lg_tw()
        .bg(t.bg_panel)
        .p_5()
        .child(
            div()
                .text_base_tw()
                .medium()
                .text_color(t.text)
                .child("No hosts yet"),
        )
        .child(
            div()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child("Add an SSH host to connect, or type ssh user@hostname in the search box."),
        )
        .child(
            div()
                .id("hosts-empty-import")
                .mt_3()
                .rounded_xl_tw()
                .px_4()
                .py_2()
                .text_sm_tw()
                .medium()
                .cursor_pointer()
                .border_1()
                .border_color(t.border)
                .text_color(t.text)
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(cx.listener(|this, _, window, cx| this.open_import_from_ssh(window, cx)))
                .child("Import hosts"),
        )
        .into_any_element()
}

/// GroupSection
fn group_section(
    state: &AppState,
    entry: &crate::util::GroupedHosts,
    list: bool,
    width: f32,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let group = entry
        .group
        .as_ref()
        .and_then(|(id, _)| state.groups.iter().find(|g| &g.id == id).cloned());
    let title: SharedString = entry
        .group
        .as_ref()
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| "Ungrouped".into())
        .into();
    let selection_active = !state.pages.hosts.selected.is_empty();
    let gid = entry
        .group
        .as_ref()
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| "ungrouped".into());
    let mut section = div().mb_7().child(
        div()
            .id(ElementId::Name(format!("hosts-group-{gid}").into()))
            .mb_2()
            .flex()
            .items_baseline()
            .gap_2()
            .px_1()
            .py(r(0.125))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.open_menu(ev.position, group_menu(group.clone()), cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child(title),
            )
            .child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(entry.hosts.len().to_string()),
            ),
    );
    if entry.hosts.is_empty() {
        section = section.child(
            div()
                .rounded_xl_tw()
                .border_1()
                .border_dashed()
                .border_color(t.border_subtle)
                .py_6()
                .text_center()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Empty group. Add a server."),
        );
    } else if list {
        let rows = entry.hosts.iter().enumerate().map(|(i, h)| {
            let row = div()
                .when(i > 0, |d| d.border_t_1().border_color(t.border_subtle))
                .child(host_list_row(state, h, selection_active, cx));
            row_in(SharedString::from(format!("host-row-in-{}", h.id)), i, row)
        });
        section = section.child(
            div()
                .overflow_hidden()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .children(rows.collect::<Vec<_>>()),
        );
    } else {
        let tiles: Vec<AnyElement> = entry
            .hosts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let tile = host_tile(state, h, selection_active, cx);
                let tile = div().flex().flex_col().flex_1().child(tile);
                row_in(
                    SharedString::from(format!("host-tile-in-{}", h.id)),
                    i,
                    tile,
                )
            })
            .collect();
        section = section.child(grid(width, r(0.625), tiles));
    }
    section.into_any_element()
}

fn select_box(selected: bool, cx: &gpui::App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size_5()
        .rounded_md_tw()
        .border_1()
        .bg(if selected { t.accent } else { t.bg_input })
        .border_color(if selected { t.accent } else { t.border })
        .text_color(t.accent_fg)
        .when(selected, |d| {
            d.child(icon(IconName::Tick).size(12.).stroke(2.5))
        })
}

/// HostTile
fn host_tile(
    state: &AppState,
    host: &Host,
    selection_active: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let connecting = state.connecting_host_id.as_deref() == Some(host.id.as_str());
    let selected = state.pages.hosts.selected.contains(&host.id);
    let show_checkbox = selected || selection_active;
    let hide = prefs::hide_host_addresses();
    let mut sub = format_host_endpoint(&host.username, &host.hostname, hide);
    if let Some(ts) = host.last_connected_at {
        sub.push_str(&format!(" · {}", format_relative_time(ts)));
    }
    let tags = host_tags_text(host);
    if !tags.is_empty() {
        sub.push_str(&format!(" · {tags}"));
    }
    let probe = state.host_probe(&host.id).cloned();
    let group_name: SharedString = format!("host-tile-{}", host.id).into();
    let (h_click, h_menu, h_edit, h_sel) =
        (host.clone(), host.clone(), host.clone(), host.id.clone());
    let mut btn = div()
        .id(ElementId::Name(format!("host-tile-btn-{}", host.id).into()))
        .flex()
        .w_full()
        .h_full()
        .items_center()
        .gap_3()
        .rounded_xl_tw()
        .border_1()
        .px_3p5()
        .py_3()
        .bg(t.bg_card)
        .border_color(if selected { t.accent } else { t.border_subtle })
        .when(selected, |d| d.shadow(inset_ring(t.accent)));
    if connecting {
        btn = btn.opacity(0.5);
    } else {
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(t.bg_card_hover))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                let m = ev.modifiers();
                if m.control || m.platform || !this.pages.hosts.selected.is_empty() {
                    this.hosts_toggle_select(&h_click.id, cx);
                    return;
                }
                this.connect_host(h_click.clone(), cx);
            }));
    }
    if show_checkbox {
        btn = btn.child(
            div()
                .id(ElementId::Name(
                    format!("host-tile-check-{}", host.id).into(),
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.hosts_toggle_select(&h_sel, cx);
                }))
                .child(select_box(selected, cx)),
        );
    }
    btn = btn
        .child(host_avatar(host, probe.as_ref(), 40., 10., cx))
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
                        .child(sub),
                ),
        );
    if connecting {
        btn = btn.child(div().text_xs_tw().text_color(t.accent).child("Connecting…"));
    }
    let always = selection_active;
    div()
        .id(ElementId::Name(format!("host-tile-{}", host.id).into()))
        .group(group_name.clone())
        .relative()
        .h_full()
        .on_aux_click(open_on_middle_click(host, cx))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let sel = this.pages.hosts.selected.contains(&h_menu.id);
                this.open_menu(ev.position, host_menu(&h_menu, sel), cx);
                cx.stop_propagation();
            }),
        )
        .children(host_color_edge(host, cx))
        .child(btn)
        .child(
            div()
                .id(ElementId::Name(
                    format!("host-tile-edit-{}", host.id).into(),
                ))
                .absolute()
                .right(r(0.625))
                .top(r(0.625))
                .rounded_md_tw()
                .p(r(0.375))
                .bg(t.bg_panel)
                .text_color(t.text_secondary)
                .border_1()
                .border_color(t.border_subtle)
                .cursor_pointer()
                .when(!always, |d| {
                    d.opacity(0.).group_hover(group_name, |s| s.opacity(1.))
                })
                .tooltip(crate::ui::tooltip::text("Edit server"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_edit_drawer(h_edit.clone(), cx);
                }))
                .child(icon(IconName::Pencil).size(13.)),
        )
        .into_any_element()
}

/// HostListRow
fn host_list_row(
    state: &AppState,
    host: &Host,
    selection_active: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let connecting = state.connecting_host_id.as_deref() == Some(host.id.as_str());
    let selected = state.pages.hosts.selected.contains(&host.id);
    let hide = prefs::hide_host_addresses();
    let tags = host_tags_text(host);
    let probe = state.host_probe(&host.id).cloned();
    let group_name: SharedString = format!("host-list-row-{}", host.id).into();
    let right: SharedString = if connecting {
        "Connecting…".into()
    } else if let Some(ts) = host.last_connected_at {
        format_relative_time(ts).into()
    } else {
        "Never connected".into()
    };
    let (h_click, h_menu, h_edit) = (host.clone(), host.clone(), host.clone());
    let mut btn = div()
        .id(ElementId::Name(format!("host-list-btn-{}", host.id).into()))
        .flex()
        .min_w_0()
        .flex_1()
        .items_center()
        .gap_3()
        .px_3p5()
        .py_2p5();
    if connecting {
        btn = btn.opacity(0.5);
    } else {
        btn = btn
            .cursor_pointer()
            .hover(move |s| s.bg(t.bg_card_hover))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                let m = ev.modifiers();
                if m.control || m.platform || selection_active {
                    this.hosts_toggle_select(&h_click.id, cx);
                    return;
                }
                this.connect_host(h_click.clone(), cx);
            }));
    }
    let mut endpoint = div()
        .truncate()
        .mono()
        .text_xs_tw()
        .text_color(t.text_muted)
        .child(format_host_endpoint(&host.username, &host.hostname, hide));
    if !tags.is_empty() {
        endpoint = div()
            .flex()
            .min_w_0()
            .overflow_hidden()
            .text_xs_tw()
            .text_color(t.text_muted)
            .child(div().flex_none().mono().child(format_host_endpoint(
                &host.username,
                &host.hostname,
                hide,
            )))
            .child(div().truncate().child(format!(" · {tags}")));
    }
    btn = btn
        .child(host_avatar(host, probe.as_ref(), 32., 8., cx))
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
                .child(endpoint),
        )
        .child(
            div()
                .flex_none()
                .pr_8()
                .text_xs_tw()
                .text_color(if connecting { t.accent } else { t.text_muted })
                .child(right),
        );
    div()
        .id(ElementId::Name(format!("host-list-row-{}", host.id).into()))
        .group(group_name.clone())
        .relative()
        .flex()
        .items_center()
        .when(selected, |d| d.shadow(inset_ring(t.accent)))
        .on_aux_click(open_on_middle_click(host, cx))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let sel = this.pages.hosts.selected.contains(&h_menu.id);
                this.open_menu(ev.position, host_menu(&h_menu, sel), cx);
                cx.stop_propagation();
            }),
        )
        .children(host_color_edge(host, cx))
        .child(btn)
        .child(
            div()
                .id(ElementId::Name(
                    format!("host-list-edit-{}", host.id).into(),
                ))
                .absolute()
                .right(r(0.625))
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(
                    div()
                        .id(ElementId::Name(
                            format!("host-list-edit-btn-{}", host.id).into(),
                        ))
                        .rounded_md_tw()
                        .p(r(0.375))
                        .cursor_pointer()
                        .text_color(t.text_secondary)
                        .opacity(0.)
                        .group_hover(group_name, |s| s.opacity(1.))
                        .tooltip(crate::ui::tooltip::text(format!("Edit {}", host.name)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_edit_drawer(h_edit.clone(), cx);
                        }))
                        .child(icon(IconName::Pencil).size(14.)),
                ),
        )
        .into_any_element()
}

/// Columns layout: list on the left, HostDetail on the right.
fn render_columns(
    state: &mut AppState,
    search: &Entity<InputState>,
    filtered: &[Host],
    grouped: &[crate::util::GroupedHosts],
    focused_host: Option<Host>,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);
    let n_filtered = filtered.len();
    let only = filtered.first().cloned();
    let search_el = search_box(
        search,
        false,
        r(0.5),
        r(2.25),
        r(0.75),
        16.,
        move |this, _, cx| {
            if n_filtered == 1 {
                if let Some(h) = only.clone() {
                    this.connect_host(h, cx);
                }
            } else if n_filtered == 0 {
                this.hosts_quick_connect(cx);
            }
        },
        window,
        cx,
    );
    let outline_btn = |id: &'static str| {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(r(0.375))
            .rounded_lg_tw()
            .border_1()
            .py(r(0.375))
            .text_sm_tw()
            .cursor_pointer()
            .border_color(t.border_subtle)
            .text_color(t.text_secondary)
            .hover(move |s| s.bg(t.bg_card_hover))
    };
    let top = div()
        .flex_none()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .child(search_el)
        .child(
            div()
                .flex()
                .gap(r(0.375))
                .child(
                    div()
                        .id("hosts-col-new")
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap(r(0.375))
                        .rounded_lg_tw()
                        .px(r(0.625))
                        .py(r(0.375))
                        .text_sm_tw()
                        .medium()
                        .cursor_pointer()
                        .bg(primary_bg)
                        .text_color(primary_fg)
                        .hover(move |s| s.bg(primary_hover))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.open_add_drawer(None, None, cx)),
                        )
                        .child(icon(IconName::Plus).size(15.))
                        .child("New host"),
                )
                .child(
                    outline_btn("hosts-col-terminal")
                        .px(r(0.625))
                        .tooltip(crate::ui::tooltip::text("Open a local terminal"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_local_terminal(cx);
                        }))
                        .child(icon(IconName::SquareTerminal).size(15.))
                        .child("Terminal"),
                )
                .child(
                    outline_btn("hosts-col-group")
                        .px_2()
                        .tooltip(crate::ui::tooltip::text("New group"))
                        .on_click(cx.listener(|this, _, _, cx| this.add_group(cx)))
                        .child(icon(IconName::Folder).size(15.)),
                ),
        );

    let selection_active = !state.pages.hosts.selected.is_empty();
    let mut list = div().id("hosts-col-list").flex().flex_col().px_2().pb_3();
    if state.hosts_loading {
        list = list.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .px_1()
                .pt_1()
                .children((0..6).map(|i| skeleton_card(i, r(0.75), cx))),
        );
    } else if grouped.is_empty() {
        list = list.child(
            div()
                .px_3()
                .py_8()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(if state.hosts.is_empty() {
                    "No hosts yet."
                } else {
                    "No matches. Press Enter to add it as a new host."
                }),
        );
    } else {
        for entry in grouped {
            let group = entry
                .group
                .as_ref()
                .and_then(|(id, _)| state.groups.iter().find(|g| &g.id == id).cloned());
            let gid = entry
                .group
                .as_ref()
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| "ungrouped".into());
            let title = entry
                .group
                .as_ref()
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| "Ungrouped".into());
            let mut sec = div().mb_3().child(
                div()
                    .id(ElementId::Name(format!("hosts-col-group-{gid}").into()))
                    .flex()
                    .w_full()
                    .items_baseline()
                    .gap_2()
                    .px(r(0.625))
                    .pb_1()
                    .pt_2()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.open_menu(ev.position, group_menu(group.clone()), cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .text_xs_tw()
                            .medium()
                            .text_color(t.text_muted)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(entry.hosts.len().to_string()),
                    ),
            );
            for (i, h) in entry.hosts.iter().enumerate() {
                let is_focused = focused_host.as_ref().is_some_and(|f| f.id == h.id);
                let row = div().child(host_row(state, h, is_focused, selection_active, cx));
                let id = SharedString::from(format!("host-line-in-{}", h.id));
                sec = sec.child(row_in(id, i, row));
            }
            list = list.child(sec);
        }
    }

    let mut aside = div()
        .flex()
        .w(r(22.))
        .flex_none()
        .flex_col()
        .border_r_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel)
        .child(top)
        .child(
            div()
                .min_h_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(vscroll("hosts-col-scroll", list, window, cx).flex_1()),
        );

    let n_sel = state.pages.hosts.selected.len();
    if n_sel > 0 {
        let sel = state.selected_hosts();
        let sel2 = sel.clone();
        let sel_grid = sel.clone();
        let act = |id: &'static str, color: gpui::Hsla| {
            div()
                .id(id)
                .rounded_md_tw()
                .px_2()
                .py_1()
                .cursor_pointer()
                .text_color(color)
                .hover(move |s| s.bg(t.bg_card_hover))
        };
        aside = aside.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .border_t_1()
                .border_color(t.border_subtle)
                .px_3()
                .py_2()
                .text_sm_tw()
                .child(
                    div()
                        .text_color(t.text_muted)
                        .child(format!("{n_sel} selected")),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            act("hosts-col-run", t.text)
                                .medium()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_command_on(sel.clone(), cx)
                                }))
                                .child("Run command"),
                        )
                        .when(n_sel >= 2, |d| {
                            d.child(
                                act("hosts-col-grid", t.text)
                                    .medium()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_hosts_in_grid(sel_grid.clone(), cx)
                                    }))
                                    .child("Grid"),
                            )
                        })
                        .child(
                            act("hosts-col-delete", t.danger)
                                .medium()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_delete_hosts(sel2.clone(), cx)
                                }))
                                .child("Delete"),
                        )
                        .child(
                            act("hosts-col-clear", t.text_secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pages.hosts.selected.clear();
                                    cx.notify();
                                }))
                                .child("Clear"),
                        ),
                ),
        );
    }

    let mut detail = div().mx_auto().w_full().max_w(r(42.));
    if let Some(h) = focused_host {
        detail = detail.child(host_detail(state, &h, cx));
    } else if !state.hosts_loading {
        detail = detail.child(empty_hosts_state(cx));
    }
    if let Some(ws) = workspaces(state, cx) {
        detail = detail.child(ws);
    }
    let right = div()
        .id("hosts-detail")
        .min_w_0()
        .flex_1()
        .px_8()
        .py_7()
        .child(detail);

    div()
        .flex()
        .min_h_0()
        .flex_1()
        .child(aside)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .child(vscroll("hosts-detail-scroll", right, window, cx).flex_1()),
        )
        .into_any_element()
}

/// HostRow (Columns layout).
fn host_row(
    state: &AppState,
    host: &Host,
    focused: bool,
    selection_active: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let connecting = state.connecting_host_id.as_deref() == Some(host.id.as_str());
    let selected = state.pages.hosts.selected.contains(&host.id);
    let hide = prefs::hide_host_addresses();
    let probe = state.host_probe(&host.id).cloned();
    let (h_click, h_menu) = (host.clone(), host.clone());
    div()
        .id(ElementId::Name(format!("host-row-{}", host.id).into()))
        .relative()
        .flex()
        .w_full()
        .items_center()
        .gap_3()
        .rounded_lg_tw()
        .px(r(0.625))
        .py_2()
        .cursor_pointer()
        .when(focused, |d| d.bg(t.nav_active))
        .when(!focused, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
        .when(selected, |d| d.shadow(inset_ring(t.accent)))
        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
            if let Some(f) = &this.pages.hosts.focus {
                window.focus(f, cx);
            }
            if ev.click_count() >= 2 {
                this.connect_host(h_click.clone(), cx);
                return;
            }
            let m = ev.modifiers();
            if m.control || m.platform || selection_active {
                this.hosts_toggle_select(&h_click.id, cx);
                return;
            }
            this.pages.hosts.focused_id = Some(h_click.id.clone());
            cx.notify();
        }))
        .on_aux_click(open_on_middle_click(host, cx))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let sel = this.pages.hosts.selected.contains(&h_menu.id);
                this.open_menu(ev.position, host_menu(&h_menu, sel), cx);
                cx.stop_propagation();
            }),
        )
        .children(host_color_edge(host, cx))
        .child(host_avatar(host, probe.as_ref(), 32., 8., cx))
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
                        .mono()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child(format_host_endpoint(&host.username, &host.hostname, hide)),
                ),
        )
        .when(connecting, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_xs_tw()
                    .text_color(t.accent)
                    .child("Connecting…"),
            )
        })
        .into_any_element()
}

fn fact(label: &'static str, value: impl IntoElement, cx: &gpui::App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .gap_4()
        .border_b_1()
        .border_color(t.border_subtle)
        .py_2p5()
        .text_sm_tw()
        .child(
            div()
                .w(r(8.))
                .flex_none()
                .text_color(t.text_muted)
                .child(label),
        )
        .child(div().min_w_0().flex_1().text_color(t.text).child(value))
}

/// HostDetail
fn host_detail(state: &AppState, host: &Host, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let (primary_bg, primary_hover, primary_fg) = home_action_primary(cx);
    let hide = prefs::hide_host_addresses();
    let connecting = state.connecting_host_id.as_deref() == Some(host.id.as_str());
    let probe = state.host_probe(&host.id).cloned();
    let group = host
        .group_id
        .as_ref()
        .and_then(|g| state.groups.iter().find(|x| &x.id == g));
    let opts = &host.options;
    let last = match host.last_connected_at {
        Some(ts) => format!("{} · {}", format_relative_time(ts), locale_date_time(ts)),
        None => "Never connected".into(),
    };
    let outline = |id: &'static str| {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .rounded_xl_tw()
            .border_1()
            .px_3p5()
            .py_2p5()
            .text_sm_tw()
            .medium()
            .cursor_pointer()
            .border_color(t.border_subtle)
            .text_color(t.text_secondary)
            .hover(move |s| s.bg(t.bg_card_hover))
    };
    let (h1, h2, h3, h4, h5) = (
        host.clone(),
        host.clone(),
        host.clone(),
        host.clone(),
        host.clone(),
    );
    let mut actions = div()
        .mt_5()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child({
            let mut b = div()
                .id("detail-connect")
                .flex()
                .items_center()
                .gap_2()
                .rounded_xl_tw()
                .px_4()
                .py_2p5()
                .text_sm_tw()
                .medium()
                .bg(primary_bg)
                .text_color(primary_fg)
                .child(icon(IconName::Play).size(15.))
                .child(if connecting {
                    "Connecting…"
                } else {
                    "Connect"
                });
            if connecting {
                b = b.opacity(0.5);
            } else {
                b = b
                    .cursor_pointer()
                    .hover(move |s| s.bg(primary_hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.connect_host(h1.clone(), cx)));
            }
            b
        })
        .child(
            outline("detail-run")
                .on_click(
                    cx.listener(move |this, _, _, cx| this.run_command_on(vec![h2.clone()], cx)),
                )
                .child(icon(IconName::SquareTerminal).size(15.))
                .child("Run command"),
        )
        .child(
            outline("detail-edit")
                .on_click(cx.listener(move |this, _, _, cx| this.open_edit_drawer(h3.clone(), cx)))
                .child(icon(IconName::Pencil).size(15.))
                .child("Edit"),
        );
    if host.mac_address.as_deref().is_some_and(|m| !m.is_empty()) {
        actions = actions.child(
            outline("detail-wake")
                .on_click(cx.listener(move |this, _, _, cx| this.wake_host(&h4, cx)))
                .child(icon(IconName::Zap).size(15.))
                .child("Wake up"),
        );
    }
    actions = actions.child(
        div()
            .id("detail-more")
            .rounded_xl_tw()
            .px_3()
            .py_2p5()
            .text_sm_tw()
            .medium()
            .cursor_pointer()
            .text_color(t.text_muted)
            .hover(move |s| s.bg(t.bg_card_hover))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                let sel = this.pages.hosts.selected.contains(&h5.id);
                this.open_menu(ev.position(), host_menu(&h5, sel), cx);
            }))
            .child("More"),
    );

    let mono = |s: String| div().mono().child(s);
    let mut dl = div()
        .mt_6()
        .border_t_1()
        .border_color(t.border_subtle)
        .child(fact(
            "Address",
            mono(if hide {
                "Hidden".into()
            } else {
                host.hostname.clone()
            }),
            cx,
        ))
        .child(fact("Port", mono(host.port.to_string()), cx))
        .child(fact("User", mono(host.username.clone()), cx))
        .child(fact(
            "Authentication",
            match host.auth_type.as_str() {
                "password" => "Password",
                "key" => "SSH key",
                _ => "None",
            },
            cx,
        ))
        .child(fact(
            "Group",
            group
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "None".into()),
            cx,
        ))
        .child(fact("Last connected", last, cx));
    if let Some(mac) = host.mac_address.as_ref().filter(|m| !m.is_empty()) {
        dl = dl.child(fact("Wake-on-LAN", mono(mac.clone()), cx));
    }
    if let Some(jump) = &opts.jump_host_id {
        let name = state
            .hosts
            .iter()
            .find(|h| &h.id == jump)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| "Missing host".into());
        dl = dl.child(fact("Jump host", name, cx));
    } else if let Some(spec) = opts.proxy_jump.as_ref() {
        dl = dl.child(fact("Jump host", mono(spec.clone()), cx));
    }
    if opts.mosh || opts.record_sessions {
        let parts: Vec<&str> = [
            opts.mosh.then_some("Mosh when available"),
            opts.record_sessions.then_some("Recorded"),
        ]
        .into_iter()
        .flatten()
        .collect();
        dl = dl.child(fact("Sessions", parts.join(" · "), cx));
    }
    if opts.use_agent || opts.forward_agent {
        let parts: Vec<&str> = [
            opts.use_agent.then_some("Offers agent keys"),
            opts.forward_agent.then_some("Forwarded"),
        ]
        .into_iter()
        .flatten()
        .collect();
        dl = dl.child(fact("SSH agent", parts.join(" · "), cx));
    }
    if let Some(cmd) = opts.startup_command.as_ref().filter(|s| !s.is_empty()) {
        dl = dl.child(fact("Startup command", mono(cmd.clone()), cx));
    }
    if let (Some(color), Some(name)) = (host_color(host, cx), opts.color.as_deref()) {
        let label = match name {
            "red" => "Red",
            "orange" => "Orange",
            "yellow" => "Yellow",
            "green" => "Green",
            "blue" => "Blue",
            _ => "Purple",
        };
        dl = dl.child(fact(
            "Label",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(r(0.625)).rounded_full().bg(color))
                .child(label),
            cx,
        ));
    }
    if !opts.tags.is_empty() {
        dl = dl.child(fact(
            "Tags",
            div()
                .flex()
                .flex_wrap()
                .gap(r(0.375))
                .children(opts.tags.iter().map(|tag| {
                    div()
                        .rounded_md_tw()
                        .border_1()
                        .border_color(t.border_subtle)
                        .px_2()
                        .py(r(0.125))
                        .text_xs_tw()
                        .text_color(t.text_secondary)
                        .child(tag.clone())
                })),
            cx,
        ));
    }
    let mut article = div()
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(host_avatar(host, probe.as_ref(), 56., 14., cx))
                .child(
                    div()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_2xl_tw()
                                .semibold()
                                .text_color(t.text)
                                .child(host.name.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .mono()
                                .text_sm_tw()
                                .text_color(t.text_muted)
                                .child(if hide {
                                    host.username.clone()
                                } else if host.username.is_empty() {
                                    host.hostname.clone()
                                } else {
                                    format!("{}@{}", host.username, host.hostname)
                                }),
                        ),
                ),
        )
        .child(actions)
        .child(dl);
    if let Some(notes) = opts.notes.as_ref().filter(|s| !s.is_empty()) {
        article = article.child(
            div()
                .mt_6()
                .child(
                    div()
                        .mb_2()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text_secondary)
                        .child("Notes"),
                )
                .child(div().text_sm_tw().text_color(t.text).child(notes.clone())),
        );
    }
    article.into_any_element()
}

/// SelectGroupDialog for "Add to group…".
pub fn render_select_group(state: &mut AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let host = state.pages.hosts.group_pick_host.clone()?;
    let t = cx.az().clone();
    let current = host.group_id.clone();
    let title = if current.is_some() {
        "Move to group"
    } else {
        "Add to group"
    };
    let groups = state.groups.clone();
    let body: AnyElement = if groups.is_empty() {
        div()
            .mt_4()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child("No groups yet. Create one from the Hosts context menu.")
            .into_any_element()
    } else {
        div()
            .id("select-group-list")
            .mt_4()
            .max_h(r(16.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(groups.iter().map(|g| {
                let selected = current.as_deref() == Some(g.id.as_str());
                let (hid, gid) = (host.id.clone(), g.id.clone());
                let mut row = div()
                    .id(ElementId::Name(format!("select-group-{}", g.id).into()))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded_xl_tw()
                    .border_1()
                    .px_4()
                    .py_3()
                    .border_color(if selected { t.accent } else { t.border_subtle })
                    .bg(if selected { t.accent_muted } else { t.bg_card })
                    .child(icon(IconName::Folder).size(18.).color(t.accent))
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
                                    .child(g.name.clone()),
                            )
                            .when(selected, |d| {
                                d.child(
                                    div()
                                        .text_px(11.)
                                        .text_color(t.text_muted)
                                        .child("Already in this group"),
                                )
                            }),
                    );
                if selected {
                    row = row.opacity(0.55);
                } else {
                    row = row
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.move_host(hid.clone(), Some(gid.clone()), cx);
                            this.pages.hosts.group_pick_host = None;
                            cx.notify();
                        }));
                }
                row
            }))
            .into_any_element()
    };
    let mut footer = div()
        .mt_5()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_2();
    if current.is_some() {
        let hid = host.id.clone();
        footer = footer.child(
            button("select-group-ungroup")
                .secondary()
                .icon(IconName::FolderX, 15.)
                .label("Remove from group")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.move_host(hid.clone(), None, cx);
                    this.pages.hosts.group_pick_host = None;
                    cx.notify();
                })),
        );
    }
    footer = footer.child(
        button("select-group-cancel")
            .secondary()
            .label("Cancel")
            .on_click(cx.listener(|this, _, _, cx| {
                this.pages.hosts.group_pick_host = None;
                cx.notify();
            })),
    );
    let panel = dialog_panel(28., cx)
        .rounded_2xl_tw()
        .border_color(t.border_subtle)
        .shadow(shadow_2xl(gpui::black().opacity(0.25)))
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
                .child(format!("Choose a group for {}.", host.name)),
        )
        .child(body)
        .child(footer);
    let weak = cx.entity().downgrade();
    Some(backdrop(
        "select-group-backdrop",
        0.6,
        Some(Box::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.pages.hosts.group_pick_host = None;
                cx.notify();
            });
        })),
        panel,
    ))
}
