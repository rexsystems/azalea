//! The panel beside a terminal that looks after its server: how it is doing
//! right now, what is wrong with it, its logs, and what it has open.

mod chart;
mod checkup;
mod logs;
mod minecraft;
mod now;
mod web;

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, px, AnyElement, Context, DispatchPhase, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, SharedString, Window,
};

use crate::api::{self, ServiceActed, ServiceAction};
use crate::app::{AppState, TabStatus};
use crate::bridge;
use crate::kv;
use crate::prefs;
use crate::theme::ActiveAz;
use crate::ui::icon::{icon, IconName};
use crate::ui::motion::{panel_in, rise_in};
use crate::ui::overlay::Confirm;
use crate::ui::style::Tw;

const WIDTH_KEY: &str = "azalea-server-panel-width";
const MIN_WIDTH: f32 = 320.;
const DEFAULT_WIDTH: f32 = 400.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServerTab {
    #[default]
    Now,
    Checkup,
    Logs,
    Web,
    /// Only where there is a game.
    Minecraft,
}

impl ServerTab {
    fn label(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Checkup => "Check-up",
            Self::Logs => "Logs",
            Self::Web => "Websites",
            Self::Minecraft => "Minecraft",
        }
    }

    /// Label, what it is, icon and words to find it by.
    pub fn in_palette(self) -> (&'static str, &'static str, IconName, &'static str) {
        match self {
            Self::Now => (
                "How it is doing now",
                "Processor, memory, disks, network and what runs",
                IconName::Gauge,
                "monitor cpu ram htop top processes kill load",
            ),
            Self::Checkup => (
                "What is wrong with it?",
                "Disks, memory, services, certificates, open ports, updates",
                IconName::Stethoscope,
                "check health problems errors diagnose",
            ),
            Self::Logs => (
                "Follow a log",
                "Of a service, a file or a container",
                IconName::Logs,
                "logs journalctl tail errors",
            ),
            Self::Web => (
                "Open its website",
                "Pages and ports it has open, through a tunnel",
                IconName::Globe,
                "browser localhost port forward tunnel http site",
            ),
            Self::Minecraft => (
                "Minecraft server",
                "Players, console, speed, start and stop, backups",
                IconName::Cube,
                "game paper spigot fabric forge tps rcon world players console restart",
            ),
        }
    }
}

#[derive(Default)]
pub struct ServerPanel {
    open: bool,
    tab: ServerTab,
    width: Option<f32>,
    resizing: Option<(f32, f32)>,
    /// What is known about each server, by terminal session.
    servers: HashMap<String, Server>,
}

/// One server as the panel sees it.
#[derive(Default)]
struct Server {
    now: now::Now,
    checkup: checkup::Checkup,
    logs: logs::Logs,
    web: web::Web,
    minecraft: minecraft::Minecraft,
}

fn fit_width(width: f32, window: f32) -> f32 {
    // The terminal keeps some room.
    width.clamp(MIN_WIDTH, (window * 0.7).max(MIN_WIDTH))
}

impl AppState {
    /// The terminal session whose server the panel shows.
    fn server_sid(&self) -> Option<String> {
        let tab = self.active_tab()?;
        let ssh = !api::is_local_session(&tab.id) && self.tab_is_ssh(tab);
        (self.viewing_terminal && ssh).then(|| tab.id.clone())
    }

    /// The name of the server the panel is about, terminal on screen or not.
    pub fn server_name(&self) -> Option<String> {
        let tab = self.active_tab()?;
        let ssh = !api::is_local_session(&tab.id) && self.tab_is_ssh(tab);
        ssh.then(|| tab.title.clone())
    }

    fn server(&mut self, sid: &str) -> &mut Server {
        self.server_panel
            .servers
            .entry(sid.to_string())
            .or_default()
    }

    /// What there is to see about the server of the terminal on screen.
    pub fn server_tabs(&self) -> Vec<ServerTab> {
        let tab = self.active_tab().map(|tab| tab.id.as_str());
        let server = tab.and_then(|sid| self.server_panel.servers.get(sid));
        let mut tabs = vec![
            ServerTab::Now,
            ServerTab::Checkup,
            ServerTab::Logs,
            ServerTab::Web,
        ];
        if prefs::show_minecraft() && server.is_some_and(|s| s.minecraft.is_here()) {
            tabs.push(ServerTab::Minecraft);
        }
        tabs
    }

