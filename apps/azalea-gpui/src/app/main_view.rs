//! renderMain in App.tsx: the terminal area (panes, split, broadcast banner,
//! connect and reconnect screens, side panels) or the current page.

use std::cell::Cell;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Bounds, Context, CursorStyle, DispatchPhase,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Window,
};

use crate::api;
use crate::app::split::{layout_rows, SplitAxis, SplitLayout};
use crate::app::{AppState, TabSession, TabStatus};
use crate::pages::{self, NavPage};
use crate::prefs::{self, ConnectScreenMode};
use crate::theme::ActiveAz;
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::{fade_in, rise_in};
use crate::ui::style::Tw;

/// Space between the cards of a split grid and around its edge.
const SPLIT_GAP: f32 = 6.;

thread_local! {
    /// splitContainerRef's rectangle, for the split handle's drag.
    static SPLIT_BOUNDS: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

impl AppState {
    /// activeNeedsConnectOverlay
    fn active_needs_connect_overlay(&self) -> bool {
        let fancy = prefs::connect_screen() == ConnectScreenMode::Fancy;
        self.active_tab().is_some_and(|t| {
            fancy
                && self.viewing_terminal
                && !api::is_local_session(&t.id)
                && t.status == TabStatus::Connecting
                && !t.had_connected
        })
    }

    /// The connect screen's effects and showConnectionScreen.
    pub fn connection_screen_tab(&mut self) -> Option<String> {
        let fancy = prefs::connect_screen() == ConnectScreenMode::Fancy;
        let needs = self.active_needs_connect_overlay();
        if needs {
            self.connect_overlay_tab_id = self.active_tab_id.clone();
        }
        let overlay_id = self.connect_overlay_tab_id.clone()?;
        let overlay = self.tabs.iter().find(|t| t.id == overlay_id);
        // A failure has its own screen, with the ways out of it.
        let Some(overlay) = overlay.filter(|t| fancy && t.status != TabStatus::Error) else {
            self.connect_overlay_tab_id = None;
            return None;
        };
        let show = self.viewing_terminal
            && fancy
            && !api::is_local_session(&overlay.id)
            && (self.active_tab_id.as_deref() == Some(overlay.id.as_str()) || needs)
            && !self.active_in_split();
        show.then_some(overlay_id)
    }

    fn render_terminal_area(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let viewing = self.viewing_terminal;
        let broadcast_ids = self.broadcast_ids();
        let instant = prefs::connect_screen() == ConnectScreenMode::Instant;
        let active_id = self.active_tab_id.clone();
        let members = self.active_split_members();
        let split_mode = members.len() >= 2;
        // Zoom only counts while the zoomed pane is the active one.
        let zoomed = self
            .split_zoomed
            .clone()
            .filter(|z| split_mode && active_id.as_ref() == Some(z));
        let shown_members: Vec<String> = match &zoomed {
            Some(z) => vec![z.clone()],
            None => members.clone(),
        };

        let mut single_pane: Option<AnyElement> = None;
        let mut grid_panes: std::collections::HashMap<String, AnyElement> = Default::default();
        let tabs = self.tabs.clone();
        for tab in tabs.iter() {
            let view = self.terminal_views.get(&tab.id).cloned();
            if tab.popped_out {
                if let Some(v) = &view {
                    v.update(cx, |v, _| {
                        v.set_active(false, false);
                        v.set_hidden();
                    });
                }
                continue;
            }
            let is_active = active_id.as_deref() == Some(tab.id.as_str());
            let is_split_pane = split_mode && shown_members.contains(&tab.id);
            let local_connecting =
                api::is_local_session(&tab.id) && tab.status == TabStatus::Connecting;
            let mid_session_reconnect = tab.had_connected
                && matches!(
                    tab.status,
                    TabStatus::Reconnecting
                        | TabStatus::Disconnected
                        | TabStatus::Connecting
                        | TabStatus::Error
                );
            let status_allows_view = matches!(
                tab.status,
                TabStatus::Connected
                    | TabStatus::Reconnecting
                    | TabStatus::Disconnected
                    | TabStatus::Error
            ) || mid_session_reconnect
                || local_connecting
                || (instant && tab.status == TabStatus::Connecting)
                || (is_split_pane && tab.status == TabStatus::Connecting);
            // In a grid every pane gets its card, even one that failed to
            // connect, so the layout never jumps around.
            let visible = viewing
                && if split_mode {
                    is_split_pane
                } else {
                    is_active && status_allows_view
                };
            let terminal_active = viewing
                && (is_active || is_split_pane)
                && (matches!(tab.status, TabStatus::Connected | TabStatus::Connecting)
                    || mid_session_reconnect
                    || local_connecting);
            let Some(view) = view else { continue };
            view.update(cx, |v, _| {
                v.set_active(terminal_active && visible, is_active);
                if !visible {
                    v.set_hidden();
                }
            });
            if !visible {
                continue;
            }

            let tab_id = tab.id.clone();
            let mut inner = div()
                .relative()
                .min_h_0()
                .min_w_0()
                .flex_1()
                .child(view.clone());
            if let Some(failure) = self.render_failure(&tab.id, tab.had_connected, cx) {
                inner = inner.child(failure);
            } else if mid_session_reconnect {
                if let Some(overlay) = self.render_reconnect_overlay(&tab.id, window, cx) {
                    inner = inner.child(overlay);
                }
            }

            if !split_mode {
                let pane = div()
                    .id(SharedString::from(format!("pane-{}", tab.id)))
                    .relative()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.active_tab_id.as_deref() != Some(tab_id.as_str()) {
                                this.active_tab_id = Some(tab_id.clone());
                                this.after_view_change(cx);
                                cx.notify();
                            }
                        }),
                    );
                single_pane = Some(pane.child(inner).into_any_element());
                continue;
            }

            let number = members.iter().position(|m| m == &tab.id).map(|i| i + 1);
            let card = self.render_split_card(
                tab,
                number.unwrap_or(1),
                members.len(),
                is_active,
                zoomed.is_some(),
                broadcast_ids.contains(&tab.id),
                inner,
                cx,
            );
            grid_panes.insert(tab.id.clone(), card);
        }

        // The grid: rows of cards with a gap between them, so every terminal
        // reads as its own window even when there are only two.
        let layout = self.split_layout;
        let main_layout = layout == SplitLayout::Main && shown_members.len() >= 2;
        let grid: Option<AnyElement> = split_mode.then(|| {
            if main_layout {
                return self.render_main_layout(&shown_members, &mut grid_panes, &t, cx);
            }
            let rows = layout_rows(&shown_members, layout);
            let row_count = rows.len();
            let resizing = self.split_resizing;
            let mut column = div()
                .id("split-grid")
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .min_h_0()
                .min_w_0()
                .p(px(SPLIT_GAP))
                .gap(px(SPLIT_GAP))
                .bg(t.bg_base);
            for (r, row) in rows.iter().enumerate() {
                let row_grow = if row_count == 2 {
                    if r == 0 {
                        self.split_row_ratio
                    } else {
                        1. - self.split_row_ratio
                    }
                } else {
                    1.
                };
                let two_up = row.len() == 2;
                let mut row_el = div()
                    .relative()
                    .flex()
                    .flex_row()
                    .min_h_0()
                    .min_w_0()
                    .flex_basis(px(0.))
                    .flex_grow(row_grow)
                    .gap(px(SPLIT_GAP));
                for (c, id) in row.iter().enumerate() {
                    let grow = if two_up {
                        if c == 0 {
                            self.split_ratio
                        } else {
                            1. - self.split_ratio
                        }
                    } else {
                        1.
                    };
                    if let Some(card) = grid_panes.remove(id) {
                        row_el = row_el.child(
                            div()
                                .flex()
                                .min_w_0()
                                .min_h_0()
                                .flex_basis(px(0.))
                                .flex_grow(grow)
                                .child(card),
                        );
                    }
                }
                if two_up {
                    row_el = row_el.child(split_handle(
                        SplitAxis::Columns,
                        self.split_ratio,
                        resizing,
                        &t,
                        r,
                        cx,
                    ));
                }
                column = column.child(row_el);
            }
            if row_count == 2 {
                column = column.child(split_handle(
                    SplitAxis::Rows,
                    self.split_row_ratio,
                    resizing,
                    &t,
                    0,
                    cx,
                ));
            }
            column.into_any_element()
        });
        let panes: Vec<AnyElement> = grid.into_iter().chain(single_pane).collect();

        let connection_screen = self
            .connection_screen_tab()
            .and_then(|id| self.render_connection_screen(&id, window, cx));
        let popovers = self.render_terminal_popovers(window, cx);
        let side_panels = self.render_terminal_side_panels(window, cx);

        let split_tracker = canvas(|bounds, _, _| SPLIT_BOUNDS.with(|b| b.set(Some(bounds))), {
            let resizing = self.split_resizing;
            let view = cx.entity();
            move |_, _, window, _| {
                let Some(axis) = resizing else {
                    return;
                };
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let Some(rect) = SPLIT_BOUNDS.with(|b| b.get()) else {
                        return;
                    };
                    v.update(cx, |this, cx| {
                        match axis {
                            SplitAxis::Columns => {
                                let next = (ev.position.x - rect.left()) / rect.size.width;
                                this.split_ratio = next.clamp(0.22, 0.78);
                            }
                            SplitAxis::Rows => {
                                let next = (ev.position.y - rect.top()) / rect.size.height;
                                this.split_row_ratio = next.clamp(0.22, 0.78);
                            }
                        }
                        cx.notify();
                    });
                });
                let v = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    v.update(cx, |this, cx| {
                        this.split_resizing = None;
                        cx.notify();
                    });
                });
            }
        })
        .absolute()
        .size_full();

        let mut area = div()
            .flex()
            .flex_col()
            .relative()
            .min_h_0()
            .flex_1()
            .bg(t.terminal_bg);
        if !viewing {
            area = area.invisible().absolute().inset_0().overflow_hidden();
        }
        if broadcast_ids.len() > 1 {
            area = area.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(crate::ui::r(0.75))
                    .border_b_1()
                    .px(crate::ui::r(0.875))
                    .py(crate::ui::r(0.375))
                    .text_xs_tw()
                    .bg(t.accent_muted)
                    .border_color(t.border_subtle)
                    .text_color(t.text)
                    .child(format!(
                        "Broadcasting: what you type goes to all {} open terminals.",
                        broadcast_ids.len()
                    ))
                    .child(
                        div()
                            .id("stop-broadcast")
                            .rounded_md_tw()
                            .px(crate::ui::r(0.5))
                            .py(crate::ui::r(0.125))
                            .medium()
                            .text_color(t.text)
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .child("Stop")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.broadcasting = false;
                                this.after_tabs_changed(cx);
                                cx.notify();
                            })),
                    ),
            );
        }
        // The side panels sit to the right of the terminal panes (they have a
        // left border and a left-edge resize handle).
        area = area.child(
            div()
                .flex()
                .min_h_0()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .relative()
                        .flex()
                        .min_h_0()
                        .min_w_0()
                        .flex_1()
                        .when_some(self.split_resizing, |d, axis| {
                            d.cursor(match axis {
                                SplitAxis::Columns => CursorStyle::ResizeLeftRight,
                                SplitAxis::Rows => CursorStyle::ResizeUpDown,
                            })
                        })
                        .child(split_tracker)
                        .children(panes)
                        .children(connection_screen)
                        .children(popovers),
                )
                .children(side_panels),
        );
        area.into_any_element()
    }
}

