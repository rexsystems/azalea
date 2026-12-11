//! Profile handlers from App.tsx: switch, add, connect, remove and copy.

use gpui::{AsyncApp, Context, Task, WeakEntity};

use crate::api::{self, AccountKind, AccountRecord};
use crate::app::AppState;
use crate::bridge;
use crate::ui::overlay::Confirm;

fn clean(err: &str) -> String {
    err.strip_prefix("Error:")
        .map(|s| s.trim_start().to_string())
        .unwrap_or_else(|| err.to_string())
}

/// `await closeAllSessions()` from inside a spawned task.
async fn close_all(this: &WeakEntity<AppState>, cx: &mut AsyncApp) {
    if let Ok(task) = this.update(cx, |this, cx| this.close_all_sessions(cx)) {
        task.await;
    }
}

impl AppState {
    /// refreshAccounts + hosts, groups, keys and sync status.
    pub fn refresh_profile_data(&mut self, cx: &mut Context<Self>) {
        self.refresh_accounts(cx);
        self.refresh_hosts(cx);
        self.refresh_groups(cx);
        self.refresh_keys(cx);
        self.refresh_sync_status(cx);
    }

    /// handleSwitchAccount
    pub fn switch_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.set_status("Switching account…", cx);
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let result = bridge::run(async move { api::switch_account(&core, id).await }).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(next) => {
                    this.active_account = Some(next.clone());
                    this.refresh_profile_data(cx);
                    this.set_status(format!("Switched to {}.", next.label), cx);
                }
                Err(e) => this.set_status(format!("Switch failed: {}", clean(&e)), cx),
            });
        })
        .detach();
    }

    /// handleAddAccount
    pub fn add_account(
        &mut self,
        kind: &'static str,
        label: String,
        base_url: Option<String>,
        web_url: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let created = bridge::run(async move {
                api::add_account(&core, kind, label, base_url, web_url).await
            })
            .await?;
            let _ = this.update(cx, |this, cx| {
                this.refresh_profile_data(cx);
                this.set_status(format!("Added {}.", created.label), cx);
            });
            Ok(())
        })
    }

    /// refreshSelfhostLabel: take the server's instance name as the label.
    fn refresh_selfhost_label(&mut self, account: AccountRecord, cx: &mut Context<Self>) {
        if account.kind != AccountKind::Selfhost {
            return;
        }
        let Some(base) = account.base_url.clone() else {
            return;
        };
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let web = account.web_url.clone();
            let Ok(probe) = bridge::run(async move { api::probe_selfhost(base, web).await }).await
            else {
                return;
            };
            let name = probe.instance_name.trim().to_string();
            if name.is_empty() || name == account.label {
                return;
            }
            if let Ok(next) = api::rename_account(&core, account.id.clone(), name) {
                let _ = this.update(cx, |this, cx| {
                    this.active_account = Some(next);
                    this.refresh_accounts(cx);
                });
            }
        })
        .detach();
    }

    /// handleConnectPersonalCloud
    pub fn connect_personal_cloud(
        &mut self,
        provider: &'static str,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let previous = self.active_account.as_ref().map(|a| a.id.clone());
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let result =
                bridge::run(async move { api::connect_personal_cloud(&core, provider).await })
                    .await?;
            let _ = this.update(cx, |this, cx| {
                let account = result.account.clone();
                this.active_account = Some(account.clone());
                this.refresh_profile_data(cx);
                this.set_status(
                    format!(
                        "Connected to {}. Your previous profile is available in the account menu.",
                        account.label
                    ),
                    cx,
                );
                this.open_vault_dialog(
                    account.label.clone(),
                    result.email.clone().unwrap_or_default(),
                    result.vault_exists,
                    cx,
                );
                if previous.as_ref().is_some_and(|p| *p != account.id) {
                    this.sync_dialogs.pending_copy_from_id = previous.clone();
                }
            });
            Ok(())
        })
    }

    /// handleConnectSelfhost
    pub fn connect_selfhost(
        &mut self,
        label: String,
        base_url: String,
        web_url: Option<String>,
        email: String,
        password: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let previous = self.active_account.as_ref().map(|a| a.id.clone());
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let result = bridge::run(async move {
                api::connect_selfhost(&core, label, base_url, web_url, email, password).await
            })
            .await?;
            let _ = this.update(cx, |this, cx| {
                let account = result.account.clone();
                this.active_account = Some(account.clone());
                this.refresh_profile_data(cx);
                this.set_status(format!("Connected to {}.", account.label), cx);
                this.refresh_selfhost_label(account.clone(), cx);
                this.open_vault_dialog(
                    account.label.clone(),
                    result.email.clone(),
                    result.vault_exists,
                    cx,
                );
                if previous.as_ref().is_some_and(|p| *p != account.id)
                    && result.vault_exists != Some(true)
                {
                    this.sync_dialogs.pending_copy_from_id = previous.clone();
                }
            });
            Ok(())
        })
    }

    /// handleConnectSelfhostBrowser
    pub fn connect_selfhost_browser(
        &mut self,
        label: String,
        base_url: String,
        web_url: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let previous = self.active_account.as_ref().map(|a| a.id.clone());
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let core2 = core.clone();
            let created = bridge::run(async move {
                api::add_account(&core2, "selfhost", label, Some(base_url), Some(web_url)).await
            })
            .await?;
            let _ = this.update(cx, |this, cx| {
                this.set_status("Opening browser to sign in…", cx)
            });
            let core2 = core.clone();
            let login = bridge::run(async move {
                api::sync_browser_login(&core2).await?;
                api::sync_status(&core2).await
            })
            .await;
            match login {
                Ok(status) => {
                    let _ = this.update(cx, |this, cx| {
                        this.active_account = Some(created.clone());
                        this.refresh_accounts(cx);
                        this.set_sync_status(status.clone(), cx);
                        this.refresh_hosts(cx);
                        this.refresh_groups(cx);
                        this.refresh_keys(cx);
                        this.set_status(format!("Connected to {}.", created.label), cx);
                        this.refresh_selfhost_label(created.clone(), cx);
                        this.open_vault_dialog(
                            created.label.clone(),
                            status.email.clone().unwrap_or_default(),
                            status.vault_exists,
                            cx,
                        );
                        if previous.as_ref().is_some_and(|p| *p != created.id)
                            && status.vault_exists != Some(true)
                        {
                            this.sync_dialogs.pending_copy_from_id = previous.clone();
                        }
                    });
                    Ok(())
                }
                Err(err) => {
                    let id = created.id.clone();
                    let _ = bridge::run(async move { api::remove_account(&core, id).await }).await;
                    let _ = this.update(cx, |this, cx| this.refresh_profile_data(cx));
                    Err(err)
                }
            }
        })
    }

    /// handleRemoveAccount
    pub fn remove_account(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let target = self.accounts.iter().find(|a| a.id == id);
        if target.is_some_and(|a| a.kind == AccountKind::Offline) {
            let offline = self
                .accounts
                .iter()
                .filter(|a| a.kind == AccountKind::Offline)
                .count();
            if offline <= 1 {
                self.set_status("Must keep at least one local profile.", cx);
                return Task::ready(Ok(()));
            }
        }
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            close_all(&this, cx).await;
            let next = bridge::run(async move { api::remove_account(&core, id).await }).await?;
            let _ = this.update(cx, |this, cx| {
                this.active_account = Some(next.clone());
                this.refresh_profile_data(cx);
                this.set_status(format!("Removed account. Now on {}.", next.label), cx);
            });
            Ok(())
        })
    }

    /// handlePasswordLogin
    pub fn password_login(
        &mut self,
        email: String,
        password: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let core2 = core.clone();
            let status = bridge::run(async move {
                api::sync_password_login(&core2, email.clone(), password).await?;
                let status = api::sync_status(&core2).await?;
                Ok::<_, String>((status, email))
            })
            .await;
            let (status, email) = status?;
            let account = api::active_account(&core).ok().flatten();
            let _ = this.update(cx, |this, cx| {
                this.set_sync_status(status.clone(), cx);
                this.refresh_accounts(cx);
                this.active_account = account.clone();
                if let Some(a) = account.clone() {
                    this.refresh_selfhost_label(a, cx);
                }
                this.set_status("Signed in.", cx);
                let offline = account
                    .as_ref()
                    .is_some_and(|a| a.kind == AccountKind::Offline);
                if !offline && status.vault_exists == Some(false) {
                    let label = account
                        .as_ref()
                        .map(|a| a.label.clone())
                        .unwrap_or_else(|| "this profile".into());
                    this.open_vault_dialog(
                        label,
                        status.email.clone().unwrap_or(email),
                        Some(false),
                        cx,
                    );
                }
            });
            Ok(())
        })
    }

    /// handleCopyAccountData
    pub fn copy_account_data(
        &mut self,
        from_id: String,
        replace: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let core = bridge::core(cx);
        let result = api::copy_account_data(&core, from_id, replace)?;
        self.refresh_hosts(cx);
        self.refresh_groups(cx);
        self.refresh_keys(cx);
        self.set_status(
            format!(
                "Copied {} hosts, {} keys from other profile.",
                result.hosts_imported, result.keys_imported
            ),
            cx,
        );
        Ok(())
    }

    /// The pendingCopyFromId effect: offer to copy once the vault dialog is gone.
    pub fn offer_pending_copy(&mut self, cx: &mut Context<Self>) {
        if self.sync_dialogs.post_connect.is_some() {
            return;
        }
        let Some(from_id) = self.sync_dialogs.pending_copy_from_id.take() else {
            return;
        };
        let source = self.accounts.iter().find(|a| a.id == from_id);
        let message = match source {
            Some(s) => format!(
                "Bring hosts and keys from \"{}\" into the profile you just connected?",
                s.label
            ),
            None => "Copy hosts and keys from your previous profile into this one?".to_string(),
        };
        self.confirm(
            Confirm::new("Copy hosts into this profile?", message).confirm_label("Copy data"),
            move |this, _, cx| {
                if let Err(e) = this.copy_account_data(from_id.clone(), false, cx) {
                    this.set_status(clean(&e), cx);
                }
            },
            cx,
        );
    }
}
