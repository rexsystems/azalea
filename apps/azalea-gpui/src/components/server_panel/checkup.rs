//! "Check-up": one look at everything that goes wrong most, in plain words,
//! with what a click can do about it.

use std::time::{Duration, Instant};

use super::*;
use crate::api::{Finding, FindingLevel, Heap, Help};
use crate::pages::files::format_size;
use crate::ui::controls::button;

#[derive(Default)]
pub(super) struct Checkup {
    looking: bool,
    /// Look as root, who sees more.
    root: bool,
    found: Option<Vec<Finding>>,
    error: Option<String>,
    at: Option<Instant>,
    /// The service being started from here.
    starting: Option<String>,
    /// What fills the disks, by mount, once asked for.
    space: HashMap<String, Option<Result<Vec<Heap>, String>>>,
}

impl AppState {
    /// Where this computer reaches the server without help, so that open
    /// ports can be tried from outside.
    pub(super) fn server_address(&self, sid: &str) -> Option<String> {
        let id = self.server_host(sid)?;
        let host = self.hosts.iter().find(|h| h.id == id)?;
        let o = &host.options;
        let direct = o.jump_host_id.is_none() && o.proxy_jump.is_none() && o.proxy.is_none();
        direct.then(|| host.hostname.clone())
    }

    /// The session to look with: the user's, or root's.
    fn checkup_session(&self, sid: &str) -> String {
        let root = self
            .server_panel
            .servers
            .get(sid)
            .is_some_and(|s| s.checkup.root);
        match self.server_host(sid).filter(|_| root) {
            Some(host) => api::files_session(&host, true),
            None => sid.to_string(),
        }
    }

