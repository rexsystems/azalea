//! HostStatus.tsx and HostOsIcon.tsx: OS logo tiles, the reachability dot and
//! the host color edge used in host lists.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{div, img, prelude::*, px, AnyElement, App, Context, Hsla, SharedString};

use crate::api::Host;
use crate::app::AppState;
use crate::kv;
use crate::theme::{css, mix, white, ActiveAz};
use crate::ui::icon::{icon, IconName};

pub const PROBE_EVERY: Duration = Duration::from_secs(120);
const STATUS_KEY: &str = "azalea-host-status";

#[derive(Clone, Debug)]
pub struct HostProbe {
    pub online: bool,
    pub latency_ms: Option<u64>,
    pub via_jump: bool,
}

/// On by default. Each check is one TCP connect to the SSH port.
pub fn stored_host_status() -> bool {
    kv::get(STATUS_KEY).as_deref() != Some("0")
}

pub fn set_stored_host_status(enabled: bool) {
    kv::set(STATUS_KEY, if enabled { "1" } else { "0" });
}

fn describe(probe: &HostProbe) -> String {
    let via = if probe.via_jump { " (jump host)" } else { "" };
    if probe.online {
        match probe.latency_ms {
            Some(ms) => format!("Reachable{via} · {ms} ms"),
            None => format!("Reachable{via}"),
        }
    } else {
        format!("Not reachable{via}")
    }
}

fn os_alias(id: &str) -> &str {
    match id {
        "manjaro" | "endeavouros" | "garuda" => "arch",
        "redhat" => "rhel",
        "almalinux" => "alma",
        "suse" => "opensuse",
        "pop-os" => "pop",
        "linuxmint" => "mint",
        "amzn" => "amazon",
        "raspbian" => "raspberry",
        "darwin" => "macos",
        "pve" => "proxmox",
        other => other,
    }
}

const OS_KEYS: &[(&str, &str, &str)] = &[
    ("ubuntu", "#3d1408", "#E95420"),
    ("debian", "#3a0012", "#A80030"),
    ("fedora", "#0d2a3d", "#51A2DA"),
    ("arch", "#06283a", "#1793D1"),
    ("centos", "#12123a", "#9CD023"),
    ("rhel", "#3d0000", "#EE0000"),
    ("rocky", "#052e22", "#10B981"),
    ("alma", "#06243d", "#0F6CBD"),
    ("opensuse", "#1a2e08", "#73BA25"),
    ("alpine", "#041e2a", "#0D597F"),
    ("pop", "#0a2e32", "#48B9C7"),
    ("mint", "#1a2e0a", "#87CF3E"),
    ("kali", "#0a1a3d", "#367BF0"),
    ("amazon", "#3d2800", "#FF9900"),
    ("raspberry", "#3a0a18", "#C51A4A"),
    ("gentoo", "#1c1630", "#54487A"),
    ("void", "#0f241c", "#478061"),
    ("nixos", "#121e3a", "#5277C3"),
    ("linux", "#2e2400", "#FCC624"),
    ("macos", "#1c1c1e", "#8E8E93"),
    ("windows", "#002a4a", "#0078D4"),
    ("freebsd", "#3a0e0c", "#AB2B28"),
    ("openbsd", "#2e2400", "#F2CA30"),
    ("nobara", "#1a1028", "#A855F7"),
    ("proxmox", "#3a1808", "#E57000"),
];

/// Asset stems present under assets/os-icons (proxmox-light is reachable by its own id).
fn has_icon(key: &str) -> bool {
    OS_KEYS.iter().any(|(k, _, _)| *k == key) || key == "proxmox-light"
}

/// `resolveIcon`: alias, then the asset that exists.
pub fn resolve_os(os_id: Option<&str>) -> Option<&'static str> {
    let raw = os_id.unwrap_or("").to_lowercase();
    if raw.is_empty() {
        return None;
    }
    let key = os_alias(&raw).to_string();
    if !has_icon(&key) {
        return None;
    }
    OS_KEYS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(k, _, _)| *k)
        .or(if key == "proxmox-light" {
            Some("proxmox-light")
        } else {
            None
        })
}

fn os_colors(key: &str) -> (Hsla, Hsla) {
    OS_KEYS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, bg, accent)| (css(bg), css(accent)))
        .unwrap_or((css("#1a1a1e"), css("#8e8e93")))
}

/// `HostOsIcon`: the brand-tinted tile with the OS logo, or a help icon.
pub fn host_os_icon(os_id: Option<&str>, size: f32, rounded: f32, cx: &App) -> AnyElement {
    let t = cx.az();
    let Some(key) = resolve_os(os_id) else {
        let icon_size = (size * 0.52).round().max(22.);
        return div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(rounded))
            .bg(t.bg_input)
            .border_1()
            .border_color(t.border_subtle)
            .text_color(t.text_muted)
            .child(icon(IconName::HelpCircle).size(icon_size))
            .into_any_element();
    };
    let pad = (size * 0.16).round().max(6.);
    let (os_bg, accent) = os_colors(key);
    let (bg, ring) = if cx.az_theme().is_light() {
        (mix(accent, t.bg_card, 0.12), mix(accent, t.bg_card, 0.30))
    } else {
        // color-mix(in srgb, var(--os-bg) 60%, white 12%): the weights add up
        // to 72%, so the mix is drawn at 72% opacity.
        let mut ring = mix(os_bg, white(), 60. / 72.);
        ring.a *= 0.72;
        (os_bg, ring)
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .size(px(size))
        .rounded(px(rounded))
        .p(px(pad))
        .bg(bg)
        .border_1()
        .border_color(ring)
        .child(
            img(SharedString::from(format!("os-icons/{key}.svg")))
                .size_full()
                .object_fit(gpui::ObjectFit::Contain),
        )
        .into_any_element()
}

