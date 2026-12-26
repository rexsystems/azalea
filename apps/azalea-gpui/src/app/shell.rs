//! AppShell.tsx and TitleBar.tsx: the window chrome around every page in the
//! three desktop layouts (Command, Columns, Classic).

use std::rc::Rc;

use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Decorations, IntoElement, MouseButton,
    SharedString, Window, WindowControlArea,
};

use crate::app::AppState;
use crate::components::context_menu::{MenuItem, MenuSection};
use crate::components::tour::{mark, Mark};
use crate::pages::NavPage;
use crate::prefs::{self, LayoutId};
use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, mask, IconName};
use crate::ui::style::{rpx, Tw};

pub struct NavItem {
    pub id: NavPage,
    pub label: &'static str,
    pub icon: IconName,
}

pub const PRIMARY_NAV: &[NavItem] = &[NavItem {
    id: NavPage::Home,
    label: "Home",
    icon: IconName::Home,
}];

pub const SECONDARY_NAV: &[NavItem] = &[
    NavItem {
        id: NavPage::Hosts,
        label: "Hosts",
        icon: IconName::Server,
    },
    NavItem {
        id: NavPage::Files,
        label: "Files",
        icon: IconName::Folder,
    },
    NavItem {
        id: NavPage::Keys,
        label: "Keychain",
        icon: IconName::KeyRound,
    },
    NavItem {
        id: NavPage::Snippets,
        label: "Snippets",
        icon: IconName::FileCode,
    },
    NavItem {
        id: NavPage::Logs,
        label: "Logs",
        icon: IconName::Clock,
    },
    NavItem {
        id: NavPage::Settings,
        label: "Settings",
        icon: IconName::Settings,
    },
];

pub fn nav_items(show_home: bool) -> Vec<&'static NavItem> {
    let mut items: Vec<&NavItem> = Vec::new();
    if show_home {
        items.extend(PRIMARY_NAV.iter());
    }
    items.extend(SECONDARY_NAV.iter());
    items
}

fn on_nav(
    page: NavPage,
    cx: &mut Context<AppState>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let weak = cx.entity().downgrade();
    move |_, window, cx| {
        let _ = weak.update(cx, |this, cx| this.navigate(page, window, cx));
    }
}

