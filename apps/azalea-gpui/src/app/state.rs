//! App.tsx: the data every page shares, navigation, sessions and dialogs.

use std::collections::{HashMap, HashSet};

use azalea_core::models::{
    Host, HostGroup, HostKeyMismatchEvent, HostKeyUnknownEvent, PortForwardStatus, Snippet,
    SshKeyRecord,
};
use azalea_core::sessions::trouble::Trouble;
use azalea_core::store::accounts::AccountRecord;
use gpui::{
    div, prelude::*, AnyElement, App, Context, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Window,
};
use serde::Deserialize;

use crate::api;
use crate::bridge::Listen;
use crate::components::context_menu::OpenMenu;
use crate::components::host_status::ProbeState;
use crate::components::tour;
use crate::pages::{self, NavPage};
use crate::prefs;
use crate::theme::ActiveAz;
use crate::ui::overlay::Confirm;
use crate::util::HostFormInitial;

pub type Handler<T> = Box<dyn Fn(T, &mut AppState, &mut Window, &mut Context<AppState>)>;

pub struct PendingConfirm {
    pub confirm: Confirm,
    pub on_confirm: Box<dyn Fn(&mut AppState, &mut Window, &mut Context<AppState>)>,
}

/// PromptState in App.tsx.
pub struct PendingPrompt {
    pub title: SharedString,
    pub message: Option<SharedString>,
    pub default_value: String,
    pub placeholder: Option<SharedString>,
    pub confirm_label: Option<SharedString>,
    pub password: bool,
    /// The value is a file's name: its extension usually stays.
    pub file_name: bool,
    pub on_confirm: Handler<String>,
}

impl PendingPrompt {
    pub fn new(
        title: impl Into<SharedString>,
        on_confirm: impl Fn(String, &mut AppState, &mut Window, &mut Context<AppState>) + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            message: None,
            default_value: String::new(),
            placeholder: None,
            confirm_label: None,
            password: false,
            file_name: false,
            on_confirm: Box::new(on_confirm),
        }
    }
    pub fn message(mut self, m: impl Into<SharedString>) -> Self {
        self.message = Some(m.into());
        self
    }
    pub fn default_value(mut self, v: impl Into<String>) -> Self {
        self.default_value = v.into();
        self
    }
    pub fn placeholder(mut self, p: impl Into<SharedString>) -> Self {
        self.placeholder = Some(p.into());
        self
    }
    pub fn confirm_label(mut self, l: impl Into<SharedString>) -> Self {
        self.confirm_label = Some(l.into());
        self
    }
    /// The value to change is a file's name.
    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = true;
        self.default_value(name)
    }
    /// Mask the typed text, for passphrases.
    pub fn password(mut self) -> Self {
        self.password = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    Connecting,
    Connected,
    Disconnected,
    Error,
    Reconnecting,
}

