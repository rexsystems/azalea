//! SettingsPage.tsx: the settings shell, search, tab list and the tabs that
//! live in this file. Larger sections (sync, import, AI, voice, updates)
//! have their own modules.

pub(crate) mod ai;
mod import;
mod index;
mod mcp;
mod sync;
mod update;
mod voice;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::Focusable;
use gpui::{
    canvas, div, point, prelude::*, px, Animation, AnimationExt, AnyElement, Bounds, Context,
    ElementId, Entity, IntoElement, Pixels, SharedString, Task, Window,
};
use gpui_component::input::{InputState, Textarea, TextareaState};

use crate::api::{self, DesktopPrefsStatus, PresenceMode};
use crate::app::AppState;
use crate::bridge;
use crate::prefs;
use crate::theme::{self, with_alpha, ActiveAz};
use crate::ui::controls::{button, setting_toggle};
use crate::ui::field::{bare_input, input_slot, is_focused, set_value, text_field, value};
use crate::ui::icon::{icon, IconName, IconPack, ICON_PACKS};
use crate::ui::motion::rise_in;
use crate::ui::overlay::Confirm;
use crate::ui::scroll::{vscroll, vscroll_handle};
use crate::ui::slider::slider;
use crate::ui::style::{r, Tw};

pub use index::Tab;

const SCROLL_ID: &str = "settings-scroll";

/// Layout measured in the last frame, for the sticky tab list and for
/// scrolling a search result into view.
#[derive(Default)]
struct Geometry {
    /// `data-setting-row` label → bounds and the tab it was drawn on.
    rows: RefCell<HashMap<String, (Tab, Bounds<Pixels>)>>,
    /// The tab row's bounds and the scroll position when they were measured.
    tab_row: Cell<Option<(Bounds<Pixels>, Pixels)>>,
    tab_list_h: Cell<Pixels>,
}

#[derive(Default)]
pub struct SettingsUi {
    tab: Tab,
    search: Option<Entity<InputState>>,
    query: String,
    css_draft: Option<Entity<TextareaState>>,
    css_text: String,
    css_enabled: bool,
    css_saved: bool,
    desktop: Option<DesktopPrefsStatus>,
    desktop_loaded: bool,
    discord_poll: Option<Task<()>>,
    batch_minutes: Option<Entity<InputState>>,
    batch_minutes_focused: bool,
    batch_minutes_seen: u32,
    batch_duration_error: Option<String>,
    batch_error: Option<String>,
    pub update: update::UpdateUi,
    import: import::ImportUi,
    voice: voice::VoiceUi,
    ai: ai::AiSettingsUi,
    mcp: mcp::McpUi,
    sync: sync::SyncUi,
    /// A search result waiting for its row to be laid out: label and frames waited.
    reveal: Option<(String, u32)>,
    /// The row tinted after a search, with a counter that restarts the tint.
    flash: Option<(String, u64)>,
    flash_seq: u64,
    geometry: Rc<Geometry>,
    /// The page's scroll handle, kept from render for event handlers.
    scroll: Option<gpui::ScrollHandle>,
    mounted: bool,
}