/// `HostAvatar`: OS icon with the reachability dot in its corner.
pub fn host_avatar(
    host: &Host,
    probe: Option<&HostProbe>,
    size: f32,
    rounded: f32,
    cx: &App,
) -> AnyElement {
    let t = cx.az();
    let dot = (size / 4.).round().max(8.);
    let mut wrap = div().relative().flex().flex_shrink_0().child(host_os_icon(
        host.os_id.as_deref(),
        size,
        rounded,
        cx,
    ));
    if let Some(probe) = probe {
        let label = describe(probe);
        let color = if probe.online {
            t.host_green
        } else {
            t.text_muted
        };
        // `box-shadow: 0 0 0 2px var(--bg-panel)` is a ring outside the dot.
        wrap = wrap.child(
            div()
                .id(SharedString::from(format!("probe-{}", host.id)))
                .absolute()
                .bottom(px(-2. - 2.))
                .right(px(-2. - 2.))
                .size(px(dot + 4.))
                .rounded_full()
                .border_2()
                .border_color(t.bg_panel)
                .bg(color)
                .tooltip(crate::ui::tooltip::text(label)),
        );
    }
    wrap.into_any_element()
}

/// CSS color of a host's label, or None.
pub fn host_color(host: &Host, cx: &App) -> Option<Hsla> {
    let t = cx.az();
    match host.options.color.as_deref()? {
        "red" => Some(t.host_red),
        "orange" => Some(t.host_orange),
        "yellow" => Some(t.host_yellow),
        "green" => Some(t.host_green),
        "blue" => Some(t.host_blue),
        "purple" => Some(t.host_purple),
        _ => None,
    }
}

/// `HostColorEdge`: a thin edge in the host's label color for list rows.
pub fn host_color_edge(host: &Host, cx: &App) -> Option<AnyElement> {
    let color = host_color(host, cx)?;
    Some(
        div()
            .absolute()
            .top_2()
            .bottom_2()
            .left_0()
            .w(px(3.))
            .rounded_r(px(4.5))
            .bg(color)
            .into_any_element(),
    )
}

pub fn host_tags_text(host: &Host) -> String {
    host.options.tags.join(", ")
}

/// HostStatusProvider: probes while a host list is on screen.
#[derive(Default)]
pub struct ProbeState {
    pub probes: HashMap<String, HostProbe>,
    last_ids: String,
    last_run: Option<Instant>,
    running: bool,
}

impl AppState {
    pub fn host_probe(&self, id: &str) -> Option<&HostProbe> {
        self.probe_state.probes.get(id)
    }

    fn probes_active(&self) -> bool {
        !self.viewing_terminal
            && matches!(
                self.nav_page,
                crate::pages::NavPage::Home | crate::pages::NavPage::Hosts
            )
    }

    /// Runs a probe when the list comes on screen, its hosts change, or every
    /// two minutes while it stays visible.
    pub fn maybe_probe(&mut self, cx: &mut Context<Self>) {
        if !stored_host_status() {
            if !self.probe_state.probes.is_empty() {
                self.probe_state.probes.clear();
                self.probe_state.last_ids.clear();
                cx.notify();
            }
            return;
        }
        if !self.probes_active() || self.probe_state.running || !crate::app::window_visible(cx) {
            return;
        }
        // Servers with an open session answer already; don't knock on those.
        let live: std::collections::HashSet<String> = self
            .tabs
            .iter()
            .filter(|t| t.status == crate::app::TabStatus::Connected)
            .map(|t| t.host_id.clone())
            .collect();
        let ids: Vec<String> = self.hosts.iter().map(|h| h.id.clone()).collect();
        let key = ids.join(",");
        if key.is_empty() {
            return;
        }
        let due = self.probe_state.last_ids != key
            || self
                .probe_state
                .last_run
                .is_none_or(|t| t.elapsed() >= PROBE_EVERY);
        if !due {
            return;
        }
        self.probe_state.running = true;
        self.probe_state.last_ids = key;
        self.probe_state.last_run = Some(Instant::now());
        let core = crate::bridge::core(cx);
        let ask: Vec<String> = ids.into_iter().filter(|id| !live.contains(id)).collect();
        cx.spawn(async move |this, cx| {
            let results =
                crate::bridge::run(async move { crate::api::probe_hosts(&core, ask).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.probe_state.running = false;
                if let Ok(results) = results {
                    this.probe_state.probes = results
                        .into_iter()
                        .map(|r| {
                            (
                                r.host_id,
                                HostProbe {
                                    online: r.online,
                                    latency_ms: r.latency_ms,
                                    via_jump: r.via_jump,
                                },
                            )
                        })
                        .chain(live.into_iter().map(|host_id| {
                            let probe = HostProbe {
                                online: true,
                                latency_ms: None,
                                via_jump: false,
                            };
                            (host_id, probe)
                        }))
                        .collect();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The timer behind the two-minute interval.
    pub fn start_probe_timer(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            if this.update(cx, |this, cx| this.maybe_probe(cx)).is_err() {
                break;
            }
        })
        .detach();
    }
}