    fn checkup_run(&mut self, sid: &str, cx: &mut Context<Self>) {
        let (session, address) = (self.checkup_session(sid), self.server_address(sid));
        let checkup = &mut self.server(sid).checkup;
        if std::mem::replace(&mut checkup.looking, true) {
            return;
        }
        checkup.error = None;
        checkup.space.clear();
        cx.notify();
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let look = async move { api::server_checkup(&core, session, address).await };
            let found = bridge::run(look).await;
            let _ = this.update(cx, |this, cx| {
                let checkup = &mut this.server(&sid).checkup;
                checkup.looking = false;
                checkup.starting = None;
                checkup.at = Some(Instant::now());
                match found {
                    Ok(found) => checkup.found = Some(found),
                    Err(why) => checkup.error = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The servers in the panel that a session, the user's or root's, is on.
    fn checkups_of(&self, session: &str) -> Vec<String> {
        let on = |sid: &&String| {
            let root = self.server_host(sid).map(|h| api::files_session(&h, true));
            *sid == session || root.as_deref() == Some(session)
        };
        let servers = self.server_panel.servers.keys();
        servers.filter(on).cloned().collect()
    }

    pub(super) fn checkup_starting(&mut self, session: &str, name: Option<&str>) {
        for sid in self.checkups_of(session) {
            self.server(&sid).checkup.starting = name.map(str::to_string);
        }
    }

    /// Looks again after a service was started that a finding was about. One
    /// that fails right away should show, so it gets a moment.
    pub(super) fn checkup_started(&mut self, session: &str, name: &str, cx: &mut Context<Self>) {
        let about = |f: &Finding| {
            let mut help = f.help.iter();
            help.any(|h| matches!(h, Help::Restart(n) if n == name))
        };
        for sid in self.checkups_of(session) {
            let checkup = &mut self.server(&sid).checkup;
            if !checkup.found.iter().flatten().any(about) {
                checkup.starting = None;
                continue;
            }
            cx.spawn(async move |this, cx| {
                let moment = Duration::from_millis(1200);
                cx.background_executor().timer(moment).await;
                let _ = this.update(cx, |this, cx| {
                    if this.server_host(&sid).is_some() {
                        this.checkup_run(&sid, cx);
                    }
                });
            })
            .detach();
        }
    }

    fn checkup_space(&mut self, sid: &str, mount: String, cx: &mut Context<Self>) {
        let session = self.checkup_session(sid);
        let space = &mut self.server(sid).checkup.space;
        if space.contains_key(&mount) {
            space.remove(&mount);
            return cx.notify();
        }
        space.insert(mount.clone(), None);
        cx.notify();
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let m = mount.clone();
            let heaps =
                bridge::run(async move { api::server_space(&core, session, m).await }).await;
            let _ = this.update(cx, |this, cx| {
                let space = &mut this.server(&sid).checkup.space;
                if let Some(slot) = space.get_mut(&mount) {
                    *slot = Some(heaps);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn checkup_help(&mut self, sid: &str, help: Help, window: &mut Window, cx: &mut Context<Self>) {
        match help {
            Help::Logs(source) => self.open_server_log(source, cx),
            Help::Restart(name) => {
                self.server_service(sid.to_string(), name, ServiceAction::Restart, cx)
            }
            Help::Space(mount) => self.checkup_space(sid, mount, cx),
            Help::Edit(path) => self.edit_server_file(sid, path, window, cx),
            Help::Type { line, .. } => self.server_type(sid, &line, cx),
            Help::AsRoot => {
                let s = sid.to_string();
                self.server_as_root(
                    sid,
                    move |this, _, cx| {
                        this.server(&s).checkup.root = true;
                        this.checkup_run(&s, cx);
                    },
                    cx,
                );
            }
        }
    }

    /// Types a command into the terminal and leaves Enter to the user. One
    /// that is busy with something else gets a new tab beside it.
    fn server_type(&mut self, sid: &str, line: &str, cx: &mut Context<Self>) {
        if crate::terminal::prompt_at_cursor(sid).is_some() {
            crate::terminal::write_raw(sid, line.as_bytes(), cx);
            self.focus_active_terminal(cx);
            self.set_status("Typed into the terminal. Press Enter to run it.", cx);
        } else {
            self.confirm(
                Confirm::new(
                    "The terminal is busy",
                    format!("Run this once it is free, or in another tab: {line}"),
                )
                .confirm_label("Copy it"),
                {
                    let line = line.to_string();
                    move |_, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(line.clone()))
                    }
                },
                cx,
            );
        }
    }

    pub(super) fn render_checkup(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let checkup = &self.server(sid).checkup;
        if checkup.found.is_none() && !checkup.looking && checkup.error.is_none() {
            self.checkup_run(sid, cx);
        }
        let t = cx.az().clone();
        let checkup = &self.server(sid).checkup;
        let looking = checkup.looking;
        let found = checkup.found.clone().unwrap_or_default();
        let count = |level: FindingLevel| found.iter().filter(|f| f.level == level).count();
        let (bad, warn) = (count(FindingLevel::Bad), count(FindingLevel::Warn));
        let some = |n: usize, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {many}"),
        };
        let (glyph, color, headline) = match (&checkup.found, bad, warn) {
            (None, ..) => (
                IconName::Stethoscope,
                t.text_secondary,
                "Looking at the server…".to_string(),
            ),
            (_, 0, 0) => (IconName::Check, t.host_green, "All is well".into()),
            (_, 0, n) => (
                IconName::AlertTriangle,
                t.host_orange,
                some(n, "thing to look at", "things to look at"),
            ),
            (_, n, 0) => (
                IconName::AlertTriangle,
                t.host_red,
                some(n, "problem", "problems"),
            ),
            (_, n, m) => (
                IconName::AlertTriangle,
                t.host_red,
                format!(
                    "{} and {}",
                    some(n, "problem", "problems"),
                    some(m, "thing to look at", "things to look at")
                ),
            ),
        };
        let below = match (&checkup.error, checkup.at, checkup.root) {
            (Some(why), ..) => why.clone(),
            (_, None, _) => "Disks, memory, services, certificates, open ports, updates.".into(),
            (_, Some(at), root) => {
                let when = match at.elapsed().as_secs() / 60 {
                    0 => "just now".to_string(),
                    1 => "a minute ago".into(),
                    n => format!("{n} minutes ago"),
                };
                let who = if root { ", as root" } else { "" };
                format!("Checked {when}{who}")
            }
        };
        let s = sid.to_string();
        let head = div()
            .flex()
            .items_center()
            .gap_3()
            .child(if looking {
                icon(IconName::Loader2)
                    .size(20.)
                    .color(t.accent)
                    .spin()
                    .into_any_element()
            } else {
                icon(glyph).size(20.).color(color).into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_base_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(headline),
                    )
                    .child(div().text_xs_tw().text_color(t.text_muted).child(below)),
            )
            .child(
                button("checkup-again")
                    .secondary()
                    .bar()
                    .disabled(looking)
                    .label("Check again")
                    .on_click(cx.listener(move |this, _, _, cx| this.checkup_run(&s, cx))),
            );

        let mut cards = div().flex().flex_col().gap_2();
        let mut fine = Vec::new();
        for (i, finding) in found.iter().enumerate() {
            if finding.level == FindingLevel::Good {
                fine.push(finding.title.clone());
                continue;
            }
            cards = cards.child(self.render_finding(sid, i, finding, cx));
        }
        let content = div()
            .id("server-checkup")
            .flex()
            .flex_col()
            .gap_4()
            .px_3()
            .pt_2()
            .pb_4()
            .child(head)
            .child(cards)
            .when(!fine.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(fine.into_iter().map(|title| {
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_xs_tw()
                                .text_color(t.text_secondary)
                                .child(icon(IconName::Tick).size(12.).color(t.host_green))
                                .child(title)
                        })),
                )
            });
        crate::ui::scroll::vscroll("server-checkup-scroll", content, window, cx)
            .flex_1()
            .into_any_element()
    }

    fn render_finding(
        &self,
        sid: &str,
        i: usize,
        finding: &Finding,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let color = match finding.level {
            FindingLevel::Bad => t.host_red,
            FindingLevel::Warn => t.host_orange,
            _ => t.host_blue,
        };
        let checkup = self.server_panel.servers.get(sid).map(|s| &s.checkup);
        let mut buttons = div().flex().flex_wrap().gap_2();
        let mut heaps = None;
        for (n, help) in finding.help.iter().enumerate() {
            let starting = checkup.and_then(|c| c.starting.as_ref());
            let busy = matches!(help, Help::Restart(name) if starting == Some(name));
            let label = match help {
                Help::Logs(_) => "See its log".to_string(),
                Help::Restart(_) if busy => "Starting…".into(),
                Help::Restart(_) => "Start it again".into(),
                Help::Space(mount) => {
                    heaps = checkup.and_then(|c| c.space.get(mount));
                    "What takes the space?".into()
                }
                Help::Edit(path) => {
                    format!("Open {}", path.rsplit('/').next().unwrap_or(path))
                }
                Help::Type { label, .. } => label.clone(),
                Help::AsRoot => "Look as root".into(),
            };
            let (s, help) = (sid.to_string(), help.clone());
            buttons = buttons.child(
                button(SharedString::from(format!("help-{i}-{n}")))
                    .secondary()
                    .bar()
                    .disabled(busy)
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.checkup_help(&s, help.clone(), window, cx)
                    })),
            );
        }
        div()
            .flex()
            .gap_3()
            .rounded_lg_tw()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.bg_card)
            .px_3()
            .py_2()
            .child(
                div()
                    .flex_none()
                    .mt(px(6.))
                    .size(px(8.))
                    .rounded_full()
                    .bg(color),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm_tw()
                            .medium()
                            .text_color(t.text)
                            .child(finding.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs_tw()
                            .text_color(t.text_secondary)
                            .child(finding.detail.clone()),
                    )
                    .when(!finding.help.is_empty(), |d| d.child(buttons.mt_1()))
                    .children(heaps.map(|heaps| self.render_heaps(sid, heaps.as_ref(), cx))),
            )
            .into_any_element()
    }

    /// What fills a disk: the biggest folders, and how to empty the ones that
    /// are known.
    fn render_heaps(
        &self,
        sid: &str,
        heaps: Option<&Result<Vec<Heap>, String>>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.az().clone();
        let note = |text: String| {
            div()
                .mt_1()
                .text_xs_tw()
                .text_color(t.text_muted)
                .child(text)
                .into_any_element()
        };
        let heaps = match heaps {
            None => return note("Adding up the folders. A big disk takes a minute…".into()),
            Some(Err(why)) => return note(why.clone()),
            Some(Ok(heaps)) if heaps.is_empty() => {
                return note("Your user can't look into the big folders. Look as root.".into())
            }
            Some(Ok(heaps)) => heaps,
        };
        let most = heaps.iter().map(|h| h.size).max().unwrap_or(1);
        let mut list = div().flex().flex_col().gap_2().mt_2();
        for (i, heap) in heaps.iter().enumerate() {
            let (s, path) = (sid.to_string(), heap.path.clone());
            let mut row = div()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs_tw()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .id(("heap", i))
                                .min_w_0()
                                .truncate()
                                .cursor_pointer()
                                .text_color(t.text)
                                .hover(|d| d.text_color(t.host_blue))
                                .tooltip(crate::ui::tooltip::text("Open it in Files"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_files_for(
                                        Some(s.clone()),
                                        Some(path.clone()),
                                        window,
                                        cx,
                                    )
                                }))
                                .child(heap.path.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(t.text_secondary)
                                .child(format_size(heap.size)),
                        ),
                )
                .child(chart::bar(
                    heap.size as f32 * 100. / most as f32,
                    t.host_blue,
                    t.bg_card_hover,
                ));
            if let Some(about) = heap.about {
                row = row.child(div().text_color(t.text_muted).child(about));
            }
            if let Some(line) = heap.clean {
                let s = sid.to_string();
                row = row.child(
                    div().child(
                        button(("heap-clean", i))
                            .secondary()
                            .bar()
                            .label("Make it smaller")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.server_type(&s, line, cx)),
                            ),
                    ),
                );
            }
            list = list.child(row);
        }
        list.into_any_element()
    }
}
