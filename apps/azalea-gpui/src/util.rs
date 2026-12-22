//! Helpers ported from apps/desktop/src/lib/utils.ts.

use azalea_core::models::{Host, HostGroup, HostOptions};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostFormValues {
    pub name: String,
    pub hostname: String,
    pub port: i64,
    pub username: String,
    /// "password" | "key" | "none"
    pub auth_type: String,
    pub key_id: Option<String>,
    pub group_id: Option<String>,
    pub password: String,
    pub mac_address: String,
    pub options: HostOptions,
}

/// `Partial<HostFormValues>` as quick connect fills it.
#[derive(Clone, Debug, Default)]
pub struct HostFormInitial {
    pub name: Option<String>,
    pub hostname: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    /// From `ssh -X` / `-Y` (on) or `-x` (off).
    pub forward_x11: Option<bool>,
}

/// Short connection label for host cards - never show a full IP.
pub fn format_host_endpoint(username: &str, hostname: &str, hide_address: bool) -> String {
    if hide_address {
        return username.to_string();
    }
    if username.is_empty() {
        // Serial consoles have a device and no user.
        return hostname.to_string();
    }
    format!("{}@{}", username, shorten_host_for_card(hostname))
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// "just now", "5 min ago", "3 h ago", "2 d ago", else a short date.
pub fn format_relative_time(unix_seconds: i64) -> String {
    let diff = (now_secs() - unix_seconds).max(0);
    if diff < 60 {
        return "just now".into();
    }
    if diff < 3600 {
        return format!("{} min ago", diff / 60);
    }
    if diff < 86400 {
        return format!("{} h ago", diff / 3600);
    }
    if diff < 86400 * 7 {
        return format!("{} d ago", diff / 86400);
    }
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(unix_seconds, 0)
        .single()
        .map(|d| d.format("%b %-d").to_string())
        .unwrap_or_default()
}

fn is_dotted_quad(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit()))
}

fn shorten_host_for_card(hostname: &str) -> String {
    let host = hostname.trim();
    if is_dotted_quad(host) {
        let parts: Vec<&str> = host.split('.').collect();
        return format!("{}.{}.…", parts[0], parts[1]);
    }
    if host.contains(':') && host.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
        return format!("{}…", host.chars().take(8).collect::<String>());
    }
    if host.chars().count() <= 18 {
        return host.to_string();
    }
    if let Some(dot) = host.find('.') {
        if dot > 0 && dot <= 14 {
            return format!("{}…", &host[..dot]);
        }
    }
    format!("{}…", host.chars().take(16).collect::<String>())
}

/// 1 to 65535.
fn valid_port(port: i64) -> bool {
    (1..=65535).contains(&port)
}

/// Splits `user@host:port` into its parts. IPv6 addresses work bare
/// (`2001:db8::1`, no port) or in brackets (`[2001:db8::1]:2222`); a number
/// outside 1-65535 is not taken as a port.
pub fn split_destination(destination: &str) -> (Option<String>, String, Option<i64>) {
    let (user, rest) = match destination.rfind('@') {
        Some(at) if at > 0 => (Some(destination[..at].to_string()), &destination[at + 1..]),
        _ => (None, destination),
    };
    let parse_port = |s: &str| -> Option<i64> {
        let p = s.parse::<i64>().ok()?;
        (s == p.to_string() && valid_port(p)).then_some(p)
    };
    if let Some(inner) = rest.strip_prefix('[') {
        if let Some(close) = inner.find(']') {
            let port = inner[close + 1..].strip_prefix(':').and_then(parse_port);
            return (user, inner[..close].to_string(), port);
        }
    }
    // Two or more colons: an IPv6 address, which has no port without brackets.
    if rest.matches(':').count() >= 2 {
        return (user, rest.to_string(), None);
    }
    if let Some(colon) = rest.rfind(':') {
        if colon > 0 {
            if let Some(p) = parse_port(&rest[colon + 1..]) {
                return (user, rest[..colon].to_string(), Some(p));
            }
        }
    }
    (user, rest.to_string(), None)
}

