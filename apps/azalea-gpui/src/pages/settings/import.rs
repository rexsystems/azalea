//! ImportSection.tsx and SshConfigExportSection.tsx: the Import tab.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{div, prelude::*, AnyElement, Context, Entity, IntoElement, SharedString, Task, Window};
use gpui_component::input::InputState;

use crate::api::{
    self, ClientHost, ClientKind, SshConfigExportStatus, SshDirHostCandidate, SshDirScanResult,
};
use crate::app::AppState;
use crate::bridge;
use crate::theme::ActiveAz;
use crate::ui::controls::{button, checkbox, setting_toggle};
use crate::ui::field::{bare_input, input_slot, password_state, set_value, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};

const LIST_PAGE: usize = 8;
const EXPORT_REFRESH: Duration = Duration::from_millis(5000);

#[derive(Default)]
pub struct ImportUi {
    /// The section mounts the first time the Import tab opens and stays mounted.
    visited: bool,
    scanning: bool,
    importing: bool,
    scan: Option<SshDirScanResult>,
    selected_keys: HashSet<String>,
    selected_hosts: HashSet<String>,
    passphrase: Option<Entity<InputState>>,
    error: Option<String>,
    notice: Option<String>,
    keys_visible: usize,
    hosts_visible: usize,
    scan_seq: u64,
    /// An import's result notice outlives the rescan that follows it.
    pending_notice_keep: bool,
    /// Sessions of PuTTY, WinSCP and the like. None until the first scan.
    clients: Option<Vec<ClientHost>>,
    clients_selected: HashSet<String>,
    clients_scanning: bool,
    clients_importing: bool,
    clients_visible: usize,
    clients_message: Option<(bool, String)>,
    // Use these hosts in VS Code.
    export: Option<SshConfigExportStatus>,
    export_saving: bool,
    export_error: Option<String>,
    export_poll: Option<Task<()>>,
}

fn host_key(h: &SshDirHostCandidate) -> String {
    format!("{}|{}|{}|{}", h.name, h.hostname, h.port, h.username)
}