pub fn render_main(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let has_tabs = !state.tabs.is_empty();
    let mut root = div()
        .relative()
        .flex()
        .flex_col()
        .min_h_0()
        .flex_1()
        .size_full();
    if has_tabs {
        root = root.child(state.render_terminal_area(window, cx));
    } else {
        for view in state.terminal_views.values() {
            view.update(cx, |v, _| {
                v.set_active(false, false);
                v.set_hidden();
            });
        }
    }
    let show_page = !state.viewing_terminal && state.nav_page != NavPage::Settings;
    if show_page {
        let page = pages::render_nav_page(state, window, cx);
        root = root.child(rise_in(
            ("page-in", state.nav_page as usize),
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(page),
        ));
    }
    if let Some(settings) = state.render_settings_pane(window, cx) {
        root = root.child(settings);
    }
    root.into_any_element()
}

impl AppState {
    pub fn render_side_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_host_drawer(window, cx)
    }

    /// ReconnectOverlay over a pane that lost its connection.
    pub fn render_reconnect_overlay(
        &mut self,
        id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_reconnect_overlay_impl(id, cx)
    }

    /// ConnectionScreen over the terminal area.
    pub fn render_connection_screen(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let screen = self.render_connection_screen_impl(id, window, cx)?;
        let over = gpui::div().absolute().inset_0().child(screen);
        Some(fade_in(
            SharedString::from(format!("connect-in-{id}")),
            over,
        ))
    }

    /// FileBrowserPanel and AiPanel beside the panes.
    pub fn render_terminal_side_panels(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut panels = Vec::new();
        panels.extend(self.render_file_browser(window, cx));
        panels.extend(self.render_server_panel(window, cx));
        panels.extend(self.render_ai_side_panel(window, cx));
        panels
    }

    /// The settings page, kept mounted once opened.
    pub fn render_settings_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.render_settings_pane_impl(window, cx)
    }
}

