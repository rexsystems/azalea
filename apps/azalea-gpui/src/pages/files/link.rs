//! The connections Files makes: one per server, opened when its files are
//! first looked at, and the way in as root.

use azalea_core::sessions::trouble::Trouble;

use super::*;

impl AppState {
    fn files_link(&mut self, host_id: &str) -> Option<&mut ServerLink> {
        self.pages.files.as_mut()?.links.get_mut(host_id)
    }

    /// Why the server's files couldn't be reached, and what led to it.
    pub fn files_failure(&self, host_id: &str) -> Option<(String, Option<Trouble>, Vec<String>)> {
        let link = self.pages.files.as_ref()?.links.get(host_id)?;
        match &link.state {
            LinkState::Failed { error, trouble } => {
                Some((error.clone(), *trouble, link.logs.clone()))
            }
            _ => None,
        }
    }

    /// A line about a connection being made.
    pub fn files_log(&mut self, host_id: &str, line: &str, cx: &mut Context<Self>) {
        if let Some(link) = self.files_link(host_id) {
            link.logs.push(line.to_string());
            cx.notify();
        }
    }

    pub(super) fn files_failed(
        &mut self,
        host_id: &str,
        error: String,
        trouble: Option<Trouble>,
        cx: &mut Context<Self>,
    ) {
        self.drop_questions(&api::files_session(host_id, false));
        if let Some(link) = self.files_link(host_id) {
            link.logs.push(format!("Error: {error}"));
            link.state = LinkState::Failed { error, trouble };
        }
        cx.notify();
    }

