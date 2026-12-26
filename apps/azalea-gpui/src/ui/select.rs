//! components/ui/Select.tsx: a labelled trigger with a listbox menu.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, div, point, prelude::*, px, AnyElement, App, Bounds, BoxShadow, ElementId, Hsla,
    IntoElement, Pixels, RenderOnce, SharedString, Window,
};

use crate::theme::{css, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

#[derive(Clone)]
pub struct SelectOption {
    pub value: SharedString,
    pub label: SharedString,
    pub icon: Option<IconName>,
    /// A custom leading element (a color dot, a logo) drawn in the icon slot.
    pub swatch: Option<Hsla>,
}

pub fn opt(value: impl Into<SharedString>, label: impl Into<SharedString>) -> SelectOption {
    SelectOption {
        value: value.into(),
        label: label.into(),
        icon: None,
        swatch: None,
    }
}

impl SelectOption {
    pub fn icon(mut self, i: IconName) -> Self {
        self.icon = Some(i);
        self
    }
}

type OnChange = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    label: Option<SharedString>,
    value: SharedString,
    options: Vec<SelectOption>,
    placeholder: Option<SharedString>,
    icon: Option<IconName>,
    disabled: bool,
    muted: Option<Hsla>,
    on_change: Option<OnChange>,
}

pub fn select(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    options: Vec<SelectOption>,
) -> Select {
    Select {
        id: id.into(),
        label: None,
        value: value.into(),
        options,
        placeholder: None,
        icon: None,
        disabled: false,
        muted: None,
        on_change: None,
    }
}