/// `user@host:port`, or a whole ssh command line as you'd type it:
/// `ssh -X -p 2222 user@host`, `ssh -l admin -x host`, `ssh://user@host:22`.
pub fn parse_quick_connect(input: &str) -> HostFormInitial {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return HostFormInitial::default();
    }
    let mut words = trimmed.split_whitespace().peekable();
    if words.peek() == Some(&"ssh") {
        words.next();
    }
    let mut destination: Option<String> = None;
    let mut flag_port: Option<i64> = None;
    let mut flag_user: Option<String> = None;
    let mut forward_x11: Option<bool> = None;
    // ssh options that take a value.
    const WITH_VALUE: &str = "BbcDEeFIiJLlmOoPpQRSWw";
    while let Some(word) = words.next() {
        let Some(flags) = word.strip_prefix('-').filter(|f| !f.is_empty()) else {
            if destination.is_none() {
                destination = Some(word.to_string());
            }
            continue;
        };
        for (i, c) in flags.char_indices() {
            match c {
                'X' | 'Y' => forward_x11 = Some(true),
                'x' => forward_x11 = Some(false),
                c if WITH_VALUE.contains(c) => {
                    // The value is the rest of this word, or the next word.
                    let rest = &flags[i + c.len_utf8()..];
                    let value = if rest.is_empty() {
                        words.next().map(str::to_string)
                    } else {
                        Some(rest.to_string())
                    };
                    match (c, value) {
                        ('p', Some(v)) => flag_port = v.parse().ok(),
                        ('l', Some(v)) => flag_user = Some(v),
                        _ => {}
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    let Some(destination) = destination else {
        return HostFormInitial::default();
    };
    let destination = destination
        .strip_prefix("ssh://")
        .unwrap_or(&destination)
        .trim_end_matches('/')
        .to_string();
    let (user, hostname, port) = split_destination(&destination);
    let username = user.or(flag_user).unwrap_or_else(|| "root".to_string());
    let port = port.or(flag_port.filter(|p| valid_port(*p))).unwrap_or(22);
    // An IP address keeps all of it; a name its first part.
    let name = if hostname.parse::<std::net::IpAddr>().is_ok() {
        hostname.clone()
    } else {
        hostname
            .split('.')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&hostname)
            .to_string()
    };
    HostFormInitial {
        username: Some(username),
        hostname: Some(hostname),
        port: Some(port),
        name: Some(name),
        forward_x11,
    }
}

pub fn filename_to_key_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Imported Key")
        .to_string()
}

pub struct GroupedHosts {
    /// `None` for the ungrouped bucket.
    pub group: Option<(String, String)>,
    pub hosts: Vec<Host>,
}

/// JavaScript's `localeCompare` for plain names: case-insensitive first.
pub fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

pub fn group_hosts_by_group(hosts: &[Host], groups: &[HostGroup]) -> Vec<GroupedHosts> {
    let mut result = Vec::new();
    for group in groups {
        let mut in_group: Vec<Host> = hosts
            .iter()
            .filter(|h| h.group_id.as_deref() == Some(group.id.as_str()))
            .cloned()
            .collect();
        in_group.sort_by(|a, b| locale_cmp(&a.name, &b.name));
        result.push(GroupedHosts {
            group: Some((group.id.clone(), group.name.clone())),
            hosts: in_group,
        });
    }
    let mut ungrouped: Vec<Host> = hosts
        .iter()
        .filter(|h| h.group_id.is_none())
        .cloned()
        .collect();
    ungrouped.sort_by(|a, b| locale_cmp(&a.name, &b.name));
    if !ungrouped.is_empty() {
        result.push(GroupedHosts {
            group: None,
            hosts: ungrouped,
        });
    }
    result
}

pub fn parse_port_input(raw: &str) -> Option<i64> {
    let t = raw.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let port: i64 = t.parse().ok()?;
    (1..=65535).contains(&port).then_some(port)
}

/// A serial console's baud rate, typed where the port goes.
pub fn parse_baud_input(raw: &str) -> Option<i64> {
    let t = raw.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let baud: i64 = t.parse().ok()?;
    (50..=4_000_000).contains(&baud).then_some(baud)
}

pub fn is_valid_port(port: i64) -> bool {
    (1..=65535).contains(&port)
}

fn is_valid_ipv4(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars().all(|c| c.is_ascii_digit())
                && p.parse::<u32>().map(|n| n <= 255).unwrap_or(false)
        })
}

fn is_valid_ipv6(value: &str) -> bool {
    let normalized = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .unwrap_or(value);
    if !normalized.contains(':')
        || !normalized
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':')
    {
        return false;
    }
    normalized.split("::").count() <= 2
}

