//! renderMain in App.tsx: the terminal area (panes, split, broadcast banner,
//! connect and reconnect screens, side panels) or the current page.

use std::cell::Cell;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Bounds, Context, CursorStyle, DispatchPhase,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Window,
};

use crate::api;
use crate::app::{AppState, TabStatus};
use crate::pages::{self, NavPage};
use crate::prefs::{self, ConnectScreenMode};
use crate::theme::ActiveAz;
use crate::ui::style::Tw;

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
                && matches!(t.status, TabStatus::Connecting | TabStatus::Error)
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
        if !fancy {
            self.connect_overlay_tab_id = None;
        }
        let overlay_id = self.connect_overlay_tab_id.clone()?;
        let overlay = self.tabs.iter().find(|t| t.id == overlay_id)?;
        let show = self.viewing_terminal
            && fancy
            && !api::is_local_session(&overlay.id)
            && (self.active_tab_id.as_deref() == Some(overlay.id.as_str()) || needs)
            && self.active_tab().is_none_or(|t| t.split_with_id.is_none());
        show.then_some(overlay_id)
    }

    fn render_terminal_area(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let viewing = self.viewing_terminal;
        let broadcast_ids = self.broadcast_ids();
        let instant = prefs::connect_screen() == ConnectScreenMode::Instant;
        let active_id = self.active_tab_id.clone();
        let split_mate = self.active_tab().and_then(|t| t.split_with_id.clone());
        let left_split_id = match (&active_id, &split_mate) {
            (Some(a), Some(b)) => {
                let ia = self.tabs.iter().position(|t| &t.id == a);
                let ib = self.tabs.iter().position(|t| &t.id == b);
                Some(if ia <= ib { a.clone() } else { b.clone() })
            }
            _ => None,
        };

        let mut panes: Vec<AnyElement> = Vec::new();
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
            let is_split_pane = split_mate.is_some()
                && (is_active || split_mate.as_deref() == Some(tab.id.as_str()));
            let show_as_right_pane =
                is_split_pane && left_split_id.as_deref().is_some_and(|l| l != tab.id);
            let is_left_split_pane =
                is_split_pane && left_split_id.as_deref() == Some(tab.id.as_str());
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
                TabStatus::Connected | TabStatus::Reconnecting | TabStatus::Disconnected
            ) || mid_session_reconnect
                || local_connecting
                || (instant && tab.status == TabStatus::Connecting)
                || (is_split_pane && tab.status == TabStatus::Connecting);
            let visible = viewing && (is_active || is_split_pane) && status_allows_view;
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

            let width = if is_split_pane {
                Some(if is_left_split_pane {
                    self.split_ratio
                } else {
                    1. - self.split_ratio
                })
            } else {
                None
            };
            let tab_id = tab.id.clone();
            let mut pane = div()
                .id(SharedString::from(format!("pane-{}", tab.id)))
                .relative()
                .flex()
                .flex_col()
                .h_full()
                .min_w_0()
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
            pane = match width {
                Some(w) => pane.flex_none().w(gpui::relative(w)),
                None => pane.flex_1(),
            };
            if show_as_right_pane {
                let resizing = self.split_resizing;
                pane = pane.child(
                    div()
                        .id("split-resize")
                        .group("split-resize")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(crate::ui::r(-0.25))
                        .w(crate::ui::r(0.5))
                        .cursor(CursorStyle::ResizeLeftRight)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                if SPLIT_BOUNDS
                                    .with(|b| b.get())
                                    .is_some_and(|b| b.size.width > px(0.))
                                {
                                    this.split_resizing = true;
                                    cx.notify();
                                }
                            }),
                        )
                        .child({
                            let w = if resizing {
                                px(3.)
                            } else {
                                crate::ui::rpx(0.125)
                            };
                            let accent = t.accent;
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(crate::ui::rpx(0.25) - w / 2.)
                                .w(w)
                                .bg(if resizing { t.accent } else { t.border_subtle })
                                .group_hover("split-resize", move |s| s.bg(accent).w(px(3.)))
                        }),
                );
            }
            let mut inner = div()
                .relative()
                .min_h_0()
                .min_w_0()
                .flex_1()
                .child(view.clone());
            if mid_session_reconnect {
                if let Some(overlay) = self.render_reconnect_overlay(&tab.id, window, cx) {
                    inner = inner.child(overlay);
                }
            }
            panes.push(pane.child(inner).into_any_element());
        }

        let connection_screen = self
            .connection_screen_tab()
            .and_then(|id| self.render_connection_screen(&id, window, cx));
        let popovers = self.render_terminal_popovers(window, cx);
        let side_panels = self.render_terminal_side_panels(window, cx);

        let split_tracker = canvas(|bounds, _, _| SPLIT_BOUNDS.with(|b| b.set(Some(bounds))), {
            let resizing = self.split_resizing;
            let view = cx.entity();
            move |_, _, window, _| {
                if !resizing {
                    return;
                }
                let v = view.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let Some(rect) = SPLIT_BOUNDS.with(|b| b.get()) else {
                        return;
                    };
                    let next = (ev.position.x - rect.left()) / rect.size.width;
                    v.update(cx, |this, cx| {
                        this.split_ratio = next.clamp(0.22, 0.78);
                        cx.notify();
                    });
                });
                let v = view.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    v.update(cx, |this, cx| {
                        this.split_resizing = false;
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
                        .when(self.split_resizing, |d| {
                            d.cursor(CursorStyle::ResizeLeftRight)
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
        root = root.child(
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(page),
        );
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
        self.render_connection_screen_impl(id, window, cx)
    }

    /// FileBrowserPanel and AiPanel beside the panes.
    pub fn render_terminal_side_panels(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut panels = Vec::new();
        panels.extend(self.render_file_browser(window, cx));
        panels.extend(self.render_ai_panel(window, cx));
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
