//! App.tsx: hosts, groups and the host drawer.

use gpui::{ClipboardItem, Context};

use super::state::*;
use crate::api::{self, Host, HostGroup};
use crate::bridge;
use crate::pages::NavPage;
use crate::ui::overlay::Confirm;
use crate::util::{self, HostFormInitial, HostFormValues};

impl AppState {
    // ---------- drawer ----------

    pub fn open_add_drawer(
        &mut self,
        group_id: Option<String>,
        initial: Option<HostFormInitial>,
        cx: &mut gpui::Context<Self>,
    ) {
        self.editing_host = None;
        self.drawer_initial = initial;
        self.default_group_id = group_id;
        self.drawer_page = Some(self.nav_page);
        self.drawer_open = true;
        self.pages.drawer_opened = true;
        cx.notify();
    }

    pub fn close_drawer(&mut self, cx: &mut Context<Self>) {
        self.drawer_open = false;
        self.drawer_page = None;
        self.editing_host = None;
        self.drawer_initial = None;
        self.default_group_id = None;
        self.retry_after_edit = None;
        cx.notify();
    }

    pub fn open_edit_drawer(&mut self, host: Host, cx: &mut Context<Self>) {
        if self.drawer_open && self.editing_host.as_ref().map(|h| &h.id) == Some(&host.id) {
            self.close_drawer(cx);
            return;
        }
        self.editing_host = Some(host);
        self.drawer_initial = None;
        self.default_group_id = None;
        self.drawer_page = Some(self.nav_page);
        self.drawer_open = true;
        self.pages.drawer_opened = true;
        cx.notify();
    }

    pub fn show_host_drawer(&self) -> bool {
        self.drawer_open && !self.viewing_terminal && Some(self.nav_page) == self.drawer_page
    }

    /// handleHostSubmit
    pub fn submit_host(
        &mut self,
        values: HostFormValues,
        connect_after: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let core = bridge::core(cx);
        let password = (!values.password.is_empty()).then(|| values.password.clone());
        let mac = values.mac_address.trim().to_string();
        let mac = (!mac.is_empty()).then_some(mac);
        let host = if let Some(editing) = &self.editing_host {
            let updated = api::update_host(
                &core,
                editing.id.clone(),
                api::UpdateHostInput {
                    name: Some(values.name.clone()),
                    hostname: Some(values.hostname.clone()),
                    port: Some(values.port),
                    username: Some(values.username.clone()),
                    auth_type: Some(values.auth_type.clone()),
                    key_id: Some(values.key_id.clone()),
                    group_id: Some(values.group_id.clone()),
                    password,
                    mac_address: Some(mac),
                    options: Some(values.options.clone()),
                },
            )?;
            self.status_message = format!("Updated {}", values.name).into();
            updated
        } else {
            let created = api::create_host(
                &core,
                api::CreateHostInput {
                    name: values.name.clone(),
                    hostname: values.hostname.clone(),
                    port: values.port,
                    username: values.username.clone(),
                    auth_type: values.auth_type.clone(),
                    key_id: values.key_id.clone(),
                    group_id: values.group_id.clone(),
                    password,
                    mac_address: mac,
                    options: Some(values.options.clone()),
                },
            )?;
            self.status_message = format!("Added {}", values.name).into();
            created
        };
        self.refresh_hosts(cx);
        if let Some(failed) = self.retry_after_edit.take() {
            self.select_tab(&failed, cx);
            self.restart_session(&failed, cx);
        } else if connect_after {
            self.connect_host(host, cx);
        }
        Ok(())
    }

    // ---------- hosts ----------

    pub fn request_delete_host(&mut self, host: Host, cx: &mut Context<Self>) {
        let message = format!("\"{}\" will be removed permanently.", host.name);
        self.confirm(
            Confirm::new("Delete host?", message)
                .confirm_label("Delete")
                .danger(),
            move |this, _, cx| {
                let core = bridge::core(cx);
                let _ = api::delete_host(&core, host.id.clone());
                this.refresh_hosts(cx);
                this.set_status(format!("Deleted {}", host.name), cx);
                if this.editing_host.as_ref().map(|h| &h.id) == Some(&host.id) {
                    this.close_drawer(cx);
                }
            },
            cx,
        );
    }