impl Select {
    pub fn label(mut self, l: impl Into<SharedString>) -> Self {
        self.label = Some(l.into());
        self
    }
    pub fn placeholder(mut self, p: impl Into<SharedString>) -> Self {
        self.placeholder = Some(p.into());
        self
    }
    pub fn icon(mut self, i: IconName) -> Self {
        self.icon = Some(i);
        self
    }
    /// `[--text-muted:…]` on the control.
    pub fn muted(mut self, c: Hsla) -> Self {
        self.muted = Some(c);
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn on_change(mut self, f: impl Fn(SharedString, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }
}

fn leading(o: &SelectOption, size: f32, color: Hsla) -> Option<AnyElement> {
    if let Some(c) = o.swatch {
        return Some(
            div()
                .size(px(10.))
                .rounded_full()
                .bg(c)
                .flex_none()
                .into_any_element(),
        );
    }
    o.icon
        .map(|i| icon(i).size(size).color(color).into_any_element())
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut t = cx.az().clone();
        if let Some(m) = self.muted {
            t.text_muted = m;
        }
        let open_state = window.use_keyed_state(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "open".into()),
            cx,
            |_, _| false,
        );
        let bounds_cell = window.use_keyed_state(
            ElementId::NamedChild(std::sync::Arc::new(self.id.clone()), "bounds".into()),
            cx,
            |_, _| Rc::new(Cell::new(None::<Bounds<Pixels>>)),
        );
        let open = *open_state.read(cx) && !self.disabled;
        if self.disabled && *open_state.read(cx) {
            open_state.update(cx, |o, _| *o = false);
        }
        let selected = self.options.iter().find(|o| o.value == self.value).cloned();
        let display: SharedString = selected
            .as_ref()
            .map(|o| o.label.clone())
            .or(self.placeholder.clone())
            .or_else(|| {
                self.options
                    .iter()
                    .find(|o| o.value.is_empty())
                    .map(|o| o.label.clone())
            })
            .unwrap_or_else(|| "Select...".into());
        let lead_icon: Option<AnyElement> = selected
            .as_ref()
            .and_then(|o| leading(o, 16., t.text_muted))
            .or_else(|| self.icon.map(|i| icon(i).size(16.).into_any_element()));
        let has_lead = lead_icon.is_some();

        let cell = bounds_cell.read(cx).clone();
        let tracker = {
            let cell = cell.clone();
            canvas(move |b, _, _| cell.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .inset_0()
        };

        let toggle = open_state.clone();
        let mut trigger = div()
            .id(self.id.clone())
            .relative()
            .flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(r(0.5))
            .border_1()
            .text_color(if selected.is_some() {
                t.text
            } else {
                t.text_muted
            })
            .pl(if has_lead { r(2.5) } else { r(0.875) })
            .pr(r(0.875))
            .py(r(0.75))
            .rounded_lg_tw()
            .text_sm_tw()
            .bg(t.bg_input)
            .border_color(if open { t.accent } else { t.border_subtle })
            .child(tracker)
            .child(div().min_w_0().truncate().child(display))
            .child(
                div().flex_none().text_color(t.text_muted).child(
                    icon(if open {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .size(16.),
                ),
            );
        if self.disabled {
            trigger = trigger.opacity(0.5);
        } else {
            trigger = trigger.cursor_pointer().on_click(move |_, _, cx| {
                toggle.update(cx, |o, cx| {
                    *o = !*o;
                    cx.notify();
                });
            });
        }

        let mut boxed = div().relative().child(trigger);
        if let Some(lead) = lead_icon {
            boxed = boxed.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(r(0.875))
                    .flex()
                    .items_center()
                    .text_color(t.text_muted)
                    .child(lead),
            );
        }

        let mut root = div().relative().flex().flex_col().gap(r(0.375));
        if let Some(label) = self.label.clone() {
            root = root.child(
                div()
                    .text_sm_tw()
                    .medium()
                    .text_color(t.text_secondary)
                    .child(label),
            );
        }
        root = root.child(boxed);

        if open {
            if let Some(b) = cell.get() {
                let viewport = window.viewport_size();
                let gap = px(4.);
                let pad = px(8.);
                let below = viewport.height - b.bottom() - pad;
                let above = b.top() - pad;
                let place_top = below < px(96.) && above > below;
                let max_h = (if place_top { above - gap } else { below - gap })
                    .min(crate::ui::spx(208.))
                    .max(px(96.));
                let width = b.size.width;
                let left = b.left().min(viewport.width - width - pad);
                let row_h = r(0.9375 * 1.25 / 0.875).to_pixels(window.rem_size())
                    + r(1.25).to_pixels(window.rem_size());
                let est_h = (row_h * self.options.len() as f32 + px(10.)).min(max_h);
                let top = if place_top {
                    b.top() - gap - est_h
                } else {
                    b.bottom() + gap
                };
                let on_change = self.on_change.clone();
                let value = self.value.clone();
                let close = open_state.clone();
                let close2 = open_state.clone();
                let items = self.options.iter().enumerate().map(|(i, o)| {
                    let active = o.value == value;
                    let v = o.value.clone();
                    let on_change = on_change.clone();
                    let close = close.clone();
                    let mut row = div()
                        .id(i)
                        .flex()
                        .w_full()
                        .cursor_pointer()
                        .items_center()
                        .gap(r(0.625))
                        .text_color(if active { t.text } else { t.text_secondary })
                        .bg(if active {
                            t.accent_muted
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(move |_, window, cx| {
                            close.update(cx, |o, cx| {
                                *o = false;
                                cx.notify();
                            });
                            if let Some(f) = &on_change {
                                f(v.clone(), window, cx);
                            }
                        });
                    row = row.px(r(0.75)).py(r(0.625)).text_sm_tw();
                    if let Some(l) = leading(o, 16., if active { t.accent } else { t.text_muted }) {
                        row = row.child(div().flex_none().flex().items_center().child(l));
                    }
                    row = row.child(div().min_w_0().flex_1().truncate().child(o.label.clone()));
                    if active {
                        row = row.child(icon(IconName::Check).size(14.).color(t.accent));
                    }
                    crate::ui::motion::entry_in(("option-in", i), i, row)
                });
                let menu = div()
                    .id(ElementId::NamedChild(
                        std::sync::Arc::new(self.id.clone()),
                        "menu".into(),
                    ))
                    .occlude()
                    .w(width)
                    .max_h(max_h)
                    .overflow_y_scroll()
                    .rounded_lg_tw()
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg_card)
                    .py_1()
                    .shadow(vec![BoxShadow {
                        color: css("rgba(0, 0, 0, 0.45)"),
                        offset: point(px(0.), px(10.)),
                        blur_radius: px(28.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down_out(move |ev, _, cx| {
                        // The trigger toggles on its own click.
                        if b.contains(&ev.position) {
                            return;
                        }
                        close2.update(cx, |o, cx| {
                            *o = false;
                            cx.notify();
                        });
                    })
                    .children(items);
                root = root.child(crate::ui::overlay::anchored_at(point(left, top), menu));
            }
        }
        root
    }
}
