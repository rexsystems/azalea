//! Button, Checkbox and SettingToggle from `components/ui/`.

use gpui::{
    div, prelude::*, px, AnyElement, App, BoxShadow, ClickEvent, ElementId, Hsla, IntoElement,
    ParentElement, RenderOnce, SharedString, Window,
};
use smallvec::SmallVec;

use crate::theme::{css, mix, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::Tw;

pub type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// `filter: brightness(f)` on a flat color.
pub fn brighten(c: Hsla, f: f32) -> Hsla {
    let rgb = c.to_rgb();
    let clamp = |v: f32| (v * f).clamp(0.0, 1.0);
    gpui::Rgba {
        r: clamp(rgb.r),
        g: clamp(rgb.g),
        b: clamp(rgb.b),
        a: rgb.a,
    }
    .into()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BtnSize {
    Xs,
    /// Fits a bar with other small things in it.
    Bar,
    Sm,
    Md,
}

/// `<Button variant size>`.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    variant: Variant,
    size: BtnSize,
    disabled: bool,
    full: bool,
    flex_1: bool,
    on_click: Option<ClickHandler>,
    children: SmallVec<[AnyElement; 2]>,
    pad_override: Option<f32>,
    gap_override: Option<f32>,
    home_primary: bool,
}

pub fn button(id: impl Into<ElementId>) -> Button {
    Button {
        id: id.into(),
        variant: Variant::Primary,
        size: BtnSize::Md,
        disabled: false,
        full: false,
        flex_1: false,
        on_click: None,
        home_primary: false,
        children: SmallVec::new(),
        pad_override: None,
        gap_override: None,
    }
}

impl Button {
    pub fn variant(mut self, v: Variant) -> Self {
        self.variant = v;
        self
    }
    pub fn primary(self) -> Self {
        self.variant(Variant::Primary)
    }
    pub fn secondary(self) -> Self {
        self.variant(Variant::Secondary)
    }
    /// `className="home-action-primary"` on a primary button.
    pub fn home_primary(mut self) -> Self {
        self.home_primary = true;
        self
    }
    pub fn ghost(self) -> Self {
        self.variant(Variant::Ghost)
    }
    pub fn danger(self) -> Self {
        self.variant(Variant::Danger)
    }
    pub fn size(mut self, s: BtnSize) -> Self {
        self.size = s;
        self
    }
    pub fn sm(self) -> Self {
        self.size(BtnSize::Sm)
    }
    pub fn xs(self) -> Self {
        self.size(BtnSize::Xs)
    }
    pub fn bar(self) -> Self {
        self.size(BtnSize::Bar)
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn w_full(mut self) -> Self {
        self.full = true;
        self
    }
    pub fn flex_1(mut self) -> Self {
        self.flex_1 = true;
        self
    }
    /// Gap between children in rem (`!gap-2.5`).
    pub fn gap_rem(mut self, rem: f32) -> Self {
        self.gap_override = Some(rem);
        self
    }
    pub fn label(self, text: impl Into<SharedString>) -> Self {
        self.child(text.into())
    }
    pub fn icon(self, name: IconName, size: f32) -> Self {
        self.child(icon(name).size(size))
    }
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }
}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.az().clone();
        let mut el = div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.75))
            .medium()
            .flex_none();
        el = match self.size {
            BtnSize::Xs => el.h_6().px_2().text_px(11.).rounded_md_tw(),
            BtnSize::Bar => el.h(px(28.)).px(px(10.)).text_sm_tw().rounded_md_tw(),
            BtnSize::Sm => el.px_3().py_2().text_sm_tw().rounded_lg_tw(),
            BtnSize::Md => el.px_4().py_2p5().text_sm_tw().rounded_lg_tw(),
        };
        if let Some(p) = self.pad_override {
            el = el.p(crate::ui::r(p));
        }
        if let Some(g) = self.gap_override {
            el = el.gap(crate::ui::r(g));
        }
        if self.full {
            el = el.w_full();
        }
        if self.flex_1 {
            el = el.flex_1();
        }
        el = match self.variant {
            Variant::Primary => el.bg(t.accent).text_color(t.accent_fg),
            Variant::Secondary => el
                .bg(t.bg_card)
                .text_color(t.text_secondary)
                .border_1()
                .border_color(t.border_subtle),
            Variant::Ghost => el.text_color(t.text_muted),
            Variant::Danger => el
                .text_color(t.danger)
                .border_1()
                .border_color(gpui::hsla(0., 0.91, 0.71, 0.2)),
        };
        let home = (self.home_primary && self.variant == Variant::Primary)
            .then(|| crate::theme::home_action_primary(cx));
        if let Some((bg, _, fg)) = home {
            el = el.bg(bg).text_color(fg);
        }
        if self.disabled {
            el = el.opacity(0.5);
        } else {
            let hover_bg = match (home, self.variant) {
                (Some((_, hover, _)), _) => hover,
                (None, Variant::Primary) => brighten(t.accent, 1.1),
                _ => t.bg_card_hover,
            };
            el = el.hover(move |s| s.bg(hover_bg));
            if let Some(f) = self.on_click {
                el = el.on_click(f);
            }
        }
        el.children(self.children)
    }
}

/// `<Checkbox label description checked size>`.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: SharedString,
    description: Option<SharedString>,
    checked: bool,
    disabled: bool,
    compact: bool,
    muted: Option<Hsla>,
    styled: Option<Box<dyn FnOnce(gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div>>>,
    on_change: Option<Box<dyn Fn(bool, &mut Window, &mut App)>>,
}