fn clean_error(err: impl ToString) -> String {
    let s = err.to_string();
    s.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or(s)
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

impl AppState {
    /// Called when the Import tab is shown; the first time it mounts the section.
    pub(super) fn import_section_shown(&mut self, cx: &mut Context<Self>) {
        self.import_scan_once(cx);
        self.import_start_export_poll(cx);
    }

    /// Looks for hosts to import, the first time anything asks: the Import
    /// tab, or the home page while there are no hosts yet.
    pub(crate) fn import_scan_once(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        if ui.visited {
            return;
        }
        ui.visited = true;
        ui.keys_visible = LIST_PAGE;
        ui.hosts_visible = LIST_PAGE;
        self.import_run_scan(cx);
        self.import_scan_clients(cx);
    }

    fn import_scan_clients(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        if ui.clients_scanning {
            return;
        }
        ui.clients_scanning = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::scan_ssh_clients(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.import;
                ui.clients_scanning = false;
                match result {
                    Ok(hosts) => {
                        ui.clients_visible = LIST_PAGE;
                        ui.clients_selected = hosts
                            .iter()
                            .filter(|h| !h.already_imported)
                            .map(|h| h.id())
                            .collect();
                        ui.clients = Some(hosts);
                    }
                    Err(err) => ui.clients_message = Some((true, clean_error(err))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_selected_clients(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        if ui.clients_importing || ui.clients_selected.is_empty() {
            return;
        }
        ui.clients_importing = true;
        ui.clients_message = None;
        cx.notify();
        let ids: Vec<String> = ui.clients_selected.iter().cloned().collect();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result =
                bridge::run(async move { api::import_ssh_clients(&core, ids).await }).await;
            let _ = this.update(cx, |this, cx| {
                let message = match result {
                    Ok(r) => {
                        this.refresh_hosts(cx);
                        this.refresh_groups(cx);
                        this.refresh_keys(cx);
                        this.import_scan_clients(cx);
                        (false, clients_summary(&r))
                    }
                    Err(err) => (true, clean_error(err)),
                };
                this.set_status(message.1.clone(), cx);
                let ui = &mut this.pages.settings.import;
                ui.clients_importing = false;
                ui.clients_message = Some(message);
                cx.notify();
            });
        })
        .detach();
    }

    /// What the scans found and isn't saved yet: ("PuTTY", 12), …
    pub(crate) fn import_found(&self) -> Vec<(String, usize)> {
        let ui = &self.pages.settings.import;
        let mut out: Vec<(String, usize)> = Vec::new();
        let config = ui
            .scan
            .iter()
            .flat_map(|s| &s.hosts)
            .filter(|h| !h.already_imported)
            .count();
        if config > 0 {
            out.push(("SSH config".into(), config));
        }
        for h in ui.clients.iter().flatten().filter(|h| !h.already_imported) {
            match out.iter_mut().find(|(name, _)| *name == h.source) {
                Some((_, n)) => *n += 1,
                None => out.push((h.source.clone(), 1)),
            }
        }
        out
    }

    pub(crate) fn import_scan_running(&self) -> bool {
        let ui = &self.pages.settings.import;
        ui.scanning || ui.clients_scanning || ui.importing || ui.clients_importing
    }

    /// The home page's one button: every host the scans found.
    pub(crate) fn import_everything_found(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        if ui.importing || ui.clients_importing {
            return;
        }
        let hosts: Vec<SshDirHostCandidate> = ui
            .scan
            .iter()
            .flat_map(|s| &s.hosts)
            .filter(|h| !h.already_imported)
            .cloned()
            .collect();
        let ids: Vec<String> = ui
            .clients
            .iter()
            .flatten()
            .filter(|h| !h.already_imported)
            .map(|h| h.id())
            .collect();
        ui.importing = true;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move {
                let mut total = 0;
                let mut failed = Vec::new();
                if !hosts.is_empty() {
                    let r = api::import_ssh_dir(&core, Vec::new(), hosts, None)?;
                    total += r.hosts_imported;
                    failed.extend(r.keys_failed);
                }
                if !ids.is_empty() {
                    let r = api::import_ssh_clients(&core, ids).await?;
                    total += r.hosts_imported;
                    failed.extend(r.keys_failed);
                }
                Ok::<_, String>((total, failed))
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.pages.settings.import.importing = false;
                match result {
                    Ok((total, failed)) => {
                        this.refresh_hosts(cx);
                        this.refresh_groups(cx);
                        this.refresh_keys(cx);
                        this.import_run_scan(cx);
                        this.import_scan_clients(cx);
                        let mut text = format!("Imported {}", plural(total, "host", "hosts"));
                        if !failed.is_empty() {
                            text.push_str(&format!(
                                ". {} still to add in Keychain",
                                plural(failed.len(), "key", "keys")
                            ));
                        }
                        this.set_status(text, cx);
                    }
                    Err(err) => this.set_status(clean_error(err), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_start_export_poll(&mut self, cx: &mut Context<Self>) {
        if self.pages.settings.import.export_poll.is_some() {
            return;
        }
        self.import_load_export(cx);
        self.pages.settings.import.export_poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(EXPORT_REFRESH).await;
            if this
                .update(cx, |this, cx| this.import_load_export(cx))
                .is_err()
            {
                break;
            }
        }));
    }

    pub(super) fn import_stop_export_poll(&mut self) {
        self.pages.settings.import.export_poll = None;
    }

    fn import_load_export(&mut self, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        self.pages.settings.import.export = Some(api::ssh_config_export_status(&core));
        cx.notify();
    }

    fn import_set_export(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        ui.export_saving = true;
        ui.export_error = None;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result =
                bridge::run(async move { api::ssh_config_export_set(&core, enabled).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.import;
                match result {
                    Ok(status) => ui.export = Some(status),
                    Err(err) => ui.export_error = Some(clean_error(err)),
                }
                ui.export_saving = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn import_run_scan(&mut self, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        ui.scanning = true;
        ui.error = None;
        ui.notice = None;
        ui.scan_seq += 1;
        let seq = ui.scan_seq;
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::scan_ssh_dir(&core).await }).await;
            let _ = this.update(cx, |this, cx| {
                let ui = &mut this.pages.settings.import;
                if ui.scan_seq != seq {
                    return;
                }
                match result {
                    Ok(result) => {
                        ui.keys_visible = LIST_PAGE;
                        ui.hosts_visible = LIST_PAGE;
                        ui.selected_keys = result
                            .keys
                            .iter()
                            .filter(|k| !k.already_imported)
                            .map(|k| k.path.clone())
                            .collect();
                        ui.selected_hosts = result
                            .hosts
                            .iter()
                            .filter(|h| !h.already_imported)
                            .map(host_key)
                            .collect();
                        let keep = std::mem::take(&mut ui.pending_notice_keep);
                        if keep {
                        } else if !result.exists {
                            ui.notice = Some(format!("No .ssh folder at {}", result.ssh_dir));
                        } else if result.keys.is_empty() && result.hosts.is_empty() {
                            ui.notice = Some(format!(
                                "Scanned {}. No private keys or Host entries found.",
                                result.ssh_dir
                            ));
                        }
                        ui.scan = Some(result);
                    }
                    Err(err) => {
                        ui.pending_notice_keep = false;
                        ui.error = Some(clean_error(err));
                        ui.scan = None;
                    }
                }
                ui.scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn import_run_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = &mut self.pages.settings.import;
        let Some(scan) = ui.scan.as_ref() else { return };
        let passphrase = ui
            .passphrase
            .as_ref()
            .map(|p| value(p, cx))
            .unwrap_or_default();
        let hosts: Vec<SshDirHostCandidate> = scan
            .hosts
            .iter()
            .filter(|h| ui.selected_hosts.contains(&host_key(h)))
            .cloned()
            .collect();
        let key_paths: Vec<String> = ui.selected_keys.iter().cloned().collect();
        ui.importing = true;
        ui.error = None;
        ui.notice = None;
        cx.notify();
        let core = bridge::core(cx);
        let passphrase = if passphrase.trim().is_empty() {
            None
        } else {
            Some(passphrase)
        };
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = bridge::run(async move { api::import_ssh_dir(&core, key_paths, hosts, passphrase) }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(result) => {
                        this.refresh_hosts(cx);
                        this.refresh_groups(cx);
                        this.refresh_keys(cx);
                        this.import_run_scan(cx);
                        let fail_note = if result.keys_failed.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " Failed: {}{}",
                                result.keys_failed.iter().take(3).cloned().collect::<Vec<_>>().join("; "),
                                if result.keys_failed.len() > 3 { "…" } else { "" }
                            )
                        };
                        let ui = &mut this.pages.settings.import;
                        // The rescan clears the notice when it starts, so set it after.
                        ui.notice = Some(format!(
                            "Imported {} key(s), {} host(s). Skipped {} key(s), {} host(s).{fail_note}",
                            result.keys_imported, result.hosts_imported, result.keys_skipped, result.hosts_skipped
                        ));
                        ui.pending_notice_keep = true;
                        if let Some(p) = ui.passphrase.clone() {
                            let _ = window_handle.update(cx, |_, window, cx| set_value(&p, "", window, cx));
                        }
                    }
                    Err(err) => this.pages.settings.import.error = Some(clean_error(err)),
                }
                this.pages.settings.import.importing = false;
                cx.notify();
            });
        })
        .detach();
    }
}

fn clients_summary(r: &api::ClientImportResult) -> String {
    let mut parts = vec![plural(r.hosts_imported, "host", "hosts")];
    if r.groups_imported > 0 {
        parts.push(plural(r.groups_imported, "group", "groups"));
    }
    if r.keys_imported > 0 {
        parts.push(plural(r.keys_imported, "key", "keys"));
    }
    let mut text = format!("Imported {}.", parts.join(", "));
    if r.hosts_skipped > 0 {
        text.push_str(&format!(" {} already saved.", r.hosts_skipped));
    }
    if !r.keys_failed.is_empty() {
        text.push_str(&format!(
            " Keys not imported: {}{}",
            r.keys_failed
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; "),
            if r.keys_failed.len() > 3 { "…" } else { "" }
        ));
    }
    text
}

/// Sessions of other SSH clients on this computer.
fn clients_section(state: &AppState, cx: &mut Context<AppState>) -> AnyElement {
    let t = cx.az().clone();
    let ui = &state.pages.settings.import;
    let busy = ui.clients_scanning || ui.clients_importing || state.backup_busy;
    let mut out = div()
        .flex()
        .flex_col()
        .gap_3()
        .border_t_1()
        .border_color(t.border_subtle)
        .pt(r(1.25))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_sm_tw()
                                .medium()
                                .text_color(t.text)
                                .child("PuTTY, WinSCP and MobaXterm"),
                        )
                        .child(div().mt_1().text_xs_tw().text_color(t.text_muted).child(
                            "Their sessions on this computer, with folders and key files. Saved passwords stay behind: those programs keep them scrambled.",
                        )),
                )
                .child(
                    button("settings-import-clients-rescan")
                        .secondary()
                        .disabled(busy)
                        .child(if ui.clients_scanning {
                            icon(IconName::Loader2).size(14.).spin().into_any_element()
                        } else {
                            icon(IconName::Folder).size(14.).into_any_element()
                        })
                        .label("Rescan")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.settings.import.clients_message = None;
                            this.import_scan_clients(cx)
                        })),
                ),
        );
    let hosts = ui.clients.as_deref().unwrap_or_default();
    if hosts.is_empty() {
        if ui.clients.is_some() {
            out = out.child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("None found here. For Termius, or sessions from another computer, use Import file below."),
            );
        }
    } else {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(r(0.125))
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .py_2()
            .pl_2()
            .pr(r(0.375));
        for (i, h) in hosts.iter().take(ui.clients_visible).enumerate() {
            let id = h.id();
            let label = format!(
                "{}{}",
                h.name,
                if h.already_imported {
                    " (already imported)"
                } else {
                    ""
                }
            );
            let address = match h.kind {
                ClientKind::Serial => format!("{} at {} baud", h.hostname, h.port),
                _ if h.username.is_empty() => format!("{}:{}", h.hostname, h.port),
                _ => format!("{}@{}:{}", h.username, h.hostname, h.port),
            };
            let desc = [
                Some(h.source.clone()),
                h.group.clone(),
                Some(address),
                (h.kind == ClientKind::Telnet).then(|| "Telnet".to_string()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let view = cx.entity();
            let hover = t.bg_card_hover;
            list = list.child(
                checkbox(
                    ("settings-import-client", i),
                    label,
                    ui.clients_selected.contains(&id),
                )
                .description(desc)
                .disabled(h.already_imported || busy)
                .styled(move |d| {
                    d.rounded_lg_tw()
                        .px_2()
                        .py(r(0.375))
                        .hover(move |s| s.bg(hover))
                })
                .on_change(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        let set = &mut this.pages.settings.import.clients_selected;
                        if !set.remove(&id) {
                            set.insert(id.clone());
                        }
                        cx.notify();
                    })
                }),
            );
        }
        let more = hosts.len().saturating_sub(ui.clients_visible);
        if more > 0 {
            list = list.child(
                button("settings-import-clients-more")
                    .ghost()
                    .label(format!("Show all ({more} more)"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pages.settings.import.clients_visible = usize::MAX;
                        cx.notify();
                    })),
            );
        }
        let count = ui.clients_selected.len();
        out = out.child(list).child(
            button("settings-import-clients")
                .w_full()
                .disabled(busy || count == 0)
                .child(if ui.clients_importing {
                    icon(IconName::Loader2).size(14.).spin().into_any_element()
                } else {
                    icon(IconName::Upload).size(14.).into_any_element()
                })
                .label(match count {
                    0 => "Import selected".to_string(),
                    n => format!("Import {}", plural(n, "host", "hosts")),
                })
                .on_click(cx.listener(|this, _, _, cx| this.import_selected_clients(cx))),
        );
    }
    if let Some((failed, text)) = ui.clients_message.clone() {
        out = out.child(
            div()
                .text_xs_tw()
                .text_color(if failed { t.danger } else { t.text_secondary })
                .child(text),
        );
    }
    out.into_any_element()
}