    /// Makes sure the server is connected, asking how to sign in if need be.
    /// False when it isn't, which the panes then show.
    pub(super) fn files_connect(
        &mut self,
        host_id: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Task<bool> {
        let host_id = host_id.to_string();
        let Some(host) = self.hosts.iter().find(|h| h.id == host_id).cloned() else {
            return gpui::Task::ready(false);
        };
        static ATTEMPTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let attempt = ATTEMPTS.fetch_add(1, Ordering::Relaxed);
        let links = &mut self.fm_mut().links;
        match links.get_mut(&host_id) {
            // Connected before: a drop since then is repaired on the way.
            Some(link) if matches!(link.state, LinkState::Ready) => return gpui::Task::ready(true),
            Some(link) if matches!(link.state, LinkState::Connecting) => {
                let (tx, rx) = futures::channel::oneshot::channel();
                link.waiting.push(tx);
                return cx.background_spawn(async move { rx.await.unwrap_or(false) });
            }
            _ => {}
        }
        let link = ServerLink {
            state: LinkState::Connecting,
            logs: Vec::new(),
            names: Default::default(),
            attempt,
            waiting: Vec::new(),
        };
        links.insert(host_id.clone(), link);
        cx.notify();
        let core = bridge::core(cx);
        cx.spawn(async move |this, cx| {
            let mine = |this: &mut Self| {
                this.files_link(&host_id)
                    .is_some_and(|l| l.attempt == attempt)
            };
            if Self::with_sign_in(&this, &core, host, cx).await.is_none() {
                let _ = this.update(cx, |this, cx| {
                    if mine(this) {
                        this.files_leave(&host_id, cx);
                    }
                });
                return false;
            }
            let (c, id) = (core.clone(), host_id.clone());
            let opened = bridge::run(async move { api::files_open(&c, id).await }).await;
            let ready = this.update(cx, |this, cx| {
                if !mine(this) {
                    return false;
                }
                let ready = opened.is_ok();
                match opened {
                    Ok(()) => {
                        if let Some(link) = this.files_link(&host_id) {
                            link.state = LinkState::Ready;
                        }
                        this.files_learn(&host_id, cx);
                        cx.notify();
                    }
                    Err(err) => this.files_failed(&host_id, err.message, err.trouble, cx),
                }
                let waiting = this
                    .files_link(&host_id)
                    .map(|link| std::mem::take(&mut link.waiting));
                for other in waiting.unwrap_or_default() {
                    let _ = other.send(ready);
                }
                ready
            });
            ready.unwrap_or(false)
        })
    }

    /// Things worth knowing about a server once it is connected: who is who
    /// there. Also empties what waited in its trash long enough.
    fn files_learn(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let (core, host_id) = (bridge::core(cx), host_id.to_string());
        let sid = api::files_session(&host_id, false);
        cx.spawn(async move |this, cx| {
            let names = bridge::run(async move {
                let names = api::fm_names(&core, sid.clone()).await;
                api::fm_tidy_trash(&core, sid).await;
                names
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(link) = this.files_link(&host_id) {
                    link.names = names;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Tries a server again that couldn't be reached.
    pub fn files_reconnect(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let Some(files) = self.pages.files.as_mut() else {
            return;
        };
        match files.links.get(host_id).map(|link| &link.state) {
            Some(LinkState::Connecting) => return,
            _ => files.links.remove(host_id),
        };
        for side in [Side::Left, Side::Right] {
            let pane = self.fm_pane(side);
            if pane.loc.host() == Some(host_id) {
                let path = Some(pane.path.clone()).filter(|p| !p.is_empty());
                self.fm_load(side, path, false, cx);
            }
        }
    }

    /// Lets go of a server: its panes go back to choosing one.
    pub fn files_leave(&mut self, host_id: &str, cx: &mut Context<Self>) {
        self.drop_questions(&api::files_session(host_id, false));
        if let Some(files) = self.pages.files.as_mut() {
            files.links.remove(host_id);
            for side in [Side::Left, Side::Right] {
                let pane = files.pane_mut(side);
                if pane.loc.host() == Some(host_id) {
                    let gen = pane.gen + 1;
                    *pane = Pane::new(Loc::None);
                    pane.gen = gen;
                }
            }
        }
        let (core, id) = (bridge::core(cx), host_id.to_string());
        bridge::spawn_detached(async move { api::files_close(&core, id).await });
        cx.notify();
    }

    pub(super) fn files_names(&self, loc: &Loc) -> Option<&api::Names> {
        self.fm().links.get(loc.host()?).map(|link| &link.names)
    }

    // ---------- as root ----------

    /// Shows the pane's folder (or `path`) as root, asking for the sudo
    /// password when there is one to ask for.
    pub(super) fn fm_become_root(
        &mut self,
        side: Side,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let pane = self.fm_pane(side);
        let Some(host_id) = pane.loc.host().map(str::to_string) else {
            return;
        };
        let path = path.or_else(|| Some(pane.path.clone()).filter(|p| !p.is_empty()));
        self.files_as_root(
            host_id,
            None,
            std::rc::Rc::new(move |this: &mut Self, loc, cx: &mut Context<Self>| {
                this.fm_set_loc(side, loc, path.clone(), cx);
            }),
            cx,
        );
    }

    /// Gets root on a server and goes on with `then`, which is given the
    /// place as root sees it.
    pub(super) fn files_as_root(
        &mut self,
        host_id: String,
        password: Option<String>,
        then: std::rc::Rc<dyn Fn(&mut Self, Loc, &mut Context<Self>)>,
        cx: &mut Context<Self>,
    ) {
        let name = self.fm_loc_label(&Loc::Remote(api::files_session(&host_id, false)));
        let retry = password.is_some();
        self.set_status(format!("Asking {name} for root…"), cx);
        let (core, id) = (bridge::core(cx), host_id.clone());
        cx.spawn(async move |this, cx| {
            let answer =
                bridge::run(async move { api::files_unlock_root(&core, id, password).await }).await;
            let _ = this.update(cx, |this, cx| match answer {
                Ok(api::RootAccess::Granted) => {
                    this.set_status(format!("Working as root on {name}"), cx);
                    then(this, Loc::Remote(api::files_session(&host_id, true)), cx);
                }
                Ok(api::RootAccess::No(why)) | Err(why) => {
                    this.fm_say(format!("Not possible as root: {why}"), cx)
                }
                Ok(answer) => {
                    let wrong = retry && answer == api::RootAccess::WrongPassword;
                    this.set_status("", cx);
                    let title = if wrong {
                        "That wasn't the password".to_string()
                    } else {
                        format!("Become root on {name}")
                    };
                    this.prompt(
                        PendingPrompt::new(title, move |password, this, _, cx| {
                            if !password.is_empty() {
                                let (id, then) = (host_id.clone(), then.clone());
                                this.files_as_root(id, Some(password), then, cx);
                            }
                        })
                        .message(
                            "Your own password on this server, the one sudo asks for. Azalea keeps it only while these files are open.",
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

    /// Back to being the user who signed in.
    pub(super) fn fm_leave_root(&mut self, side: Side, cx: &mut Context<Self>) {
        let pane = self.fm_pane(side);
        let Some(host_id) = pane.loc.host() else {
            return;
        };
        let loc = Loc::Remote(api::files_session(host_id, false));
        let path = Some(pane.path.clone()).filter(|p| !p.is_empty());
        self.fm_set_loc(side, loc, path, cx);
    }
}