/// The square of a checkbox alone, for rows that are ticked as a whole.
pub fn tick_box(checked: bool, compact: bool, cx: &App) -> gpui::Div {
    let t = cx.az().clone();
    let boxed = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .border_1()
        .bg(if checked { t.accent } else { t.bg_input })
        .border_color(if checked { t.accent } else { t.border })
        .text_color(t.accent_fg);
    let boxed = if compact {
        boxed.size_3p5().rounded(crate::ui::r(0.25))
    } else {
        boxed.mt_0p5().size_5().rounded_md_tw()
    };
    boxed.when(checked, |d| {
        d.child(
            icon(IconName::Tick)
                .size(if compact { 9. } else { 12. })
                .stroke(2.5),
        )
    })
}

pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
) -> Checkbox {
    Checkbox {
        id: id.into(),
        label: label.into(),
        description: None,
        checked,
        disabled: false,
        compact: false,
        muted: None,
        styled: None,
        on_change: None,
    }
}

impl Checkbox {
    /// `[--text-muted:…]` on the control: the description color.
    pub fn muted(mut self, c: Hsla) -> Self {
        self.muted = Some(c);
        self
    }
    /// Extra classes on the button itself (padding, min height, …).
    pub fn styled(
        mut self,
        f: impl FnOnce(gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> + 'static,
    ) -> Self {
        self.styled = Some(Box::new(f));
        self
    }
    pub fn description(mut self, d: impl Into<SharedString>) -> Self {
        self.description = Some(d.into());
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn small(mut self) -> Self {
        self.compact = true;
        self
    }
    pub fn on_change(mut self, f: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.az().clone();
        let compact = self.compact;
        let checked = self.checked;
        let mut row = div().id(self.id).flex().w_full().cursor_pointer();
        row = if compact {
            row.items_center().gap_2()
        } else {
            row.items_start().gap_3()
        };
        let boxed = tick_box(checked, compact, cx);
        let mut text = div().min_w_0().child(
            div()
                .medium()
                .text_color(t.text)
                .map(|d| {
                    if compact {
                        d.text_size(px(12.)).line_height(px(12. * 1.25))
                    } else {
                        d.text_sm_tw()
                    }
                })
                .child(self.label),
        );
        if let Some(desc) = self.description {
            text = text.child(
                div()
                    .mt_0p5()
                    .truncate()
                    .text_color(self.muted.unwrap_or(t.text_muted))
                    .map(|d| {
                        if compact {
                            d.text_px(11.)
                        } else {
                            d.text_xs_tw()
                        }
                    })
                    .child(desc),
            );
        }
        if self.disabled {
            row = row.opacity(0.55).cursor_not_allowed();
        } else if let Some(f) = self.on_change {
            row = row.on_click(move |_, window, cx| f(!checked, window, cx));
        }
        if let Some(f) = self.styled {
            row = f(row);
        }
        row.child(boxed).child(text)
    }
}

/// `<SettingToggle label description checked>`.
#[derive(IntoElement)]
pub struct SettingToggle {
    id: ElementId,
    label: SharedString,
    description: Option<SharedString>,
    checked: bool,
    disabled: bool,
    muted: Option<Hsla>,
    on_change: Option<Box<dyn Fn(bool, &mut Window, &mut App)>>,
}

pub fn setting_toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
) -> SettingToggle {
    SettingToggle {
        id: id.into(),
        label: label.into(),
        description: None,
        checked,
        disabled: false,
        muted: None,
        on_change: None,
    }
}

impl SettingToggle {
    /// A parent's `[--text-muted:…]` override for the description.
    pub fn muted(mut self, c: Hsla) -> Self {
        self.muted = Some(c);
        self
    }
    pub fn description(mut self, d: impl Into<SharedString>) -> Self {
        self.description = Some(d.into());
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn on_change(mut self, f: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }
}

/// The 48×28 switch track used by SettingToggle.
pub fn switch_track(checked: bool, cx: &App) -> gpui::Div {
    let t = cx.az();
    let mut track = div()
        .relative()
        .mt_0p5()
        .h_7()
        .w_12()
        .flex_none()
        .rounded_full()
        .bg(if checked {
            t.accent
        } else {
            mix(t.text_muted, t.bg_input, 0.4)
        });
    if !checked {
        track = track.shadow(vec![BoxShadow {
            color: t.border,
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        }]);
    }
    track.child(
        div()
            .absolute()
            .top_0p5()
            .left(px(if checked { 24. } else { 2. }))
            .size_6()
            .rounded_full()
            .shadow_sm()
            .bg(if checked {
                t.accent_fg
            } else {
                t.text_secondary
            }),
    )
}

impl RenderOnce for SettingToggle {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.az().clone();
        let checked = self.checked;
        let mut row = div()
            .id(self.id)
            .flex()
            .w_full()
            .cursor_pointer()
            .items_start()
            .justify_between()
            .gap_4()
            .rounded_xl_tw()
            .border_1()
            .px_4()
            .py_3p5()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .hover(|s| s.bg(t.bg_card_hover));
        let mut text = div().min_w_0().child(
            div()
                .text_base_tw()
                .medium()
                .text_color(t.text)
                .child(self.label),
        );
        if let Some(desc) = self.description {
            text = text.child(
                div()
                    .mt_1()
                    .text_sm_tw()
                    .text_color(self.muted.unwrap_or(t.text_muted))
                    .child(desc),
            );
        }
        if self.disabled {
            row = row.opacity(0.6).cursor_not_allowed();
        } else if let Some(f) = self.on_change {
            row = row.on_click(move |_, window, cx| f(!checked, window, cx));
        }
        row.child(text).child(switch_track(checked, cx))
    }
}

/// The plain `#hex` → color helper for literal colors in components.
pub fn hex(s: &str) -> Hsla {
    css(s)
}
