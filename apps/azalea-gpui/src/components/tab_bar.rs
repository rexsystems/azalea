//! TabBar.tsx and the tab actions App.tsx gives it.

use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Context, ElementId, IntoElement, SharedString, Window,
};

use crate::api;
use crate::app::{AppState, TabStatus};
use crate::components::context_menu::{MenuItem, MenuSection};
use crate::components::host_status::host_color;
use crate::components::tour::{mark, Mark};
use crate::prefs;
use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{rpx, Tw};

pub struct DisplayTab {
    pub id: String,
    pub title: String,
    pub status: TabStatus,
    pub color: Option<gpui::Hsla>,
    pub broadcast: bool,
}

type Act = Rc<dyn Fn(&mut AppState, &mut Window, &mut Context<AppState>)>;

/// First to leave the bar when it gets tight, by how their names begin.
const INTO_MORE: [&str; 17] = [
    "Recordings",
    "Pop out terminal",
    "Record session",
    "Broadcast input to all terminals",
    "tmux sessions",
    "Containers",
    "Services",
    "Share session",
    "Port forwarding",
    "Snippets",
    "Unsplit",
    "Layout:",
    "New local terminal",
    // Only in a very narrow bar.
    "Split view",
    "AI",
    "File browser",
    "This server",
];

/// Splits the actions into what stays and what goes in the menu. One that is
/// on (an open panel, a recording) stays, so its state shows.
fn split_actions<T>(
    mut acts: Vec<T>,
    room: usize,
    title: impl Fn(&T) -> &str,
    on: impl Fn(&T) -> bool,
) -> (Vec<T>, Vec<T>) {
    let mut more = Vec::new();
    if acts.len() > room {
        for name in INTO_MORE {
            // One slot goes to the More button itself.
            if acts.len() < room {
                break;
            }
            if let Some(i) = acts
                .iter()
                .position(|a| title(a).starts_with(name) && !on(a))
            {
                more.push(acts.remove(i));
            }
        }
    }
    more.reverse();
    (acts, more)
}

pub fn ai_enabled() -> bool {
    crate::components::agent_panel::available()
}

// Widths in the bar, in rems.
/// A button of the toolbar, or a page's icon.
const TOOL: f32 = 2.35;
/// The logo, the account, the window buttons and the gaps.
const CHROME: f32 = 21.5;
/// Kept for tabs even if they need less, so the next one fits too.
const TABS: f32 = 16.;
/// Tools worth folding the pages into a menu for.
const TOOLS: usize = 6;

/// How a bar shares its width between pages, tabs and tools.
#[derive(Debug, PartialEq)]
struct Plan {
    /// The pages are one button with a menu.
    fold: bool,
    /// How many tools fit.
    tools: usize,
    /// What pages and window buttons leave.
    free: f32,
}

/// `pages` icons when they are in the bar, `need` for the tabs' full names.
fn plan(width: f32, pages: Option<usize>, need: f32, terminal: bool) -> Plan {
    let tabs = need.clamp(TABS, TABS * 2.);
    let fit = |free: f32| ((free - tabs) / TOOL).max(0.) as usize;
    let free = match pages {
        Some(n) => width - CHROME - n as f32 * TOOL,
        None => width - 14.,
    };
    let wanted = if terminal { TOOLS } else { 1 };
    let (fold, free, tools) = match pages {
        Some(n) if fit(free) < wanted => {
            let free = free + n.saturating_sub(2) as f32 * TOOL;
            (true, free, fit(free).min(TOOLS + 1))
        }
        _ => (false, free, fit(free)),
    };
    // One tab comes before the tools.
    let least = (((free - 9.) / TOOL).max(1.) as usize).min(5);
    Plan {
        fold,
        tools: tools.max(least),
        free,
    }
}

fn names_width(tabs: &[DisplayTab]) -> f32 {
    tabs.iter().map(|t| tab_width(&t.title) + 0.25).sum()
}

/// About how wide a tab with this name is.
fn tab_width(title: &str) -> f32 {
    4.2 + (title.chars().count() as f32 * 0.5).min(10.)
}

