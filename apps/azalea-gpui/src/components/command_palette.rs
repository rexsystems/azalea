//! CommandPalette.tsx: the Ctrl+/ command menu.

use gpui::Focusable;
use gpui::{div, prelude::*, px, AnyElement, Context, ElementId, Entity, IntoElement, Window};
use gpui_component::input::InputState;

use crate::api::AccountKind;
use crate::app::AppState;
use crate::components::server_panel::ServerTab;
use crate::pages::NavPage;
use crate::theme::{rgba8, ActiveAz};
use crate::ui::field::{bare_input, focus, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::scroll::{vscroll, vscroll_handle};
use crate::ui::style::{r, Tw};

#[derive(Clone, PartialEq, Debug)]
pub enum PaletteAction {
    NavHome,
    NavHosts,
    NavLogs,
    NavFiles,
    NavKeys,
    NavSnippets,
    NavSettings,
    NewHost,
    NewGroup,
    LocalTerminal,
    SplitPane,
    Unsplit,
    ShellIntegration,
    CycleLayout,
    Recordings,
    SignIn,
    Tour,
    Server(ServerTab),
    Host(String),
    Workspace(String),
    Key(String),
}

#[derive(Clone)]
struct Item {
    id: PaletteAction,
    label: String,
    description: Option<String>,
    group: &'static str,
    icon: IconName,
    keywords: String,
}

fn item(
    id: PaletteAction,
    label: impl Into<String>,
    description: impl Into<String>,
    group: &'static str,
    icon: IconName,
    keywords: impl Into<String>,
) -> Item {
    Item {
        id,
        label: label.into(),
        description: Some(description.into()),
        group,
        icon,
        keywords: keywords.into(),
    }
}

fn matches(item: &Item, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {} {}",
        item.label,
        item.description.as_deref().unwrap_or(""),
        item.keywords,
        item.group
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|part| hay.contains(part))
}

#[derive(Default)]
pub struct PaletteUi {
    input: Option<Entity<InputState>>,
    /// What had focus before the palette opened, given back when it closes.
    pub(crate) return_focus: Option<gpui::FocusHandle>,
    active_index: usize,
    last_query: String,
    scroll_to_active: bool,
}