impl AppState {
    fn settings_select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings;
        if ui.tab == tab {
            return;
        }
        ui.tab = tab;
        if let Some(h) = &ui.scroll {
            h.set_offset(point(px(0.), px(0.)));
        }
        if tab == Tab::Appearance {
            self.settings_reload_custom_css(window, cx);
        }
        if tab == Tab::About {
            self.update_section_mounted(cx);
        }
        cx.notify();
    }

    fn settings_reload_custom_css(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stored = crate::custom_css::stored();
        let ui = &mut self.pages.settings;
        ui.css_enabled = stored.enabled;
        ui.css_text = stored.css.clone();
        ui.css_saved = false;
        if let Some(draft) = ui.css_draft.clone() {
            draft.update(cx, |s, cx| s.set_value(stored.css, window, cx));
        }
    }

    fn settings_open_result(
        &mut self,
        entry: &index::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(search) = self.pages.settings.search.clone() {
            set_value(&search, "", window, cx);
        }
        self.pages.settings.query.clear();
        self.settings_select_tab(entry.tab, window, cx);
        self.pages.settings.reveal = Some((entry.row.unwrap_or("").to_string(), 0));
        cx.notify();
    }

    fn settings_set_desktop(&mut self, prefs: api::DesktopPreferences, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        if let Ok(status) = api::desktop_prefs_set(&core, prefs) {
            self.pages.settings.desktop = Some(status);
        }
        cx.notify();
    }

    /// Export a backup sealed with a passphrase: asks for it twice, then
    /// saves an `azalea-backup-encrypted` file.
    pub fn handle_export_backup_encrypted(&mut self, cx: &mut Context<Self>) {
        let min = api::MIN_BACKUP_PASSPHRASE_CHARS;
        self.prompt(
            crate::app::PendingPrompt::new("Encrypt the backup", move |pass, this, _, cx| {
                if pass.chars().count() < min {
                    this.set_status(
                        format!("Use a passphrase of at least {min} characters."),
                        cx,
                    );
                    return;
                }
                this.prompt(
                    crate::app::PendingPrompt::new(
                        "Repeat the passphrase",
                        move |again, this, _, cx| {
                            if again != pass {
                                this.set_status("The passphrases do not match.", cx);
                                return;
                            }
                            this.run_export_backup(Some(again), cx);
                        },
                    )
                    .message("Type it again to make sure there is no typo.")
                    .placeholder("Passphrase")
                    .confirm_label("Export")
                    .password(),
                    cx,
                );
            })
            .message(format!(
                "At least {min} characters. Azalea cannot recover the backup without it."
            ))
            .placeholder("Passphrase")
            .confirm_label("Next")
            .password(),
            cx,
        );
    }

    /// handleExportBackup: the plain JSON export, after a warning.
    pub fn handle_export_backup(&mut self, cx: &mut Context<Self>) {
        self.confirm(
            Confirm::new(
                "Export an unencrypted backup?",
                "The file contains your private keys and host passwords in plain text. Anyone who can read it can log in to your servers. Prefer an encrypted backup unless another tool has to read the file.",
            )
            .confirm_label("Export unencrypted"),
            |this, _, cx| this.run_export_backup(None, cx),
            cx,
        );
    }

    fn run_export_backup(&mut self, passphrase: Option<String>, cx: &mut Context<Self>) {
        self.backup_busy = true;
        cx.notify();
        let core = bridge::core(cx);
        let settings = crate::settings_export::collect_app_settings(cx);
        let encrypted = passphrase.is_some();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let json = match passphrase {
                    Some(pass) => api::export_backup_encrypted(&core, Some(settings), &pass)?,
                    None => api::export_backup(&core, Some(settings))?,
                };
                let stamp = chrono::Utc::now().format("%Y-%m-%d");
                let name = if encrypted {
                    format!("azalea-backup-{stamp}.encrypted.json")
                } else {
                    format!("azalea-backup-{stamp}.json")
                };
                api::save_text_file(
                    &core,
                    name,
                    vec![api::filter("Azalea Backup", &["json"])],
                    json,
                )
                .await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(_)) if encrypted => this.set_status("Encrypted backup saved", cx),
                    Ok(Some(_)) => this.set_status("Backup saved", cx),
                    Ok(None) => {}
                    Err(err) => this.set_status(err, cx),
                }
                this.backup_busy = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// handleImportBackup / handleImportBackupReplace
    pub fn handle_import_backup(&mut self, replace: bool, cx: &mut Context<Self>) {
        if !replace {
            self.run_import(false, cx);
            return;
        }
        self.confirm(
            Confirm::new(
                "Replace all data?",
                "This removes every host, key, and group before importing the backup.",
            )
            .confirm_label("Replace all")
            .danger(),
            |this, _, cx| this.run_import(true, cx),
            cx,
        );
    }

    fn run_import(&mut self, replace: bool, cx: &mut Context<Self>) {
        self.backup_busy = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let picked = bridge::run({
                let core = core.clone();
                async move {
                    api::pick_text_file(
                        &core,
                        vec![api::filter(
                            "Backup / Import",
                            &[
                                "json",
                                "tbk",
                                "conf",
                                "cfg",
                                "txt",
                                "csv",
                                "reg",
                                "ini",
                                "mxtsessions",
                            ],
                        )],
                    )
                    .await
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                match picked {
                    Ok(Some(file)) if api::is_encrypted_backup(&file.contents) => {
                        this.backup_busy = false;
                        this.ask_backup_passphrase(file.contents, replace, cx);
                    }
                    Ok(Some(file)) => {
                        this.import_picked_data(file.contents, replace, cx);
                        this.backup_busy = false;
                    }
                    Ok(None) => this.backup_busy = false,
                    Err(err) => {
                        this.set_status(err, cx);
                        this.backup_busy = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for the passphrase of an encrypted backup, opens it off the UI
    /// thread (Argon2 takes a moment), then imports the plain backup.
    fn ask_backup_passphrase(&mut self, sealed: String, replace: bool, cx: &mut Context<Self>) {
        self.prompt(
            crate::app::PendingPrompt::new("Encrypted backup", move |pass, this, _, cx| {
                this.backup_busy = true;
                cx.notify();
                let sealed = sealed.clone();
                cx.spawn(async move |this, cx| {
                    let opened = bridge::run({
                        let sealed = sealed.clone();
                        async move { api::decrypt_backup_json(&sealed, &pass) }
                    })
                    .await;
                    let _ = this.update(cx, |this, cx| {
                        this.backup_busy = false;
                        match opened {
                            Ok(plain) => this.import_picked_data(plain, replace, cx),
                            Err(err) => {
                                this.set_status(err, cx);
                                // Ask again, so a typo does not mean picking the file again.
                                this.ask_backup_passphrase(sealed, replace, cx);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            })
            .message("Enter the passphrase this backup was exported with.")
            .placeholder("Passphrase")
            .confirm_label("Import")
            .password(),
            cx,
        );
    }

    fn import_picked_data(&mut self, data: String, replace: bool, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        let is_backup = data.contains("\"format\": \"azalea-backup\"")
            || data.contains("\"format\":\"azalea-backup\"");
        let result = if is_backup {
            api::import_backup(&core, data, replace).map(|r| {
                (
                    r.hosts_imported,
                    r.keys_imported,
                    r.groups_imported,
                    r.settings,
                )
            })
        } else {
            api::import_data_file(&core, data, replace)
                .map(|r| (r.hosts_imported, r.keys_imported, r.groups_imported, None))
        };
        match result {
            Ok((hosts, keys, groups, settings)) => {
                self.refresh_hosts(cx);
                self.refresh_groups(cx);
                self.refresh_keys(cx);
                if is_backup {
                    crate::settings_export::apply_imported_settings(settings.as_ref(), cx);
                }
                self.set_status(
                    format!("Imported {hosts} hosts, {keys} keys, {groups} groups"),
                    cx,
                );
            }
            Err(err) => self.set_status(err, cx),
        }
    }

    fn settings_save_batch_minutes(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.pages.settings.batch_minutes.clone() else {
            return;
        };
        let raw = value(&input, cx);
        let parsed = js_number(&raw);
        let ui = &mut self.pages.settings;
        if !prefs::valid_batch_timeout_minutes(parsed) {
            ui.batch_duration_error = Some(format!(
                "Enter a whole number from 1 to {} minutes.",
                prefs::MAX_BATCH_TIMEOUT_MINUTES
            ));
            cx.notify();
            return;
        }
        ui.batch_duration_error = None;
        let mut next = prefs::batch_settings();
        next.timeout_minutes = parsed as u32;
        ui.batch_error = prefs::set_batch_settings(next, cx).err();
        cx.notify();
    }
}

/// JavaScript's `Number(text)` for the minutes field.
fn js_number(text: &str) -> f64 {
    let t = text.trim();
    if t.is_empty() {
        return 0.;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Window-width breakpoints (Tailwind's sm, md, lg and xl).
#[derive(Clone, Copy)]
struct Bp {
    sm: bool,
    md: bool,
    lg: bool,
    xl: bool,
}

/// A CSS grid of equal columns; items stretch to the row's height.
fn grid(cols: usize, gap: f32, items: Vec<gpui::Stateful<gpui::Div>>) -> AnyElement {
    let mut rows = Vec::new();
    let mut it = items.into_iter().peekable();
    while it.peek().is_some() {
        let mut row = div().flex().gap(r(gap));
        for _ in 0..cols {
            let cell = div().flex().flex_col().flex_1().min_w_0();
            row = row.child(match it.next() {
                Some(item) => cell.child(item.flex_1()),
                None => cell,
            });
        }
        rows.push(row);
    }
    div()
        .flex()
        .flex_col()
        .gap(r(gap))
        .children(rows)
        .into_any_element()
}

fn panel_header(title: &str, description: impl Into<SharedString>, cx: &App) -> AnyElement {
    let t = cx.az();
    div()
        .mb_2()
        .min_w_0()
        .child(
            div()
                .text_xl_tw()
                .semibold()
                .text_color(t.text)
                .child(title.to_string()),
        )
        .child(
            div()
                .mt_1()
                .text_sm_tw()
                .line_height(r(1.421875))
                .text_color(t.text_muted)
                .child(description.into()),
        )
        .into_any_element()
}

use gpui::App;

/// SettingRow. `last` drops the bottom border (`last:border-b-0`).
fn setting_row(
    label: &'static str,
    description: Option<&'static str>,
    content: impl IntoElement,
    ctx: &RowCtx,
    cx: &App,
) -> AnyElement {
    let t = cx.az().clone();
    let mut text = div()
        .min_w_0()
        .child(div().text_sm_tw().medium().text_color(t.text).child(label));
    if let Some(d) = description {
        text = text.child(
            div()
                .mt_1()
                .text_xs_tw()
                .line_height(r(1.21875))
                .text_color(t.text_muted)
                .child(d),
        );
    }
    let geometry = ctx.geometry.clone();
    let tab = ctx.tab;
    let measure = canvas(
        move |bounds, _, _| {
            geometry
                .rows
                .borrow_mut()
                .insert(label.to_string(), (tab, bounds));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    let mut row = div()
        .relative()
        .flex()
        .border_color(t.border_subtle)
        .py_5()
        .child(measure);
    if !ctx.last.get() {
        row = row.border_b_1();
    }
    row = if ctx.bp.sm {
        let label_w = if ctx.bp.lg { 22. } else { 18. };
        let min_w = if ctx.bp.lg { 14. } else { 12. };
        row.flex_row()
            .gap(r(2.5))
            .child(
                text.flex_none()
                    .w(r(label_w))
                    .min_w(r(min_w))
                    .flex_shrink_0(),
            )
            .child(div().min_w_0().flex_1().child(content))
    } else {
        row.flex_col()
            .gap_3()
            .child(text)
            .child(div().min_w_0().child(content))
    };
    match &ctx.flash {
        Some((name, seq)) if name == label => {
            let tint = t.accent_muted;
            row.with_animation(
                ElementId::Name(format!("settings-flash-{seq}").into()),
                Animation::new(Duration::from_millis(1600))
                    .with_easing(|x| 1. - (1. - x) * (1. - x)),
                move |el, delta| el.bg(with_alpha(tint, tint.a * (1. - delta))),
            )
            .into_any_element()
        }
        _ => row.into_any_element(),
    }
}

struct RowCtx {
    tab: Tab,
    bp: Bp,
    geometry: Rc<Geometry>,
    flash: Option<(String, u64)>,
    last: Cell<bool>,
}

impl RowCtx {
    /// The last row of a tab, which has no bottom border.
    fn last(&self) -> &Self {
        self.last.set(true);
        self
    }
}

/// An option card (`rounded-xl border px-3.5 py-3.5`), selected or not.
fn option_card(id: impl Into<ElementId>, selected: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let t = cx.az().clone();
    div()
        .id(id)
        .overflow_hidden()
        .rounded_xl_tw()
        .border_1()
        .cursor_pointer()
        .bg(if selected { t.accent_muted } else { t.bg_card })
        .border_color(if selected { t.accent } else { t.border_subtle })
        .hover(move |s| s.bg(t.bg_card_hover))
}

fn layout_preview(id: prefs::LayoutId, cx: &App) -> AnyElement {
    let t = cx.az().clone();
    let line = t.border;
    let bar = |l: f32, top: f32, w: f32, h: f32, c| {
        div()
            .absolute()
            .left(r(l))
            .top(r(top))
            .w(r(w))
            .h(r(h))
            .rounded(r(0.125))
            .bg(c)
    };
    let panel = |d: gpui::Div| d.bg(t.bg_panel).border_color(t.border_subtle);
    let mut el = div()
        .relative()
        .h_16()
        .w_full()
        .overflow_hidden()
        .rounded_t(r(0.75))
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(t.bg_base);
    match id {
        prefs::LayoutId::Command => {
            el = el
                .child(
                    panel(div())
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_0()
                        .h_3()
                        .flex()
                        .items_center()
                        .gap_1()
                        .border_b_1()
                        .px(r(0.375))
                        .child(div().h_1().w_3().rounded(r(0.125)).bg(line))
                        .child(div().h_1().w_3().rounded(r(0.125)).bg(line))
                        .child(div().ml_1().h_1().w_5().rounded(r(0.125)).bg(t.accent)),
                )
                .child(
                    panel(div())
                        .absolute()
                        .left_8()
                        .right_8()
                        .top_6()
                        .h_2()
                        .rounded(r(0.125))
                        .border_1(),
                )
                .child(
                    div()
                        .absolute()
                        .left_8()
                        .right_8()
                        .top_10()
                        .h_1()
                        .rounded(r(0.125))
                        .bg(line),
                )
                .child(
                    div()
                        .absolute()
                        .left_8()
                        .right_8()
                        .top_12()
                        .h_1()
                        .rounded(r(0.125))
                        .bg(line),
                );
        }
        prefs::LayoutId::Columns => {
            el = el
                .child(
                    panel(div())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(r(0.625))
                        .border_r_1(),
                )
                .child(
                    panel(div())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(r(0.625))
                        .w_9()
                        .border_r_1()
                        .child(
                            div()
                                .absolute()
                                .left_1()
                                .right_1()
                                .top_2()
                                .h_1()
                                .rounded(r(0.125))
                                .bg(line),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_1()
                                .right_1()
                                .top_4()
                                .h_1()
                                .rounded(r(0.125))
                                .bg(t.accent),
                        )
                        .child(
                            div()
                                .absolute()
                                .left_1()
                                .right_1()
                                .top_6()
                                .h_1()
                                .rounded(r(0.125))
                                .bg(line),
                        ),
                )
                .child(bar(4., 0.5, 2.5, 0.375, line))
                .child(bar(4., 1.25, 3.5, 0.25, line));
        }
        prefs::LayoutId::Classic => {
            el = el
                .child(
                    panel(div())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w_9()
                        .border_r_1()
                        .child(
                            div()
                                .absolute()
                                .left(r(0.375))
                                .right(r(0.375))
                                .top_2()
                                .h_1()
                                .rounded(r(0.125))
                                .bg(line),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(r(0.375))
                                .right(r(0.375))
                                .top_4()
                                .h_1()
                                .rounded(r(0.125))
                                .bg(line),
                        ),
                )
                .child(
                    panel(div())
                        .absolute()
                        .left(r(2.75))
                        .top_2()
                        .h_4()
                        .w_8()
                        .rounded(r(0.125))
                        .border_1(),
                )
                .child(
                    panel(div())
                        .absolute()
                        .left(r(5.))
                        .top_2()
                        .h_4()
                        .w_8()
                        .rounded(r(0.125))
                        .border_1(),
                )
                .child(
                    panel(div())
                        .absolute()
                        .left(r(2.75))
                        .top_8()
                        .h_5()
                        .w(r(4.25))
                        .rounded(r(0.125))
                        .border_1(),
                );
        }
    }
    el.into_any_element()
}

const DISCORD_OPTIONS: &[(PresenceMode, &str, &str)] = &[
    (PresenceMode::Off, "Off", "Nothing is shared with Discord."),
    (
        PresenceMode::Basic,
        "Basic",
        "Shows that you use Azalea and for how long.",
    ),
    (
        PresenceMode::Activity,
        "Activity",
        "Also the number of sessions and what you are doing, like browsing files.",
    ),
];

impl AppState {
    /// The Account tab's dialogs (SyncSection renders them `fixed`), while that tab shows.
    pub fn settings_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let show = self.settings_mounted
            && self.nav_page == crate::pages::NavPage::Settings
            && !self.viewing_terminal;
        if !show || self.pages.settings.tab != Tab::Account {
            return Vec::new();
        }
        sync::dialogs(self, window, cx)
    }

    /// The settings page, kept mounted once opened (App.tsx settingsPane).
    pub fn render_settings_pane_impl(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings_mounted {
            return None;
        }
        let show = self.nav_page == crate::pages::NavPage::Settings && !self.viewing_terminal;
        if !show {
            // The web page stays mounted but hidden; only stop the Discord poll.
            self.pages.settings.discord_poll = None;
            self.import_stop_export_poll();
            self.mcp_stop_poll();
            return None;
        }
        Some(render(self, window, cx))
    }
}

fn render(state: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let vw = window.viewport_size().width / crate::ui::style::scale();
    let bp = Bp {
        sm: vw >= px(640.),
        md: vw >= px(768.),
        lg: vw >= px(1024.),
        xl: vw >= px(1280.),
    };

    // First mount: what the component reads in its initial state and effects.
    if !state.pages.settings.mounted {
        state.pages.settings.mounted = true;
        let core = bridge::core(cx);
        state.pages.settings.desktop = Some(api::desktop_prefs_get(&core));
        state.pages.settings.desktop_loaded = true;
        state.settings_reload_custom_css(window, cx);
    }

    // focusSync / focusImport / focusAi
    if std::mem::take(&mut state.focus_settings_sync) {
        state.settings_select_tab(Tab::Account, window, cx);
    }
    if std::mem::take(&mut state.focus_settings_import)
        | std::mem::take(&mut state.pages.focus_settings_import)
    {
        state.settings_select_tab(Tab::Import, window, cx);
    }
    if std::mem::take(&mut state.focus_settings_ai) {
        state.settings_select_tab(Tab::Ai, window, cx);
    }

    let search = state
        .pages
        .settings
        .search
        .get_or_insert_with(|| {
            cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"))
        })
        .clone();
    let query = value(&search, cx);
    state.pages.settings.query = query.clone();
    let searching = !query.trim().is_empty();
    let results: Vec<&'static index::Entry> = if searching {
        index::search(&query)
    } else {
        Vec::new()
    };

    let tab = state.pages.settings.tab;

    // Discord connects in the background, so refresh the status while it is visible.
    let discord_mode = state
        .pages
        .settings
        .desktop
        .as_ref()
        .map(|d| d.preferences.discord_presence)
        .unwrap_or_default();
    if tab == Tab::Privacy && discord_mode != PresenceMode::Off {
        if state.pages.settings.discord_poll.is_none() {
            state.pages.settings.discord_poll = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let ok = this.update(cx, |this, cx| {
                    let core = bridge::core(cx);
                    this.pages.settings.desktop = Some(api::desktop_prefs_get(&core));
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }));
        }
    } else {
        state.pages.settings.discord_poll = None;
    }
    if tab != Tab::Import {
        state.import_stop_export_poll();
    }
    if tab != Tab::Ai {
        state.mcp_stop_poll();
    }

    // A search result waits for its tab to lay out, then scrolls to its row.
    let geometry = state.pages.settings.geometry.clone();
    let handle = vscroll_handle(SCROLL_ID, window, cx);
    state.pages.settings.scroll = Some(handle.clone());
    if let Some((row, frames)) = state.pages.settings.reveal.take() {
        let found = geometry
            .rows
            .borrow()
            .get(&row)
            .filter(|(t, _)| *t == tab)
            .map(|(_, b)| *b);
        match found {
            Some(bounds) if !row.is_empty() => {
                let container = handle.bounds();
                let scrolled = -handle.offset().y;
                let max = handle.max_offset().y;
                let target = (bounds.origin.y - container.origin.y + scrolled - px(16.))
                    .clamp(px(0.), max.max(px(0.)));
                handle.set_offset(point(handle.offset().x, -target));
                let ui = &mut state.pages.settings;
                ui.flash_seq += 1;
                ui.flash = Some((row, ui.flash_seq));
            }
            _ if !row.is_empty() && frames < 30 => {
                state.pages.settings.reveal = Some((row, frames + 1));
                window.request_animation_frame();
            }
            _ => handle.set_offset(point(px(0.), px(0.))),
        }
    }
    geometry.rows.borrow_mut().retain(|_, (t, _)| *t == tab);

    let ctx = RowCtx {
        tab,
        bp,
        geometry: geometry.clone(),
        flash: state.pages.settings.flash.clone(),
        last: Cell::new(false),
    };

    // ---------- header and search ----------
    let focused = is_focused(&search, window, cx);
    let search_box = div()
        .relative()
        .when(bp.sm, |d| d.w(r(18.)))
        .when(!bp.sm, |d| d.w_full())
        .flex()
        .items_center()
        .rounded_lg_tw()
        .border_1()
        .py_2()
        .pl_9()
        .pr_8()
        .text_sm_tw()
        .bg(t.bg_input)
        .border_color(if focused { t.accent } else { t.border_subtle })
        .text_color(t.text)
        .capture_key_down({
            let search = search.clone();
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "enter" => {
                        let q = value(&search, cx);
                        if let Some(first) = index::search(&q).first() {
                            cx.stop_propagation();
                            this.settings_open_result(first, window, cx);
                        }
                    }
                    "escape" => {
                        cx.stop_propagation();
                        set_value(&search, "", window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            })
        })
        .child(
            div()
                .absolute()
                .left_3()
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .text_color(t.text_muted)
                .child(icon(IconName::Search).size(15.)),
        )
        .child(input_slot(bare_input(&search, false).text_sm_tw()))
        .when(searching, |d| {
            let search = search.clone();
            d.child(
                div()
                    .absolute()
                    .right(r(0.375))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id("settings-search-clear")
                            .flex()
                            .size_6()
                            .items_center()
                            .justify_center()
                            .rounded_md_tw()
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_card_hover))
                            .on_click(cx.listener(move |_, _, window, cx| {
                                set_value(&search, "", window, cx);
                                cx.notify();
                            }))
                            .child(icon(IconName::X).size(14.)),
                    ),
            )
        });

    let detail = if searching {
        let count = results.len();
        format!(
            "{count} matching {}",
            if count == 1 { "setting" } else { "settings" }
        )
    } else {
        tab.label().to_string()
    };
    let header = super::page_header("Settings", detail, cx).child(search_box);
    let mut column = div().mx_auto().w_full().max_w(r(68.)).child(header);

    if searching {
        let section = if results.is_empty() {
            div()
                .py_10()
                .text_center()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(format!("No setting matches “{}”.", query.trim()))
        } else {
            div()
                .overflow_hidden()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_panel)
                .children(results.iter().enumerate().map(|(i, entry)| {
                    let entry: &'static index::Entry = entry;
                    div()
                        .id(ElementId::Name(
                            format!("settings-result-{}-{}", entry.tab.label(), entry.title).into(),
                        ))
                        .flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_4()
                        .px_4()
                        .py_3()
                        .cursor_pointer()
                        .when(i > 0, |d| d.border_t_1().border_color(t.border_subtle))
                        .hover(move |s| s.bg(t.bg_card_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings_open_result(entry, window, cx)
                        }))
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
                                        .child(entry.title),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs_tw()
                                        .text_color(t.text_muted)
                                        .child(entry.description),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .child(entry.tab.label()),
                        )
                }))
        };
        column = column.child(div().mb_6().child(section));
    }

    if !searching {
        // ---------- tab list ----------
        let scrolled = -handle.offset().y;
        let sticky = if bp.md {
            match geometry.tab_row.get() {
                Some((row, scrolled_then)) => {
                    let row_top = row.origin.y - (scrolled - scrolled_then);
                    let room = (row.size.height - geometry.tab_list_h.get()).max(px(0.));
                    (handle.bounds().origin.y - row_top).clamp(px(0.), room)
                }
                None => px(0.),
            }
        } else {
            px(0.)
        };
        let list_geom = geometry.clone();
        let mut tabs = div()
            .relative()
            .flex()
            .gap_1()
            .when(bp.md, |d| d.top(sticky).w(r(11.)).flex_none().flex_col())
            .when(!bp.md, |d| d.pb_1())
            .child(
                canvas(
                    move |b, _, _| list_geom.tab_list_h.set(b.size.height),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        for item in Tab::ALL {
            let active = tab == item;
            tabs = tabs.child(
                div()
                    .id(ElementId::Name(
                        format!("settings-tab-{}", item.label()).into(),
                    ))
                    .flex_none()
                    .rounded_lg_tw()
                    .px_3()
                    .py_2()
                    .text_sm_tw()
                    .medium()
                    .cursor_pointer()
                    .when(active, |d| d.bg(t.nav_active).text_color(t.text))
                    .when(!active, |d| {
                        d.text_color(t.text_muted)
                            .hover(move |s| s.bg(t.bg_card_hover))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings_select_tab(item, window, cx)
                    }))
                    .child(item.label()),
            );
        }

        let content = render_tab(state, &ctx, window, cx);
        let row_geom = geometry.clone();
        let handle2 = handle.clone();
        let body = div()
            .relative()
            .flex()
            .when(bp.md, |d| d.flex_row().items_start().gap(r(2.5)))
            .when(!bp.md, |d| d.flex_col().gap_5())
            .child(
                canvas(
                    move |b, _, _| row_geom.tab_row.set(Some((b, -handle2.offset().y))),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(tabs)
            .child(rise_in(
                ("settings-tab-in", tab as usize),
                div().min_w_0().flex_1().child(content),
            ));
        column = column.child(body);
        if sticky > px(0.) {
            window.request_animation_frame();
        }
    }

    let inner = div()
        .id("settings-shell")
        .flex()
        .flex_col()
        .pt_6()
        .px_6()
        .pb_12()
        .child(column);
    div()
        .flex()
        .min_h_0()
        .flex_1()
        .flex_col()
        .overflow_hidden()
        .bg(t.bg_base)
        .child(vscroll(SCROLL_ID, inner, window, cx).flex_1())
        .into_any_element()
}

fn render_tab(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    match ctx.tab {
        Tab::Appearance => appearance(state, ctx, window, cx),
        Tab::Accessibility => accessibility(ctx, cx),
        Tab::Connect => connect(ctx, cx),
        Tab::Terminal => terminal(state, ctx, window, cx),
        Tab::Backup => backup(state, ctx, cx),
        Tab::Privacy => privacy(state, ctx, cx),
        Tab::About => about(state, ctx, window, cx),
        Tab::Account => account(state, ctx, window, cx),
        Tab::Import => import(state, ctx, window, cx),
        Tab::Ai => ai(state, ctx, window, cx),
        Tab::Voice => voice(state, ctx, window, cx),
    }
}

fn appearance(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let mut out = div().child(panel_header(
        "Appearance",
        "Theme, icons, desktop, and optional custom CSS.",
        cx,
    ));

    if let Some(desktop) = state.pages.settings.desktop.clone() {
        let prefs_now = desktop.preferences.clone();
        let mut content = div().flex().flex_col().gap_2().child(
            setting_toggle("settings-close-to-tray", "Close to system tray", desktop.preferences.close_to_tray)
                .description("Hide Azalea in the tray instead of quitting. Open it again from the tray icon, or Quit Azalea there.")
                .on_change({
                    let view = cx.entity();
                    move |on, _, cx| {
                        let mut next = prefs_now.clone();
                        next.close_to_tray = on;
                        view.update(cx, |this, cx| this.settings_set_desktop(next, cx));
                    }
                }),
        );
        if !desktop.tray_available {
            content = content.child(div().text_xs_tw().text_color(t.text_muted).child(
                "The system tray is unavailable in this desktop session. Closing the window will quit Azalea.",
            ));
        }
        out = out.child(setting_row(
            "Desktop",
            Some("What happens when you close the main window."),
            content,
            ctx,
            cx,
        ));
    }

    out = out.child(setting_row(
        "Home",
        Some("The start page with recent hosts, quick connect and workspaces."),
        setting_toggle("settings-show-home", "Show Home", prefs::show_home())
            .description("When off, Azalea opens on Hosts and Home is removed from the navigation. Workspaces move to the bottom of Hosts.")
            .on_change(|on, _, cx| prefs::set_show_home(on, cx)),
        ctx,
        cx,
    ));

    let current_layout = prefs::layout();
    let layouts: Vec<_> = prefs::LAYOUTS
        .iter()
        .map(|l| {
            let selected = current_layout == l.id;
            let id = l.id;
            option_card(
                ElementId::Name(format!("settings-layout-{}", l.id.as_str()).into()),
                selected,
                cx,
            )
            .on_click(move |_, _, cx| prefs::set_layout(id, cx))
            .child(layout_preview(l.id, cx))
            .child(
                div()
                    .px_3()
                    .py_2p5()
                    .child(div().text_sm_tw().medium().text_color(t.text).child(l.name))
                    .child(
                        div()
                            .mt(r(0.125))
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(l.description),
                    ),
            )
        })
        .collect();
    out = out.child(setting_row(
        "Layout",
        Some("How navigation and hosts are arranged on desktop. Phones always use the bottom bar."),
        grid(if ctx.bp.sm { 3 } else { 1 }, 0.75, layouts),
        ctx,
        cx,
    ));

    let current_theme = cx.az_theme();
    let themes: Vec<_> = theme::THEMES
        .iter()
        .map(|th| {
            let selected = current_theme == th.id;
            let id = th.id;
            let badge = |text: &'static str| {
                div()
                    .absolute()
                    .top_2()
                    .rounded_md_tw()
                    .px(r(0.375))
                    .py(r(0.125))
                    .text_size(crate::ui::spx(10.))
                    .medium()
                    .bg(with_alpha(t.bg_base, 0.75))
                    .text_color(t.text)
                    .child(text)
            };
            div()
                .id(ElementId::Name(
                    format!("settings-theme-{}", th.id.as_str()).into(),
                ))
                .overflow_hidden()
                .rounded_2xl_tw()
                .border_1()
                .cursor_pointer()
                .bg(if selected { t.accent_muted } else { t.bg_card })
                .border_color(if selected { t.accent } else { t.border_subtle })
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(move |_, _, cx| theme::set_theme(id, cx))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(r(if ctx.bp.sm { 4.25 } else { 4. }))
                        .rounded_t(r(1.))
                        .bg(theme::css(th.preview))
                        .when(selected, |d| d.child(badge("Active").right_2())),
                )
                .child(
                    div()
                        .px_3()
                        .py_2p5()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text)
                        .child(th.name),
                )
        })
        .collect();
    let theme_cols = if ctx.bp.xl {
        4
    } else if ctx.bp.sm {
        3
    } else {
        2
    };
    out = out.child(setting_row(
        "Theme",
        Some("Color scheme for the whole UI."),
        grid(theme_cols, 0.75, themes),
        ctx,
        cx,
    ));

    let current_pack = crate::ui::icon::icon_pack(cx);
    let packs: Vec<_> = ICON_PACKS
        .iter()
        .map(|p| {
            let selected = current_pack == p.id;
            let id = p.id;
            let preview = |name| icon(name).size(18.).pack(id);
            option_card(
                ElementId::Name(format!("settings-icons-{}", p.id.as_str()).into()),
                selected,
                cx,
            )
            .px(r(0.875))
            .py(r(0.875))
            .on_click(move |_, _, cx| crate::ui::icon::set_icon_pack(id, cx))
            .child(
                div()
                    .mb(r(0.625))
                    .flex()
                    .items_center()
                    .gap(r(0.625))
                    .text_color(t.text)
                    .child(preview(IconName::Home))
                    .child(preview(IconName::Server))
                    .child(preview(IconName::KeyRound))
                    .child(preview(IconName::Settings)),
            )
            .child(div().text_sm_tw().medium().text_color(t.text).child(p.name))
            .child(
                div()
                    .mt_1()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(p.description),
            )
        })
        .collect();
    let _ = IconPack::Hugeicons;
    out = out.child(setting_row(
        "Icons",
        Some("Hugeicons by default. Pixel Icons is experimental."),
        grid(if ctx.bp.sm { 2 } else { 1 }, 0.75, packs),
        ctx,
        cx,
    ));

    // Custom CSS
    let draft = state
        .pages
        .settings
        .css_draft
        .get_or_insert_with(|| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(12)
                    .placeholder(crate::custom_css::PLACEHOLDER)
            })
        })
        .clone();
    let text = draft.read(cx).value().to_string();
    if text != state.pages.settings.css_text {
        state.pages.settings.css_text = text.clone();
        state.pages.settings.css_saved = false;
    }
    let ui = &state.pages.settings;
    let css_enabled = ui.css_enabled;
    let css_focused = draft.read(cx).focus_handle(cx).is_focused(window);
    let css = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            setting_toggle("settings-custom-css", "Enable custom CSS", css_enabled)
                .description("Applies the CSS below. Edit, then Apply CSS to save.")
                .on_change({
                    let view = cx.entity();
                    move |on, _, cx| {
                        view.update(cx, |this, cx| {
                            this.pages.settings.css_enabled = on;
                            this.pages.settings.css_saved = false;
                            crate::custom_css::set_enabled_flag(on, cx);
                            cx.notify();
                        })
                    }
                }),
        )
        .child(
            div()
                .w_full()
                .min_h(r(12.))
                .rounded_xl_tw()
                .border_1()
                .px(r(0.875))
                .py_3()
                .bg(t.bg_input)
                .border_color(if css_focused {
                    t.accent
                } else {
                    t.border_subtle
                })
                .text_color(t.text)
                .child(
                    Textarea::new(&draft)
                        .appearance(false)
                        .bordered(false)
                        .p_0()
                        .text_xs_tw()
                        .line_height(r(1.21875))
                        .font_family("JetBrains Mono"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(button("settings-css-apply").label("Apply CSS").on_click({
                    let view = cx.entity();
                    move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            let ui = &mut this.pages.settings;
                            let settings = crate::custom_css::CustomCssSettings {
                                enabled: ui.css_enabled,
                                css: ui.css_text.clone(),
                            };
                            ui.css_saved = true;
                            crate::custom_css::set_stored(settings, cx);
                            cx.notify();
                        })
                    }
                }))
                .child(
                    button("settings-css-clear")
                        .ghost()
                        .label("Clear")
                        .on_click({
                            let view = cx.entity();
                            move |_, window, cx| {
                                view.update(cx, |this, cx| {
                                    crate::custom_css::set_stored(Default::default(), cx);
                                    if let Some(d) = this.pages.settings.css_draft.clone() {
                                        d.update(cx, |s, cx| s.set_value("", window, cx));
                                    }
                                    let ui = &mut this.pages.settings;
                                    ui.css_text.clear();
                                    ui.css_enabled = false;
                                    ui.css_saved = false;
                                    cx.notify();
                                })
                            }
                        }),
                )
                .when(ui.css_saved, |d| {
                    d.child(div().text_xs_tw().text_color(t.text_muted).child("Applied"))
                }),
        );
    out = out.child(setting_row(
        "Custom CSS",
        Some("Extra CSS on the active theme. You can override variables such as --bg-base and --accent."),
        css,
        ctx.last(),
        cx,
    ));
    out.into_any_element()
}

fn accessibility(ctx: &RowCtx, cx: &mut Context<AppState>) -> AnyElement {
    let sizes = prefs::INTERFACE_SIZES.map(|size| {
        let label = match size {
            100 => "100% (normal)".to_string(),
            size => format!("{size}%"),
        };
        crate::ui::select::opt(size.to_string(), label)
    });
    let size = crate::ui::select::select(
        "settings-interface-size",
        prefs::interface_size().to_string(),
        sizes.to_vec(),
    )
    .on_change(|size, _, cx| {
        if let Ok(size) = size.parse() {
            prefs::set_interface_size(size, cx);
        }
    });
    div()
        .child(panel_header(
            "Accessibility",
            "Make Azalea easier to see and calmer to look at.",
            cx,
        ))
        .child(setting_row(
            "Motion",
            None,
            setting_toggle("settings-animations", "Animations", prefs::animations())
                .description("Dialogs, menus, pages and switches move a little as they open or change. When off, nothing moves, loading icons included.")
                .on_change(|on, _, cx| prefs::set_animations(on, cx)),
            ctx,
            cx,
        ))
        .child(setting_row(
            "Interface size",
            Some("Text, buttons and icons. Text in the terminal has its own size, under Terminal."),
            size,
            ctx,
            cx,
        ))
        .child(setting_row(
            "Contrast",
            None,
            setting_toggle("settings-high-contrast", "High contrast", prefs::high_contrast())
                .description("Stronger text, lines and status colors. Works with every theme.")
                .on_change(|on, _, cx| prefs::set_high_contrast(on, cx)),
            ctx.last(),
            cx,
        ))
        .into_any_element()
}

fn connect(ctx: &RowCtx, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let current = prefs::connect_screen();
    let options =
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(prefs::CONNECT_SCREEN_OPTIONS.iter().map(|o| {
                let id = o.id;
                option_card(
                    ElementId::Name(format!("settings-connect-{}", o.id.as_str()).into()),
                    current == o.id,
                    cx,
                )
                .px(r(0.875))
                .py(r(0.875))
                .on_click(move |_, _, cx| prefs::set_connect_screen(id, cx))
                .child(
                    div()
                        .text_sm_tw()
                        .medium()
                        .text_color(t.text)
                        .child(o.label),
                )
                .child(
                    div()
                        .mt(r(0.375))
                        .text_xs_tw()
                        .line_height(r(1.21875))
                        .text_color(t.text_muted)
                        .child(o.description),
                )
            }));
    let view = cx.entity();
    div()
        .child(panel_header("Connect experience", "What you see while an SSH session starts.", cx))
        .child(setting_row(
            "Session open",
            Some("Animated connect screen, or go straight to the terminal."),
            options,
            ctx,
            cx,
        ))
        .child(setting_row(
            "Online status",
            Some("A dot on Home and Hosts shows which servers answer on their SSH port."),
            setting_toggle(
                "settings-host-status",
                "Check if hosts are online",
                crate::components::host_status::stored_host_status(),
            )
            .description("While Home or Hosts is open, Azalea opens a plain TCP connection to each SSH port every two minutes. No login is attempted, but the server logs each check, and very strict fail2ban rules may count them.")
            .on_change(move |on, _, cx| {
                crate::components::host_status::set_stored_host_status(on);
                view.update(cx, |_, cx| cx.notify());
            }),
            ctx,
            cx,
        ))
        .child(setting_row(
            "Known hosts",
            Some("Server keys you trusted. Forget one to be asked again on the next connection, for example after the server was reinstalled."),
            known_hosts(cx),
            ctx.last(),
            cx,
        ))
        .into_any_element()
}

/// The trusted server keys, each with a Forget button.
fn known_hosts(cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let core = bridge::core(cx);
    let records = api::list_known_hosts(&core).unwrap_or_default();
    if records.is_empty() {
        return div()
            .text_sm_tw()
            .text_color(t.text_muted)
            .child("No server keys yet. Azalea asks the first time it sees a server.")
            .into_any_element();
    }
    let view = cx.entity();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .children(records.into_iter().enumerate().map(|(i, rec)| {
            let name = if rec.port == 22 {
                rec.hostname.clone()
            } else if rec.hostname.contains(':') {
                format!("[{}]:{}", rec.hostname, rec.port)
            } else {
                format!("{}:{}", rec.hostname, rec.port)
            };
            let view = view.clone();
            let (host, port) = (rec.hostname.clone(), rec.port);
            div()
                .flex()
                .items_center()
                .gap_3()
                .px(r(0.75))
                .py(r(0.5))
                .rounded(r(0.5))
                .border_1()
                .border_color(t.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .text_xs_tw()
                                .text_color(t.text_muted)
                                .truncate()
                                .child(format!("{} · {}", rec.key_type, rec.fingerprint)),
                        ),
                )
                .child(
                    button(ElementId::Name(format!("settings-forget-key-{i}").into()))
                        .secondary()
                        .sm()
                        .label("Forget")
                        .on_click(move |_, _, cx| {
                            let core = bridge::core(cx);
                            let _ = api::forget_known_host(&core, host.clone(), port);
                            view.update(cx, |_, cx| cx.notify());
                        }),
                )
        }))
        .into_any_element()
}

thread_local! {
    /// The shells found on this computer, looked up once.
    static LOCAL_SHELLS: RefCell<Option<Vec<azalea_core::sessions::local::LocalShell>>> =
        const { RefCell::new(None) };
}

fn terminal(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let settings = prefs::terminal_settings();
    let clipboard = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            setting_toggle(
                "settings-select-copy",
                "Select to copy",
                settings.select_to_copy,
            )
            .description("Copies selected text to the clipboard.")
            .on_change(move |v, _, cx| {
                let mut next = prefs::terminal_settings();
                next.select_to_copy = v;
                prefs::set_terminal_settings(next, cx);
            }),
        )
        .child(
            setting_toggle(
                "settings-right-paste",
                "Right-click to paste",
                settings.right_click_to_paste,
            )
            .description("Pastes from the clipboard on right-click.")
            .on_change(move |v, _, cx| {
                let mut next = prefs::terminal_settings();
                next.right_click_to_paste = v;
                prefs::set_terminal_settings(next, cx);
            }),
        )
        .child(
            setting_toggle(
                "settings-autosuggest",
                "Suggest earlier commands",
                settings.autosuggest,
            )
            .description("While you type at a prompt, the rest of a command you ran before on that server shows dimmed. → or End takes it, Alt+→ one word. Uses the server's shell history too.")
            .on_change(move |v, _, cx| {
                let mut next = prefs::terminal_settings();
                next.autosuggest = v;
                prefs::set_terminal_settings(next, cx);
            }),
        )
        .child(
            setting_toggle(
                "settings-highlight-keywords",
                "Color log words",
                settings.highlight_keywords,
            )
            .description("ERROR, FATAL and FAILED in red, WARN and WARNING in yellow, when the program printed them without a color of its own.")
            .on_change(move |v, _, cx| {
                let mut next = prefs::terminal_settings();
                next.highlight_keywords = v;
                prefs::set_terminal_settings(next, cx);
            }),
        )
        .child(
            setting_toggle(
                "settings-keep-text",
                "Workspaces remember terminal text",
                settings.keep_text,
            )
            .description("Opening a saved workspace shows what was in its terminals before, up to 2000 lines each. Encrypted, only on this computer. Turning it off deletes what was kept.")
            .on_change(move |v, _, cx| {
                let mut next = prefs::terminal_settings();
                next.keep_text = v;
                prefs::set_terminal_settings(next, cx);
                if !v {
                    crate::terminal::keep::forget_all();
                }
            }),
        )
        .child(
            div().child(
                button("settings-forget-suggestions")
                    .secondary()
                    .sm()
                    .icon(IconName::Trash2, 14.)
                    .label("Forget commands saved for suggestions")
                    .on_click(|_, _, _| crate::terminal::suggest::clear_all()),
            ),
        )
        // macOS pastes with Cmd+V, so Ctrl+V already reaches the program.
        .when(!cfg!(target_os = "macos"), |this| {
            this.child(
                setting_toggle(
                    "settings-ctrl-v-paste",
                    "Ctrl+V to paste",
                    settings.ctrl_v_to_paste,
                )
                .description("Turn off to send Ctrl+V to the program, as vim uses it.")
                .on_change(move |v, _, cx| {
                    let mut next = prefs::terminal_settings();
                    next.ctrl_v_to_paste = v;
                    prefs::set_terminal_settings(next, cx);
                }),
            )
        });
    let font = slider("settings-font-size", settings.font_size, 12., 26.)
        .format(|v| format!("{}px", v as i32))
        .on_change(|v, _, cx| {
            let mut next = prefs::terminal_settings();
            let size = prefs::clamp_font_size(v);
            if next.font_size != size {
                next.font_size = size;
                prefs::set_terminal_settings(next, cx);
            }
        });

    let family = prefs::terminal_font_family();
    let mut families = vec![crate::ui::select::opt(
        "",
        "Automatic (Nerd Font if installed)",
    )];
    for name in crate::terminal::monospace_families(window) {
        families.push(crate::ui::select::opt(name.clone(), name));
    }
    // A saved font that is no longer installed stays listed, so the choice shows.
    if let Some(saved) = family.as_deref() {
        if !families.iter().any(|o| o.value.as_ref() == saved) {
            families.push(crate::ui::select::opt(
                saved.to_string(),
                format!("{saved} (not installed)"),
            ));
        }
    }
    let font_family = crate::ui::select::select(
        "settings-font-family",
        family.clone().unwrap_or_default(),
        families,
    )
    .on_change(|v, _, cx| {
        let v = v.to_string();
        prefs::set_terminal_font_family((!v.is_empty()).then_some(v), cx);
    });

    let shells = LOCAL_SHELLS.with(|cache| {
        cache
            .borrow_mut()
            .get_or_insert_with(crate::api::list_local_shells)
            .clone()
    });
    let default_label = shells
        .first()
        .map(|s| s.label.clone())
        .unwrap_or_else(|| "Default".to_string());
    let mut shell_options = vec![crate::ui::select::opt("", default_label)];
    for shell in shells.iter().skip(1) {
        shell_options.push(crate::ui::select::opt(
            shell.id.clone(),
            shell.label.clone(),
        ));
    }
    let local_shell = crate::ui::select::select(
        "settings-local-shell",
        prefs::local_shell()
            .filter(|id| shells.iter().skip(1).any(|s| &s.id == id))
            .unwrap_or_default(),
        shell_options,
    )
    .on_change(|v, _, cx| {
        let v = v.to_string();
        prefs::set_local_shell((!v.is_empty()).then_some(v), cx);
    });

    // BatchSettingsSection
    let batch = prefs::batch_settings();
    let minutes = state
        .pages
        .settings
        .batch_minutes
        .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)))
        .clone();
    // Keep the field on the stored value, like the effect on timeoutMinutes.
    if state.pages.settings.batch_minutes_seen != batch.timeout_minutes {
        state.pages.settings.batch_minutes_seen = batch.timeout_minutes;
        set_value(&minutes, batch.timeout_minutes.to_string(), window, cx);
    }
    let focused = is_focused(&minutes, window, cx);
    if state.pages.settings.batch_minutes_focused && !focused {
        state.pages.settings.batch_minutes_focused = false;
        state.settings_save_batch_minutes(cx);
    }
    state.pages.settings.batch_minutes_focused = focused;
    let ui = &state.pages.settings;
    let muted = t.text_secondary;
    let mut batch_col = div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            setting_toggle("settings-batch-timeout", "Batch command timeout", batch.timeout_enabled)
                .description("Limit how long each host can run. Turn off to wait until the command finishes or you stop the batch. Changes apply to new runs.")
                .muted(muted)
                .on_change({
                    let view = cx.entity();
                    let minutes = minutes.clone();
                    move |on, window, cx| {
                        let stored = prefs::batch_settings();
                        set_value(&minutes, stored.timeout_minutes.to_string(), window, cx);
                        view.update(cx, |this, cx| {
                            this.pages.settings.batch_duration_error = None;
                            let mut next = prefs::batch_settings();
                            next.timeout_enabled = on;
                            this.pages.settings.batch_error = prefs::set_batch_settings(next, cx).err();
                            cx.notify();
                        });
                    }
                }),
        )
        .child(
            div()
                .max_w(r(20.))
                .on_key_down({
                    cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "enter" {
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }
                    })
                })
                .child(text_field(&minutes).label("Timeout per host (minutes)").disabled(!batch.timeout_enabled)),
        );
    if let Some(err) = ui.batch_duration_error.clone() {
        batch_col = batch_col.child(div().text_sm_tw().text_color(t.text).child(err));
    }
    if let Some(err) = ui.batch_error.clone() {
        batch_col = batch_col.child(div().text_sm_tw().text_color(t.text).child(err));
    }

    div()
        .child(panel_header(
            "Terminal",
            "Clipboard, font, local shell, server panel, and batch command limits.",
            cx,
        ))
        .child(setting_row("Clipboard", None, clipboard, ctx, cx))
        .child(setting_row(
            "Font",
            Some("Fixed-width fonts installed on this computer. Automatic picks a Nerd Font when there is one, so prompt icons show."),
            font_family,
            ctx,
            cx,
        ))
        .child(setting_row(
            "Font size",
            Some("Terminal text size in pixels."),
            font,
            ctx,
            cx,
        ))
        .child(setting_row(
            "Local shell",
            Some("What a new local terminal runs. Open terminals keep their shell."),
            local_shell,
            ctx,
            cx,
        ))
        .child(setting_row(
            "Server panel",
            Some("The panel about a server, beside its terminal."),
            setting_toggle("settings-show-minecraft", "Minecraft tab", prefs::show_minecraft())
                .description("Shows up on servers that have a Minecraft server. When off, Azalea doesn't look for any.")
                .on_change(|on, _, cx| prefs::set_show_minecraft(on, cx)),
            ctx,
            cx,
        ))
        .child(setting_row(
            "Batch commands",
            Some("Defaults for commands sent to multiple hosts."),
            batch_col,
            ctx.last(),
            cx,
        ))
        .into_any_element()
}

