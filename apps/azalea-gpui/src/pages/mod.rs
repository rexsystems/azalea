//! The pages behind the main navigation.

pub mod files;
pub mod home;
pub mod hosts;
pub mod keys;
pub mod logs;
pub mod settings;
pub mod snippets;

use crate::theme::ActiveAz;
use crate::ui::style::Tw;
use gpui::{div, prelude::*, AnyElement, App, Context, IntoElement, Window};

fn page_header(title: &'static str, detail: impl IntoElement, cx: &App) -> gpui::Div {
    let t = cx.az();
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap_3()
        .mb_4()
        .pb_4()
        .border_b_1()
        .border_color(t.border_subtle)
        .child(
            div()
                .flex_1()
                .flex_basis(gpui::rems(16.))
                .min_w_0()
                .child(
                    div()
                        .text_2xl_tw()
                        .semibold()
                        .text_color(t.text)
                        .child(title),
                )
                .child(
                    div()
                        .mt_1()
                        .text_sm_tw()
                        .text_color(t.text_secondary)
                        .child(detail),
                ),
        )
}

use crate::app::AppState;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NavPage {
    Home,
    Hosts,
    Files,
    Keys,
    Snippets,
    Logs,
    Settings,
}

/// One-shot flags and state the views share (focus requests and the like).
#[derive(Default)]
pub struct Pages {
    pub prompt_opened: bool,
    /// Bumped for every prompt; keys the prompt's input.
    pub prompt_seq: usize,
    /// Has the keyboard while a question is open, and who had it before.
    pub confirm_focus: Option<gpui::FocusHandle>,
    /// The question about a server's key: whose, and since when it is open.
    pub key_question: Option<(String, std::time::Instant)>,
    pub key_focus: Option<gpui::FocusHandle>,
    /// What had the keyboard before it.
    pub key_before: Option<gpui::FocusHandle>,
    pub confirm_before: Option<gpui::FocusHandle>,
    pub confirm_opened: bool,
    /// Bumped for every question.
    pub confirm_seq: usize,
    pub drawer_opened: bool,
    pub batch_opened: bool,
    pub auth_prompt_changed: bool,
    pub palette_opened: bool,
    pub keys: keys::KeysUi,
    /// Ids of the recent hosts as they were when one opened behind the page.
    /// Empty: the latest first.
    pub home_order: Vec<String>,
    pub hosts: hosts::HostsUi,
    pub snippets: snippets::SnippetsUi,
    pub logs: logs::LogsUi,
    /// The two-pane file manager, set up on first visit.
    pub files: Option<files::FilesUi>,
    pub popovers: crate::app::popovers::PopoverUi,
    pub recordings: crate::app::recordings::RecordingsUi,
    pub palette: crate::components::command_palette::PaletteUi,
    pub batch: crate::components::batch_command::BatchUi,
    pub settings: settings::SettingsUi,
    pub first_run: crate::components::first_run::FirstRunUi,
    pub keys_clear_name: bool,
    pub keys_clear_passphrase: bool,
    pub keys_focus_passphrase: bool,
    /// focusSettingsImport
    pub focus_settings_import: bool,
}

impl Pages {
    pub fn new(_window: &mut Window, _cx: &mut Context<AppState>) -> Self {
        Self::default()
    }

    pub fn open_palette(&mut self, _window: &mut Window, _cx: &mut Context<AppState>) {
        self.palette_opened = true;
    }
}

/// renderNavPage
pub fn render_nav_page(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let columns = crate::prefs::layout() == crate::prefs::LayoutId::Columns;
    let page = state.nav_page;
    if columns && page == NavPage::Home {
        return hosts::render(state, window, cx);
    }
    match page {
        NavPage::Home => home::render(state, window, cx),
        NavPage::Hosts => hosts::render(state, window, cx),
        NavPage::Files => files::render(state, window, cx),
        NavPage::Keys => keys::render(state, window, cx),
        NavPage::Snippets => snippets::render(state, window, cx),
        NavPage::Logs => logs::render(state, window, cx),
        NavPage::Settings => div().into_any_element(),
    }
}
