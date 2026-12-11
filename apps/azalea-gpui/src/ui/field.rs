//! `<Input label hint icon>` from components/ui/Input.tsx, on top of
//! gpui-component's text editing.

use gpui::{
    div, prelude::*, px, App, Context, Entity, Focusable, IntoElement, ParentElement, RenderOnce,
    SharedString, Window,
};
use gpui_component::input::{Input, InputState};

use crate::theme::{with_alpha, ActiveAz};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::Tw;

/// A single-line text state with the placeholder and value set.
pub fn input_state(
    window: &mut Window,
    cx: &mut App,
    placeholder: impl Into<SharedString>,
    value: impl Into<SharedString>,
) -> Entity<InputState> {
    let placeholder = placeholder.into();
    let value = value.into();
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
}

pub fn password_state(
    window: &mut Window,
    cx: &mut App,
    placeholder: impl Into<SharedString>,
) -> Entity<InputState> {
    let placeholder = placeholder.into();
    cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(true))
}

pub fn value(state: &Entity<InputState>, cx: &App) -> String {
    state.read(cx).value().to_string()
}

pub fn set_value(state: &Entity<InputState>, v: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let v: SharedString = v.into();
    state.update(cx, |s, cx| s.set_value(v.to_string(), window, cx));
}

pub fn focus<V: 'static>(state: &Entity<InputState>, window: &mut Window, cx: &mut Context<V>) {
    let handle = state.read(cx).focus_handle(cx);
    window.focus(&handle, cx);
}

pub fn is_focused(state: &Entity<InputState>, window: &Window, cx: &App) -> bool {
    state.read(cx).focus_handle(cx).is_focused(window)
}

#[derive(Clone, Copy, PartialEq)]
pub enum FieldSize {
    /// `px-3.5 py-3 text-sm` (Input.tsx).
    Md,
    /// `px-3 py-2 text-sm` used by compact forms.
    Sm,
}

#[derive(IntoElement)]
pub struct TextField {
    state: Entity<InputState>,
    label: Option<SharedString>,
    hint: Option<SharedString>,
    icon: Option<IconName>,
    mono: bool,
    size: FieldSize,
    disabled: bool,
    suffix: Option<gpui::AnyElement>,
}

pub fn text_field(state: &Entity<InputState>) -> TextField {
    TextField {
        state: state.clone(),
        label: None,
        hint: None,
        icon: None,
        mono: false,
        size: FieldSize::Md,
        disabled: false,
        suffix: None,
    }
}

impl TextField {
    pub fn label(mut self, l: impl Into<SharedString>) -> Self {
        self.label = Some(l.into());
        self
    }
    pub fn hint(mut self, h: impl Into<SharedString>) -> Self {
        self.hint = Some(h.into());
        self
    }
    pub fn icon(mut self, i: IconName) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn small(mut self) -> Self {
        self.size = FieldSize::Sm;
        self
    }
    pub fn disabled(mut self, d: bool) -> Self {
        self.disabled = d;
        self
    }
    pub fn suffix(mut self, s: impl IntoElement) -> Self {
        self.suffix = Some(s.into_any_element());
        self
    }
}

/// The bare bordered box around an input (`fieldClass`).
pub fn field_frame(state: &Entity<InputState>, window: &Window, cx: &App) -> gpui::Div {
    let t = cx.az();
    let focused = is_focused(state, window, cx);
    div()
        .flex()
        .items_center()
        .w_full()
        .rounded_lg_tw()
        .border_1()
        .bg(t.bg_input)
        .border_color(if focused { t.accent } else { t.border_subtle })
        .text_color(t.text)
        .text_sm_tw()
}

/// A slot one `text-sm` line tall that holds a bare input, so the frame around
/// it is as tall as the web field (gpui-component's input is taller).
pub fn input_slot(input: impl IntoElement) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(gpui::rems(0.9375 * 1.25 / 0.875))
        .flex()
        .items_center()
        .child(input)
}

/// The input itself, with gpui-component's own chrome turned off.
pub fn bare_input(state: &Entity<InputState>, mono: bool) -> Input {
    // The web input's height is its line (`text-sm` = 1.25rem) plus the frame's padding.
    let mut input = Input::new(state)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .p_0();
    if mono {
        input = input.font_family("JetBrains Mono");
    }
    input
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.az().clone();
        let mut frame = field_frame(&self.state, window, cx).relative();
        frame = match self.size {
            FieldSize::Md => frame.px_3p5().py_3(),
            FieldSize::Sm => frame.px_3().py_2(),
        };
        if let Some(name) = self.icon {
            frame = frame.pl_10().child(
                div()
                    .absolute()
                    .left_3p5()
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .text_color(t.text_muted)
                    .child(icon(name).size(16.)),
            );
        }
        let input = bare_input(&self.state, self.mono)
            .disabled(self.disabled)
            .text_sm_tw();
        frame = frame.child(input_slot(input));
        if let Some(s) = self.suffix {
            frame = frame.child(s);
        }
        if self.disabled {
            frame = frame.opacity(0.5);
        }
        let mut col = div().flex().flex_col().gap(px(6.75));
        if let Some(label) = self.label {
            col = col.child(div().text_sm_tw().medium().text_color(t.text_secondary).child(label));
        }
        col = col.child(frame);
        if let Some(hint) = self.hint {
            col = col.child(div().text_xs_tw().text_color(t.text_muted).child(hint));
        }
        col
    }
}

/// Placeholder color (`placeholder:opacity-50`).
pub fn placeholder_color(cx: &App) -> gpui::Hsla {
    with_alpha(cx.az().text, 0.5)
}

/// An input state that lives as long as the element keyed by `id` keeps
/// rendering (React's `useState` for a text field).
pub fn keyed_input(
    id: impl Into<gpui::ElementId>,
    window: &mut Window,
    cx: &mut App,
    init: impl FnOnce(InputState) -> InputState,
) -> Entity<InputState> {
    window.use_keyed_state(id, cx, |window, cx| init(InputState::new(window, cx)))
}