impl AppState {
    /// displayTabs: duplicate titles numbered and popped-out tabs hidden.
    pub fn display_tabs(&self, cx: &gpui::App) -> Vec<DisplayTab> {
        let broadcast = self.broadcast_ids();
        let mut counts: std::collections::HashMap<&str, usize> = Default::default();
        let mut mapped: Vec<DisplayTab> = Vec::new();
        for tab in &self.tabs {
            let c = counts.entry(tab.host_id.as_str()).or_insert(0);
            *c += 1;
            if tab.popped_out {
                continue;
            }
            mapped.push(DisplayTab {
                id: tab.id.clone(),
                title: if *c > 1 {
                    format!("{} ({})", tab.title, c)
                } else {
                    tab.title.clone()
                },
                status: tab.status,
                color: self
                    .hosts
                    .iter()
                    .find(|h| h.id == tab.host_id)
                    .and_then(|h| host_color(h, cx)),
                broadcast: broadcast.contains(&tab.id),
            });
        }
        // normalize_splits keeps every grid's tabs next to each other.
        mapped
    }

    fn bar_plan(&self, inline: bool, tabs: &[DisplayTab], window: &Window) -> Plan {
        let pages = inline.then(|| crate::app::shell::nav_items(prefs::show_home()).len());
        plan(
            crate::ui::app_width(window) / rpx(1.),
            pages,
            names_width(tabs),
            self.viewing_terminal,
        )
    }

    /// Whether the title bar's pages make room for tabs and tools.
    pub fn fold_pages(&self, window: &Window, cx: &gpui::App) -> bool {
        self.bar_plan(true, &self.display_tabs(cx), window).fold
    }

    pub fn active_forward_count(&self) -> usize {
        let Some(active) = self.active_tab() else {
            return 0;
        };
        self.forward_statuses
            .get(&active.id)
            .map(|m| {
                m.values()
                    .filter(|s| s.state == "listening" || s.state == "connected")
                    .count()
            })
            .unwrap_or(0)
    }