impl AppState {
    fn palette_items(&self) -> Vec<Item> {
        let mut nav = vec![
            item(
                PaletteAction::NavHome,
                "Home",
                "Home screen",
                "Navigate",
                IconName::Home,
                "dashboard start",
            ),
            item(
                PaletteAction::NavHosts,
                "Hosts",
                "SSH hosts list",
                "Navigate",
                IconName::Server,
                "servers ssh",
            ),
            item(
                PaletteAction::NavFiles,
                "Files",
                "Two-pane file manager: this computer and your servers",
                "Navigate",
                IconName::Folder,
                "sftp files transfer upload download winscp filezilla copy",
            ),
            item(
                PaletteAction::NavLogs,
                "Logs",
                "Connections, commands and file changes",
                "Navigate",
                IconName::Clock,
                "history activity audit last connection commands",
            ),
            item(
                PaletteAction::NavKeys,
                "Keychain",
                "SSH keys on this device",
                "Navigate",
                IconName::KeyRound,
                "keys ssh identity",
            ),
            item(
                PaletteAction::NavSnippets,
                "Snippets",
                "Saved commands",
                "Navigate",
                IconName::FileCode,
                "commands saved shell",
            ),
            item(
                PaletteAction::NavSettings,
                "Settings",
                "Theme, sync, AI, backup",
                "Navigate",
                IconName::Settings,
                "preferences account",
            ),
        ];
        if !crate::prefs::show_home() {
            nav.retain(|i| i.id != PaletteAction::NavHome);
        }

        let signed_in = self.sync_status.as_ref().is_some_and(|s| s.logged_in);
        let kind = self.active_account.as_ref().map(|a| a.kind.clone());
        let can_sign_in = !signed_in
            && matches!(
                kind,
                Some(
                    AccountKind::Selfhost
                        | AccountKind::Gdrive
                        | AccountKind::Onedrive
                        | AccountKind::Dropbox
                )
            );
        let selfhost = matches!(kind, Some(AccountKind::Selfhost));

        let mut actions = vec![
            item(
                PaletteAction::NewHost,
                "New host",
                "Add an SSH server",
                "Actions",
                IconName::Plus,
                "add create server",
            ),
            item(
                PaletteAction::NewGroup,
                "New group",
                "Organize hosts",
                "Actions",
                IconName::Folder,
                "folder organize",
            ),
            item(
                PaletteAction::LocalTerminal,
                "Local terminal",
                "Open a shell on this machine",
                "Actions",
                IconName::SquareTerminal,
                "shell pty local",
            ),
            item(
                PaletteAction::Recordings,
                "Session recordings",
                "Play back recorded sessions",
                "Actions",
                IconName::Play,
                "record replay asciicast cast playback",
            ),
        ];
        actions.push(item(
            PaletteAction::Tour,
            "Show me around",
            "Points at what is on this page",
            "Actions",
            IconName::HelpCircle,
            "tour help start guide tutorial learn",
        ));
        if let Some(name) = self.server_name() {
            for tab in self.server_tabs() {
                let (label, about, icon, words) = tab.in_palette();
                actions.push(item(
                    PaletteAction::Server(tab),
                    label,
                    format!("{about} · {name}"),
                    "This server",
                    icon,
                    words,
                ));
            }
        }
        if self.active_tab().is_some() {
            let panes = self.active_split_members().len();
            if panes < crate::app::split::MAX_SPLIT_PANES {
                actions.push(item(
                    PaletteAction::SplitPane,
                    if panes >= 2 {
                        "Add terminal to split"
                    } else {
                        "Split view"
                    },
                    "Tile another terminal beside this one · Alt+Shift+D",
                    "Actions",
                    IconName::Columns2,
                    "split pane grid tile side by side",
                ));
            }
            actions.push(item(
                PaletteAction::ShellIntegration,
                "Install shell integration here",
                "Folder tracking, prompt marks, exit status, finished-command alerts",
                "Actions",
                IconName::SquareTerminal,
                "shell integration osc 7 133 prompt cwd folder notify bash zsh fish",
            ));
            if panes >= 2 {
                let layout = self.split_layout;
                actions.push(item(
                    PaletteAction::CycleLayout,
                    "Change split layout",
                    match layout.next() {
                        crate::app::split::SplitLayout::Grid => "Next: Grid · Alt+Shift+L",
                        crate::app::split::SplitLayout::Columns => "Next: Columns · Alt+Shift+L",
                        crate::app::split::SplitLayout::Rows => "Next: Rows · Alt+Shift+L",
                        crate::app::split::SplitLayout::Main => "Next: Main + stack · Alt+Shift+L",
                    },
                    "Actions",
                    IconName::Columns2,
                    "split layout grid columns rows main stack arrange",
                ));
                actions.push(item(
                    PaletteAction::Unsplit,
                    "Unsplit",
                    "Back to one terminal; every tab stays open",
                    "Actions",
                    IconName::Square,
                    "split pane grid merge close",
                ));
            }
        }
        if can_sign_in {
            actions.push(item(
                PaletteAction::SignIn,
                if selfhost {
                    "Connect self-hosted account"
                } else {
                    "Sign in with browser"
                },
                if selfhost {
                    "Email and password for your sync server"
                } else {
                    "Open the browser to reconnect personal cloud sync"
                },
                "Actions",
                IconName::Settings,
                "login sync account connect browser",
            ));
        }

        let workspaces = self.workspaces.items.iter().map(|w| {
            item(
                PaletteAction::Workspace(w.id.clone()),
                w.name.clone(),
                format!("Open {} saved tabs", w.tabs.len()),
                "Workspaces",
                IconName::Folder,
                "workspace sessions tabs split",
            )
        });
        let hosts = self.hosts.iter().map(|h| {
            let port = if h.port != 22 {
                format!(":{}", h.port)
            } else {
                String::new()
            };
            item(
                PaletteAction::Host(h.id.clone()),
                h.name.clone(),
                format!("{}@{}{}", h.username, h.hostname, port),
                "Hosts",
                IconName::Server,
                format!(
                    "{} {} {}",
                    h.hostname,
                    h.username,
                    h.os_id.clone().unwrap_or_default()
                ),
            )
        });
        let keys = self.keys.iter().map(|k| {
            item(
                PaletteAction::Key(k.id.clone()),
                k.name.clone(),
                k.key_type.clone(),
                "Keys",
                IconName::KeyRound,
                format!("{} {}", k.fingerprint, k.key_type),
            )
        });
        nav.into_iter()
            .chain(actions)
            .chain(workspaces)
            .chain(hosts)
            .chain(keys)
            .collect()
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command_palette_open = false;
        // The search box goes away with the palette. If it still holds focus,
        // hand focus back to the app root so window shortcuts keep working
        // (the web falls back to <body>).
        let input_focused = self
            .pages
            .palette
            .input
            .as_ref()
            .map(|i| i.read(cx).focus_handle(cx).is_focused(window))
            .unwrap_or(false);
        let previous = self.pages.palette.return_focus.take();
        if input_focused {
            // Give focus back to what had it before the palette opened (the
            // terminal, a field), like the web returning focus to the element
            // that opened a dialog; the app root when that is gone.
            match previous {
                Some(handle) => window.focus(&handle, cx),
                None => window.focus(&self.focus, cx),
            }
        }
        cx.notify();
    }

