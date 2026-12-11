//! Sync sign-in flows from App.tsx.

use gpui::Context;

use crate::api::{self, AccountKind};
use crate::app::AppState;
use crate::bridge;

impl AppState {
    /// handleSignInForSync
    pub fn handle_sign_in_for_sync(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.active_account.clone() else {
            return;
        };
        if account.kind == AccountKind::Offline {
            return;
        }
        if account.kind == AccountKind::Selfhost && account.web_url.is_none() {
            self.set_status(
                "Use the account menu to sign in with email and password.",
                cx,
            );
            return;
        }
        self.set_status("Opening browser to sign in…", cx);
        let core = bridge::core(cx);
        let personal = account.kind.is_personal_cloud();
        cx.spawn(async move |this, cx| {
            let core2 = core.clone();
            let result = bridge::run(async move {
                if personal {
                    api::reauth_personal_cloud(&core2).await
                } else {
                    api::sync_browser_login(&core2).await
                }
            })
            .await;
            let core3 = core.clone();
            let status = bridge::run(async move { api::sync_status(&core3).await }).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if let Ok(status) = status {
                        this.set_sync_status(status, cx);
                    }
                    this.refresh_accounts(cx);
                    this.set_status("Signed in.", cx);
                    this.after_sign_in(cx);
                }
                Err(err) => {
                    let msg = err.strip_prefix("Error: ").unwrap_or(&err).to_string();
                    this.set_status(format!("Sign in failed: {msg}"), cx);
                }
            });
        })
        .detach();
    }

    /// After a sign-in: a profile without a vault yet gets the vault dialog.
    pub fn after_sign_in(&mut self, cx: &mut Context<Self>) {
        let offline = self
            .active_account
            .as_ref()
            .is_some_and(|a| a.kind == AccountKind::Offline);
        let no_vault = self
            .sync_status
            .as_ref()
            .is_some_and(|s| s.vault_exists == Some(false));
        if !offline && no_vault {
            let label = self
                .active_account
                .as_ref()
                .map(|a| a.label.clone())
                .unwrap_or_default();
            let email = self
                .sync_status
                .as_ref()
                .and_then(|s| s.email.clone())
                .unwrap_or_default();
            self.open_vault_dialog(label, email, Some(false), cx);
        }
    }
}
