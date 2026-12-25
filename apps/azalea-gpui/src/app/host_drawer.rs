//! AddServerDrawer.tsx: add or edit a saved host in the right-hand drawer.

use azalea_core::models::{Host, HostOptions, HOST_COLORS};
use gpui::{
    div, prelude::*, px, AnyElement, Context, ElementId, Entity, Focusable, SharedString, Window,
};
use gpui_component::input::{InputState, Textarea, TextareaState};

use super::state::AppState;
use crate::theme::{mix, ActiveAz};
use crate::ui::field::{bare_input, is_focused, set_value, text_field, value};
use crate::ui::icon::{icon, IconName};
use crate::ui::style::{r, Tw};
use crate::ui::{button, checkbox, drawer, opt, select};
use crate::util::{parse_baud_input, parse_port_input, validate_host_form, HostFormValues};

pub struct HostDrawerForm {
    name: Entity<InputState>,
    hostname: Entity<InputState>,
    port_input: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    tag_draft: Entity<InputState>,
    notes: Entity<TextareaState>,
    startup: Entity<InputState>,
    keepalive: Entity<InputState>,
    /// The tmux session kept on the server.
    tmux_name: Entity<InputState>,
    /// Serial line settings, "8N1".
    serial_line: Entity<InputState>,
    /// Serial ports found on this computer: (device, description).
    serial_ports: Vec<(String, String)>,
    certificate: Entity<InputState>,
    mac: Entity<InputState>,
    proxy_jump: Entity<InputState>,
    /// HTTP or SOCKS5 proxy for the first connection.
    proxy: Entity<InputState>,
    /// SetEnv, one NAME=value per line.
    env: Entity<TextareaState>,
    /// The jump host is typed as `user@host:port` instead of picked.
    custom_jump: bool,
    port: i64,
    group_id: Option<String>,
    key_id: Option<String>,
    options: HostOptions,
    show_advanced: bool,
    saving: bool,
    error: Option<SharedString>,
    name_touched: bool,
    /// The name as of the last render, and the name the form filled in itself.
    last_name: String,
    auto_name: String,
    tag_focused: bool,
}

/// Select value for "type the jump host instead".
const CUSTOM_JUMP: &str = "__proxy_jump__";

fn host_color_label(c: &str) -> &'static str {
    match c {
        "red" => "Red",
        "orange" => "Orange",
        "yellow" => "Yellow",
        "green" => "Green",
        "blue" => "Blue",
        _ => "Purple",
    }
}

/// Hosts whose jump chain passes through `id`, which must not become its jump host.
fn depends_on(hosts: &[Host], candidate: &Host, id: &str) -> bool {
    let mut next = Some(candidate.id.clone());
    for _ in 0..6 {
        let Some(n) = next else { return false };
        if n == id {
            return true;
        }
        next = hosts
            .iter()
            .find(|h| h.id == n)
            .and_then(|h| h.options.jump_host_id.clone());
    }
    false
}

fn add_tags(tags: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let tag: String = part.trim().chars().take(32).collect();
        if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            tags.push(tag);
        }
    }
    tags.truncate(12);
}