    /// The tab on screen: the last one, if this server has it.
    fn server_tab(&self) -> ServerTab {
        let tab = self.server_panel.tab;
        if self.server_tabs().contains(&tab) {
            tab
        } else {
            ServerTab::Now
        }
    }

    /// Whether the panel is on screen with this tab, for this session.
    fn server_shown(&self, sid: &str, tab: ServerTab) -> bool {
        self.server_panel.open
            && self.server_tab() == tab
            && self.server_sid().as_deref() == Some(sid)
    }

    pub fn server_panel_open(&self) -> bool {
        self.server_panel.open && self.server_sid().is_some()
    }

    pub fn toggle_server_panel(&mut self, cx: &mut Context<Self>) {
        self.server_panel.open = !self.server_panel.open;
        if self.server_panel.open {
            self.ai_panel_session_id = None;
        }
        cx.notify();
    }

    pub fn open_server_panel(&mut self, tab: ServerTab, cx: &mut Context<Self>) {
        self.server_panel.tab = tab;
        self.server_panel.open = true;
        self.ai_panel_session_id = None;
        cx.notify();
    }

    pub fn close_server_panel(&mut self, cx: &mut Context<Self>) {
        self.server_panel.open = false;
        cx.notify();
    }

    /// A terminal closed: nobody asks about its server there anymore.
    pub fn forget_server(&mut self, sid: &str) {
        self.server_panel.servers.remove(sid);
    }

    fn server_host(&self, sid: &str) -> Option<String> {
        let tab = self.tabs.iter().find(|t| t.id == sid)?;
        Some(tab.host_id.clone())
    }