    /// handleCommandPaletteAction
    pub fn handle_palette_action(
        &mut self,
        id: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            PaletteAction::NavHome => self.navigate(NavPage::Home, window, cx),
            PaletteAction::NavHosts => self.navigate(NavPage::Hosts, window, cx),
            PaletteAction::NavLogs => self.navigate(NavPage::Logs, window, cx),
            PaletteAction::NavFiles => {
                let sid = self.active_tab_id.clone();
                let sid = sid.filter(|s| !crate::api::is_local_session(s));
                self.open_files_for(sid, None, window, cx)
            }
            PaletteAction::NavKeys => self.navigate(NavPage::Keys, window, cx),
            PaletteAction::NavSnippets => self.navigate(NavPage::Snippets, window, cx),
            PaletteAction::NavSettings => self.navigate(NavPage::Settings, window, cx),
            PaletteAction::NewHost => {
                self.navigate(NavPage::Hosts, window, cx);
                self.open_add_drawer(None, None, cx);
            }
            PaletteAction::NewGroup => {
                self.navigate(NavPage::Hosts, window, cx);
                self.add_group(cx);
            }
            PaletteAction::LocalTerminal => {
                self.open_local_terminal(cx);
            }
            PaletteAction::SplitPane => {
                self.viewing_terminal = true;
                self.after_view_change(cx);
                self.split_active_tab(cx);
            }
            PaletteAction::Unsplit => self.unsplit_active(cx),
            PaletteAction::CycleLayout => self.set_split_layout(self.split_layout.next(), cx),
            PaletteAction::ShellIntegration => {
                self.viewing_terminal = true;
                self.after_view_change(cx);
                self.type_shell_integration_installer(cx);
            }
            PaletteAction::Recordings => self.open_recordings(cx),
            PaletteAction::Tour => self.tour_start(window, cx),
            PaletteAction::Server(tab) => {
                self.viewing_terminal = true;
                self.after_view_change(cx);
                self.open_server_panel(tab, cx);
            }
            PaletteAction::SignIn => self.handle_sign_in_for_sync(cx),
            PaletteAction::Host(id) => {
                if let Some(host) = self.hosts.iter().find(|h| h.id == id).cloned() {
                    self.connect_host(host, cx);
                }
            }
            PaletteAction::Workspace(id) => {
                if let Some(w) = self.workspaces.items.iter().find(|w| w.id == id).cloned() {
                    self.open_workspace(w, cx);
                }
            }
            PaletteAction::Key(_) => self.navigate(NavPage::Keys, window, cx),
        }
    }
}