/// A draggable divider of the split grid. Columns: sits in a two-pane row on
/// the gap between its panes. Rows: sits on the gap between the two rows.
fn split_handle(
    axis: SplitAxis,
    ratio: f32,
    resizing: Option<SplitAxis>,
    t: &crate::theme::Tokens,
    index: usize,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let active = resizing == Some(axis);
    let group: SharedString = format!("split-handle-{axis:?}-{index}").into();
    let accent = t.accent;
    let line = div()
        .absolute()
        .rounded_full()
        .bg(if active {
            t.accent
        } else {
            gpui::transparent_black()
        })
        .group_hover(group.clone(), move |s| s.bg(accent.opacity(0.8)));
    let line = match axis {
        SplitAxis::Columns => line.top(px(24.)).bottom(px(24.)).left(px(4.)).w(px(2.)),
        SplitAxis::Rows => line.left(px(24.)).right(px(24.)).top(px(4.)).h(px(2.)),
    };
    let handle = div()
        .id(SharedString::from(format!("split-handle-{axis:?}-{index}")))
        .group(group)
        .absolute()
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if SPLIT_BOUNDS
                    .with(|b| b.get())
                    .is_some_and(|b| b.size.width > px(0.))
                {
                    this.split_resizing = Some(axis);
                    cx.notify();
                }
            }),
        )
        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
            // Double-click a divider to even the panes out again.
            if ev.click_count() >= 2 {
                match axis {
                    SplitAxis::Columns => this.split_ratio = 0.5,
                    SplitAxis::Rows => this.split_row_ratio = 0.5,
                }
                cx.notify();
            }
        }))
        .child(line);
    // The grid has SPLIT_GAP of padding, so the gap's middle sits a little off
    // `ratio` of the full size; 10px of handle covers it either way.
    match axis {
        SplitAxis::Columns => handle
            .top_0()
            .bottom_0()
            .left(gpui::relative(ratio))
            .ml(px(-5.))
            .w(px(10.))
            .cursor(CursorStyle::ResizeLeftRight),
        SplitAxis::Rows => handle
            .left_0()
            .right_0()
            .top(gpui::relative(ratio))
            .mt(px(-5.))
            .h(px(10.))
            .cursor(CursorStyle::ResizeUpDown),
    }
    .into_any_element()
}