pub(super) fn render(
    state: &mut AppState,
    window: &mut Window,
    cx: &mut Context<AppState>,
) -> AnyElement {
    let t = cx.az().clone();
    let busy = state.backup_busy;
    let passphrase = state
        .pages
        .settings
        .import
        .passphrase
        .get_or_insert_with(|| password_state(window, cx, "Passphrase for encrypted keys"))
        .clone();
    let ui = &state.pages.settings.import;
    let disabled = busy || ui.scanning || ui.importing;
    let can_import = !ui.selected_keys.is_empty() || !ui.selected_hosts.is_empty();
    let needs_passphrase = ui.scan.as_ref().is_some_and(|s| {
        s.keys
            .iter()
            .any(|k| ui.selected_keys.contains(&k.path) && k.encrypted)
    });
    let passphrase_empty = value(&passphrase, cx).trim().is_empty();

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .child(div().text_sm_tw().medium().text_color(t.text).child("OpenSSH (~/.ssh)"))
                .child(
                    div()
                        .mt_1()
                        .text_xs_tw()
                        .text_color(t.text_muted)
                        .child("Scan private keys and Host entries from your SSH config, then import what you need."),
                ),
        )
        .child(
            button("settings-import-rescan")
                .secondary()
                .disabled(disabled)
                .child(if ui.scanning {
                    icon(IconName::Loader2).size(14.).spin().into_any_element()
                } else {
                    icon(IconName::Folder).size(14.).into_any_element()
                })
                .label("Rescan")
                .on_click(cx.listener(|this, _, _, cx| this.import_run_scan(cx))),
        );

    let mut ssh = div().flex().flex_col().gap_3().child(header);

    if ui.scanning && ui.scan.is_none() {
        ssh = ssh.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .rounded_xl_tw()
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.bg_card)
                .px_3()
                .py_3()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(icon(IconName::Loader2).size(14.).spin())
                .child("Scanning ~/.ssh…"),
        );
    }

    let list_frame = || {
        div()
            .flex()
            .flex_col()
            .gap(r(0.125))
            .rounded_xl_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .py_2()
            .pl_2()
            .pr(r(0.375))
    };
    let load_more = |id: &'static str,
                     more: usize,
                     on: Box<dyn Fn(&mut AppState)>,
                     cx: &mut Context<AppState>| {
        let hover = t.bg_card_hover;
        let mut b = div()
            .id(id)
            .mt_1()
            .w_full()
            .rounded_lg_tw()
            .px_2()
            .py_2()
            .text_xs_tw()
            .medium()
            .text_color(t.text_secondary)
            .child(format!("Load more ({more} left)"));
        if !disabled {
            b = b
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    on(this);
                    cx.notify();
                }));
        }
        b
    };

    if let Some(scan) = ui.scan.as_ref() {
        ssh = ssh.child(
            div()
                .text_px(11.)
                .text_color(t.text_muted)
                .child(scan.ssh_dir.clone()),
        );

        if !scan.keys.is_empty() {
            let mut list = list_frame();
            for (i, key) in scan.keys.iter().take(ui.keys_visible).enumerate() {
                let checked = ui.selected_keys.contains(&key.path);
                let label = format!(
                    "{}{}{}",
                    key.name,
                    if key.already_imported {
                        " (already imported)"
                    } else {
                        ""
                    },
                    if key.encrypted { " (encrypted)" } else { "" }
                );
                let desc = [key.key_type.clone(), key.fingerprint.clone()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let desc = if desc.is_empty() {
                    key.path.clone()
                } else {
                    desc
                };
                let path = key.path.clone();
                let view = cx.entity();
                let hover = t.bg_card_hover;
                list = list.child(
                    checkbox(("settings-import-key", i), label, checked)
                        .description(desc)
                        .disabled(key.already_imported || disabled)
                        .styled(move |d| {
                            d.rounded_lg_tw()
                                .px_2()
                                .py(r(0.375))
                                .hover(move |s| s.bg(hover))
                        })
                        .on_change(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                let set = &mut this.pages.settings.import.selected_keys;
                                if !set.remove(&path) {
                                    set.insert(path.clone());
                                }
                                cx.notify();
                            })
                        }),
                );
            }
            let more = scan.keys.len().saturating_sub(ui.keys_visible);
            if more > 0 {
                list = list.child(load_more(
                    "settings-import-keys-more",
                    more,
                    Box::new(|this| this.pages.settings.import.keys_visible += LIST_PAGE),
                    cx,
                ));
            }
            ssh = ssh.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs_tw()
                            .medium()
                            .text_color(t.text)
                            .child(icon(IconName::KeyRound).size(14.))
                            .child(format!("Keys ({})", scan.keys.len())),
                    )
                    .child(list),
            );
        }

        if !scan.hosts.is_empty() {
            let mut list = list_frame();
            for (i, host) in scan.hosts.iter().take(ui.hosts_visible).enumerate() {
                let key = host_key(host);
                let checked = ui.selected_hosts.contains(&key);
                let label = format!(
                    "{}{}",
                    host.name,
                    if host.already_imported {
                        " (already imported)"
                    } else {
                        ""
                    }
                );
                let desc = format!(
                    "{}@{}:{}{}{}",
                    host.username,
                    host.hostname,
                    host.port,
                    host.proxy_jump
                        .as_ref()
                        .map(|j| format!(" · via {j}"))
                        .unwrap_or_default(),
                    host.identity_file
                        .as_ref()
                        .map(|f| format!(" · {f}"))
                        .unwrap_or_default()
                );
                let view = cx.entity();
                let hover = t.bg_card_hover;
                list = list.child(
                    checkbox(("settings-import-host", i), label, checked)
                        .description(desc)
                        .disabled(host.already_imported || disabled)
                        .styled(move |d| {
                            d.rounded_lg_tw()
                                .px_2()
                                .py(r(0.375))
                                .hover(move |s| s.bg(hover))
                        })
                        .on_change(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                let set = &mut this.pages.settings.import.selected_hosts;
                                if !set.remove(&key) {
                                    set.insert(key.clone());
                                }
                                cx.notify();
                            })
                        }),
                );
            }
            let more = scan.hosts.len().saturating_sub(ui.hosts_visible);
            if more > 0 {
                list = list.child(load_more(
                    "settings-import-hosts-more",
                    more,
                    Box::new(|this| this.pages.settings.import.hosts_visible += LIST_PAGE),
                    cx,
                ));
            }
            ssh = ssh.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs_tw()
                            .medium()
                            .text_color(t.text)
                            .child(icon(IconName::Server).size(14.))
                            .child(format!("Config hosts ({})", scan.hosts.len())),
                    )
                    .child(list),
            );
        }
    }

    if needs_passphrase {
        let mut frame = div()
            .flex()
            .items_center()
            .w_full()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_base)
            .text_color(t.text)
            .text_sm_tw()
            .px_3()
            .py_2()
            .child(input_slot(bare_input(&passphrase, false)));
        if disabled {
            frame = frame.opacity(0.5);
        }
        ssh = ssh.child(frame);
    }

    ssh = ssh.child(
        button("settings-import-selected")
            .w_full()
            .disabled(disabled || !can_import || (needs_passphrase && passphrase_empty))
            .child(if ui.importing {
                icon(IconName::Loader2).size(14.).spin().into_any_element()
            } else {
                icon(IconName::Upload).size(14.).into_any_element()
            })
            .label("Import selected")
            .on_click(cx.listener(|this, _, window, cx| this.import_run_import(window, cx))),
    );

    let files = div()
        .flex()
        .flex_col()
        .gap_2()
        .border_t_1()
        .border_color(t.border_subtle)
        .pt(r(1.25))
        .child(
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text)
                .child("Azalea backup / other files"),
        )
        .child(div().text_xs_tw().text_color(t.text_muted).child(
            "An Azalea backup, an OpenSSH config, a PuTTY or WinSCP registry export (.reg), WinSCP.ini, MobaXterm sessions, or a CSV with names and addresses, like the one Termius uses.",
        ))
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    button("settings-import-file")
                        .secondary()
                        .flex_1()
                        .disabled(busy || ui.importing)
                        .icon(IconName::Upload, 16.)
                        .label("Import file")
                        .on_click(
                            cx.listener(|this, _, _, cx| this.handle_import_backup(false, cx)),
                        ),
                )
                .child(
                    button("settings-import-replace")
                        .danger()
                        .flex_1()
                        .disabled(busy || ui.importing)
                        .label("Replace & import")
                        .on_click(
                            cx.listener(|this, _, _, cx| this.handle_import_backup(true, cx)),
                        ),
                ),
        );

    let mut section = div().flex().flex_col().gap_6().child(ssh);
    if let Some(err) = ui.error.clone() {
        section = section.child(div().text_xs_tw().text_color(t.danger).child(err));
    }
    if let Some(notice) = ui.notice.clone() {
        section = section.child(
            div()
                .text_xs_tw()
                .text_color(t.text_secondary)
                .child(notice),
        );
    }

    div()
        .child(section)
        .child(div().mt_6().child(clients_section(state, cx)))
        .child(div().mt_6().child(files))
        .children(export_section(state, cx).map(|e| div().mt_6().child(e)))
        .into_any_element()
}