fn backup(state: &mut AppState, ctx: &RowCtx, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let busy = state.backup_busy;
    let view = cx.entity();
    let content = div()
        .flex()
        .flex_col()
        .gap_2()
        .child({
            let view = view.clone();
            button("settings-export-backup-encrypted")
                .w_full()
                .disabled(busy)
                .icon(IconName::Lock, 16.)
                .label("Export encrypted backup")
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.handle_export_backup_encrypted(cx))
                })
        })
        .child(
            button("settings-export-backup")
                .secondary()
                .w_full()
                .disabled(busy)
                .icon(IconName::Download, 16.)
                .label("Export unencrypted")
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.handle_export_backup(cx))
                }),
        )
        .child(
            div()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("Import a backup or OpenSSH files from the Import tab."),
        );
    div()
        .child(panel_header(
            "Backup & restore",
            "Exports hosts, keys, passwords, groups, and settings. An encrypted backup needs its passphrase to restore; an unencrypted one can be read by anyone who gets the file.",
            cx,
        ))
        .child(setting_row("Local backup", None, content, ctx.last(), cx))
        .into_any_element()
}

fn privacy(state: &mut AppState, ctx: &RowCtx, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let notify = {
        let view = cx.entity();
        move |cx: &mut App| view.update(cx, |_, cx| cx.notify())
    };
    let n1 = notify.clone();
    let mut out = div()
        .child(panel_header("Privacy", "Asked once at startup. You can change these anytime. A daily anonymous count of how many people use Azalea stays on.", cx))
        .child(setting_row(
            "Diagnostics",
            None,
            div().flex().flex_col().gap_2().child(
                setting_toggle("settings-telemetry", "Share anonymous usage & crash reports", crate::telemetry::is_enabled())
                    .description("App version, OS, approximate location, pages you open and crash reports. No hostnames, emails, keys, or commands.")
                    .on_change(move |on, _, cx| {
                        crate::telemetry::set_enabled(on);
                        n1(cx);
                    }),
            ),
            ctx,
            cx,
        ))
        .child(setting_row(
            "Hosts",
            None,
            div().flex().flex_col().gap_2().child(
                setting_toggle("settings-hide-addresses", "Hide addresses on host cards", prefs::hide_host_addresses())
                    .description("Home and Hosts show the username only. Hostname and IP stay in Edit and connect.")
                    .on_change(|on, _, cx| prefs::set_hide_host_addresses(on, cx)),
            ),
            ctx,
            cx,
        ));

    let discord = state
        .pages
        .settings
        .desktop
        .clone()
        .and_then(|d| d.discord.map(|s| (d.preferences, s)));
    let activity = setting_row(
        "Activity log",
        Some("The Logs page lists connections, commands and file changes. It stays on this device, is never synced and is kept for 90 days."),
        setting_toggle("settings-log-typed", "Record typed commands", prefs::log_typed())
            .description("Saves each command you type once the shell shows it. Input that is not shown on screen, like passwords at a sudo prompt, is never recorded.")
            .on_change(|on, _, cx| prefs::set_log_typed(on, cx)),
        if discord.is_some() { ctx } else { ctx.last() },
        cx,
    );
    out = out.child(activity);

    if let Some((preferences, status)) = discord {
        let mode = preferences.discord_presence;
        let cards: Vec<_> = DISCORD_OPTIONS
            .iter()
            .map(|(id, label, description)| {
                let selected = mode == *id;
                let disabled = !status.configured && *id != PresenceMode::Off;
                let id = *id;
                let prefs_now = preferences.clone();
                let view = cx.entity();
                option_card(
                    ElementId::Name(format!("settings-discord-{label}").into()),
                    selected,
                    cx,
                )
                .px(r(0.875))
                .py_3()
                .when(disabled, |d| d.opacity(0.5).cursor_not_allowed())
                .when(!disabled, |d| {
                    d.on_click(move |_, _, cx| {
                        let mut next = prefs_now.clone();
                        next.discord_presence = id;
                        view.update(cx, |this, cx| this.settings_set_desktop(next, cx));
                    })
                })
                .child(div().text_sm_tw().medium().text_color(t.text).child(*label))
                .child(
                    div()
                        .mt_1()
                        .text_xs_tw()
                        .line_height(r(1.21875))
                        .text_color(t.text_muted)
                        .child(*description),
                )
            })
            .collect();
        let mut content = div().child(grid(if ctx.bp.sm { 3 } else { 1 }, 0.75, cards));
        if !status.configured || mode != PresenceMode::Off {
            let text = if !status.configured {
                "Not available in this build: it was compiled without a Discord application ID."
            } else if status.connected {
                "Connected to Discord."
            } else {
                "Waiting for Discord. Open the Discord desktop app and Azalea connects within 15 seconds."
            };
            content = content.child(
                div()
                    .mt_2()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child(text),
            );
        }
        out = out.child(setting_row(
            "Discord",
            Some("Rich Presence on your Discord profile. Host names, addresses, usernames and commands are never shared."),
            content,
            ctx.last(),
            cx,
        ));
    }
    out.into_any_element()
}