/// `<NavButton>` in the Classic sidebar.
fn nav_button(item: &NavItem, active: bool, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id(SharedString::from(format!("nav-{}", item.label)))
        .flex()
        .w_full()
        .items_center()
        .gap_3()
        .rounded_lg_tw()
        .px_3p5()
        .py(crate::ui::r(0.65))
        .text_sm_tw()
        .bg(if active {
            t.nav_active
        } else {
            gpui::transparent_black()
        })
        .text_color(if active { t.text } else { t.text_muted })
        .when(!active, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
        .on_click(on_nav(item.id, cx))
        .child(
            icon(item.icon)
                .size(18.)
                .stroke(if active { 2. } else { 1.5 }),
        )
        .child(item.label)
        .when(item.id == NavPage::Files, |d| d.child(mark(Mark::Files)))
        .into_any_element()
}

/// `<CommandNavLink>` in the Command layout's title bar.
fn command_nav_link(
    item: &NavItem,
    active: bool,
    compact: bool,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let icon_only = compact && !active;
    div()
        .id(SharedString::from(format!("cmdnav-{}", item.label)))
        .flex()
        .h_7()
        .flex_none()
        .items_center()
        .gap(px(6.75))
        .rounded_md_tw()
        .text_sm_tw()
        .map(|d| if icon_only { d.px_2() } else { d.px_2p5() })
        .bg(if active {
            t.nav_active
        } else {
            gpui::transparent_black()
        })
        .text_color(if active { t.text } else { t.text_muted })
        .when(!active, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
        .when(icon_only, |d| {
            d.tooltip(crate::ui::tooltip::text(item.label))
        })
        .on_mouse_down(MouseButton::Left, keep_click)
        .on_click(on_nav(item.id, cx))
        .child(
            icon(item.icon)
                .size(15.)
                .stroke(if active { 2. } else { 1.5 }),
        )
        .when(!icon_only, |d| d.child(item.label))
        .when(item.id == NavPage::Files, |d| d.child(mark(Mark::Files)))
        .into_any_element()
}

/// `<RailButton>` in the Columns layout.
fn rail_button(item: &NavItem, active: bool, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id(SharedString::from(format!("rail-{}", item.label)))
        .flex()
        .size_10()
        .items_center()
        .justify_center()
        .rounded_lg_tw()
        .bg(if active {
            t.nav_active
        } else {
            gpui::transparent_black()
        })
        .text_color(if active { t.text } else { t.text_muted })
        .when(!active, |d| d.hover(move |s| s.bg(t.bg_card_hover)))
        .tooltip(crate::ui::tooltip::text(item.label))
        .on_click(on_nav(item.id, cx))
        .child(
            icon(item.icon)
                .size(19.)
                .stroke(if active { 2. } else { 1.5 }),
        )
        .when(item.id == NavPage::Files, |d| d.child(mark(Mark::Files)))
        .into_any_element()
}

/// The other pages behind one button, when the title bar is short of room.
fn pages_button(items: Vec<&'static NavItem>, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id("cmdnav-pages")
        .flex()
        .h_7()
        .flex_none()
        .items_center()
        .rounded_md_tw()
        .px_2()
        .text_color(t.text_muted)
        .hover(move |s| s.bg(t.bg_card_hover))
        .on_mouse_down(MouseButton::Left, keep_click)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            let items = items
                .iter()
                .map(|item| {
                    let page = item.id;
                    MenuItem {
                        id: item.label.into(),
                        label: item.label.into(),
                        icon: Some(item.icon),
                        danger: false,
                        disabled: false,
                        action: Rc::new(move |this, window, cx| this.navigate(page, window, cx)),
                    }
                })
                .collect();
            // Below the bar, not over it.
            let mut at = window.mouse_position();
            at.y += rpx(1.25);
            this.open_menu(at, vec![MenuSection(items)], cx);
        }))
        .child(icon(IconName::ChevronDown).size(15.))
        .child(mark(Mark::Files))
        .into_any_element()
}

fn status_bar(message: &SharedString, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    div()
        .flex()
        .h_8()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_4()
        .border_t_1()
        .px_3p5()
        .text_xs_tw()
        .border_color(t.border_subtle)
        .text_color(t.text_muted)
        .bg(t.bg_panel)
        .child(div().min_w_0().flex_1().truncate().child(message.clone()))
        .child(
            div()
                .id("shell-commands")
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_2()
                .h_full()
                .cursor_pointer()
                .text_color(t.text_secondary)
                .hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.on_toggle_palette(&crate::app::keys::ToggleCommandPalette, window, cx)
                }))
                .child(icon(IconName::Search).size(14.))
                .child("Commands")
                .child(
                    div()
                        .text_color(t.text_muted)
                        .child(if cfg!(target_os = "macos") {
                            "⌘ /"
                        } else {
                            "Ctrl /"
                        }),
                )
                .child(mark(Mark::Commands)),
        )
        .child(div().flex_none().child(format!("v{}", crate::APP_VERSION)))
        .into_any_element()
}