/// SshConfigExportSection.tsx.
fn export_section(state: &AppState, cx: &mut Context<AppState>) -> Option<AnyElement> {
    let t = cx.az().clone();
    let ui = &state.pages.settings.import;
    let Some(status) = ui.export.clone() else {
        return ui.export_error.clone().map(|err| {
            div()
                .text_xs_tw()
                .text_color(t.danger)
                .child(format!(
                    "Could not read the ssh config export setting: {err}"
                ))
                .into_any_element()
        });
    };
    let path = status.config_path.clone();
    let mut out = div()
        .flex()
        .flex_col()
        .gap_3()
        .border_t_1()
        .border_color(t.border_subtle)
        .pt(r(1.25))
        .child(
            div()
                .child(div().text_sm_tw().medium().text_color(t.text).child("Use these hosts in VS Code"))
                .child(
                    div()
                        .mt_1()
                        .text_xs_tw()
                        .line_height(r(0.75 * 1.625))
                        .text_color(t.text_muted)
                        .child(format!(
                            "VS Code Remote-SSH and the ssh command read {path}. Azalea can keep its hosts there, inside a marked block at the top of the file. Your own lines outside the block are left alone, and a copy of the original file is saved as config.azalea-backup the first time."
                        )),
                ),
        )
        .child(
            setting_toggle("settings-ssh-config-export", format!("Keep {path} in sync"), status.enabled)
                .description("Changes in Azalea show up within a few seconds. Turning this off removes the block.")
                .disabled(ui.export_saving)
                .on_change({
                    let view = cx.entity();
                    move |on, _, cx| view.update(cx, |this, cx| this.import_set_export(on, cx))
                }),
        );

    if status.enabled {
        let p = |s: String| div().child(SharedString::from(s));
        let mut first = format!(
            "{} written to {path}.",
            plural(status.exported_hosts, "host", "hosts")
        );
        if status.skipped_hosts > 0 {
            first.push_str(&format!(
                " {} left out because the address or user name has spaces, quotes or # in it.",
                plural(status.skipped_hosts, "host was", "hosts were")
            ));
        }
        let agent = match (status.agent_supported, status.agent_socket.as_ref()) {
            (true, Some(sock)) => format!(
                "Key logins go through the Azalea agent at {sock}, so private keys never leave Azalea. VS Code can use them only while Azalea is running; turn on Close to system tray in Appearance to keep it running in the background."
            ),
            _ => "On Windows the hosts are written without keys. VS Code will use the keys in your own .ssh folder, or ask for a password.".to_string(),
        };
        out = out.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .text_xs_tw()
                .line_height(r(0.75 * 1.625))
                .text_color(t.text_secondary)
                .child(p(first))
                .child(p(agent))
                .child(p("Hosts that log in with a password get no key, so VS Code asks for the password.".into())),
        );
    }

    if let Some(problem) = ui.export_error.clone().or(status.last_error.clone()) {
        out = out.child(div().text_xs_tw().text_color(t.danger).child(problem));
    }
    Some(out.into_any_element())
}