fn about(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let card = div()
        .rounded_xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .px(r(0.875))
        .py_3()
        .child(
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child("Azalea"),
        )
        .child(
            div()
                .mt_1()
                .flex()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(format!("Version {}", crate::APP_VERSION))
                .child(div().text_color(t.text_muted).child("\u{a0}·\u{a0}"))
                .child(format!("Build {}", env!("AZALEA_BUILD"))),
        )
        .child(
            div()
                .mt(r(0.125))
                .text_xs_tw()
                .text_color(t.text_muted)
                .child("RexSystems"),
        );
    div()
        .child(panel_header("About", "Version and updates.", cx))
        .child(setting_row("Application", None, card, ctx, cx))
        .child(setting_row(
            "Updates",
            Some("Check for and install the latest desktop release."),
            update::render(state, window, cx),
            ctx.last(),
            cx,
        ))
        .into_any_element()
}

fn account(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let description = match state.active_account.as_ref().map(|a| a.kind.clone()) {
        Some(api::AccountKind::Offline) => "Local profile. Hosts and keys stay on this device.",
        Some(api::AccountKind::Selfhost) => "Your instance, vault status, and master passphrase.",
        Some(api::AccountKind::Gdrive | api::AccountKind::Onedrive | api::AccountKind::Dropbox) => {
            "Personal cloud vault. Master passphrase stays on this device."
        }
        _ => "Sign-in and encrypted vault sync.",
    };
    let _ = ctx;
    div()
        .child(panel_header("Account", description, cx))
        .child(sync::render(state, window, cx))
        .into_any_element()
}