impl AppState {
    /// One pane of the split grid: a card with its own header (number,
    /// status, host, actions) so every terminal reads as a separate window.
    /// The focused one gets an accent border and glow; the rest are dimmed a
    /// touch.
    #[allow(clippy::too_many_arguments)]
    fn render_split_card(
        &mut self,
        tab: &TabSession,
        number: usize,
        count: usize,
        focused: bool,
        zoomed: bool,
        broadcast: bool,
        inner: gpui::Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let local = api::is_local_session(&tab.id);
        let host_color = self
            .hosts
            .iter()
            .find(|h| h.id == tab.host_id)
            .and_then(|h| crate::components::host_status::host_color(h, cx));
        let dot = match tab.status {
            TabStatus::Connected => crate::theme::css("#4ade80"),
            TabStatus::Connecting | TabStatus::Reconnecting => crate::theme::css("#fbbf24"),
            TabStatus::Error => t.danger,
            TabStatus::Disconnected => t.text_muted,
        };
        let status_label = match tab.status {
            TabStatus::Connected => None,
            TabStatus::Connecting => Some("connecting…"),
            TabStatus::Reconnecting => Some("reconnecting…"),
            TabStatus::Error => Some("error"),
            TabStatus::Disconnected => Some("disconnected"),
        };
        let base = if local {
            "local".to_string()
        } else if tab.username.is_empty() {
            // A serial console: device and baud.
            format!("{} · {}", tab.hostname, tab.port)
        } else if tab.port == 22 {
            format!("{}@{}", tab.username, tab.hostname)
        } else {
            format!("{}@{}:{}", tab.username, tab.hostname, tab.port)
        };
        // The folder the shell is in, when it says (OSC 7).
        let subtitle = match self.short_cwd(&tab.id) {
            Some(cwd) => format!("{base} · {cwd}"),
            None => base,
        };
        let border = if focused { t.accent } else { t.border_subtle };
        let id = tab.id.clone();

        let asking = self.pending_confirm.is_some();
        let header_btn = |name: &'static str,
                          ic: IconName,
                          tip: String,
                          danger: bool,
                          f: std::rc::Rc<
            dyn Fn(&mut AppState, Option<Bounds<Pixels>>, &mut Context<AppState>),
        >,
                          cx: &mut Context<AppState>| {
            let hover_color = if danger { t.danger } else { t.text };
            let here = crate::ui::overlay::Spot::default();
            div()
                .id(SharedString::from(format!("pane-{name}-{}", tab.id)))
                .flex_none()
                .rounded_md_tw()
                .p(px(3.))
                .text_color(t.text_muted)
                .hover(move |s| s.bg(t.bg_card_hover).text_color(hover_color))
                .when(!asking, |d| d.tooltip(crate::ui::tooltip::text(tip)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(crate::ui::overlay::spot(&here))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    f(this, here.get(), cx);
                }))
                .child(icon(ic).size(13.))
                .into_any_element()
        };

