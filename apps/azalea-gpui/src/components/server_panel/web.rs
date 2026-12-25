//! "Websites": what the server has open. A click opens a page in the browser
//! here, through a tunnel, also when the port is closed to the world.

use std::time::Duration;

use super::*;
use crate::api::{Listening, Port, Tunnel};
use crate::ui::controls::button;

/// Between two looks for new ones while the tab is on screen.
const EVERY: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(super) struct Web {
    looking: bool,
    watching: bool,
    found: Option<Listening>,
    error: Option<String>,
    /// Open tunnels by the server's port.
    tunnels: HashMap<u16, Tunnel>,
}

impl AppState {
    /// Keeps looking for new pages while the tab is on screen.
    fn web_watch(&mut self, sid: &str, cx: &mut Context<Self>) {
        let web = &mut self.server(sid).web;
        if std::mem::replace(&mut web.watching, true) {
            return;
        }
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| loop {
            let go_on = this.update(cx, |this, cx| {
                let shown = this.server_shown(&sid, ServerTab::Web);
                let web = &mut this.server_panel.servers.get_mut(&sid)?.web;
                (web.watching, web.looking) = (shown, shown);
                cx.notify();
                shown.then_some(())
            });
            if !matches!(go_on, Ok(Some(()))) {
                break;
            }
            let (c, s) = (core.clone(), sid.clone());
            let look = async move { api::server_listening(&c, s).await };
            let found = bridge::run(look).await;
            let done = this.update(cx, |this, cx| {
                let web = &mut this.server_panel.servers.get_mut(&sid)?.web;
                web.looking = false;
                match found {
                    Ok(found) => (web.found, web.error) = (Some(found), None),
                    Err(why) => web.error = Some(why),
                }
                cx.notify();
                Some(())
            });
            if !matches!(done, Ok(Some(()))) {
                break;
            }
            cx.background_executor().timer(EVERY).await;
        })
        .detach();
    }

    /// Brings a port of the server here, and goes on with the port it got.
    fn web_tunnel(
        &mut self,
        sid: &str,
        address: String,
        port: u16,
        then: impl FnOnce(&mut Self, u16, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.server(sid).web.tunnels.get(&port) {
            let local = open.local_port;
            return then(self, local, cx);
        }
        let (core, sid) = (bridge::core(cx), sid.to_string());
        cx.spawn(async move |this, cx| {
            let s = sid.clone();
            let open = async move { api::server_tunnel(&core, s, address, port).await };
            let tunnel = bridge::run(open).await;
            let _ = this.update(cx, |this, cx| {
                match tunnel {
                    Ok(tunnel) => {
                        let local = tunnel.local_port;
                        this.server(&sid).web.tunnels.insert(port, tunnel);
                        then(this, local, cx);
                    }
                    Err(why) => this.confirm(
                        Confirm::new(format!("Port {port} didn't open here"), why)
                            .confirm_label("OK"),
                        |_, _, _| {},
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a page of the server's own in the browser here. `path` is the
    /// part after the port.
    pub fn open_server_page(
        &mut self,
        sid: &str,
        address: String,
        port: u16,
        https: bool,
        path: String,
        cx: &mut Context<Self>,
    ) {
        self.web_tunnel(
            sid,
            address,
            port,
            move |this, local, cx| {
                let scheme = if https { "https" } else { "http" };
                cx.open_url(&format!("{scheme}://localhost:{local}{path}"));
                this.set_status(
                    format!("Port {port} of the server is at localhost:{local}"),
                    cx,
                );
            },
            cx,
        );
    }

    /// A link in a terminal. One to the server's own `localhost` goes through
    /// a tunnel: here, that would be another computer.
    pub fn open_terminal_link(&mut self, sid: &str, url: &str, cx: &mut Context<Self>) {
        let remote = self
            .tabs
            .iter()
            .any(|t| t.id == sid && !api::is_local_session(sid) && self.tab_is_ssh(t));
        match api::own_address(url).filter(|_| remote) {
            Some((port, https, path)) => {
                self.open_server_page(sid, "127.0.0.1".into(), port, https, path, cx)
            }
            None => cx.open_url(url),
        }
    }

    pub(super) fn render_web(
        &mut self,
        sid: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.web_watch(sid, cx);
        let t = cx.az().clone();
        let web = &self.server(sid).web;
        let Some(found) = web.found.clone() else {
            let text = match &web.error {
                Some(why) => why.clone(),
                None => "Looking for what is open…".into(),
            };
            return self.server_note(text, cx);
        };
        let title = |text: &'static str| {
            div()
                .pt_1()
                .text_xs_tw()
                .medium()
                .text_color(t.text_muted)
                .child(text)
        };
        let https = found.ports.iter().any(|p| p.port == 443);
        let sites = found.sites.iter().enumerate().map(|(i, name)| {
            let scheme = if https { "https" } else { "http" };
            let url = format!("{scheme}://{name}");
            row(&t)
                .child(icon(IconName::Globe).size(15.).color(t.host_blue))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm_tw()
                        .text_color(t.text)
                        .child(name.clone()),
                )
                .child(
                    button(("site", i))
                        .secondary()
                        .bar()
                        .label("Open")
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                )
        });
        let sites: Vec<_> = sites.collect();
        let (pages, others): (Vec<&Port>, Vec<&Port>) =
            found.ports.iter().partition(|p| p.web.is_some());
        // Everybody who is here knows about SSH.
        let others: Vec<&Port> = others.into_iter().filter(|p| p.port != 22).collect();
        let nothing = sites.is_empty() && pages.is_empty();
        let pages: Vec<_> = pages
            .into_iter()
            .map(|p| self.render_port(sid, p, cx))
            .collect();
        let others: Vec<_> = others
            .into_iter()
            .map(|p| self.render_port(sid, p, cx))
            .collect();

        let content = div()
            .id("server-web")
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pt_1()
            .pb_4()
            .when(found.no_tunnels, |d| {
                d.child(
                    div()
                        .text_xs_tw()
                        .text_color(t.host_orange)
                        .child("This server doesn't allow tunnels (AllowTcpForwarding in /etc/ssh/sshd_config), so its pages can't be opened from here."),
                )
            })
            .when(!sites.is_empty(), |d| {
                d.child(title("Websites")).children(sites)
            })
            .when(!pages.is_empty(), |d| {
                d.child(title("Programs with a page")).children(pages)
            })
            .when(nothing, |d| {
                d.child(
                    div()
                        .text_sm_tw()
                        .text_color(t.text_muted)
                        .child("No page yet. Start your program: it shows up here by itself."),
                )
            })
            .when(!others.is_empty(), |d| {
                d.child(title("Other open ports")).children(others)
            });
        crate::ui::scroll::vscroll("server-web-scroll", content, window, cx)
            .flex_1()
            .into_any_element()
    }

    fn render_port(&self, sid: &str, p: &Port, cx: &Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let web = self.server_panel.servers.get(sid).map(|s| &s.web);
        let local = web.and_then(|w| Some(w.tunnels.get(&p.port)?.local_port));
        let port = p.port;
        let name = p.web.as_ref().and_then(|w| w.title.clone());
        let name = name
            .or_else(|| p.usual.map(str::to_string))
            .or_else(|| p.program.clone());
        let mut facts = Vec::new();
        facts.extend(name.as_ref().map(|_| format!("port {port}")));
        facts.extend(
            p.program
                .clone()
                .filter(|program| Some(program) != name.as_ref()),
        );
        let name = name.unwrap_or_else(|| format!("Port {port}"));
        facts.push(
            if p.public {
                "open to others"
            } else {
                "only here"
            }
            .into(),
        );

        let (s, address) = (sid.to_string(), p.address.clone());
        let mut act = div().flex().flex_none().items_center().gap_1();
        if let Some(local) = local {
            let s = sid.to_string();
            act = act.child(
                div()
                    .id(("tunnel-stop", port as usize))
                    .rounded_md_tw()
                    .p(px(3.))
                    .cursor_pointer()
                    .text_color(t.text_muted)
                    .hover(|d| d.bg(t.bg_card_hover).text_color(t.text))
                    .tooltip(crate::ui::tooltip::text(format!(
                        "Close it here (localhost:{local})"
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.server(&s).web.tunnels.remove(&port);
                        cx.notify();
                    }))
                    .child(icon(IconName::X).size(14.)),
            );
        }
        act = act.child(match &p.web {
            Some(web) => {
                let https = web.https;
                button(("page-open", port as usize))
                    .primary()
                    .bar()
                    .label("Open")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_server_page(&s, address.clone(), port, https, String::new(), cx)
                    }))
            }
            None => button(("port-open", port as usize))
                .secondary()
                .bar()
                .label(if local.is_some() { "Copy" } else { "Use here" })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.web_tunnel(
                        &s,
                        address.clone(),
                        port,
                        |this, local, cx| {
                            let here = format!("localhost:{local}");
                            this.set_status(format!("Copied: {here}"), cx);
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(here));
                        },
                        cx,
                    )
                })),
        });
        let glyph = if p.web.is_some() {
            icon(IconName::Globe).size(15.).color(t.host_green)
        } else {
            icon(IconName::Network).size(15.).color(t.text_muted)
        };
        row(&t)
            .child(glyph)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_sm_tw().text_color(t.text).child(name))
                    .child(
                        div()
                            .truncate()
                            .text_xs_tw()
                            .text_color(t.text_muted)
                            .child(facts.join(" · ")),
                    )
                    .children(local.map(|local| {
                        div()
                            .text_xs_tw()
                            .text_color(t.host_green)
                            .child(format!("Here at localhost:{local}"))
                    })),
            )
            .child(act)
            .into_any_element()
    }
}

fn row(t: &crate::theme::Tokens) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .rounded_lg_tw()
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.bg_card)
        .px_3()
        .py_2()
}