impl AppState {
    fn new_host_form(&self, window: &mut Window, cx: &mut Context<Self>) -> HostDrawerForm {
        let editing = self.editing_host.clone();
        let is_edit = editing.is_some();
        let mk = |window: &mut Window, cx: &mut Context<Self>, ph: &str, v: &str| {
            let (ph, v) = (ph.to_string(), v.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(ph).default_value(v))
        };
        let (name, hostname, port, username, group_id, key_id, mac, options) = match &editing {
            Some(h) => (
                h.name.clone(),
                h.hostname.clone(),
                h.port,
                h.username.clone(),
                h.group_id.clone(),
                h.key_id.clone(),
                h.mac_address.clone().unwrap_or_default(),
                h.options.clone(),
            ),
            None => {
                let init = self.drawer_initial.clone().unwrap_or_default();
                (
                    init.name.unwrap_or_default(),
                    init.hostname.unwrap_or_default(),
                    init.port.unwrap_or(22),
                    init.username.unwrap_or_else(|| "root".into()),
                    self.default_group_id.clone(),
                    None,
                    String::new(),
                    HostOptions {
                        forward_x11: init.forward_x11.unwrap_or(false),
                        ..HostOptions::default()
                    },
                )
            }
        };
        let notes_value = options.notes.clone().unwrap_or_default();
        let notes = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("Anything worth remembering about this server")
                .default_value(notes_value)
        });
        let env_value = options
            .env
            .iter()
            .map(|v| format!("{}={}", v.name, v.value))
            .collect::<Vec<_>>()
            .join("\n");
        let env = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("LANG=en_US.UTF-8")
                .default_value(env_value)
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if is_edit {
                    "Leave blank to keep current"
                } else {
                    "Optional"
                })
                .masked(true)
        });
        let show_advanced = options.jump_host_id.is_some()
            || options.proxy_jump.is_some()
            || options.proxy.is_some()
            || !options.env.is_empty()
            || options.startup_command.is_some()
            || options.keepalive_secs.is_some()
            || options.certificate.is_some()
            || options.use_agent
            || options.forward_agent
            || options.mosh
            || options.tmux.is_some()
            || options.telnet
            || options.forward_x11
            || options.legacy_algorithms
            || options.record_sessions;
        let custom_jump = options.jump_host_id.is_none() && options.proxy_jump.is_some();
        HostDrawerForm {
            name: mk(window, cx, "My server", &name),
            hostname: mk(window, cx, "192.168.1.10 or server.example.com", &hostname),
            port_input: mk(window, cx, "22", &port.to_string()),
            username: mk(window, cx, "", &username),
            password,
            tag_draft: mk(window, cx, "web, prod, eu-west", ""),
            notes,
            startup: mk(
                window,
                cx,
                "Optional",
                options.startup_command.as_deref().unwrap_or(""),
            ),
            keepalive: mk(
                window,
                cx,
                "30",
                &options
                    .keepalive_secs
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
            ),
            tmux_name: mk(
                window,
                cx,
                azalea_core::sessions::tmux::DEFAULT_SESSION,
                options.tmux.as_deref().unwrap_or(""),
            ),
            serial_line: mk(
                window,
                cx,
                "8N1",
                &options
                    .serial
                    .as_ref()
                    .map(|s| s.short())
                    .unwrap_or_else(|| "8N1".into()),
            ),
            serial_ports: if options.serial.is_some() {
                azalea_core::sessions::serial::list_ports()
            } else {
                Vec::new()
            },
            certificate: mk(
                window,
                cx,
                "ssh-ed25519-cert-v01@openssh.com AAAA…",
                options.certificate.as_deref().unwrap_or(""),
            ),
            mac: mk(window, cx, "AA:BB:CC:DD:EE:FF", &mac),
            proxy_jump: mk(
                window,
                cx,
                "ops@bastion.example.com:22",
                options.proxy_jump.as_deref().unwrap_or(""),
            ),
            proxy: mk(
                window,
                cx,
                "socks5://127.0.0.1:1080",
                options.proxy.as_deref().unwrap_or(""),
            ),
            env,
            custom_jump,
            port,
            group_id,
            key_id,
            options,
            show_advanced,
            saving: false,
            error: None,
            name_touched: false,
            last_name: name,
            auto_name: String::new(),
            tag_focused: false,
        }
    }

    /// The effects AddServerDrawer runs on each change.
    fn sync_host_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_edit = self.editing_host.is_some();
        let Some(f) = self.host_form.as_mut() else {
            return;
        };
        // nameTouched
        let name = value(&f.name, cx);
        if name != f.last_name {
            if name != f.auto_name {
                f.name_touched = true;
            }
            f.last_name = name.clone();
        }
        // Fill the display name from the address until the user types one.
        let hostname = value(&f.hostname, cx);
        if !is_edit && !f.name_touched && !hostname.is_empty() && name.is_empty() {
            // A serial device: its own name (ttyUSB0, COM3).
            let base = if f.options.serial.is_some() {
                hostname.rsplit(['/', '\\']).next().unwrap_or(&hostname)
            } else {
                hostname.as_str()
            };
            let short = base
                .split('.')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(base)
                .to_string();
            f.auto_name = short.clone();
            f.last_name = short.clone();
            set_value(&f.name, short, window, cx);
        }
        // The port keeps its last valid number.
        let port_text = value(&f.port_input, cx);
        if port_text != f.port.to_string() {
            let parsed = if f.options.serial.is_some() {
                parse_baud_input(&port_text)
            } else {
                parse_port_input(&port_text)
            };
            if let Some(p) = parsed {
                f.port = p;
            }
            if port_text != f.port.to_string() {
                set_value(&f.port_input, f.port.to_string(), window, cx);
            }
        }
        // A comma in the tag box adds what was typed.
        let draft = value(&f.tag_draft, cx);
        if draft.contains(',') {
            let mut tags = f.options.tags.clone();
            add_tags(&mut tags, &draft);
            f.options.tags = tags;
            set_value(&f.tag_draft, "", window, cx);
        }
        // onBlur adds the draft too.
        let focused = is_focused(&f.tag_draft, window, cx);
        if f.tag_focused && !focused {
            let draft = value(&f.tag_draft, cx);
            if !draft.trim().is_empty() {
                let mut tags = f.options.tags.clone();
                add_tags(&mut tags, &draft);
                f.options.tags = tags;
                set_value(&f.tag_draft, "", window, cx);
            }
        }
        f.tag_focused = focused;
    }

    fn host_form_submit(&mut self, connect_after: bool, cx: &mut Context<Self>) {
        let Some(f) = self.host_form.as_mut() else {
            return;
        };
        let mut values = HostFormValues {
            name: value(&f.name, cx),
            hostname: value(&f.hostname, cx),
            port: f.port,
            username: value(&f.username, cx),
            auth_type: "password".into(),
            key_id: f.key_id.clone(),
            group_id: f.group_id.clone(),
            password: value(&f.password, cx),
            mac_address: value(&f.mac, cx),
            options: f.options.clone(),
        };
        if values.options.serial.is_some() {
            // A serial line has no login of its own.
            values.username.clear();
        }
        let notes = f.notes.read(cx).value().to_string();
        values.options.notes = (!notes.is_empty()).then_some(notes);
        let startup = value(&f.startup, cx);
        values.options.startup_command = (!startup.is_empty()).then_some(startup);
        // Empty: the default; 0 turns keepalives off.
        values.options.keepalive_secs = value(&f.keepalive, cx).trim().parse::<u32>().ok();
        let cert = value(&f.certificate, cx).trim().to_string();
        values.options.certificate = (!cert.is_empty()).then_some(cert);
        if values.options.tmux.is_some() {
            values.options.tmux = Some(azalea_core::sessions::tmux::clean_name(&value(
                &f.tmux_name,
                cx,
            )));
        }
        if let Some(serial) = values.options.serial.clone() {
            let line = value(&f.serial_line, cx);
            match azalea_core::models::SerialSettings::parse_short(&line, &serial.flow) {
                Some(s) => values.options.serial = Some(s),
                None => {
                    f.error = Some(
                        "Line settings look like 8N1 (data bits, parity N/E/O, stop bits).".into(),
                    );
                    cx.notify();
                    return;
                }
            }
        }
        let proxy = value(&f.proxy, cx).trim().to_string();
        if !proxy.is_empty() {
            if let Err(err) = azalea_core::sessions::proxy::parse_proxy(&proxy) {
                f.error = Some(err.to_string().into());
                cx.notify();
                return;
            }
        }
        values.options.proxy = (!proxy.is_empty()).then_some(proxy);
        let env_text = f.env.read(cx).value().to_string();
        match azalea_core::models::parse_env_lines(&env_text) {
            Ok(env) => values.options.env = env,
            Err(err) => {
                f.error = Some(format!("Environment: {err}").into());
                cx.notify();
                return;
            }
        }
        if f.custom_jump {
            let spec = value(&f.proxy_jump, cx).trim().to_string();
            values.options.jump_host_id = None;
            if !spec.is_empty() {
                if let Err(err) = azalea_core::sessions::connect::parse_proxy_jump(&spec, "root") {
                    f.error = Some(err.to_string().into());
                    cx.notify();
                    return;
                }
            }
            values.options.proxy_jump = (!spec.is_empty()).then_some(spec);
        } else {
            values.options.proxy_jump = None;
        }
        if let Some(err) = validate_host_form(&values) {
            f.error = Some(err.into());
            cx.notify();
            return;
        }
        let key_id = values
            .key_id
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(String::from);
        let has_password = !values.password.trim().is_empty();
        values.auth_type = if key_id.is_some() {
            "key"
        } else if has_password {
            "password"
        } else {
            "none"
        }
        .into();
        values.key_id = key_id;
        values.hostname = values.hostname.trim().to_string();
        values.username = values.username.trim().to_string();
        let trimmed = values.name.trim().to_string();
        values.name = if trimmed.is_empty() {
            values
                .hostname
                .split('.')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&values.hostname)
                .to_string()
        } else {
            trimmed
        };
        let draft = value(&f.tag_draft, cx);
        if !draft.trim().is_empty() {
            values.options.tags.extend(
                draft
                    .split(',')
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty()),
            );
        }
        f.saving = true;
        f.error = None;
        match self.submit_host(values, connect_after, cx) {
            Ok(()) => {
                self.host_form = None;
                self.close_drawer(cx);
            }
            Err(e) => {
                if let Some(f) = self.host_form.as_mut() {
                    f.saving = false;
                    f.error = Some(e.into());
                }
                cx.notify();
            }
        }
    }

    /// The serial console switch and, when on, the ports found and the
    /// line settings.
    fn render_serial_block(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.az().clone();
        let view = cx.entity().downgrade();
        let Some(f) = self.host_form.as_ref() else {
            return div().into_any_element();
        };
        let on = f.options.serial.is_some();
        let v_toggle = view.clone();
        let mut block = div().flex().flex_col().gap_3().child(
            checkbox("drawer-serial", "Serial console", on)
                .description("A USB-serial adapter or COM port instead of the network: routers, switches, Raspberry Pi, ESP32, UPSes. Pick the port and the baud rate (115200 for most, 9600 for older Cisco gear).")
                .on_change(move |on, window, cx| {
                    let _ = v_toggle.update(cx, |this, cx| {
                        if let Some(f) = this.host_form.as_mut() {
                            if on {
                                f.options.serial = Some(Default::default());
                                f.options.telnet = false;
                                f.options.mosh = false;
                                f.serial_ports = azalea_core::sessions::serial::list_ports();
                                f.port = 115_200;
                                set_value(&f.port_input, "115200", window, cx);
                                let host = value(&f.hostname, cx);
                                if host.trim().is_empty() {
                                    if let Some((dev, _)) = f.serial_ports.first() {
                                        set_value(&f.hostname, dev.clone(), window, cx);
                                    }
                                }
                            } else {
                                f.options.serial = None;
                                if f.port > 65535 || f.port == 9600 || f.port == 115_200 {
                                    f.port = 22;
                                    set_value(&f.port_input, "22", window, cx);
                                }
                            }
                        }
                        cx.notify();
                    });
                }),
        );
        if !on {
            return block.into_any_element();
        }
        // Ports found on this computer, one click to pick.
        let mut ports = div().flex().flex_wrap().gap_2();
        if f.serial_ports.is_empty() {
            ports = ports.child(
                div()
                    .text_xs_tw()
                    .text_color(t.text_muted)
                    .child("No serial ports found. Plug the adapter in, then refresh."),
            );
        }
        for (i, (dev, desc)) in f.serial_ports.iter().enumerate() {
            let v = view.clone();
            let d = dev.clone();
            let label = if desc.is_empty() {
                dev.clone()
            } else {
                format!("{dev} · {desc}")
            };
            ports = ports.child(
                button(ElementId::Name(format!("serial-port-{i}").into()))
                    .secondary()
                    .xs()
                    .icon(IconName::EthernetPort, 12.)
                    .label(label)
                    .on_click(move |_, window, cx| {
                        let d = d.clone();
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                set_value(&f.hostname, d, window, cx);
                            }
                            cx.notify();
                        });
                    }),
            );
        }
        let v_refresh = view.clone();
        ports = ports.child(
            button("serial-refresh")
                .ghost()
                .xs()
                .icon(IconName::RefreshCw, 12.)
                .label("Refresh")
                .on_click(move |_, _, cx| {
                    let _ = v_refresh.update(cx, |this, cx| {
                        if let Some(f) = this.host_form.as_mut() {
                            f.serial_ports = azalea_core::sessions::serial::list_ports();
                        }
                        cx.notify();
                    });
                }),
        );
        block = block.child(ports);
        let flow = f
            .options
            .serial
            .as_ref()
            .map(|s| s.flow.clone())
            .unwrap_or_else(|| "none".into());
        let v_flow = view.clone();
        block = block.child(
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .w(px(104.))
                        .flex_none()
                        .child(text_field(&f.serial_line).label("Line").mono()),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        select(
                            "drawer-serial-flow",
                            flow,
                            vec![
                                opt("none", "No flow control"),
                                opt("hardware", "Hardware (RTS/CTS)"),
                                opt("software", "Software (XON/XOFF)"),
                            ],
                        )
                        .label("Flow control")
                        .on_change(move |id, _, cx| {
                            let id = id.to_string();
                            let _ = v_flow.update(cx, |this, cx| {
                                if let Some(s) = this
                                    .host_form
                                    .as_mut()
                                    .and_then(|f| f.options.serial.as_mut())
                                {
                                    s.flow = id;
                                }
                                cx.notify();
                            });
                        }),
                    ),
                ),
        );
        if cfg!(target_os = "linux") {
            block = block.child(div().text_xs_tw().text_color(t.text_muted).child(
                "On Linux your user needs to be in the dialout group to open serial ports.",
            ));
        }
        block.into_any_element()
    }

    pub fn render_host_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.show_host_drawer() {
            self.host_form = None;
            return None;
        }
        if self.pages.drawer_opened || self.host_form.is_none() {
            self.pages.drawer_opened = false;
            self.host_form = Some(self.new_host_form(window, cx));
        }
        self.sync_host_form(window, cx);
        let t = cx.az().clone();
        let is_edit = self.editing_host.is_some();
        let editing = self.editing_host.clone();
        let groups = self.groups.clone();
        let keys = self.keys.clone();
        let all_hosts: Vec<Host> = self
            .hosts
            .iter()
            .filter(|h| Some(&h.id) != editing.as_ref().map(|e| &e.id))
            .cloned()
            .collect();
        let jump_candidates: Vec<Host> = all_hosts
            .iter()
            .filter(|h| {
                editing
                    .as_ref()
                    .is_none_or(|e| !depends_on(&all_hosts, h, &e.id))
            })
            .cloned()
            .collect();
        let f = self.host_form.as_ref()?;
        let view = cx.entity().downgrade();

        let section_title = |text: &'static str| {
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .child(text)
        };
        let label = |text: &'static str| {
            div()
                .text_sm_tw()
                .medium()
                .text_color(t.text_secondary)
                .child(text)
        };
        let hint = |text: &'static str| div().text_xs_tw().text_color(t.text_muted).child(text);

        let serial_on = f.options.serial.is_some();
        let mut body = div().flex().flex_col().gap_5();
        body = body
            .child(section_title("Connection"))
            .child(
                text_field(&f.name)
                    .label("Display name")
                    .hint("Shown in your host list"),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(
                        text_field(&f.hostname).label(if serial_on {
                            "Serial port"
                        } else {
                            "Address"
                        }),
                    ))
                    .child(
                        div()
                            .w(px(if serial_on { 104. } else { 80. }))
                            .flex_none()
                            .child(text_field(&f.port_input).label(if serial_on {
                                "Baud"
                            } else {
                                "Port"
                            })),
                    ),
            );
        body = body.child(self.render_serial_block(window, cx));
        let f = self.host_form.as_ref()?;
        if !serial_on {
            body = body.child(text_field(&f.username).label("Username"));
        }

        if !groups.is_empty() {
            let mut opts = vec![opt("", "No group").icon(IconName::WindowClose)];
            opts.extend(
                groups
                    .iter()
                    .map(|g| opt(g.id.clone(), g.name.clone()).icon(IconName::Folder)),
            );
            let v = view.clone();
            body = body.child(
                select("drawer-group", f.group_id.clone().unwrap_or_default(), opts)
                    .label("Group")
                    .icon(IconName::Folder)
                    .on_change(move |id, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.group_id = (!id.is_empty()).then(|| id.to_string());
                            }
                            cx.notify();
                        });
                    }),
            );
        }

        // Label color
        let current_color = f.options.color.clone();
        let mut swatches = div().flex().flex_wrap().gap_2().child({
            let v = view.clone();
            div()
                .id("drawer-color-none")
                .rounded_lg_tw()
                .border_1()
                .px(r(0.625))
                .py(r(0.375))
                .text_xs_tw()
                .cursor_pointer()
                .border_color(if current_color.is_none() {
                    t.accent
                } else {
                    t.border_subtle
                })
                .text_color(t.text_secondary)
                .hover(move |s| s.bg(t.bg_card_hover))
                .on_click(move |_, _, cx| {
                    let _ = v.update(cx, |this, cx| {
                        if let Some(f) = this.host_form.as_mut() {
                            f.options.color = None;
                        }
                        cx.notify();
                    });
                })
                .child("None")
        });
        for color in HOST_COLORS {
            let selected = current_color.as_deref() == Some(color);
            let fill = match color {
                "red" => t.host_red,
                "orange" => t.host_orange,
                "yellow" => t.host_yellow,
                "green" => t.host_green,
                "blue" => t.host_blue,
                _ => t.host_purple,
            };
            let v = view.clone();
            swatches = swatches.child(
                div()
                    .id(ElementId::Name(format!("drawer-color-{color}").into()))
                    .flex()
                    .size_8()
                    .items_center()
                    .justify_center()
                    .rounded_lg_tw()
                    .border_1()
                    .cursor_pointer()
                    .border_color(if selected { t.text } else { t.border_subtle })
                    .tooltip(crate::ui::tooltip::text(host_color_label(color)))
                    .on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.options.color = Some(color.to_string());
                            }
                            cx.notify();
                        });
                    })
                    .child(div().size_4().rounded_full().bg(fill)),
            );
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .child(label("Label color"))
                .child(swatches)
                .child(hint(
                    "Marks the host and its terminal tabs, for example red for production.",
                )),
        );
        if current_color.is_some() {
            let v = view.clone();
            let on = f.options.color_session != Some(false);
            body = body.child(
                checkbox("drawer-color-session", "Color the terminal too", on)
                    .description("Frame and tint the terminal in this color while connected.")
                    .on_change(move |on, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.options.color_session = (!on).then_some(false);
                            }
                            cx.notify();
                        });
                    }),
            );
        }

        {
            let v = view.clone();
            body = body.child(
                checkbox(
                    "drawer-protect",
                    "Ask before risky commands",
                    f.options.protect,
                )
                .description("For production: rm -rf, reboot, DROP TABLE and long pastes.")
                .on_change(move |on, _, cx| {
                    let _ = v.update(cx, |this, cx| {
                        if let Some(f) = this.host_form.as_mut() {
                            f.options.protect = on;
                        }
                        cx.notify();
                    });
                }),
            );
        }

        // Tags
        let tags = f.options.tags.clone();
        let mut tag_box = div()
            .id("drawer-tags")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(r(0.375))
            .rounded_lg_tw()
            .border_1()
            .px_2()
            .py_2()
            .bg(t.bg_input)
            .border_color(t.border_subtle);
        for tag in &tags {
            let v = view.clone();
            let tag2 = tag.clone();
            tag_box = tag_box.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded_md_tw()
                    .border_1()
                    .px_2()
                    .py(r(0.125))
                    .text_xs_tw()
                    .border_color(t.border_subtle)
                    .text_color(t.text_secondary)
                    .child(tag.clone())
                    .child(
                        div()
                            .id(ElementId::Name(format!("drawer-tag-x-{tag}").into()))
                            .cursor_pointer()
                            .text_color(t.text_muted)
                            .on_click(move |_, _, cx| {
                                let _ = v.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.tags.retain(|t| t != &tag2);
                                    }
                                    cx.notify();
                                });
                            })
                            .child(icon(IconName::WindowClose).size(12.)),
                    ),
            );
        }
        {
            let draft_state = f.tag_draft.clone();
            let v = view.clone();
            let has_tags = !tags.is_empty();
            if has_tags {
                draft_state.update(cx, |s, cx| s.set_placeholder("", window, cx));
            } else {
                draft_state.update(cx, |s, cx| {
                    s.set_placeholder("web, prod, eu-west", window, cx)
                });
            }
            tag_box = tag_box.child(
                div()
                    .min_w(r(6.))
                    .flex_1()
                    .px_1()
                    .py(r(0.125))
                    .text_sm_tw()
                    .text_color(t.text)
                    .capture_key_down(move |ev: &gpui::KeyDownEvent, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        let _ = v.update(cx, |this, cx| {
                            let Some(f) = this.host_form.as_mut() else {
                                return;
                            };
                            let draft = value(&f.tag_draft, cx);
                            if key == "enter" && !draft.trim().is_empty() {
                                let mut tags = f.options.tags.clone();
                                add_tags(&mut tags, &draft);
                                f.options.tags = tags;
                                set_value(&f.tag_draft, "", window, cx);
                                cx.stop_propagation();
                                cx.notify();
                            } else if key == "backspace"
                                && draft.is_empty()
                                && !f.options.tags.is_empty()
                            {
                                f.options.tags.pop();
                                cx.notify();
                            }
                        });
                    })
                    .child(
                        div()
                            .h(gpui::rems(0.9375 * 1.25 / 0.875))
                            .flex()
                            .items_center()
                            .child(bare_input(&draft_state, false).text_sm_tw()),
                    ),
            );
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .child(label("Tags"))
                .child(tag_box)
                .child(hint(
                    "Press Enter or comma to add. Search finds hosts by tag.",
                )),
        );

        // Notes
        let notes_focused = f.notes.read(cx).focus_handle(cx).is_focused(window);
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .child(label("Notes"))
                .child(
                    div()
                        .w_full()
                        .rounded_lg_tw()
                        .border_1()
                        .px_3p5()
                        .py_3()
                        .text_sm_tw()
                        .bg(t.bg_input)
                        .border_color(if notes_focused {
                            t.accent
                        } else {
                            t.border_subtle
                        })
                        .text_color(t.text)
                        .child(
                            Textarea::new(&f.notes)
                                .appearance(false)
                                .bordered(false)
                                .p_0()
                                .text_sm_tw(),
                        ),
                ),
        );

        // Authentication
        body = body.child(
            div()
                .border_t_1()
                .border_color(t.border_subtle)
                .pt_5()
                .child(section_title("Authentication")),
        );
        let mut pw = text_field(&f.password).label("Password");
        if !is_edit {
            pw = pw.hint("Optional; you can use an SSH key instead");
        }
        body = body.child(pw);
        if keys.is_empty() {
            body = body.child(
                div()
                    .rounded_lg_tw()
                    .border_1()
                    .px_3p5()
                    .py_3()
                    .text_sm_tw()
                    .border_color(t.border_subtle)
                    .text_color(t.text_muted)
                    .bg(t.bg_card)
                    .child(
                        div()
                            .mb_1()
                            .medium()
                            .text_color(t.text_secondary)
                            .child("SSH key"),
                    )
                    .child("No SSH keys yet. Save this host and pick a key when connecting."),
            );
        } else {
            let mut opts =
                vec![opt("", "None - choose when connecting").icon(IconName::WindowClose)];
            opts.extend(
                keys.iter()
                    .map(|k| opt(k.id.clone(), k.name.clone()).icon(IconName::KeyRound)),
            );
            let v = view.clone();
            body = body.child(
                select("drawer-key", f.key_id.clone().unwrap_or_default(), opts)
                    .label("SSH key")
                    .placeholder("Optional - choose when connecting")
                    .on_change(move |id, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.key_id = (!id.is_empty()).then(|| id.to_string());
                            }
                            cx.notify();
                        });
                    }),
            );
        }

        // Advanced
        {
            let v = view.clone();
            let open = f.show_advanced;
            body = body.child(
                div()
                    .id("drawer-advanced")
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_sm_tw()
                    .cursor_pointer()
                    .text_color(t.text_muted)
                    .on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.show_advanced = !f.show_advanced;
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        icon(if open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(16.),
                    )
                    .child("Advanced"),
            );
        }
        if f.show_advanced {
            let mut opts = vec![opt("", "Connect directly").icon(IconName::WindowClose)];
            opts.extend(
                jump_candidates
                    .iter()
                    .map(|h| opt(h.id.clone(), h.name.clone()).icon(IconName::Server)),
            );
            opts.push(opt(CUSTOM_JUMP, "Other host (user@host:port)").icon(IconName::Network));
            let jump_value = if f.custom_jump {
                CUSTOM_JUMP.to_string()
            } else {
                f.options.jump_host_id.clone().unwrap_or_default()
            };
            let custom_jump = f.custom_jump;
            let (v1, v2, v3) = (view.clone(), view.clone(), view.clone());
            let (v4, v5) = (view.clone(), view.clone());
            let v_telnet = view.clone();
            let v_x11 = view.clone();
            let mut jump_block = div().flex().flex_col().child(
                select("drawer-jump", jump_value, opts)
                    .label("Jump host")
                    .icon(IconName::Network)
                    .on_change(move |id, _, cx| {
                        let _ = v1.update(cx, |this, cx| {
                            if let Some(f) = this.host_form.as_mut() {
                                f.custom_jump = id == CUSTOM_JUMP;
                                f.options.jump_host_id =
                                    (!id.is_empty() && id != CUSTOM_JUMP).then(|| id.to_string());
                            }
                            cx.notify();
                        });
                    }),
            );
            if custom_jump {
                jump_block = jump_block.child(
                    div().mt(r(0.75)).child(
                        text_field(&f.proxy_jump)
                            .mono()
                            .label("ProxyJump")
                            .hint("One or more hops, outermost first, separated by commas. Each hop signs in with the SSH agent, this server's key, or asks you."),
                    ),
                );
            } else {
                jump_block = jump_block
                    // `-mt-3` on the hint, inside a `space-y-5` stack.
                    .child(div().mt(r(0.5)).child(hint(
                        "Reach this server through a bastion, like ProxyJump. The jump host signs in with its own saved credentials.",
                    )));
            }
            let env_focused = f.env.read(cx).focus_handle(cx).is_focused(window);
            let env_block = div()
                .flex()
                .flex_col()
                .gap(r(0.375))
                .child(label("Environment variables"))
                .child(
                    div()
                        .w_full()
                        .rounded_lg_tw()
                        .border_1()
                        .px_3p5()
                        .py_3()
                        .text_sm_tw()
                        .bg(t.bg_input)
                        .border_color(if env_focused {
                            t.accent
                        } else {
                            t.border_subtle
                        })
                        .text_color(t.text)
                        .child(
                            Textarea::new(&f.env)
                                .appearance(false)
                                .bordered(false)
                                .p_0()
                                .text_sm_tw(),
                        ),
                )
                .child(hint(
                    "One NAME=value per line, sent with the shell like SetEnv. The server keeps only the names its AcceptEnv allows (often LANG and LC_*).",
                ));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(jump_block)
                    .child(
                        text_field(&f.proxy)
                            .mono()
                            .label("Proxy")
                            .hint("Connect through an HTTP or SOCKS5 proxy: socks5://host:1080, http://user:password@host:3128. With a jump host, the proxy is used to reach the first hop."),
                    )
                    .child(env_block)
                    .child(
                        checkbox("drawer-use-agent", "Use the SSH agent", f.options.use_agent)
                            .description("Offer keys from ssh-agent, 1Password, Bitwarden or Pageant. Always tried when the host has no key or password.")
                            .on_change(move |on, _, cx| {
                                let _ = v2.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.use_agent = on;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        checkbox("drawer-forward-agent", "Forward agent", f.options.forward_agent)
                            .description("Lets this server use your keys, for example for git pull. Only turn it on for servers you trust: anyone with root there can use your keys while you are connected.")
                            .on_change(move |on, _, cx| {
                                let _ = v3.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.forward_agent = on;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        checkbox("drawer-forward-x11", "Forward X11", f.options.forward_x11)
                            .description("Programs you start on the server (xclock, gedit, virt-manager) open their windows here. Needs an X server on this computer (built in on Linux, XQuartz on macOS, VcXsrv on Windows) and X11Forwarding yes on the server. Azalea gives the server a stand-in cookie, never your real one.")
                            .on_change(move |on, _, cx| {
                                let _ = v_x11.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.forward_x11 = on;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        text_field(&f.startup)
                            .label("Startup command")
                            .hint("Typed into the shell once it is ready, for example tmux attach or cd /srv/app"),
                    )
                    .child(
                        text_field(&f.certificate)
                            .label("SSH certificate")
                            .mono()
                            .hint("For servers that trust a certificate authority: paste the key's id_…-cert.pub. Used with this host's key, checked for user, expiry and key before sending. Certificates in your SSH agent are picked up on their own."),
                    )
                    .child(
                        text_field(&f.keepalive)
                            .label("Keepalive (seconds)")
                            .hint("Keeps idle connections from being dropped by routers and firewalls, and notices a dead one in about 4 intervals. Empty is 30; 0 turns it off."),
                    )
                    .child({
                        let v_old = view.clone();
                        checkbox("drawer-old", "Allow old algorithms", f.options.legacy_algorithms)
                            .description("For old routers, switches and servers that speak nothing newer (SHA-1, CBC). They are weaker, so leave it off unless the server needs it.")
                            .on_change(move |on, _, cx| {
                                let _ = v_old.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.legacy_algorithms = on;
                                    }
                                    cx.notify();
                                });
                            })
                    })
                    .child(
                        checkbox("drawer-telnet", "Telnet instead of SSH", f.options.telnet)
                            .description("For old switches, routers and console servers. Telnet is not encrypted: passwords and everything you type cross the network in the clear. Keys, jump hosts, SFTP and Mosh don't apply.")
                            .on_change(move |on, window, cx| {
                                let _ = v_telnet.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.telnet = on;
                                        if on {
                                            f.options.mosh = false;
                                        }
                                        // Swap the default port along.
                                        let swap = match (on, f.port) {
                                            (true, 22) => Some(23),
                                            (false, 23) => Some(22),
                                            _ => None,
                                        };
                                        if let Some(port) = swap {
                                            f.port = port;
                                            set_value(&f.port_input, port.to_string(), window, cx);
                                        }
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        checkbox("drawer-mosh", "Use Mosh", f.options.mosh)
                            .description("Keeps the shell alive on bad Wi-Fi and when you change networks. Needs mosh-server on the server and mosh-client on this computer; otherwise Azalea connects with plain SSH.")
                            .on_change(move |on, _, cx| {
                                let _ = v4.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.mosh = on;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child({
                        let v_tmux = view.clone();
                        let tmux_on = f.options.tmux.is_some();
                        let mut col = div().flex().flex_col().gap_3().child(
                            checkbox("drawer-tmux", "Keep a tmux session", tmux_on)
                                .description("Lands you in the same tmux session on every connect, created if missing. Programs keep running when the connection drops or you close the laptop; reconnecting picks up where you were. Needs tmux on the server.")
                                .on_change(move |on, _, cx| {
                                    let _ = v_tmux.update(cx, |this, cx| {
                                        if let Some(f) = this.host_form.as_mut() {
                                            f.options.tmux = on.then(String::new);
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                        if tmux_on {
                            col = col.child(
                                text_field(&f.tmux_name)
                                    .label("Session name")
                                    .mono()
                                    .hint("Empty is \"azalea\". Every tab of this host shares it; open more from the toolbar's tmux button."),
                            );
                        }
                        col
                    })
                    .child(
                        checkbox("drawer-record", "Record sessions", f.options.record_sessions)
                            .description("Saves every terminal session to this server as a recording you can play back. Everything shown on screen is saved, including anything secret printed there.")
                            .on_change(move |on, _, cx| {
                                let _ = v5.update(cx, |this, cx| {
                                    if let Some(f) = this.host_form.as_mut() {
                                        f.options.record_sessions = on;
                                    }
                                    cx.notify();
                                });
                            }),
                    )
                    .child(text_field(&f.mac).label("MAC address").hint("For Wake-on-LAN when the server is offline")),
            );
        }

        if groups.is_empty() {
            body = body.child(hint(
                "Groups keep a long host list tidy. Create one from the Hosts page.",
            ));
        }
        if let Some(err) = &f.error {
            body = body.child(
                div()
                    .rounded_lg_tw()
                    .border_1()
                    .px_3p5()
                    .py_2p5()
                    .text_sm_tw()
                    .text_color(t.danger)
                    .border_color(mix(t.danger, gpui::transparent_black(), 0.4))
                    .bg(mix(t.danger, gpui::transparent_black(), 0.1))
                    .child(err.clone()),
            );
        }
        if let Some(host) = editing.clone() {
            let v = view.clone();
            body = body.child(
                div()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .pt_5()
                    .child(
                        button("drawer-delete")
                            .danger()
                            .w_full()
                            .disabled(f.saving)
                            .icon(IconName::Trash2, 16.)
                            .label("Delete server")
                            .on_click(move |_, _, cx| {
                                let h = host.clone();
                                let _ = v.update(cx, |this, cx| this.request_delete_host(h, cx));
                            }),
                    ),
            );
        }

        // Footer
        let saving = f.saving;
        let (vc, vs, vsc) = (view.clone(), view.clone(), view.clone());
        let mut footer = div().flex().w_full().gap_2().child(
            button("drawer-cancel")
                .secondary()
                .flex_1()
                .label("Cancel")
                .on_click(move |_, _, cx| {
                    let _ = vc.update(cx, |this, cx| this.close_drawer(cx));
                }),
        );
        if !is_edit {
            footer = footer.child(
                button("drawer-save-connect")
                    .primary()
                    .flex_1()
                    .gap_rem(0.625)
                    .disabled(saving)
                    .child(icon(IconName::EthernetPort).size(20.).stroke(2.25))
                    .label("Save & Connect")
                    .on_click(move |_, _, cx| {
                        let _ = vsc.update(cx, |this, cx| this.host_form_submit(true, cx));
                    }),
            );
        }
        footer = footer.child(
            button("drawer-save")
                .flex_1()
                .disabled(saving)
                .icon(IconName::Save, 16.)
                .label(if saving {
                    "Saving..."
                } else if is_edit {
                    "Save"
                } else {
                    "Save only"
                })
                .on_click(move |_, _, cx| {
                    let _ = vs.update(cx, |this, cx| this.host_form_submit(false, cx));
                }),
        );

        let close = view.clone();
        Some(
            drawer(
                if is_edit { "Edit server" } else { "Add server" },
                Some(
                    if is_edit {
                        "Update connection details"
                    } else {
                        "Save for one-click access"
                    }
                    .into(),
                ),
                move |_, cx| {
                    let _ = close.update(cx, |this, cx| this.close_drawer(cx));
                },
                body,
                Some(footer.into_any_element()),
                cx,
            )
            .into_any_element(),
        )
    }
}