    /// The buttons right of the tabs. Past `room` of them, the ones used
    /// least move into a "More" menu so the tabs keep readable names.
    fn tab_actions(&mut self, room: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut acts: Vec<(IconName, String, bool, Act)> = Vec::new();
        acts.push((
            IconName::SquareTerminal,
            "New local terminal".into(),
            false,
            Rc::new(|this, _, cx| {
                this.open_local_terminal(cx);
            }),
        ));
        if self.viewing_terminal {
            if let Some(active) = self.active_tab().cloned() {
                if !api::is_local_session(&active.id) {
                    let files_open =
                        self.files_panel_session_id.as_deref() == Some(active.id.as_str());
                    acts.push((
                        IconName::FolderTree,
                        "File browser".into(),
                        files_open,
                        Rc::new(|this, _, cx| {
                            if let Some(id) = this.active_tab_id.clone() {
                                this.files_panel_session_id =
                                    if this.files_panel_session_id.as_ref() == Some(&id) {
                                        None
                                    } else {
                                        Some(id)
                                    };
                                this.after_tabs_changed(cx);
                                cx.notify();
                            }
                        }),
                    ));
                    if self.tab_is_ssh(&active) {
                        acts.push((
                            IconName::Gauge,
                            "This server: how it is doing".into(),
                            self.server_panel_open(),
                            Rc::new(|this, _, cx| this.toggle_server_panel(cx)),
                        ));
                    }
                    let n = self.active_forward_count();
                    acts.push((
                        IconName::ArrowLeftRight,
                        if n > 0 {
                            format!("Port forwarding ({n} active)")
                        } else {
                            "Port forwarding".into()
                        },
                        self.forwards_open || n > 0,
                        Rc::new(|this, _, cx| {
                            this.snippets_open = false;
                            this.ai_panel_session_id = None;
                            this.tmux_open = false;
                            this.containers_open = false;
                            this.services_open = false;
                            this.share_ui.open = false;
                            this.forwards_open = !this.forwards_open;
                            cx.notify();
                        }),
                    ));
                }
                let recording = self.is_tab_recording(&active.id);
                acts.push((
                    IconName::Record,
                    if recording {
                        "Stop recording".into()
                    } else {
                        "Record session".into()
                    },
                    recording,
                    Rc::new(|this, _, cx| this.toggle_recording(cx)),
                ));
                acts.push((
                    IconName::Play,
                    "Recordings".into(),
                    self.pages.recordings.list_open,
                    Rc::new(|this, _, cx| this.open_recordings(cx)),
                ));
                let shared = self.is_shared(&active.id);
                acts.push((
                    IconName::Share,
                    if shared {
                        "Sharing live (click for the link)".into()
                    } else {
                        "Share session".into()
                    },
                    shared || self.share_ui.open,
                    Rc::new(|this, _, cx| this.toggle_share_popover(cx)),
                ));
                if !api::is_local_session(&active.id) && self.tab_is_ssh(&active) {
                    acts.push((
                        IconName::Layers,
                        "tmux sessions".into(),
                        self.tmux_open,
                        Rc::new(|this, _, cx| {
                            this.forwards_open = false;
                            this.snippets_open = false;
                            this.ai_panel_session_id = None;
                            this.share_ui.open = false;
                            this.containers_open = false;
                            this.services_open = false;
                            this.tmux_open = !this.tmux_open;
                            cx.notify();
                        }),
                    ));
                    acts.push((
                        IconName::Container,
                        "Containers".into(),
                        self.containers_open,
                        Rc::new(|this, _, cx| {
                            this.forwards_open = false;
                            this.snippets_open = false;
                            this.ai_panel_session_id = None;
                            this.share_ui.open = false;
                            this.tmux_open = false;
                            this.services_open = false;
                            this.containers_open = !this.containers_open;
                            cx.notify();
                        }),
                    ));
                    acts.push((
                        IconName::Activity,
                        "Services".into(),
                        self.services_open,
                        Rc::new(|this, _, cx| {
                            this.forwards_open = false;
                            this.snippets_open = false;
                            this.ai_panel_session_id = None;
                            this.share_ui.open = false;
                            this.tmux_open = false;
                            this.containers_open = false;
                            this.services_open = !this.services_open;
                            cx.notify();
                        }),
                    ));
                }
                acts.push((
                    IconName::FileCode,
                    "Snippets".into(),
                    self.snippets_open,
                    Rc::new(|this, _, cx| {
                        this.forwards_open = false;
                        this.ai_panel_session_id = None;
                        this.tmux_open = false;
                        this.containers_open = false;
                        this.services_open = false;
                        this.share_ui.open = false;
                        this.snippets_open = !this.snippets_open;
                        cx.notify();
                    }),
                ));
                if ai_enabled() {
                    let ai_open = self.ai_panel_session_id.as_deref() == Some(active.id.as_str());
                    acts.push((
                        IconName::Message,
                        "AI".into(),
                        ai_open,
                        Rc::new(|this, _, cx| {
                            this.forwards_open = false;
                            this.snippets_open = false;
                            this.toggle_ai_panel(cx);
                        }),
                    ));
                }
                if self.tabs.iter().filter(|t| !t.popped_out).count() > 1 {
                    acts.push((
                        IconName::Network,
                        if self.broadcasting {
                            "Stop broadcasting input".into()
                        } else {
                            "Broadcast input to all terminals".into()
                        },
                        self.broadcasting,
                        Rc::new(|this, _, cx| {
                            this.broadcasting = !this.broadcasting;
                            this.after_tabs_changed(cx);
                            cx.notify();
                        }),
                    ));
                }
                let panes = self.active_split_members().len();
                let split = panes >= 2;
                if panes < crate::app::split::MAX_SPLIT_PANES {
                    acts.push((
                        if split {
                            IconName::Plus
                        } else {
                            IconName::Columns2
                        },
                        if split {
                            format!("Add a terminal to the split ({panes} open) · Alt+Shift+D")
                        } else {
                            "Split view · Alt+Shift+D".into()
                        },
                        split,
                        Rc::new(|this, _, cx| this.split_active_tab(cx)),
                    ));
                }
                if split {
                    let layout = self.split_layout;
                    acts.push((
                        IconName::Columns2,
                        format!(
                            "Layout: {} → {} · Alt+Shift+L",
                            layout.label(),
                            layout.next().label()
                        ),
                        false,
                        Rc::new(move |this, _, cx| {
                            this.set_split_layout(this.split_layout.next(), cx)
                        }),
                    ));
                    acts.push((
                        IconName::Square,
                        "Unsplit (keeps every tab open)".into(),
                        false,
                        Rc::new(|this, _, cx| this.unsplit_active(cx)),
                    ));
                }
                acts.push((
                    IconName::ExternalLink,
                    "Pop out terminal".into(),
                    false,
                    Rc::new(|this, _, cx| this.pop_out_active_tab(cx)),
                ));
            }
        }
        let t = cx.az().clone();
        let (mut acts, more) = split_actions(acts, room, |a| &a.1, |a| a.2);
        if !more.is_empty() {
            let more = Rc::new(more);
            acts.push((
                IconName::More,
                "More".into(),
                false,
                Rc::new(move |this, window, cx| {
                    let items = more
                        .iter()
                        .map(|(icon, title, _, f)| MenuItem {
                            id: title.clone().into(),
                            label: title.clone().into(),
                            icon: Some(*icon),
                            danger: false,
                            disabled: false,
                            action: f.clone(),
                        })
                        .collect();
                    // Below the bar, not over it.
                    let mut at = window.mouse_position();
                    at.y += rpx(1.25);
                    this.open_menu(at, vec![MenuSection(items)], cx);
                }),
            ));
        }
        // An agent waits in a closed panel.
        let waiting = self
            .active_tab_id
            .as_deref()
            .is_some_and(|id| self.agent_waiting(id));
        let popover = self.open_popover();
        let trigger = self.pages.popovers.trigger.clone();
        acts.into_iter()
            .map(|(name, title, active, f)| {
                let measure = (popover == Some(name)).then(|| {
                    let trigger = trigger.clone();
                    canvas(
                        move |b, window, _| {
                            if trigger.replace(Some((name, b))) != Some((name, b)) {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0()
                });
                let what = match name {
                    IconName::Gauge => Some(Mark::Server),
                    IconName::Message => Some(Mark::Agent),
                    IconName::Columns2 if title.starts_with("Split") => Some(Mark::Split),
                    _ => None,
                };
                div()
                    .relative()
                    .id(ElementId::Name(format!("tab-action-{title}").into()))
                    .rounded_lg_tw()
                    .p_2()
                    .text_color(if title == "Stop recording" {
                        t.danger
                    } else if active {
                        t.accent
                    } else {
                        t.text_muted
                    })
                    .hover(move |s| s.bg(t.bg_card_hover))
                    // The menu says what "More" holds.
                    .when(title != "More", |d| {
                        d.tooltip(crate::ui::tooltip::text(title.clone()))
                    })
                    .on_mouse_down(gpui::MouseButton::Left, crate::app::shell::keep_click)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        f(this, window, cx)
                    }))
                    // `data-azalea-popover-trigger`: the popovers ignore a press here.
                    .when(
                        title.starts_with("Port forwarding")
                            || title == "Snippets"
                            || title == "AI"
                            || title == "tmux sessions"
                            || title == "Containers"
                            || title == "Services"
                            || title == "Share session"
                            || title.starts_with("Sharing live"),
                        |d| {
                            d.on_hover(cx.listener(|this, hovered: &bool, _, _| {
                                this.pages.popovers.trigger_hovered = *hovered;
                            }))
                        },
                    )
                    .children(measure)
                    .child(icon(name).size(15.))
                    .children(what.map(mark))
                    .when(waiting && title == "AI", |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(5.))
                                .right(px(5.))
                                .size(px(7.))
                                .rounded_full()
                                .bg(t.host_yellow),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    pub fn render_tab_bar(
        &mut self,
        inline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let tabs = self.display_tabs(cx);
        let active_id = if self.viewing_terminal {
            self.active_tab_id.clone()
        } else {
            None
        };
        let grid: Vec<String> = if active_id.is_some() {
            self.active_split_members()
        } else {
            Vec::new()
        };
        let in_pair = |id: &str| grid.iter().any(|g| g == id);
        let plan = self.bar_plan(inline, &tabs, window);
        let actions = self.tab_actions(plan.tools, cx);
        let left = plan.free - actions.len() as f32 * TOOL;
        let crowded = inline && names_width(&tabs) > left;
        let mut items: Vec<AnyElement> = Vec::new();
        for (index, tab) in tabs.iter().enumerate() {
            let is_active = active_id.as_deref() == Some(tab.id.as_str());
            let local = api::is_local_session(&tab.id);
            let in_split = in_pair(&tab.id);
            // The same number the pane's header shows.
            let pane_number = grid.iter().position(|g| g == &tab.id).map(|i| i + 1);
            // A long command finished here while you were looking elsewhere.
            let attention = self.tab_attention.get(&tab.id).copied();
            let with_prev = in_split && index > 0 && in_pair(&tabs[index - 1].id);
            let with_next = in_split && index + 1 < tabs.len() && in_pair(&tabs[index + 1].id);
            let dot = match tab.status {
                TabStatus::Connected => css("#4ade80"),
                TabStatus::Connecting | TabStatus::Reconnecting => css("#fbbf24"),
                TabStatus::Error => t.danger,
                TabStatus::Disconnected => t.text_muted,
            };
            let filled = is_active || in_split;
            // The name needs the room more than the button, which comes with
            // the pointer then.
            let tuck_close = crowded && !is_active;
            let radius = crate::ui::rpx(0.4375);
            let id = tab.id.clone();
            let close_id = tab.id.clone();
            let close_at = crate::ui::overlay::Spot::default();
            let group: SharedString = format!("tab-{}", tab.id).into();
            let dragged = crate::app::split::DraggedPane {
                id: tab.id.clone(),
                title: tab.title.clone(),
            };
            let drop_id = tab.id.clone();
            let accent = t.accent;
            let mut el = div()
                .id(ElementId::Name(format!("tab-{}", tab.id).into()))
                .group(group.clone())
                // Drag a tab onto another to reorder, or onto a pane to put
                // it in that split.
                .on_drag(dragged, |d, grabbed, _, cx| {
                    crate::ui::drag::drag_label(d.title.clone(), grabbed, cx)
                })
                .drag_over::<crate::app::split::DraggedPane>(move |style, _, _, _| {
                    style.border_color(accent).bg(accent.opacity(0.15))
                })
                .on_drop(
                    cx.listener(move |this, d: &crate::app::split::DraggedPane, _, cx| {
                        this.drop_on_tab(&d.id, &drop_id, cx)
                    }),
                )
                .relative()
                .flex()
                .items_center()
                .text_sm_tw()
                .border_1()
                .rounded_tl(if with_prev { px(0.) } else { radius })
                .rounded_bl(if with_prev { px(0.) } else { radius })
                .rounded_tr(if with_next { px(0.) } else { radius })
                .rounded_br(if with_next { px(0.) } else { radius })
                .when(with_prev, |d| d.ml(px(-1.)))
                .bg(if filled {
                    t.bg_card
                } else {
                    gpui::transparent_black()
                })
                .border_color(if filled {
                    t.border_subtle
                } else {
                    gpui::transparent_black()
                })
                .text_color(if is_active { t.text } else { t.text_muted })
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_mouse_down(gpui::MouseButton::Left, crate::app::shell::keep_click)
                .map(|d| {
                    if inline {
                        let least = if is_active { 9. } else { 6.5 };
                        // A short name makes a short tab.
                        let least = tab_width(&tab.title).min(least);
                        d.min_w(crate::ui::r(least)).flex_shrink_1()
                    } else {
                        d.flex_none()
                    }
                });
            if let Some(color) = tab.color {
                el = el.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(color),
                );
            }
            let title_max = if inline { 180. } else { 220. };
            el = el
                .child(
                    div()
                        .id(ElementId::Name(format!("tab-sel-{}", tab.id).into()))
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .map(|d| {
                            if crowded {
                                d.gap_1p5().pl_2()
                            } else {
                                d.gap_2().pl_3()
                            }
                        })
                        .pr_1p5()
                        .map(|d| if inline { d.py_1() } else { d.py_2() })
                        .when(crowded, |d| {
                            d.tooltip(crate::ui::tooltip::text(tab.title.clone()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.select_tab(&id, cx)))
                        .child(if local {
                            div()
                                .text_color(if is_active { t.accent } else { t.text_muted })
                                .child(icon(IconName::SquareTerminal).size(14.).stroke(1.75))
                                .into_any_element()
                        } else {
                            div()
                                .size(crate::ui::r(0.625))
                                .flex_none()
                                .rounded_full()
                                .bg(dot)
                                .into_any_element()
                        })
                        .child(
                            div()
                                .truncate()
                                .medium()
                                .max_w(crate::ui::spx(title_max))
                                .child(tab.title.clone()),
                        )
                        .when_some(attention, |d, ok| {
                            d.child(div().flex_none().size(px(7.)).rounded_full().bg(if ok {
                                crate::theme::css("#4ade80")
                            } else {
                                t.danger
                            }))
                        })
                        .when_some(pane_number, |d, n| {
                            d.child(
                                div()
                                    .flex_none()
                                    .rounded_sm_tw()
                                    .px(px(4.))
                                    .text_xs_tw()
                                    .medium()
                                    .bg(if is_active {
                                        t.accent_muted
                                    } else {
                                        t.bg_card_hover
                                    })
                                    .text_color(if is_active { t.accent } else { t.text_muted })
                                    .child(n.to_string()),
                            )
                        })
                        .when(tab.broadcast, |d| {
                            d.child(
                                div()
                                    .text_color(t.accent)
                                    .child(icon(IconName::Network).size(12.)),
                            )
                        }),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("tab-close-{}", tab.id).into()))
                        .flex_none()
                        .rounded_sm_tw()
                        .p_0p5()
                        .map(|d| {
                            if tuck_close {
                                d.absolute().right_1().bg(t.bg_card_hover).opacity(0.)
                            } else {
                                d.mr_1p5().opacity(0.5)
                            }
                        })
                        .group_hover(group, |s| s.opacity(0.8))
                        .text_color(t.text_muted)
                        .hover(move |s| s.bg(t.bg_card_hover))
                        // Its tooltip would cover the question it opens.
                        .when(self.pending_confirm.is_none(), |d| {
                            d.tooltip(crate::ui::tooltip::text(format!("Close {}", tab.title)))
                        })
                        .child(crate::ui::overlay::spot(&close_at))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.request_close_tab(&close_id, close_at.get(), cx)
                        }))
                        .child(icon(IconName::X).size(14.)),
                );
            let room = rpx(tab_width(&tab.title) + 2.);
            let id = SharedString::from(format!("tab-in-{}", tab.id));
            items.push(crate::ui::motion::tab_in(id, room, el));
        }
        // With more tabs than room, the one you went to comes into view.
        if active_id.is_some() && active_id != self.tab_scrolled_to {
            if let Some(at) = tabs.iter().position(|t| Some(&t.id) == active_id.as_ref()) {
                self.tab_scroll.scroll_to_item(at);
            }
            self.tab_scrolled_to = active_id.clone();
        }
        if inline {
            div()
                .flex()
                .h_full()
                .min_w_0()
                .flex_1()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("tab-strip")
                        .flex()
                        .h_full()
                        .min_w_0()
                        .items_center()
                        .gap_1()
                        .overflow_x_scroll()
                        .track_scroll(&self.tab_scroll)
                        .children(items),
                )
                .child(
                    crate::app::shell::drag_region("tabs-drag")
                        .h_full()
                        .min_w_4()
                        .flex_1(),
                )
                .when(!actions.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_0p5()
                            .children(actions),
                    )
                })
                .into_any_element()
        } else {
            div()
                .id("tab-bar")
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .overflow_x_scroll()
                .track_scroll(&self.tab_scroll)
                .border_b_1()
                .px_2p5()
                .py_2()
                .min_h(crate::ui::r(3.))
                .bg(t.bg_panel)
                .border_color(t.border_subtle)
                .children(items)
                .when(!actions.is_empty(), |d| {
                    d.child(
                        div()
                            .ml_auto()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_0p5()
                            .pl_2()
                            .children(actions),
                    )
                })
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(on: &str, room: usize) -> (Vec<&'static str>, Vec<&'static str>) {
        let all = vec![
            "New local terminal",
            "File browser",
            "Port forwarding",
            "Record session",
            "Recordings",
            "Share session",
            "Services",
            "Snippets",
            "Pop out terminal",
        ];
        split_actions(all, room, |a| a, |a| *a == on)
    }

    #[test]
    fn everything_stays_while_it_fits() {
        assert_eq!(split("", 9).1.len(), 0);
    }

    #[test]
    fn the_least_used_go_first_and_leave_a_slot_for_more() {
        let (bar, more) = split("", 7);
        assert_eq!(more, ["Record session", "Pop out terminal", "Recordings"]);
        assert_eq!(bar.len() + 1, 7);
    }

    #[test]
    fn what_is_on_stays_in_the_bar() {
        let (bar, more) = split("Services", 3);
        assert!(bar.contains(&"Services") && !more.contains(&"Services"));
        assert_eq!(
            (bar, more.last()),
            (vec!["File browser", "Services"], Some(&"Recordings"))
        );
    }

    // Rems of a window: 100 is 1800 pixels, 53 the smallest one.
    #[test]
    fn a_wide_window_shows_every_page_and_tool() {
        let p = plan(100., Some(7), tab_width("v3"), true);
        assert!(!p.fold && p.tools >= 14, "{p:?}");
    }

    #[test]
    fn a_small_window_folds_the_pages_beside_a_terminal() {
        assert!(!plan(75., Some(7), tab_width("v3"), true).fold);
        let p = plan(53., Some(7), tab_width("v3"), true);
        assert!(p.fold && p.tools >= 4, "{p:?}");
        assert!(!plan(60., Some(7), tab_width("v3"), false).fold);
    }

    #[test]
    fn the_smallest_window_still_fits_a_tab() {
        // 35.5 is that window with the interface at 150%.
        for width in [35.5, 44., 53., 60., 75., 100.] {
            for need in [5., 20., 80.] {
                let p = plan(width, Some(7), need, true);
                assert!(p.free - p.tools as f32 * TOOL >= 6.5, "{width} {p:?}");
            }
        }
    }
}
