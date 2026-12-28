//! ui/ContextMenu.tsx: the right-click menu used across the app.
//!
//! One menu can be open at a time; it lives on [`AppState`] so any view can
//! open it, and closes on a click outside it or Escape.

use std::rc::Rc;

use gpui::{
    div, prelude::*, px, AnyElement, Context, MouseButton, Pixels, Point, SharedString, Window,
};

use crate::app::AppState;
use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::scroll::{vscroll, vscroll_handle};
use crate::ui::style::{rpx, spx, Tw};

pub type MenuAction = Rc<dyn Fn(&mut AppState, &mut Window, &mut Context<AppState>)>;

pub struct MenuItem {
    pub id: SharedString,
    pub label: SharedString,
    pub icon: Option<IconName>,
    pub danger: bool,
    pub disabled: bool,
    pub action: MenuAction,
}

pub fn item(
    id: &'static str,
    label: impl Into<SharedString>,
    icon: IconName,
    action: impl Fn(&mut AppState, &mut Window, &mut Context<AppState>) + 'static,
) -> MenuItem {
    MenuItem {
        id: id.into(),
        label: label.into(),
        icon: Some(icon),
        danger: false,
        disabled: false,
        action: Rc::new(action),
    }
}

impl MenuItem {
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
}

pub struct MenuSection(pub Vec<MenuItem>);

pub struct OpenMenu {
    pub position: Point<Pixels>,
    pub sections: Vec<MenuSection>,
    /// Small rows, for long lists of choices. A section with more than
    /// [`ROWS_SHOWN`] scrolls by itself, so the ones below stay in sight.
    pub compact: bool,
    /// Not drawn yet: the ticked entry still has to be scrolled to.
    fresh: bool,
}

/// The half row says that there is more.
const ROWS_SHOWN: f32 = 6.5;
/// A compact row: a 12px line of text and 3px above and below it.
const COMPACT_ROW: f32 = 24.;

impl AppState {
    pub fn open_menu(
        &mut self,
        position: Point<Pixels>,
        sections: Vec<MenuSection>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(OpenMenu {
            position,
            sections,
            compact: false,
            fresh: true,
        });
        cx.notify();
    }

    pub fn open_compact_menu(
        &mut self,
        position: Point<Pixels>,
        sections: Vec<MenuSection>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(OpenMenu {
            position,
            sections,
            compact: true,
            fresh: true,
        });
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn render_context_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_mut()?;
        let compact = menu.compact;
        let fresh = std::mem::take(&mut menu.fresh);
        // The margin it keeps, and the window's own shadow on Linux.
        let edge = px(8.) + window.client_inset().unwrap_or_default();
        let t = cx.az().clone();
        let mut panel = div()
            .id("context-menu")
            .occlude()
            .min_w(if compact { spx(150.) } else { px(200.) })
            .max_h(window.viewport_size().height - edge * 2.)
            .overflow_y_scroll()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border)
            .bg(t.bg_panel)
            .py(if compact { spx(4.) } else { rpx(0.375) })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());
        let mut order = 0;
        // One without an icon still lines up with the rest.
        let icons = menu
            .sections
            .iter()
            .flat_map(|s| &s.0)
            .any(|e| e.icon.is_some());
        for (si, section) in menu.sections.iter().enumerate() {
            if si > 0 {
                panel = panel.child(div().my_1().border_t_1().border_color(t.border_subtle));
            }
            let mut rows = Vec::with_capacity(section.0.len());
            for (ii, entry) in section.0.iter().enumerate() {
                let action = entry.action.clone();
                let base = if entry.danger {
                    t.danger
                } else {
                    t.text_secondary
                };
                let hover_bg = if entry.danger {
                    crate::theme::rgba8(127, 29, 29, 0.3)
                } else {
                    t.bg_card_hover
                };
                let hover_fg = if entry.danger { css("#fca5a5") } else { t.text };
                let mut row = div()
                    .id(SharedString::from(format!("menu-{si}-{ii}-{}", entry.id)))
                    .flex()
                    .w_full()
                    .items_center()
                    .map(|d| {
                        if compact {
                            d.gap(spx(7.)).px(spx(9.)).py(spx(3.)).text_px(12.)
                        } else {
                            d.gap_3().px(rpx(0.875)).py(rpx(0.625)).text_sm_tw()
                        }
                    })
                    .text_color(base)
                    .cursor_pointer()
                    .when(icons, |d| {
                        d.child(
                            div()
                                .flex()
                                .size(if compact { spx(15.) } else { rpx(1.25) })
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .children(entry.icon.map(|name| {
                                    if compact {
                                        icon(name).exact(15.)
                                    } else {
                                        icon(name).size(16.)
                                    }
                                })),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(entry.label.clone()),
                    );
                if entry.disabled {
                    row = row.opacity(0.4).cursor_not_allowed();
                } else {
                    row = row
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.context_menu = None;
                            (action)(this, window, cx);
                            cx.notify();
                        }));
                }
                let id = SharedString::from(format!("menu-in-{si}-{ii}"));
                rows.push(crate::ui::motion::entry_in(id, order, row));
                order += 1;
            }
            if !compact || rows.len() as f32 <= ROWS_SHOWN {
                panel = panel.children(rows);
                continue;
            }
            let id = SharedString::from(format!("menu-scroll-{si}"));
            if fresh {
                let ticked = |e: &MenuItem| e.icon == Some(IconName::Tick);
                if let Some(at) = section.0.iter().position(ticked) {
                    vscroll_handle(id.clone(), window, cx).scroll_to_item(at);
                }
            }
            let list = div()
                .id(SharedString::from(format!("menu-list-{si}")))
                .children(rows);
            panel = panel.child(vscroll(id, list, window, cx).h(spx(COMPACT_ROW * ROWS_SHOWN)));
        }
        Some(crate::ui::overlay::anchored_at(menu.position, panel))
    }
}