/// For a button inside the title bar's drag region: handle the press here so
/// it isn't passed on as a window drag. On Windows the drag region is the
/// caption, and an unhandled press there starts the system's move loop, which
/// swallows the click.
pub fn keep_click(_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// A region that moves the window when dragged, like `data-tauri-drag-region`.
pub fn drag_region(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _cx| {
            if event.click_count >= 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
}

fn titlebar_button(
    id: &'static str,
    title: &'static str,
    close: bool,
    child: impl IntoElement,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = cx.az().clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(crate::ui::r(3.25))
        .h_full()
        .text_color(t.text_muted)
        .map(|d| {
            if close {
                d.hover(|s| s.bg(css("#e81123")).text_color(css("#ffffff")))
            } else {
                d.hover(move |s| s.bg(t.bg_card_hover).text_color(t.text))
            }
        })
        .tooltip(crate::ui::tooltip::text(title))
        .window_control_area(match id {
            "tb-min" => WindowControlArea::Min,
            "tb-max" => WindowControlArea::Max,
            _ => WindowControlArea::Close,
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(child)
        .into_any_element()
}

/// `<TitleBar>`: logo, then `children` (or the title), `trailing`, and the
/// window buttons.
pub fn title_bar(
    children: Option<AnyElement>,
    trailing: Option<AnyElement>,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let t = cx.az().clone();
    let maximized = window.is_maximized()
        || matches!(window.window_decorations(), Decorations::Client { tiling } if tiling.top && tiling.bottom && tiling.left && tiling.right);
    let has_children = children.is_some();
    let mut bar = drag_region("titlebar")
        .flex()
        .h_10()
        .flex_none()
        .items_center()
        .border_b_1()
        .bg(t.bg_panel)
        .border_color(t.border_subtle)
        .child(
            div()
                .flex()
                .h_full()
                .flex_none()
                .items_center()
                .gap_2p5()
                .pl_3p5()
                .pr_3()
                .text_sm_tw()
                .medium()
                .text_color(t.text_muted)
                .child(mask("icons/logo-mono.svg", 18.).text_color(t.accent))
                .when(!has_children, |d| d.child("Azalea")),
        );
    bar = match children {
        Some(children) => bar.child(
            div()
                .flex()
                .h_full()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap_1()
                .child(children),
        ),
        None => bar.child(div().h_full().flex_1()),
    };
    if let Some(trailing) = trailing {
        bar = bar.child(
            div()
                .flex()
                .h_full()
                .flex_none()
                .items_center()
                .gap_1()
                .px_1p5()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(trailing),
        );
    }
    bar.child(
        div()
            .flex()
            .h_full()
            .items_stretch()
            .child(titlebar_button(
                "tb-min",
                "Minimize",
                false,
                icon(IconName::Minus).size(16.),
                |window, _| window.minimize_window(),
                cx,
            ))
            .child(titlebar_button(
                "tb-max",
                if maximized { "Restore" } else { "Maximize" },
                false,
                mask(
                    if maximized {
                        "icons/chrome/restore.svg"
                    } else {
                        "icons/chrome/maximize.svg"
                    },
                    12.,
                )
                .text_color(t.text_muted),
                |window, _| window.zoom_window(),
                cx,
            ))
            .child(titlebar_button(
                "tb-close",
                "Close",
                true,
                icon(IconName::WindowClose).size(14.),
                crate::app::request_close,
                cx,
            )),
    )
    .into_any_element()
}

/// The main area: page content plus the side panel (the host drawer).
fn main_area(children: AnyElement, side_panel: Option<AnyElement>) -> AnyElement {
    div()
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .flex_1()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .size_full()
                .child(children),
        )
        .children(side_panel)
        .into_any_element()
}

pub fn render_shell(
    state: &mut AppState,
    children: AnyElement,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let show_home = prefs::show_home();
    let active = state.nav_page;
    let layout = prefs::layout();
    let show_tabs = state.has_tabs();
    let side_panel = state.render_side_panel(window, cx);
    let status = state.status_message.clone();

    let root = div()
        .flex()
        .flex_col()
        .size_full()
        .overflow_hidden()
        .bg(t.bg_base);

    match layout {
        LayoutId::Command => {
            let fold = show_tabs && state.fold_pages(window, cx);
            let inline_tabs = if show_tabs {
                Some(state.render_tab_bar(true, window, cx))
            } else {
                None
            };
            let compact = inline_tabs.is_some() || crate::ui::app_width(window) < rpx(60.);
            // Beside a terminal its tab is what's open, not a page.
            let open = (!state.viewing_terminal).then_some(active);
            let (shown, folded): (Vec<_>, Vec<_>) = nav_items(show_home)
                .into_iter()
                .enumerate()
                .partition(|(i, item)| !fold || *i == 0 || open == Some(item.id));
            let nav =
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .children(shown.into_iter().map(|(_, item)| {
                        command_nav_link(item, open == Some(item.id), compact, cx)
                    }))
                    .when(!folded.is_empty(), |d| {
                        let folded = folded.into_iter().map(|(_, item)| item).collect();
                        d.child(pages_button(folded, cx))
                    });
            let tail = match inline_tabs {
                Some(tabs) => div()
                    .flex()
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .child(div().mx_2().h_4().w(px(1.)).flex_none().bg(t.border))
                    .child(tabs)
                    .into_any_element(),
                None => div().h_full().min_w_4().flex_1().into_any_element(),
            };
            let switcher = state.render_account_switcher(true, window, cx);
            root.child(title_bar(
                Some(
                    div()
                        .flex()
                        .h_full()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap_1()
                        .child(nav)
                        .child(tail)
                        .into_any_element(),
                ),
                Some(switcher),
                window,
                cx,
            ))
            .child(main_area(children, side_panel))
            .child(status_bar(&status, cx))
            .into_any_element()
        }
        LayoutId::Columns => {
            let rail_active = if active == NavPage::Home {
                NavPage::Hosts
            } else {
                active
            };
            let switcher = state.render_account_switcher(true, window, cx);
            let tabs = if show_tabs {
                Some(state.render_tab_bar(false, window, cx))
            } else {
                None
            };
            let rail = div()
                .flex()
                .w(crate::ui::r(3.5))
                .flex_none()
                .flex_col()
                .items_center()
                .gap_1()
                .border_r_1()
                .py_2()
                .bg(t.bg_panel)
                .border_color(t.border_subtle)
                .children(
                    SECONDARY_NAV
                        .iter()
                        .filter(|i| i.id != NavPage::Settings)
                        .map(|item| rail_button(item, rail_active == item.id, cx)),
                )
                .child(
                    div().mt_auto().children(
                        SECONDARY_NAV
                            .iter()
                            .filter(|i| i.id == NavPage::Settings)
                            .map(|item| rail_button(item, rail_active == item.id, cx)),
                    ),
                );
            root.child(title_bar(None, Some(switcher), window, cx))
                .child(
                    div().flex().min_h_0().flex_1().child(rail).child(
                        div()
                            .flex()
                            .min_w_0()
                            .flex_1()
                            .flex_col()
                            .children(tabs)
                            .child(main_area(children, side_panel))
                            .child(status_bar(&status, cx)),
                    ),
                )
                .into_any_element()
        }
        LayoutId::Classic => {
            let switcher = state.render_account_switcher(false, window, cx);
            let tabs = if show_tabs {
                Some(state.render_tab_bar(false, window, cx))
            } else {
                None
            };
            let mut list = div().flex_1().px_2().py_2p5();
            if show_home {
                list = list
                    .child(
                        div().flex().flex_col().gap_0p5().children(
                            PRIMARY_NAV
                                .iter()
                                .map(|item| nav_button(item, active == item.id, cx)),
                        ),
                    )
                    .child(
                        div()
                            .my_3()
                            .mx_2()
                            .border_t_1()
                            .border_color(t.border_subtle),
                    );
            }
            list = list.child(
                div().flex().flex_col().gap_0p5().children(
                    SECONDARY_NAV
                        .iter()
                        .map(|item| nav_button(item, active == item.id, cx)),
                ),
            );
            let sidebar = div()
                .flex()
                .w_56()
                .flex_none()
                .flex_col()
                .border_r_1()
                .bg(t.bg_panel)
                .border_color(t.border_subtle)
                .child(list)
                .child(
                    div()
                        .border_t_1()
                        .border_color(t.border_subtle)
                        .px_2p5()
                        .py_3()
                        .child(switcher),
                );
            let right = div()
                .flex()
                .min_w_0()
                .flex_1()
                .flex_col()
                .children(tabs)
                .child(main_area(children, side_panel))
                .child(status_bar(&status, cx));
            root.child(title_bar(None, None, window, cx))
                .child(div().flex().min_h_0().flex_1().child(sidebar).child(right))
                .into_any_element()
        }
    }
}