impl TabStatus {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "connecting" => TabStatus::Connecting,
            "connected" => TabStatus::Connected,
            "disconnected" => TabStatus::Disconnected,
            "error" => TabStatus::Error,
            "reconnecting" => TabStatus::Reconnecting,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct TabSession {
    pub id: String,
    pub host_id: String,
    pub title: String,
    pub hostname: String,
    pub port: i64,
    pub username: String,
    pub status: TabStatus,
    pub error: Option<String>,
    /// The kind of `error`, when there is a way out of it.
    pub trouble: Option<Trouble>,
    pub logs: Vec<String>,
    pub had_connected: bool,
    /// Tabs with the same group are tiled together in split view.
    pub split_group: Option<u64>,
    pub popped_out: bool,
}

impl TabSession {
    /// A tab that is about to connect to `host`.
    pub fn connecting(id: &str, host: &Host) -> Self {
        Self {
            id: id.to_string(),
            host_id: host.id.clone(),
            title: host.name.clone(),
            hostname: host.hostname.clone(),
            port: host.port,
            username: host.username.clone(),
            status: TabStatus::Connecting,
            error: None,
            trouble: None,
            logs: vec!["Starting session...".into()],
            had_connected: false,
            split_group: None,
            popped_out: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthPromptField {
    pub prompt: String,
    pub echo: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthPromptEvent {
    pub session_id: String,
    pub host_name: String,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<AuthPromptField>,
    /// Which prompt this is, so its answer fields start empty.
    #[serde(default)]
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectPhase {
    Disconnected,
    Reconnecting,
}

#[derive(Clone, Debug)]
pub struct ReconnectInfo {
    pub attempt: u32,
    /// Milliseconds since the epoch.
    pub next_retry_at: i64,
    pub phase: ReconnectPhase,
    pub last_error: Option<String>,
}

/// What the sign-in dialog hands back; it is saved on the host.
pub enum SignIn {
    Key(String),
    Password(String),
}

pub struct KeyPicker {
    pub host: Host,
    pub focus_password: bool,
    /// The server doesn't take passwords.
    pub only_keys: bool,
    pub resolve: futures::channel::oneshot::Sender<Option<SignIn>>,
}

pub struct AppState {
    pub focus: FocusHandle,
    // Data
    pub hosts: Vec<Host>,
    pub hosts_loading: bool,
    pub groups: Vec<HostGroup>,
    pub keys: Vec<SshKeyRecord>,
    pub snippets: Vec<Snippet>,
    pub accounts: Vec<AccountRecord>,
    pub active_account: Option<AccountRecord>,
    pub sync_status: Option<api::SyncStatus>,
    pub onboarded: Option<bool>,
    // Navigation
    pub requested_nav: NavPage,
    pub nav_page: NavPage,
    pub settings_mounted: bool,
    pub viewing_terminal: bool,
    pub status_message: SharedString,
    // Sessions
    pub tabs: Vec<TabSession>,
    pub active_tab_id: Option<String>,
    pub connecting_host_id: Option<String>,
    pub closing_tabs: HashSet<String>,
    pub reconnect_attempts: HashMap<String, u32>,
    pub reconnect_timers: HashMap<String, gpui::Task<()>>,
    pub reconnect_ui: HashMap<String, ReconnectInfo>,
    pub broadcasting: bool,
    /// Width share of the first column when the grid has two columns.
    pub split_ratio: f32,
    /// Height share of the first row when the grid has two rows.
    pub split_row_ratio: f32,
    pub split_resizing: Option<crate::app::split::SplitAxis>,
    /// The pane filling the grid while it is zoomed.
    pub split_zoomed: Option<String>,
    pub split_layout: crate::app::split::SplitLayout,
    pub next_split_group: u64,
    /// Working directory each terminal's shell last reported (OSC 7).
    pub shell_cwd: HashMap<String, String>,
    /// New terminals to take to a folder once their shell is up.
    pub pending_cd: HashMap<String, String>,
    /// The next split opened on this host goes to this folder.
    pub split_cd_for_host: Option<(String, String)>,
    /// Tabs where a long command finished while you were elsewhere:
    /// true when it succeeded. Cleared when the tab is looked at.
    pub tab_attention: HashMap<String, bool>,
    /// Whether the main window had focus at its last render.
    pub window_active: bool,
    pub split_picker_open: bool,
    pub files_panel_session_id: Option<String>,
    pub snippets_open: bool,
    /// The tmux sessions popover.
    pub tmux_open: bool,
    /// The Docker and Podman containers popover.
    pub containers_open: bool,
    pub services_open: bool,
    /// Folders whose changes are uploaded as they are saved.
    pub live_folders: Vec<crate::pages::files::LiveFolder>,
    /// Open tabs that belong to a saved workspace: its id and their place.
    pub workspace_tabs: HashMap<String, (String, usize)>,
    pub(super) keeping_text: bool,
    /// Lines typed into new tabs once their shell is up (tmux attach, a
    /// container's shell or logs).
    pub pending_line: HashMap<String, String>,
    /// Terminals shared live, by tab id.
    pub live_shares: HashMap<String, crate::app::share_ui::LiveShare>,
    pub share_ui: crate::app::share_ui::ShareUi,
    pub ai_panel_session_id: Option<String>,
    pub server_panel: crate::components::server_panel::ServerPanel,
    pub tour: crate::components::tour::TourUi,
    /// Where the tab bar is scrolled to, and the tab it last went to.
    pub tab_scroll: gpui::ScrollHandle,
    pub tab_scrolled_to: Option<String>,
    pub forwards_open: bool,
    pub forward_statuses: HashMap<String, HashMap<String, PortForwardStatus>>,
    /// Server keys the user has to look at, one dialog at a time.
    pub key_mismatches: Vec<HostKeyMismatchEvent>,
    pub unknown_host_keys: Vec<HostKeyUnknownEvent>,
    pub auth_prompts: Vec<AuthPromptEvent>,
    pub connect_overlay_tab_id: Option<String>,
    pub connect_anim: Option<crate::app::connect_screen::ConnectAnim>,
    pub reconnect_tick: Option<gpui::Task<()>>,
    // Host drawer
    pub drawer_open: bool,
    pub drawer_page: Option<NavPage>,
    pub editing_host: Option<Host>,
    pub drawer_initial: Option<HostFormInitial>,
    pub default_group_id: Option<String>,
    pub host_form: Option<crate::app::host_drawer::HostDrawerForm>,
    // Dialogs
    pub pending_confirm: Option<PendingConfirm>,
    pub pending_prompt: Option<PendingPrompt>,
    /// The blanks of a snippet being filled in, and what was typed before.
    pub vars_dialog: Option<crate::app::snippet_vars::VarsDialog>,
    pub snippet_values: HashMap<String, String>,
    /// Failed tabs whose log is unfolded.
    pub failure_log_open: HashSet<String>,
    /// The tab to try again once the host being edited is saved.
    pub retry_after_edit: Option<String>,
    pub update_toast: Option<crate::app::update_toast::UpdateToast>,
    /// The tab whose machine was just sent a wake-up packet.
    pub waking: Option<String>,
    pub key_picker: Option<KeyPicker>,
    pub focus_settings_sync: bool,
    pub focus_settings_import: bool,
    pub focus_settings_ai: bool,
    pub command_palette_open: bool,
    pub batch_hosts: Option<Vec<Host>>,
    pub backup_busy: bool,
    pub context_menu: Option<OpenMenu>,
    pub probe_state: ProbeState,
    pub workspaces: crate::app::workspaces::WorkspacesState,
    pub account_panel_open: bool,
    pub account_panel: crate::components::account_switcher::AccountPanelUi,
    pub file_browser: crate::components::file_browser::FileBrowserUi,
    pub agent_panel: crate::components::agent_panel::AgentPanelUi,
    pub sync_dialogs: crate::app::sync_dialogs::SyncDialogs,
    pub pages: pages::Pages,
    pub listeners: Vec<Listen>,
    pub terminal_views: HashMap<String, gpui::Entity<crate::terminal::TerminalView>>,
}

impl AppState {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pages = pages::Pages::new(window, cx);
        let mut state = Self {
            focus: cx.focus_handle(),
            hosts: Vec::new(),
            hosts_loading: true,
            groups: Vec::new(),
            keys: Vec::new(),
            snippets: Vec::new(),
            accounts: Vec::new(),
            active_account: None,
            sync_status: None,
            onboarded: None,
            requested_nav: NavPage::Home,
            nav_page: NavPage::Home,
            settings_mounted: false,
            viewing_terminal: false,
            status_message: "Ready".into(),
            tabs: Vec::new(),
            active_tab_id: None,
            connecting_host_id: None,
            closing_tabs: HashSet::new(),
            reconnect_attempts: HashMap::new(),
            reconnect_timers: HashMap::new(),
            reconnect_ui: HashMap::new(),
            broadcasting: false,
            split_ratio: 0.5,
            split_row_ratio: 0.5,
            split_resizing: None,
            split_zoomed: None,
            split_layout: crate::app::split::stored_layout(),
            next_split_group: 0,
            shell_cwd: HashMap::new(),
            pending_cd: HashMap::new(),
            split_cd_for_host: None,
            tab_attention: HashMap::new(),
            window_active: true,
            split_picker_open: false,
            files_panel_session_id: None,
            snippets_open: false,
            tmux_open: false,
            containers_open: false,
            services_open: false,
            live_folders: Vec::new(),
            workspace_tabs: HashMap::new(),
            keeping_text: false,
            pending_line: HashMap::new(),
            live_shares: HashMap::new(),
            share_ui: Default::default(),
            ai_panel_session_id: None,
            server_panel: Default::default(),
            tour: Default::default(),
            tab_scroll: Default::default(),
            tab_scrolled_to: None,
            forwards_open: false,
            forward_statuses: HashMap::new(),
            key_mismatches: Vec::new(),
            unknown_host_keys: Vec::new(),
            auth_prompts: Vec::new(),
            connect_overlay_tab_id: None,
            connect_anim: None,
            reconnect_tick: None,
            drawer_open: false,
            drawer_page: None,
            editing_host: None,
            drawer_initial: None,
            host_form: None,
            default_group_id: None,
            pending_confirm: None,
            pending_prompt: None,
            vars_dialog: None,
            snippet_values: HashMap::new(),
            failure_log_open: Default::default(),
            retry_after_edit: None,
            update_toast: None,
            waking: None,
            key_picker: None,
            focus_settings_sync: false,
            focus_settings_import: false,
            focus_settings_ai: false,
            command_palette_open: false,
            batch_hosts: None,
            backup_busy: false,
            context_menu: None,
            probe_state: ProbeState::default(),
            workspaces: Default::default(),
            account_panel_open: false,
            account_panel: Default::default(),
            file_browser: Default::default(),
            agent_panel: Default::default(),
            sync_dialogs: Default::default(),
            pages,
            listeners: Vec::new(),
            terminal_views: HashMap::new(),
        };
        state.sync_nav();
        state.refresh_all(cx);
        state.install_listeners(cx);
        state.start_probe_timer(cx);
        state.check_update_at_start(cx);
        state.reopen_tabs_after_restart(cx);
        // App.tsx pushes the AI prefs to the voice worker on mount.
        crate::ai::sync_voice_config(cx);
        state
    }

    /// With Home turned off in Settings, anything that asks for Home lands on Hosts.
    pub fn sync_nav(&mut self) {
        self.nav_page = if !prefs::show_home() && self.requested_nav == NavPage::Home {
            NavPage::Hosts
        } else {
            self.requested_nav
        };
    }

    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        self.refresh_hosts(cx);
        self.refresh_groups(cx);
        self.refresh_keys(cx);
        self.refresh_snippets(cx);
        let core = crate::bridge::core(cx);
        self.onboarded = Some(api::accounts_onboarded(&core).unwrap_or(true));
        self.refresh_accounts(cx);
        self.refresh_sync_status(cx);
        cx.notify();
    }

    pub fn refresh_hosts(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        match api::list_hosts(&core) {
            Ok(hosts) => self.hosts = hosts,
            Err(err) => self.set_status(format!("Could not load hosts: {err}"), cx),
        }
        self.hosts_loading = false;
        self.sync_session_colors(cx);
        cx.notify();
    }

    pub fn refresh_groups(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(groups) = api::list_groups(&core) {
            self.groups = groups;
        }
        cx.notify();
    }

    pub fn refresh_keys(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(keys) = api::list_keys(&core) {
            self.keys = keys;
        }
        cx.notify();
    }

    pub fn refresh_snippets(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        if let Ok(snippets) = api::list_snippets(&core) {
            self.snippets = snippets;
        }
        cx.notify();
    }

    pub fn refresh_accounts(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        let previous = self.active_account.as_ref().map(|a| a.id.clone());
        match (api::list_accounts(&core), api::active_account(&core)) {
            (Ok(list), Ok(active)) => {
                self.accounts = list;
                self.active_account = active;
            }
            _ => {
                self.accounts = Vec::new();
                self.active_account = None;
            }
        }
        // useEffect(() => setBatchHosts(null), [activeAccount?.id])
        if self.active_account.as_ref().map(|a| a.id.clone()) != previous {
            self.batch_hosts = None;
        }
        self.load_workspaces();
        cx.notify();
    }

    pub fn refresh_sync_status(&mut self, cx: &mut Context<Self>) {
        let core = crate::bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let status = crate::bridge::run(async move { api::sync_status(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(status) = status {
                    this.set_sync_status(status, cx);
                }
            });
        })
        .detach();
    }

    pub fn set_sync_status(&mut self, status: api::SyncStatus, cx: &mut Context<Self>) {
        let was_disconnected = self
            .sync_status
            .as_ref()
            .is_some_and(|s| s.auth_disconnected);
        let now_disconnected = status.auth_disconnected;
        self.sync_status = Some(status);
        if now_disconnected && !was_disconnected {
            let label = self
                .active_account
                .as_ref()
                .map(|a| a.label.clone())
                .unwrap_or_else(|| "this profile".into());
            self.status_message =
                format!("Account on {label} was disconnected. Reconnect again.").into();
        }
        cx.notify();
    }

    pub fn set_status(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status_message = message.into();
        cx.notify();
    }

    /// handleOpenImportFromSsh
    pub fn open_import_from_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.focus_settings_import = true;
        self.navigate(NavPage::Settings, window, cx);
    }

    /// handleNavigate
    pub fn navigate(&mut self, page: NavPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.drawer_open && self.drawer_page.is_some() && Some(page) != self.drawer_page {
            self.close_drawer(cx);
        }
        if page == NavPage::Settings {
            self.settings_mounted = true;
        }
        self.requested_nav = page;
        self.sync_nav();
        crate::analytics::page_viewed(self.nav_page);
        self.viewing_terminal = false;
        self.after_view_change(cx);
        let _ = window;
        cx.notify();
    }

    /// Effects that run when the visible page or tab changes.
    pub fn after_view_change(&mut self, cx: &mut Context<Self>) {
        self.pages.home_order.clear();
        // Whatever is on screen now has been seen.
        if self.viewing_terminal {
            let mut seen = self.active_split_members();
            seen.extend(self.active_tab_id.clone());
            for id in seen {
                self.tab_attention.remove(&id);
            }
        }
        // The drawer belongs to the page it was opened on.
        if self.drawer_open
            && (self.viewing_terminal
                || (self.drawer_page.is_some() && self.drawer_page != Some(self.nav_page)))
        {
            self.close_drawer(cx);
        }
        // File browser and AI chat stay tied to the active session only.
        let keep = |current: &Option<String>, this: &Self| -> bool {
            match current {
                Some(id) => {
                    this.viewing_terminal && this.active_tab_id.as_deref() == Some(id.as_str())
                }
                None => true,
            }
        };
        if !keep(&self.files_panel_session_id, self) {
            self.files_panel_session_id = None;
        }
        if !keep(&self.ai_panel_session_id, self) {
            self.ai_panel_session_id = None;
        }
        self.maybe_probe(cx);
    }

    pub fn confirm(
        &mut self,
        confirm: Confirm,
        on_confirm: impl Fn(&mut AppState, &mut Window, &mut Context<AppState>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.pending_confirm = Some(PendingConfirm {
            confirm,
            on_confirm: Box::new(on_confirm),
        });
        self.pages.confirm_opened = true;
        self.pages.confirm_seq = self.pages.confirm_seq.wrapping_add(1);
        cx.notify();
    }

    /// Says something that has to be read.
    pub fn tell(
        &mut self,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.confirm(Confirm::note(title, message), |_, _, _| {}, cx);
    }

    /// Closes the question that is open, after doing what it asked about.
    pub fn answer_confirm(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_confirm.take() else {
            return;
        };
        if let Some(before) = self.pages.confirm_before.take() {
            window.focus(&before, cx);
        }
        if yes {
            (pending.on_confirm)(self, window, cx);
        }
        cx.notify();
    }

    pub fn prompt(&mut self, prompt: PendingPrompt, cx: &mut Context<Self>) {
        self.pending_prompt = Some(prompt);
        self.pages.prompt_opened = true;
        // A new input for every prompt, so one prompt opened from another's
        // confirm handler never shows the text typed into the first.
        self.pages.prompt_seq = self.pages.prompt_seq.wrapping_add(1);
        cx.notify();
    }

    pub fn has_tabs(&self) -> bool {
        self.tabs.iter().any(|t| !t.popped_out)
    }

    pub fn active_tab(&self) -> Option<&TabSession> {
        let id = self.active_tab_id.as_ref()?;
        self.tabs.iter().find(|t| &t.id == id)
    }
}

impl Focusable for AppState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AppState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.az().clone();
        self.window_active = window.is_window_active();
        self.sync_nav();
        let main = crate::app::main_view::render_main(self, window, cx);
        let shell: AnyElement = if self.onboarded == Some(false) {
            crate::components::first_run::render(self, window, cx)
        } else {
            crate::app::shell::render_shell(self, main, window, cx)
        };
        let overlays = crate::app::dialogs::render_dialogs(self, window, cx);
        let connecting = self.viewing_terminal
            && self
                .active_tab()
                .is_some_and(|tab| tab.status != TabStatus::Connected);
        crate::app::double_click::shows(overlays.len(), connecting);
        let menu = self.render_context_menu(window, cx);
        let tour_card = self.render_tour(window, cx);
        div()
            .id("app-root")
            .key_context("Azalea")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_toggle_palette))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_previous_tab))
            .on_action(cx.listener(Self::on_close_active_tab))
            .on_action(cx.listener(Self::on_duplicate_active_tab))
            .on_action(cx.listener(Self::on_split_pane))
            .on_action(cx.listener(Self::on_zoom_pane))
            .on_action(cx.listener(Self::on_cycle_split_layout))
            .on_action(cx.listener(Self::on_focus_pane_left))
            .on_action(cx.listener(Self::on_focus_pane_right))
            .on_action(cx.listener(Self::on_focus_pane_up))
            .on_action(cx.listener(Self::on_focus_pane_down))
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && this.account_panel_open {
                    this.acct_close(cx);
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key == "escape" && this.context_menu.is_some() {
                    this.close_menu(cx);
                    cx.stop_propagation();
                    return;
                }
                // Drawer.tsx closes on Escape from anywhere in the window.
                if ev.keystroke.key == "escape" && this.show_host_drawer() {
                    this.close_drawer(cx);
                }
            }))
            .size_full()
            .relative()
            .font_family("Inter")
            .text_color(t.text)
            .bg(t.bg_base)
            .child(crate::app::double_click::guard())
            .child(tour::mark(tour::Mark::App))
            .child(shell)
            .children(self.render_update_toast(cx))
            .children(overlays)
            .children(menu)
            .children(tour_card)
    }
}