        let zoom_id = id.clone();
        let unsplit_id = id.clone();
        let close_id = id.clone();
        let here_id = id.clone();
        let mut buttons = Vec::new();
        if count < crate::app::split::MAX_SPLIT_PANES && !zoomed {
            buttons.push(header_btn(
                "here",
                IconName::Plus,
                if self.tab_cwd(&tab.id).is_some() {
                    "New pane on this host, in this folder".into()
                } else {
                    "New pane on this host".into()
                },
                false,
                std::rc::Rc::new(move |this, _, cx| this.split_here(&here_id, cx)),
                cx,
            ));
        }
        buttons.extend([
            header_btn(
                "zoom",
                if zoomed {
                    IconName::Columns2
                } else {
                    IconName::Square
                },
                if zoomed {
                    "Back to the grid · Alt+Shift+Z".into()
                } else {
                    "Zoom this pane · Alt+Shift+Z".into()
                },
                false,
                std::rc::Rc::new(move |this, _, cx| this.toggle_zoom_pane(&zoom_id, cx)),
                cx,
            ),
            header_btn(
                "unsplit",
                IconName::Minus,
                "Take out of the split (the tab stays open)".into(),
                false,
                std::rc::Rc::new(move |this, _, cx| this.remove_from_split(&unsplit_id, cx)),
                cx,
            ),
            header_btn(
                "close",
                IconName::X,
                format!("Close {}", tab.title),
                true,
                std::rc::Rc::new(move |this, near, cx| this.request_close_tab(&close_id, near, cx)),
                cx,
            ),
        ]);