fn import(
    state: &mut AppState,
    _ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    state.import_section_shown(cx);
    div()
        .child(panel_header(
            "Import",
            "Import from ~/.ssh, restore an Azalea backup or config file, or share your hosts with VS Code.",
            cx,
        ))
        .child(import::render(state, window, cx))
        .into_any_element()
}

fn ai(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let terminal_ai = ai::render(state, window, cx);
    let tools = mcp::render(state, window, cx);
    div()
        .child(panel_header(
            "AI",
            "Claude Code or Codex with your own account, and what the voice assistant answers with.",
            cx,
        ))
        .child(setting_row(
            "Terminal AI",
            Some("Claude Code or Codex beside the terminal."),
            terminal_ai,
            ctx,
            cx,
        ))
        .child(setting_row(
            "AI tools (MCP)",
            Some("Let an AI tool on this computer connect to your hosts and keys."),
            tools,
            ctx.last(),
            cx,
        ))
        .into_any_element()
}

fn voice(
    state: &mut AppState,
    ctx: &RowCtx,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let content = voice::render(state, window, cx);
    div()
        .child(panel_header(
            "Voice assistant",
            "Local speech recognition and spoken replies. Off by default.",
            cx,
        ))
        .child(setting_row("Setup", None, content, ctx.last(), cx))
        .into_any_element()
}