    pub fn request_delete_hosts(&mut self, targets: Vec<Host>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        if targets.len() == 1 {
            self.request_delete_host(targets[0].clone(), cx);
            return;
        }
        let title = format!("Delete {} hosts?", targets.len());
        self.confirm(
            Confirm::new(title, "Selected hosts will be removed permanently.")
                .confirm_label("Delete")
                .danger(),
            move |this, _, cx| {
                let core = bridge::core(cx);
                for h in &targets {
                    let _ = api::delete_host(&core, h.id.clone());
                }
                this.refresh_hosts(cx);
                this.set_status(format!("Deleted {} hosts", targets.len()), cx);
                if let Some(editing) = &this.editing_host {
                    if targets.iter().any(|h| h.id == editing.id) {
                        this.close_drawer(cx);
                    }
                }
            },
            cx,
        );
    }

    pub fn wake_host(&mut self, host: &Host, cx: &mut Context<Self>) {
        let Some(mac) = host.mac_address.clone() else {
            return;
        };
        let broadcast = util::wol_broadcast_for_host(&host.hostname);
        match api::wake_on_lan(mac, broadcast) {
            Ok(()) => self.set_status(format!("Wake packet sent to {}", host.name), cx),
            Err(e) => self.set_status(format!("Wake failed: {e}"), cx),
        }
    }

    pub fn copy_ssh_command(host: &Host, cx: &mut Context<Self>) {
        let port = if host.port != 0 && host.port != 22 {
            format!(" -p {}", host.port)
        } else {
            String::new()
        };
        let x11 = if host.options.forward_x11 { " -X" } else { "" };
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "ssh{x11}{port} {}@{}",
            host.username, host.hostname
        )));
    }

    /// Quick connect: open the add drawer pre-filled from `user@host:port`.
    pub fn quick_connect(&mut self, query: &str, cx: &mut Context<Self>) {
        let parsed = util::parse_quick_connect(query);
        if parsed.hostname.as_deref().is_none_or(str::is_empty) {
            return;
        }
        self.open_add_drawer(None, Some(parsed), cx);
    }

    pub fn run_command_on(&mut self, hosts: Vec<Host>, cx: &mut Context<Self>) {
        self.batch_hosts = Some(hosts);
        self.pages.batch_opened = true;
        self.after_tabs_changed(cx);
        cx.notify();
    }

    // ---------- groups ----------

    pub fn add_group(&mut self, cx: &mut Context<Self>) {
        self.prompt(
            PendingPrompt::new("New group", |name, this, _, cx| {
                let core = bridge::core(cx);
                let _ = api::create_group(&core, name);
                this.refresh_groups(cx);
            })
            .placeholder("Group name")
            .confirm_label("Create"),
            cx,
        );
    }

    pub fn rename_group(&mut self, group: HostGroup, cx: &mut Context<Self>) {
        let old = group.name.clone();
        self.prompt(
            PendingPrompt::new("Rename group", move |name, this, _, cx| {
                if name != old {
                    let core = bridge::core(cx);
                    let _ = api::update_group(&core, group.id.clone(), name);
                    this.refresh_groups(cx);
                }
            })
            .default_value(group.name.clone())
            .confirm_label("Save"),
            cx,
        );
    }

    pub fn delete_group(&mut self, group: HostGroup, cx: &mut Context<Self>) {
        let message = format!(
            "\"{}\" will be deleted. Servers in this group will be ungrouped.",
            group.name
        );
        self.confirm(
            Confirm::new("Delete group?", message)
                .confirm_label("Delete")
                .danger(),
            move |this, _, cx| {
                let core = bridge::core(cx);
                let _ = api::delete_group(&core, group.id.clone());
                this.refresh_groups(cx);
                this.refresh_hosts(cx);
            },
            cx,
        );
    }

    pub fn move_host(&mut self, host_id: String, group_id: Option<String>, cx: &mut Context<Self>) {
        let core = bridge::core(cx);
        let _ = api::move_host_to_group(&core, host_id, group_id);
        self.refresh_hosts(cx);
    }

    // ---------- account / settings shortcuts ----------

    pub fn open_settings_focus(&mut self, which: &str, cx: &mut Context<Self>) {
        self.close_drawer(cx);
        self.settings_mounted = true;
        self.requested_nav = NavPage::Settings;
        self.viewing_terminal = false;
        match which {
            "sync" => self.focus_settings_sync = true,
            "import" => self.focus_settings_import = true,
            "ai" => self.focus_settings_ai = true,
            _ => {}
        }
        self.sync_nav();
        self.after_view_change(cx);
        cx.notify();
    }
}