    /// Does something as root on the server behind a terminal session.
    pub fn server_as_root(
        &mut self,
        sid: &str,
        then: impl Fn(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(host_id) = self.server_host(sid) {
            self.as_root(host_id, Rc::new(then), cx);
        }
    }

    /// Stopping or restarting takes a yes first.
    pub fn server_ask_service(
        &mut self,
        sid: &str,
        name: String,
        action: ServiceAction,
        cx: &mut Context<Self>,
    ) {
        let sid = sid.to_string();
        // Without sshd the way back in is gone.
        let ssh = matches!(name.as_str(), "ssh" | "sshd");
        let confirm = match action {
            ServiceAction::Start => return self.server_service(sid, name, action, cx),
            ServiceAction::Stop => Confirm::new(
                format!("Stop {name}?"),
                if ssh {
                    "This is the SSH server. Once it stops, nobody can connect to this server over SSH until it is started from its console."
                } else {
                    "What it serves goes down until it is started again."
                },
            )
            .confirm_label("Stop"),
            ServiceAction::Restart => Confirm::new(
                format!("Restart {name}?"),
                "What it serves goes down for a moment.",
            )
            .confirm_label("Restart"),
        };
        self.confirm(
            confirm.danger(),
            move |this, _, cx| this.server_service(sid.clone(), name.clone(), action, cx),
            cx,
        );
    }

    /// Starts, stops or restarts a service, as root when it takes that.
    pub fn server_service(
        &mut self,
        sid: String,
        name: String,
        action: ServiceAction,
        cx: &mut Context<Self>,
    ) {
        let core = bridge::core(cx);
        let verb = match action {
            ServiceAction::Start => "Starting",
            ServiceAction::Stop => "Stopping",
            ServiceAction::Restart => "Restarting",
        };
        self.set_status(format!("{verb} {name}…"), cx);
        if action != ServiceAction::Stop {
            self.checkup_starting(&sid, Some(&name));
        }
        cx.spawn(async move |this, cx| {
            let (s, n) = (sid.clone(), name.clone());
            let done =
                bridge::run(async move { api::service_act(&core, s, n, action).await }).await;
            let _ = this.update(cx, |this, cx| match done {
                Ok(ServiceActed::Done) => {
                    let past = match action {
                        ServiceAction::Start => "started",
                        ServiceAction::Stop => "stopped",
                        ServiceAction::Restart => "restarted",
                    };
                    this.set_status(format!("{name} {past}"), cx);
                    this.checkup_started(&sid, &name, cx);
                }
                Ok(ServiceActed::NeedsPassword) => {
                    this.checkup_starting(&sid, None);
                    this.server_as_root(
                        &sid,
                        move |this, root, cx| this.server_service(root, name.clone(), action, cx),
                        cx,
                    );
                }
                Err(why) => {
                    this.checkup_starting(&sid, None);
                    this.set_status("", cx);
                    this.tell(format!("{name} is as it was"), why, cx);
                }
            });
        })
        .detach();
    }

    pub fn render_server_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let sid = self.server_sid().filter(|_| self.server_panel.open)?;
        let session = self.tabs.iter().find(|t| t.id == sid)?.clone();
        let t = cx.az().clone();
        if session.status == TabStatus::Connected && prefs::show_minecraft() {
            self.minecraft_look_for(&sid, cx);
        }
        let tab = self.server_tab();

        let mut tabs = div().flex().flex_none().flex_wrap().px_2p5().pt_2().pb_1();
        for each in self.server_tabs() {
            let on = each == tab;
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("server-tab-{}", each.label())))
                    .rounded_md_tw()
                    .px(px(7.))
                    .py(px(4.))
                    .cursor_pointer()
                    .text_sm_tw()
                    .bg(if on {
                        t.accent_muted
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if on { t.text } else { t.text_muted })
                    .hover(|s| s.text_color(t.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.server_panel.tab = each;
                        cx.notify();
                    }))
                    .child(each.label()),
            );
        }
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(t.border_subtle)
            .px_3()
            .py_2()
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(icon(IconName::Gauge).size(16.).color(t.text_secondary))
                    .child(
                        div()
                            .truncate()
                            .text_sm_tw()
                            .semibold()
                            .text_color(t.text)
                            .child(session.title.clone()),
                    ),
            )
            .child(
                div()
                    .id("server-close")
                    .flex_none()
                    .rounded_md_tw()
                    .p_1p5()
                    .cursor_pointer()
                    .text_color(t.text_muted)
                    .hover(|s| s.bg(t.bg_card_hover).text_color(t.text))
                    .tooltip(crate::ui::tooltip::text("Close"))
                    .on_click(cx.listener(|this, _, _, cx| this.close_server_panel(cx)))
                    .child(icon(IconName::X).size(15.)),
            );

        let body = if session.status == TabStatus::Connected {
            match tab {
                ServerTab::Now => self.render_now(&sid, window, cx),
                ServerTab::Checkup => self.render_checkup(&sid, window, cx),
                ServerTab::Logs => self.render_logs(&sid, window, cx),
                ServerTab::Web => self.render_web(&sid, window, cx),
                ServerTab::Minecraft => self.render_minecraft(&sid, window, cx),
            }
        } else {
            self.server_note("Not connected right now.", cx)
        };

        let width = self.server_panel.width.unwrap_or_else(|| {
            let kept = kv::get(WIDTH_KEY).and_then(|w| w.parse().ok());
            kept.unwrap_or(DEFAULT_WIDTH)
        });
        let width = fit_width(width, f32::from(window.viewport_size().width));
        Some(panel_in(
            "server-panel-in",
            div()
                .id("server-panel")
                .relative()
                .flex()
                .flex_col()
                .h_full()
                .flex_none()
                .w(px(width))
                .bg(t.bg_panel)
                .border_l_1()
                .border_color(t.border_subtle)
                .child(header)
                .child(tabs)
                .child(rise_in(
                    ("server-tab-in", tab as usize),
                    div().flex().flex_col().flex_1().min_h_0().child(body),
                ))
                .children(self.server_resize(width, cx)),
        ))
    }

    /// The left edge, which can be dragged.
    fn server_resize(&self, width: f32, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let resizing = self.server_panel.resizing;
        let handle = div()
            .id("server-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(4.))
            .cursor_col_resize()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.server_panel.resizing = Some((f32::from(ev.position.x), width));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let entity = cx.entity();
        let tracker = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let Some((from, width)) = resizing else {
                    return;
                };
                let this = entity.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let all = f32::from(window.viewport_size().width);
                    let wanted = width + from - f32::from(ev.position.x);
                    this.update(cx, |this, cx| {
                        this.server_panel.width = Some(fit_width(wanted, all));
                        cx.notify();
                    });
                });
                let this = entity.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    this.update(cx, |this, cx| {
                        this.server_panel.resizing = None;
                        if let Some(width) = this.server_panel.width {
                            kv::set(WIDTH_KEY, format!("{}", width.round()));
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0();
        [tracker.into_any_element(), handle.into_any_element()]
    }

    /// One line where a tab has nothing else to show.
    fn server_note(&self, text: impl Into<SharedString>, cx: &Context<Self>) -> AnyElement {
        div()
            .px_3()
            .py_4()
            .text_sm_tw()
            .text_color(cx.az().text_muted)
            .child(text.into())
            .into_any_element()
    }
}