pub fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> Option<AnyElement> {
    if !state.command_palette_open {
        return None;
    }
    let t = cx.az().clone();
    let input = state
        .pages
        .palette
        .input
        .get_or_insert_with(|| {
            cx.new(|cx| {
                InputState::new(window, cx).placeholder("Search hosts, workspaces, keys, actions…")
            })
        })
        .clone();
    if std::mem::take(&mut state.pages.palette_opened) {
        set_value(&input, "", window, cx);
        state.pages.palette.active_index = 0;
        state.pages.palette.last_query.clear();
        focus(&input, window, cx);
    }
    let query = value(&input, cx);
    if query != state.pages.palette.last_query {
        state.pages.palette.last_query = query.clone();
        state.pages.palette.active_index = 0;
    }
    let trimmed = query.trim().to_string();
    let flat: Vec<Item> = state
        .palette_items()
        .into_iter()
        .filter(|i| matches(i, &trimmed))
        .collect();
    let active_index = state.pages.palette.active_index;

    // Group in first-seen order.
    let mut order: Vec<&'static str> = Vec::new();
    for i in &flat {
        if !order.contains(&i.group) {
            order.push(i.group);
        }
    }

    let handle = vscroll_handle("palette-list", window, cx);
    let mut list = div().id("palette-list-inner").flex().flex_col().p_2();
    let mut child_ix = 0usize;
    let mut active_child = None;
    if flat.is_empty() {
        list = list.child(
            div()
                .px_3()
                .py_10()
                .text_center()
                .text_sm_tw()
                .text_color(t.text_muted)
                .child(format!("No results for “{trimmed}”")),
        );
    } else {
        let mut running = 0usize;
        for (gi, group) in order.iter().enumerate() {
            list = list.child(
                div()
                    .px(r(0.625))
                    .py(r(0.375))
                    .text_size(crate::ui::spx(10.))
                    .line_height(px(15.))
                    .semibold()
                    .text_color(t.text_muted)
                    .child(*group),
            );
            child_ix += 1;
            let items: Vec<&Item> = flat.iter().filter(|i| i.group == *group).collect();
            let last_group = gi + 1 == order.len();
            for (ii, it) in items.iter().enumerate() {
                let index = running;
                running += 1;
                let active = index == active_index;
                if active {
                    active_child = Some(child_ix);
                }
                child_ix += 1;
                let action = it.id.clone();
                let mut row = div()
                    .id(ElementId::Name(format!("palette-item-{index}").into()))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded_xl_tw()
                    .px(r(0.625))
                    .py_2()
                    .cursor_pointer()
                    .text_color(t.text)
                    .when(active, |d| d.bg(t.nav_active))
                    // `space-y-0.5` between rows, `mb-2` after each group.
                    .when(ii + 1 < items.len(), |d| d.mb(r(0.125)))
                    .when(ii + 1 == items.len() && !last_group, |d| d.mb_2())
                    .when(ii + 1 == items.len() && last_group, |d| d.mb_2())
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered && this.pages.palette.active_index != index {
                            this.pages.palette.active_index = index;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.handle_palette_action(action.clone(), window, cx);
                        this.close_palette(window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size_8()
                            .rounded_lg_tw()
                            .bg(if active { t.accent_muted } else { t.bg_card })
                            .text_color(if active { t.accent } else { t.text_muted })
                            .child(icon(it.icon).size(16.)),
                    );
                let mut text = div().min_w_0().flex_1().child(
                    div()
                        .truncate()
                        .text_sm_tw()
                        .medium()
                        .child(it.label.clone()),
                );
                if let Some(desc) = &it.description {
                    text = text.child(
                        div()
                            .truncate()
                            .text_size(crate::ui::spx(11.))
                            .line_height(px(11. * 1.5))
                            .text_color(t.text_muted)
                            .child(desc.clone()),
                    );
                }
                row = row.child(text);
                list = list.child(row);
            }
        }
    }
    if std::mem::take(&mut state.pages.palette.scroll_to_active) {
        if let Some(ix) = active_child {
            handle.scroll_to_item(ix);
        }
    }

    let n = flat.len();
    let flat_ids: Vec<PaletteAction> = flat.iter().map(|i| i.id.clone()).collect();
    let viewport = window.viewport_size();
    let sm = viewport.width >= px(640.);
    let max_h = px(512.).min(viewport.height * 0.7);

    let panel = div()
        .id("command-palette")
        .occlude()
        .flex()
        .flex_col()
        .w_full()
        .max_w(r(36.))
        .max_h(max_h)
        .overflow_hidden()
        .rounded_2xl_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_panel)
        .shadow(crate::ui::shadow_2xl(rgba8(0, 0, 0, 0.25)))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .capture_key_down(
            cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.close_palette(window, cx);
                    }
                    "down" => {
                        cx.stop_propagation();
                        let p = &mut this.pages.palette;
                        p.active_index = if n == 0 { 0 } else { (p.active_index + 1) % n };
                        p.scroll_to_active = true;
                        cx.notify();
                    }
                    "up" => {
                        cx.stop_propagation();
                        let p = &mut this.pages.palette;
                        p.active_index = if n == 0 {
                            0
                        } else {
                            (p.active_index + n - 1) % n
                        };
                        p.scroll_to_active = true;
                        cx.notify();
                    }
                    "enter" => {
                        cx.stop_propagation();
                        if let Some(id) = flat_ids.get(this.pages.palette.active_index).cloned() {
                            this.handle_palette_action(id, window, cx);
                            this.close_palette(window, cx);
                        }
                    }
                    _ => {}
                }
            }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(t.border_subtle)
                .px_4()
                .py_3()
                .child(
                    div()
                        .text_color(t.text_muted)
                        .child(icon(IconName::Search).size(18.)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .h(r(1.25))
                        .flex()
                        .items_center()
                        .text_sm_tw()
                        .text_color(t.text)
                        .child(bare_input(&input, false).text_sm_tw()),
                )
                .when(sm, |d| {
                    d.child(
                        div()
                            .rounded_md_tw()
                            .border_1()
                            .border_color(t.border_subtle)
                            .px(r(0.375))
                            .py(r(0.125))
                            .text_size(crate::ui::spx(10.))
                            .line_height(px(15.))
                            .medium()
                            .text_color(t.text_muted)
                            .child("Esc"),
                    )
                }),
        )
        .child(vscroll("palette-list", list, window, cx).min_h_0().flex_1())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(t.border_subtle)
                .px_4()
                .py_2()
                .text_size(crate::ui::spx(10.))
                .line_height(px(15.))
                .text_color(t.text_muted)
                .child("↑↓ navigate · Enter open")
                .child("Ctrl+/"),
        );

    let top = viewport.height * if sm { 0.14 } else { 0.12 };
    Some(
        gpui::deferred(crate::ui::motion::dialog_in(
            "command-palette-in",
            top,
            div()
                .id("command-palette-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_start()
                .justify_center()
                .px_4()
                .pt(top)
                .bg(rgba8(0, 0, 0, 0.55))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                )
                .child(panel),
        ))
        .with_priority(3)
        .into_any_element(),
    )
}