pub fn is_valid_hostname(hostname: &str) -> bool {
    let value = hostname.trim();
    if value.is_empty() || value.len() > 253 {
        return false;
    }
    if value.contains(':') {
        return is_valid_ipv6(value);
    }
    if is_dotted_quad(value) {
        return is_valid_ipv4(value);
    }
    if value.ends_with('.') {
        return false;
    }
    value.split('.').all(|label| {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

pub fn validate_host_form(values: &HostFormValues) -> Option<String> {
    let hostname = values.hostname.trim();
    if values.options.serial.is_some() {
        if hostname.is_empty() {
            return Some("Pick the serial port, like /dev/ttyUSB0 or COM3.".into());
        }
        if !(50..=4_000_000).contains(&values.port) {
            return Some("Baud rate must be a number like 9600 or 115200.".into());
        }
        return None;
    }
    if hostname.is_empty() {
        return Some("Address is required.".into());
    }
    if !is_valid_hostname(hostname) {
        return Some("Enter a valid IP address or hostname.".into());
    }
    if !is_valid_port(values.port) {
        return Some("Port must be between 1 and 65535.".into());
    }
    if values.username.trim().is_empty() {
        return Some("Username is required.".into());
    }
    let mac = values.mac_address.trim();
    if !mac.is_empty() {
        let hex: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        if hex.len() != 12 {
            return Some("MAC address must look like AA:BB:CC:DD:EE:FF.".into());
        }
    }
    None
}

pub fn looks_like_unreachable_error(message: &str) -> bool {
    let m = message.to_lowercase();
    [
        "timed out",
        "timeout",
        "connection refused",
        "network unreachable",
        "no route to host",
        "host is down",
        "failed to connect",
        "could not connect",
        "unreachable",
        "connection reset",
        "os error 101",
        "os error 110",
        "os error 111",
        "os error 113",
    ]
    .iter()
    .any(|needle| m.contains(needle))
}

pub fn wol_broadcast_for_host(hostname: &str) -> Option<String> {
    let value = hostname.trim();
    if !is_dotted_quad(value) {
        return None;
    }
    let parts: Vec<&str> = value.split('.').collect();
    // Prefer the /24 subnet broadcast; global 255.255.255.255 is also sent by the backend.
    Some(format!("{}.{}.{}.255", parts[0], parts[1], parts[2]))
}

pub fn mask_email(email: &str) -> String {
    let trimmed = email.trim();
    let Some(at) = trimmed.find('@') else {
        return "••••@••••".into();
    };
    if at == 0 || at >= trimmed.len() - 1 {
        return "••••@••••".into();
    }
    let local: Vec<char> = trimmed[..at].chars().collect();
    let domain = &trimmed[at + 1..];
    let masked_local = if local.len() <= 1 {
        "•".to_string()
    } else {
        format!("{}{}", local[0], "•".repeat((local.len() - 1).min(4)))
    };
    match domain.rfind('.') {
        Some(dot) if dot > 0 => {
            let name: Vec<char> = domain[..dot].chars().collect();
            let tld = &domain[dot..];
            let masked = if name.len() <= 1 {
                "•".to_string()
            } else {
                format!("{}{}", name[0], "•".repeat((name.len() - 1).min(3)))
            };
            format!("{masked_local}@{masked}{tld}")
        }
        _ => {
            let head = domain.chars().next().unwrap_or('•');
            let n = domain.chars().count().saturating_sub(1).clamp(1, 3);
            format!("{masked_local}@{head}{}", "•".repeat(n))
        }
    }
}

/// Base64 for terminal writes, the way the web front end encoded input.
pub fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn b64_decode(data: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap_or_default()
}

#[cfg(test)]
mod quick_connect_tests {
    use super::parse_quick_connect;

    #[test]
    fn plain_destinations() {
        let p = parse_quick_connect("admin@web1.example.com:2222");
        assert_eq!(p.username.as_deref(), Some("admin"));
        assert_eq!(p.hostname.as_deref(), Some("web1.example.com"));
        assert_eq!(p.port, Some(2222));
        assert_eq!(p.name.as_deref(), Some("web1"));
        assert_eq!(p.forward_x11, None);
        let p = parse_quick_connect("10.0.0.5");
        assert_eq!(p.username.as_deref(), Some("root"));
        assert_eq!(p.name.as_deref(), Some("10.0.0.5"));
        assert_eq!(p.port, Some(22));
    }

    #[test]
    fn ssh_command_lines() {
        let p = parse_quick_connect("ssh -X -p 2200 alex@box");
        assert_eq!(p.forward_x11, Some(true));
        assert_eq!(p.port, Some(2200));
        assert_eq!(p.username.as_deref(), Some("alex"));
        assert_eq!(p.hostname.as_deref(), Some("box"));
        let p = parse_quick_connect("ssh -x -l admin -i ~/.ssh/id host.lan");
        assert_eq!(p.forward_x11, Some(false));
        assert_eq!(p.username.as_deref(), Some("admin"));
        assert_eq!(p.hostname.as_deref(), Some("host.lan"));
        let p = parse_quick_connect("ssh -YC -p2022 me@srv");
        assert_eq!((p.forward_x11, p.port), (Some(true), Some(2022)));
        let p = parse_quick_connect("ssh://me@srv:2022/");
        assert_eq!((p.hostname.as_deref(), p.port), (Some("srv"), Some(2022)));
        assert_eq!(parse_quick_connect("ssh -X").hostname, None);
    }

    #[test]
    fn ipv6_and_ports() {
        let p = parse_quick_connect("root@2001:db8::1");
        assert_eq!(p.hostname.as_deref(), Some("2001:db8::1"));
        assert_eq!(p.port, Some(22));
        assert_eq!(p.name.as_deref(), Some("2001:db8::1"));
        let p = parse_quick_connect("alex@[::1]:2222");
        assert_eq!(p.username.as_deref(), Some("alex"));
        assert_eq!(p.hostname.as_deref(), Some("::1"));
        assert_eq!(p.port, Some(2222));
        let p = parse_quick_connect("ssh -p 2200 [fe80::1]");
        assert_eq!(
            (p.hostname.as_deref(), p.port),
            (Some("fe80::1"), Some(2200))
        );
        let p = parse_quick_connect("ssh://me@[2001:db8::5]:22/");
        assert_eq!(
            (p.hostname.as_deref(), p.port),
            (Some("2001:db8::5"), Some(22))
        );
        assert_eq!(parse_quick_connect("ssh -p 0 box").port, Some(22));
        assert_eq!(parse_quick_connect("box:70000").port, Some(22));
    }
}