        let header_id = id.clone();
        let dragged = crate::app::split::DraggedPane {
            id: id.clone(),
            title: tab.title.clone(),
        };
        let header = div()
            .id(SharedString::from(format!("pane-header-{}", tab.id)))
            .cursor_grab()
            .on_drag(dragged, |d, grabbed, _, cx| {
                crate::ui::drag::drag_label(d.title.clone(), grabbed, cx)
            })
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .h(crate::ui::spx(28.))
            .pl(px(8.))
            .pr(px(4.))
            .border_b_1()
            .border_color(if focused {
                t.accent.opacity(0.45)
            } else {
                t.border_subtle
            })
            .bg(if focused { t.accent_muted } else { t.bg_card })
            .text_xs_tw()
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    this.toggle_zoom_pane(&header_id, cx);
                } else {
                    this.focus_pane(&header_id, cx);
                }
            }))
            .when_some(host_color, |d, color| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(color),
                )
            })
            .child(
                div()
                    .flex_none()
                    .min_w(px(16.))
                    .h(px(16.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md_tw()
                    .medium()
                    .bg(if focused { t.accent } else { t.bg_card_hover })
                    .text_color(if focused { t.accent_fg } else { t.text_muted })
                    .child(number.to_string()),
            )
            .child(if local {
                div()
                    .flex_none()
                    .text_color(if focused { t.accent } else { t.text_muted })
                    .child(icon(IconName::SquareTerminal).size(13.).stroke(1.75))
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .bg(dot)
                    .into_any_element()
            })
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .items_baseline()
                    .gap(px(6.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(220.))
                            .truncate()
                            .medium()
                            .text_color(if focused { t.text } else { t.text_secondary })
                            .child(tab.title.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text_muted)
                            .child(subtitle),
                    )
                    .when_some(status_label, |d, label| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(if tab.status == TabStatus::Error {
                                    t.danger
                                } else {
                                    t.text_muted
                                })
                                .child(label),
                        )
                    }),
            )
            .when(zoomed, |d| {
                d.child(
                    div()
                        .flex_none()
                        .rounded_md_tw()
                        .px(px(6.))
                        .bg(t.bg_card_hover)
                        .text_color(t.text_muted)
                        .child(format!("zoomed · {count} panes")),
                )
            })
            .when(broadcast, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(t.accent)
                        .child(icon(IconName::Network).size(12.)),
                )
            })
            .children(buttons);

        let inner = inner.when(!focused, |d| {
            // A light veil over the panes that don't have the keyboard. It
            // has no listeners, so clicks still reach the terminal.
            d.child(div().absolute().inset_0().bg(t.terminal_bg.opacity(0.22)))
        });

        let pane_id = id.clone();
        let drop_id = id.clone();
        let accent = t.accent;
        div()
            .id(SharedString::from(format!("pane-{}", tab.id)))
            .drag_over::<crate::app::split::DraggedPane>(move |style, _, _, _| {
                style
                    .border_2()
                    .border_color(accent)
                    .bg(accent.opacity(0.12))
            })
            .on_drop(
                cx.listener(move |this, d: &crate::app::split::DraggedPane, _, cx| {
                    this.drop_on_pane(&d.id, &drop_id, cx)
                }),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .rounded_lg_tw()
            .border_1()
            .border_color(border)
            .bg(t.terminal_bg)
            .when(focused, |d| {
                d.shadow(vec![gpui::BoxShadow {
                    color: t.accent.opacity(0.28),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(14.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if this.active_tab_id.as_deref() != Some(pane_id.as_str()) {
                        this.active_tab_id = Some(pane_id.clone());
                        this.after_view_change(cx);
                        cx.notify();
                    }
                }),
            )
            .child(header)
            .child(inner)
            .into_any_element()
    }

    /// Main + stack: the first pane on the left (width follows the column
    /// divider), the others stacked on the right.
    fn render_main_layout(
        &self,
        ids: &[String],
        cards: &mut std::collections::HashMap<String, AnyElement>,
        t: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cell = |card: AnyElement, grow: f32| {
            div()
                .flex()
                .min_w_0()
                .min_h_0()
                .flex_basis(px(0.))
                .flex_grow(grow)
                .child(card)
        };
        let mut stack = div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_basis(px(0.))
            .flex_grow(1. - self.split_ratio)
            .gap(px(SPLIT_GAP));
        for id in &ids[1..] {
            if let Some(card) = cards.remove(id) {
                stack = stack.child(cell(card, 1.));
            }
        }
        let mut row = div()
            .id("split-grid")
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .min_w_0()
            .p(px(SPLIT_GAP))
            .gap(px(SPLIT_GAP))
            .bg(t.bg_base);
        if let Some(card) = cards.remove(&ids[0]) {
            row = row.child(cell(card, self.split_ratio));
        }
        row.child(stack)
            .child(split_handle(
                SplitAxis::Columns,
                self.split_ratio,
                self.split_resizing,
                t,
                0,
                cx,
            ))
            .into_any_element()
    }
}
