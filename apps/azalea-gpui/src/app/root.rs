//! Doing something on a server as root: sudo with the password saved for the
//! host, or one the user is asked for.

use std::rc::Rc;

use gpui::Context;

use crate::api::{self, RootAccess};
use crate::app::{AppState, PendingPrompt};
use crate::bridge;
use crate::ui::overlay::Confirm;

/// What goes on once there is root, given the session to run commands on.
pub type AsRoot = Rc<dyn Fn(&mut AppState, String, &mut Context<AppState>)>;

/// How root is asked for: files also need a channel of root's own.
type Unlock = fn(
    azalea_core::host::AppHandle,
    String,
    Option<String>,
) -> futures::future::BoxFuture<'static, Result<RootAccess, String>>;

impl AppState {
    /// Gets root on a server for commands, and goes on with `then`.
    pub fn as_root(&mut self, host_id: String, then: AsRoot, cx: &mut Context<Self>) {
        let unlock: Unlock = |core, id, password| {
            Box::pin(async move { api::unlock_sudo(&core, id, password).await })
        };
        self.ask_for_root(host_id, None, unlock, then, cx);
    }

    /// Gets root on a server for its files too.
    pub fn files_as_root(&mut self, host_id: String, then: AsRoot, cx: &mut Context<Self>) {
        let unlock: Unlock = |core, id, password| {
            Box::pin(async move { api::files_unlock_root(&core, id, password).await })
        };
        self.ask_for_root(host_id, None, unlock, then, cx);
    }

    fn ask_for_root(
        &mut self,
        host_id: String,
        password: Option<String>,
        unlock: Unlock,
        then: AsRoot,
        cx: &mut Context<Self>,
    ) {
        let host = self.hosts.iter().find(|h| h.id == host_id);
        let name = host.map_or("the server".to_string(), |h| h.name.clone());
        let retry = password.is_some();
        self.set_status(format!("Asking {name} for root…"), cx);
        let (core, id) = (bridge::core(cx), host_id.clone());
        cx.spawn(async move |this, cx| {
            let answer = bridge::run(async move { unlock(core, id, password).await }).await;
            let _ = this.update(cx, |this, cx| match answer {
                Ok(RootAccess::Granted) => {
                    this.set_status(format!("Working as root on {name}"), cx);
                    then(this, api::files_session(&host_id, true), cx);
                }
                Ok(RootAccess::No(why)) | Err(why) => {
                    this.set_status("", cx);
                    this.confirm(
                        Confirm::new("Not possible as root", why).confirm_label("OK"),
                        |_, _, _| {},
                        cx,
                    );
                }
                Ok(answer) => {
                    let wrong = retry && answer == RootAccess::WrongPassword;
                    this.set_status("", cx);
                    let title = if wrong {
                        "That wasn't the password".to_string()
                    } else {
                        format!("Become root on {name}")
                    };
                    let ask = PendingPrompt::new(title, move |password, this, _, cx| {
                        if !password.is_empty() {
                            let (id, then) = (host_id.clone(), then.clone());
                            this.ask_for_root(id, Some(password), unlock, then, cx);
                        }
                    });
                    this.prompt(
                        ask.message(
                            "Your own password on this server, the one sudo asks for. Azalea keeps it in memory only, until it lets go of the server.",
                        )
                        .password()
                        .confirm_label("Continue"),
                        cx,
                    );
                }
            });
        })
        .detach();
    }
}
