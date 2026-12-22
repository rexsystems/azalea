//! Hosts from other SSH clients: PuTTY and KiTTY, WinSCP, MobaXterm, and
//! Termius or anything else that writes a CSV.
//!
//! Two ways in: a scan of where those programs keep their sessions on this
//! computer, and a file picked by hand (`.reg`, `WinSCP.ini`, `.mxtsessions`,
//! `.csv`, a text with Termius share links). Passwords are never read: the
//! programs that save them scramble them with keys of their own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::keys::{import_private_key, peek_private_key_meta};
use crate::models::{Host, HostOptions, SerialSettings};
use crate::store::SharedDatabase;

/// More hosts than anyone has; stops a broken file from filling the list.
const MAX_HOSTS: usize = 5000;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Ssh,
    Telnet,
    Serial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHost {
    pub source: String,
    pub name: String,
    pub hostname: String,
    pub port: i64,
    /// Empty when the program had none (it asks on connect).
    pub username: String,
    pub group: Option<String>,
    pub key_file: Option<String>,
    pub kind: ClientKind,
    pub forward_x11: bool,
    pub tags: Vec<String>,
    pub already_imported: bool,
}

impl ClientHost {
    fn new(source: &str, name: &str, hostname: &str) -> Self {
        Self {
            source: source.into(),
            name: name.into(),
            hostname: hostname.into(),
            port: 22,
            username: String::new(),
            group: None,
            key_file: None,
            kind: ClientKind::Ssh,
            forward_x11: false,
            tags: Vec::new(),
            already_imported: false,
        }
    }

    /// Tells entries of one scan apart, and finds them again on import.
    pub fn id(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.source,
            self.group.as_deref().unwrap_or(""),
            self.name,
            self.hostname,
            self.port,
            self.username
        )
    }

    fn login(&self) -> String {
        match self.kind {
            ClientKind::Serial => String::new(),
            _ if self.username.is_empty() => "root".into(),
            _ => self.username.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ClientImportResult {
    pub hosts_imported: usize,
    pub hosts_skipped: usize,
    pub groups_imported: usize,
    pub keys_imported: usize,
    /// "name: why", for key files that could not be taken along.
    pub keys_failed: Vec<String>,
}

// ---------- text helpers ----------

/// Text from a file another program wrote: UTF-8, UTF-16 (`reg export`) or,
/// failing both, Windows-1252.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|b| cp1252(*b)).collect(),
    }
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

/// PuTTY and WinSCP write names as `My%20Server`.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| b.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(v) = hex {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    // WinSCP marks a UTF-8 value with an encoded byte order mark.
    decode_text(&out)
}

fn text_field(map: &HashMap<String, String>, key: &str) -> String {
    map.get(&key.to_ascii_lowercase())
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}

fn port_field(map: &HashMap<String, String>, key: &str) -> Option<i64> {
    text_field(map, key)
        .parse::<i64>()
        .ok()
        .filter(|p| (1..=65535).contains(p))
}

type Section = (String, HashMap<String, String>);

/// `[section]` / `key=value` files. Keys are lowercased.
fn parse_ini(text: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            out.push((name.to_string(), HashMap::new()));
        } else if let (Some((k, v)), Some(last)) = (line.split_once('='), out.last_mut()) {
            last.1
                .insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    out
}

/// A registry export: keys as sections, `"Name"="text"` and dword values.
fn parse_reg(text: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            out.push((name.to_string(), HashMap::new()));
            continue;
        }
        let Some(rest) = t.strip_prefix('"') else {
            continue;
        };
        let (Some((name, value)), Some(last)) = (rest.split_once("\"="), out.last_mut()) else {
            continue;
        };
        let value = if let Some(hex) = value.strip_prefix("dword:") {
            match u32::from_str_radix(hex.trim(), 16) {
                Ok(n) => n.to_string(),
                Err(_) => continue,
            }
        } else if let Some(s) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            unescape_reg(s)
        } else {
            continue;
        };
        last.1.insert(name.to_ascii_lowercase(), value);
    }
    out
}

fn unescape_reg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out
}

// ---------- PuTTY ----------

fn putty_session(
    source: &str,
    encoded_name: &str,
    v: &HashMap<String, String>,
) -> Option<ClientHost> {
    let name = percent_decode(encoded_name);
    if name == "Default Settings" {
        return None;
    }
    let protocol = text_field(v, "Protocol").to_ascii_lowercase();
    if protocol == "serial" {
        let line = text_field(v, "SerialLine");
        if line.is_empty() {
            return None;
        }
        let mut h = ClientHost::new(source, &name, &line);
        h.kind = ClientKind::Serial;
        h.port = text_field(v, "SerialSpeed").parse().unwrap_or(9600);
        return Some(h);
    }
    let kind = match protocol.as_str() {
        "" | "ssh" => ClientKind::Ssh,
        "telnet" => ClientKind::Telnet,
        // rlogin, raw, supdup, adb: nothing Azalea opens.
        _ => return None,
    };
    let address = text_field(v, "HostName");
    let (user, hostname) = match address.rsplit_once('@') {
        Some((u, h)) => (u.to_string(), h.to_string()),
        None => (String::new(), address),
    };
    if hostname.is_empty() {
        return None;
    }
    let mut h = ClientHost::new(source, &name, &hostname);
    h.kind = kind;
    h.username = if user.is_empty() {
        text_field(v, "UserName")
    } else {
        user
    };
    h.port =
        port_field(v, "PortNumber").unwrap_or(if kind == ClientKind::Telnet { 23 } else { 22 });
    h.key_file = Some(text_field(v, "PublicKeyFile")).filter(|k| !k.is_empty());
    h.forward_x11 = text_field(v, "X11Forward") == "1";
    // KiTTY keeps sessions in folders.
    h.group =
        Some(percent_decode(&text_field(v, "Folder"))).filter(|f| !f.is_empty() && f != "Default");
    Some(h)
}

/// One file of `~/.putty/sessions`: plain `Key=value` lines.
fn parse_putty_file(encoded_name: &str, text: &str) -> Option<ClientHost> {
    let map = text
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    putty_session("PuTTY", encoded_name, &map)
}

// ---------- WinSCP ----------

fn winscp_session(path: &str, v: &HashMap<String, String>) -> Option<ClientHost> {
    let full = percent_decode(path);
    let (group, name) = match full.rsplit_once('/') {
        Some((g, n)) => (Some(g.to_string()), n.to_string()),
        None => (None, full),
    };
    if name == "Default Settings" {
        return None;
    }
    // 0-2 are SFTP and SCP; 5 FTP, 6 WebDAV, 7 S3.
    if text_field(v, "FSProtocol")
        .parse::<i64>()
        .is_ok_and(|p| p > 2)
    {
        return None;
    }
    let hostname = percent_decode(&text_field(v, "HostName"));
    if hostname.is_empty() {
        return None;
    }
    let mut h = ClientHost::new("WinSCP", &name, &hostname);
    h.port = port_field(v, "PortNumber").unwrap_or(22);
    h.username = percent_decode(&text_field(v, "UserName"));
    h.group = group.filter(|g| !g.is_empty());
    h.key_file = Some(percent_decode(&text_field(v, "PublicKeyFile"))).filter(|k| !k.is_empty());
    Some(h)
}

/// Sessions of PuTTY, KiTTY and WinSCP in a registry export.
fn parse_registry(text: &str) -> Vec<ClientHost> {
    let mut out = Vec::new();
    for (key, values) in parse_reg(text) {
        let find = |marker: &str| {
            key.to_ascii_lowercase()
                .find(&marker.to_ascii_lowercase())
                .map(|at| key[at + marker.len()..].to_string())
        };
        let host = if let Some(name) = find(r"\SimonTatham\PuTTY\Sessions\") {
            putty_session("PuTTY", &name, &values)
        } else if let Some(name) = find(r"\9bis.com\KiTTY\Sessions\") {
            putty_session("KiTTY", &name, &values)
        } else if let Some(path) = find(r"\WinSCP 2\Sessions\") {
            winscp_session(&path, &values)
        } else {
            None
        };
        out.extend(host);
    }
    out
}

fn parse_winscp_ini(text: &str) -> Vec<ClientHost> {
    parse_ini(text)
        .iter()
        .filter_map(|(name, v)| winscp_session(name.strip_prefix(r"Sessions\")?, v))
        .collect()
}

// ---------- MobaXterm ----------

/// `MobaXterm.ini` and `.mxtsessions`: `[Bookmarks_n]` sections are folders,
/// each other line a session as `name=#icon#type%host%port%user%…`.
fn parse_mobaxterm(text: &str) -> Vec<ClientHost> {
    let mut out = Vec::new();
    let mut in_bookmarks = false;
    let mut group: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_bookmarks = name == "Bookmarks" || name.starts_with("Bookmarks_");
            group = None;
            continue;
        }
        if !in_bookmarks {
            continue;
        }
        let Some((name, value)) = t.split_once('=') else {
            continue;
        };
        if name == "SubRep" {
            group = Some(value.trim().replace('\\', "/")).filter(|g| !g.is_empty());
            continue;
        }
        // " #109#0%host%22%user%…"; a flag may come before the first #.
        let Some((_, rest)) = value.split_once('#') else {
            continue;
        };
        let Some((_, session)) = rest.split_once('#') else {
            continue;
        };
        let f: Vec<&str> = session.split('#').next().unwrap_or("").split('%').collect();
        let get = |i: usize| f.get(i).map(|s| s.trim()).unwrap_or("");
        let kind = match get(0) {
            "0" => ClientKind::Ssh,
            "1" => ClientKind::Telnet,
            _ => continue,
        };
        if get(1).is_empty() {
            continue;
        }
        let mut h = ClientHost::new("MobaXterm", name.trim(), get(1));
        h.kind = kind;
        h.group = group.clone();
        h.port = get(2)
            .parse()
            .ok()
            .filter(|p| (1..=65535).contains(p))
            .unwrap_or(if kind == ClientKind::Telnet { 23 } else { 22 });
        // "<default>" asks on connect; "[name]" is a saved credential.
        let user = get(3);
        if !user.starts_with(['<', '[']) {
            h.username = user.to_string();
        }
        if kind == ClientKind::Ssh {
            h.key_file = Some(get(14).to_string()).filter(|k| k.contains(['\\', '/']));
        }
        out.push(h);
    }
    out
}

// ---------- CSV and Termius ----------

fn parse_csv_rows(text: &str, sep: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            c if c == sep && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    rows
}

/// A CSV with a header row that names at least an address column. Termius'
/// own template ("Groups,Label,Tags,Hostname/IP,Protocol,Port") fits.
fn parse_csv(text: &str) -> Option<Vec<ClientHost>> {
    let first = text.lines().find(|l| !l.trim().is_empty())?;
    let sep = [',', ';', '\t']
        .into_iter()
        .max_by_key(|s| first.matches(*s).count())?;
    let rows = parse_csv_rows(text, sep);
    let header: Vec<String> = rows
        .first()?
        .iter()
        .map(|c| c.trim().to_ascii_lowercase().replace(['_', '-'], " "))
        .collect();
    let col = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| header.iter().position(|h| h == n))
    };
    let address = col(&[
        "hostname/ip",
        "hostname",
        "address",
        "ip address",
        "ip",
        "host",
        "remote host",
        "server",
    ])?;
    let name = col(&["label", "name", "title", "session name", "display name"]);
    let user = col(&["username", "user", "login"]);
    let port = col(&["port", "port number", "ssh port"]);
    let group = col(&["groups", "group", "folder", "folder name"]);
    let tags = col(&["tags", "tag"]);
    let protocol = col(&["protocol", "session type", "type"]);
    let termius = header.first().is_some_and(|h| h == "groups");
    let source = if termius { "Termius" } else { "CSV" };

    let mut out = Vec::new();
    for row in &rows[1..] {
        let cell = |i: Option<usize>| {
            i.and_then(|i| row.get(i))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };
        let (at_user, hostname) = match cell(Some(address)).rsplit_once('@') {
            Some((u, h)) => (u.to_string(), h.to_string()),
            None => (String::new(), cell(Some(address))),
        };
        if hostname.is_empty() {
            continue;
        }
        let kind = match cell(protocol).to_ascii_lowercase().as_str() {
            "" | "ssh" | "sftp" | "mosh" => ClientKind::Ssh,
            "telnet" => ClientKind::Telnet,
            _ => continue,
        };
        let label = cell(name);
        let mut h = ClientHost::new(
            source,
            if label.is_empty() { &hostname } else { &label },
            &hostname,
        );
        h.kind = kind;
        h.username = if at_user.is_empty() {
            cell(user)
        } else {
            at_user
        };
        h.port = cell(port)
            .parse()
            .ok()
            .filter(|p| (1..=65535).contains(p))
            .unwrap_or(if kind == ClientKind::Telnet { 23 } else { 22 });
        h.group = Some(cell(group)).filter(|g| !g.is_empty());
        h.tags = cell(tags)
            .split([',', ';', '|'])
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        out.push(h);
    }
    Some(out)
}

/// Links from Termius' "Copy link": `…/host-sharing#ip=…&port=…&label=…`.
fn parse_termius_links(text: &str) -> Vec<ClientHost> {
    text.split_whitespace()
        .filter_map(|w| w.split_once("termius.com/host-sharing#"))
        .filter_map(|(_, query)| {
            let get = |key: &str| {
                query
                    .split('&')
                    .filter_map(|p| p.split_once('='))
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| percent_decode(&v.replace('+', " ")))
                    .unwrap_or_default()
            };
            let hostname = get("ip");
            if hostname.is_empty() {
                return None;
            }
            let label = get("label");
            let mut h = ClientHost::new(
                "Termius",
                if label.is_empty() { &hostname } else { &label },
                &hostname,
            );
            h.username = get("username");
            h.port = get("port")
                .parse()
                .ok()
                .filter(|p| (1..=65535).contains(p))
                .unwrap_or(22);
            Some(h)
        })
        .collect()
}

/// What a picked file is, by its contents. None: not one of these.
pub fn parse_client_file(text: &str) -> Option<Vec<ClientHost>> {
    let trimmed = text.trim_start();
    let mut hosts =
        if trimmed.starts_with("Windows Registry Editor") || trimmed.starts_with("REGEDIT4") {
            parse_registry(text)
        } else if text.contains("[Bookmarks") {
            parse_mobaxterm(text)
        } else if text.contains(r"[Sessions\") {
            parse_winscp_ini(text)
        } else if text.contains("termius.com/host-sharing#") {
            parse_termius_links(text)
        } else if trimmed.starts_with(['{', '[']) {
            return None;
        } else {
            parse_csv(text)?
        };
    hosts.truncate(MAX_HOSTS);
    Some(hosts)
}

// ---------- scanning this computer ----------

fn read_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    std::fs::read(path).ok().map(|b| decode_text(&b))
}

fn putty_dirs(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join(".putty/sessions"),
        home.join(".config/putty/sessions"),
    ]
}

/// Files the Windows programs keep their sessions in, when not in the
/// registry. Harmless to look for elsewhere (Wine, a copied profile).
fn session_files(home: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(config) = config {
        out.push(config.join("WinSCP.ini"));
        out.push(config.join("MobaXterm/MobaXterm.ini"));
    }
    out.push(home.join("Documents/MobaXterm/MobaXterm.ini"));
    out
}

#[cfg(windows)]
fn registry_hosts() -> Vec<ClientHost> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut out = Vec::new();
    for key in [
        r"HKCU\Software\SimonTatham\PuTTY\Sessions",
        r"HKCU\Software\9bis.com\KiTTY\Sessions",
        r"HKCU\Software\Martin Prikryl\WinSCP 2\Sessions",
    ] {
        // `reg export` writes UTF-16, so names survive any code page.
        let file = std::env::temp_dir().join(format!("azalea-{}.reg", Uuid::new_v4()));
        let done = std::process::Command::new("reg")
            .args(["export", key])
            .arg(&file)
            .arg("/y")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if done {
            if let Some(text) = read_text(&file) {
                out.extend(parse_registry(&text));
            }
        }
        let _ = std::fs::remove_file(&file);
    }
    out
}

#[cfg(not(windows))]
fn registry_hosts() -> Vec<ClientHost> {
    Vec::new()
}

fn scan_in(home: &Path, config: Option<&Path>) -> Vec<ClientHost> {
    let mut out = Vec::new();
    for dir in putty_dirs(home) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(text) = read_text(&path) {
                out.extend(parse_putty_file(name, &text));
            }
        }
    }
    for path in session_files(home, config) {
        if let Some(text) = read_text(&path) {
            out.extend(parse_client_file(&text).unwrap_or_default());
        }
    }
    out
}

fn scan_all() -> Vec<ClientHost> {
    let mut out = registry_hosts();
    if let Some(home) = dirs::home_dir() {
        out.extend(scan_in(&home, dirs::config_dir().as_deref()));
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|h| seen.insert(h.id()));
    out.sort_by_key(|h| {
        (
            h.source.clone(),
            h.group.clone().unwrap_or_default().to_lowercase(),
            h.name.to_lowercase(),
        )
    });
    out.truncate(MAX_HOSTS);
    out
}

type Address = (String, i64, String);

fn address_of(hostname: &str, port: i64, username: &str) -> Address {
    (hostname.to_ascii_lowercase(), port, username.to_string())
}

fn saved_addresses(db: &SharedDatabase) -> Result<Vec<Address>, String> {
    Ok(db
        .lock()
        .list_hosts()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|h| address_of(&h.hostname, h.port, &h.username))
        .collect())
}

/// Sessions of other SSH clients found on this computer.
pub async fn scan_ssh_clients(
    db: crate::host::State<'_, SharedDatabase>,
) -> Result<Vec<ClientHost>, String> {
    let saved = saved_addresses(&db)?;
    let mut hosts = tokio::task::spawn_blocking(scan_all)
        .await
        .map_err(|e| e.to_string())?;
    for h in &mut hosts {
        h.already_imported = saved.contains(&address_of(&h.hostname, h.port, &h.login()));
    }
    Ok(hosts)
}

/// Imports entries of a fresh scan by their ids. The scan runs again here, so
/// only key files those programs really use are ever read.
pub async fn import_ssh_clients(
    db: crate::host::State<'_, SharedDatabase>,
    ids: Vec<String>,
) -> Result<ClientImportResult, String> {
    let mut hosts = tokio::task::spawn_blocking(scan_all)
        .await
        .map_err(|e| e.to_string())?;
    hosts.retain(|h| ids.contains(&h.id()));
    save_hosts(&db, &hosts, true)
}

/// Where MobaXterm's and Windows' own shorthands point.
fn resolve_key_path(raw: &str) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let mut s = raw.trim().trim_matches('"').to_string();
    for prefix in ["_ProfileDir_", "%USERPROFILE%", "~"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = format!("{}{rest}", home.display());
            break;
        }
    }
    if let Some(rest) = s.strip_prefix("_CurrentDrive_:") {
        s = format!("C:{rest}");
    }
    if !cfg!(windows) {
        s = s.replace('\\', "/");
    }
    Some(PathBuf::from(s)).filter(|p| p.is_file())
}

/// The vault's key for a key file, importing it when it's new.
fn key_for_file(
    db: &SharedDatabase,
    raw: &str,
    known: &mut HashMap<String, Option<String>>,
    result: &mut ClientImportResult,
) -> Option<String> {
    if let Some(done) = known.get(raw) {
        return done.clone();
    }
    let id = (|| {
        let path = resolve_key_path(raw)?;
        let name = path.file_stem()?.to_string_lossy().into_owned();
        let text = read_text(&path)?;
        let mut fail = |why: String| {
            result.keys_failed.push(format!("{name}: {why}"));
            None
        };
        let fingerprint = match peek_private_key_meta(&text, None) {
            Ok(meta) => meta.1,
            Err(_) => return fail("needs its passphrase, import it in Keychain".into()),
        };
        let keys = db.lock().list_keys().unwrap_or_default();
        if let Some(k) = keys.iter().find(|k| k.fingerprint == fingerprint) {
            return Some(k.id.clone());
        }
        let key = match import_private_key(&name, &text, None) {
            Ok(k) => k,
            Err(e) => return fail(e.to_string()),
        };
        if let Err(e) = db.lock().insert_key(&key) {
            return fail(e.to_string());
        }
        result.keys_imported += 1;
        Some(key.id)
    })();
    known.insert(raw.to_string(), id.clone());
    id
}

/// Saves parsed hosts: folders become groups, addresses already saved are
/// skipped.
pub(crate) fn save_hosts(
    db: &SharedDatabase,
    hosts: &[ClientHost],
    with_keys: bool,
) -> Result<ClientImportResult, String> {
    let mut result = ClientImportResult::default();
    let mut seen = saved_addresses(db)?;
    let mut groups: HashMap<String, String> = db
        .lock()
        .list_groups()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|g| (g.name.to_lowercase(), g.id))
        .collect();
    let mut known_keys = HashMap::new();
    for h in hosts {
        let username = h.login();
        let address = address_of(&h.hostname, h.port, &username);
        if seen.contains(&address) {
            result.hosts_skipped += 1;
            continue;
        }
        let group_id = match h.group.as_deref() {
            None => None,
            Some(name) => match groups.get(&name.to_lowercase()) {
                Some(id) => Some(id.clone()),
                None => {
                    let made = db.lock().create_group(name).map_err(|e| e.to_string())?;
                    groups.insert(name.to_lowercase(), made.id.clone());
                    result.groups_imported += 1;
                    Some(made.id)
                }
            },
        };
        let key_id = h
            .key_file
            .as_deref()
            .filter(|_| with_keys && h.kind == ClientKind::Ssh)
            .and_then(|raw| key_for_file(db, raw, &mut known_keys, &mut result));
        let now = chrono::Utc::now().timestamp();
        let options = HostOptions {
            telnet: h.kind == ClientKind::Telnet,
            serial: (h.kind == ClientKind::Serial).then(SerialSettings::default),
            forward_x11: h.forward_x11,
            tags: h.tags.clone(),
            ..Default::default()
        };
        let host = Host {
            id: Uuid::new_v4().to_string(),
            name: h.name.clone(),
            hostname: h.hostname.clone(),
            port: h.port,
            username,
            auth_type: if key_id.is_some() { "key" } else { "none" }.to_string(),
            key_id,
            group_id,
            mac_address: None,
            os_id: None,
            last_connected_at: None,
            created_at: now,
            updated_at: now,
            options: options.normalized(),
        };
        db.lock().insert_host(&host).map_err(|e| e.to_string())?;
        seen.push(address);
        result.hosts_imported += 1;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn putty_unix_sessions() {
        let h = parse_putty_file(
            "Web%20Server%201",
            "PresentTerm=1\nHostName=admin@10.0.0.5\nProtocol=ssh\nPortNumber=2222\nX11Forward=1\nPublicKeyFile=/home/me/id.ppk\n",
        )
        .unwrap();
        assert_eq!(h.name, "Web Server 1");
        assert_eq!((h.hostname.as_str(), h.port), ("10.0.0.5", 2222));
        assert_eq!(h.username, "admin");
        assert!(h.forward_x11);
        assert_eq!(h.key_file.as_deref(), Some("/home/me/id.ppk"));
        assert!(parse_putty_file("Default%20Settings", "HostName=x\n").is_none());
        assert!(parse_putty_file("raw", "HostName=x\nProtocol=raw\n").is_none());
        let s = parse_putty_file(
            "switch",
            "Protocol=serial\nSerialLine=COM3\nSerialSpeed=115200\nHostName=\n",
        )
        .unwrap();
        assert_eq!((s.kind, s.port), (ClientKind::Serial, 115_200));
        assert_eq!(s.login(), "");
    }

    const REG: &str = "Windows Registry Editor Version 5.00\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions]\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\db%2Fmain]\r\n\
\"HostName\"=\"db.example.com\"\r\n\"PortNumber\"=dword:00000016\r\n\"UserName\"=\"postgres\"\r\n\
\"Protocol\"=\"ssh\"\r\n\"PublicKeyFile\"=\"C:\\\\keys\\\\db.ppk\"\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\Martin Prikryl\\WinSCP 2\\Sessions\\Clients/Shop%20A]\r\n\
\"HostName\"=\"shop.example.com\"\r\n\"UserName\"=\"www\"\r\n\"Password\"=\"A35C4...\"\r\n\r\n\
[HKEY_CURRENT_USER\\Software\\Martin Prikryl\\WinSCP 2\\Sessions\\ftp]\r\n\
\"HostName\"=\"ftp.example.com\"\r\n\"FSProtocol\"=dword:00000005\r\n";

    #[test]
    fn registry_export() {
        let hosts = parse_client_file(REG).unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].name, "db/main");
        assert_eq!(hosts[0].port, 22);
        assert_eq!(hosts[0].key_file.as_deref(), Some(r"C:\keys\db.ppk"));
        assert_eq!(hosts[1].source, "WinSCP");
        assert_eq!(hosts[1].name, "Shop A");
        assert_eq!(hosts[1].group.as_deref(), Some("Clients"));
    }

    #[test]
    fn registry_export_as_windows_writes_it() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(REG.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse_client_file(&decode_text(&bytes)).unwrap().len(), 2);
    }

    #[test]
    fn winscp_ini() {
        let hosts = parse_client_file(
            "[Configuration\\Interface]\nx=1\n[Sessions\\Default%20Settings]\nHostName=x\n[Sessions\\web]\nHostName=1.2.3.4\nPortNumber=2200\nUserName=%EF%BB%BF%C8%99tefan\n",
        )
        .unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(
            (hosts[0].port, hosts[0].username.as_str()),
            (2200, "ștefan")
        );
    }

    #[test]
    fn mobaxterm_sessions() {
        let hosts = parse_client_file(
            "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\nDeck=#109#0%192.168.1.40%22%deck%%0%0%%%%%0%0%0%_ProfileDir_\\.ssh\\id%%-1%0#MobaFont%10#0# #-1\r\n\
             win= #91#4%10.0.0.9%3389%admin%0#MobaFont#0# #-1\r\n[Bookmarks_1]\r\nSubRep=Prod\\EU\r\nImgNum=41\r\nweb = x=#109#0%web%2222%<default>%#MobaFont#0# #-1\r\nold=#98#1%10.1.1.1%23%%#MobaFont#0# #-1\r\n",
        )
        .unwrap();
        let names: Vec<_> = hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Deck", "web", "old"]);
        assert_eq!(hosts[0].username, "deck");
        assert_eq!(hosts[0].key_file.as_deref(), Some(r"_ProfileDir_\.ssh\id"));
        assert_eq!(hosts[1].group.as_deref(), Some("Prod/EU"));
        assert_eq!((hosts[1].port, hosts[1].username.as_str()), (2222, ""));
        assert_eq!(hosts[2].kind, ClientKind::Telnet);
    }

    #[test]
    fn termius_csv_and_links() {
        let hosts = parse_client_file(
            "Groups,Label,Tags,Hostname/IP,Protocol,Port\nProd/EU,\"web, main\",\"a,b\",10.0.0.1,ssh,2222\n,,,db.local,ssh,\n",
        )
        .unwrap();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].source, "Termius");
        assert_eq!(hosts[0].name, "web, main");
        assert_eq!(hosts[0].tags, ["a", "b"]);
        assert_eq!((hosts[1].name.as_str(), hosts[1].port), ("db.local", 22));
        let hosts = parse_client_file(
            "https://account.termius.com/host-sharing#ip=1.2.3.4&port=2022&label=My%20Box&username=me&os=linux",
        )
        .unwrap();
        assert_eq!(hosts[0].name, "My Box");
        assert_eq!((hosts[0].port, hosts[0].username.as_str()), (2022, "me"));
    }

    #[test]
    fn other_files_are_left_alone() {
        assert!(parse_client_file("{\"hosts\":[]}").is_none());
        assert!(parse_client_file("Host web\n  HostName 1.2.3.4\n  User me\n").is_none());
        assert!(parse_client_file("just, some, text\n1,2,3\n").is_none());
    }

    #[test]
    fn scans_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join(".putty/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::write(sessions.join("box"), "HostName=box.lan\nProtocol=ssh\n").unwrap();
        let config = dir.path().join("cfg");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("WinSCP.ini"),
            "[Sessions\\files]\nHostName=files.lan\n",
        )
        .unwrap();
        let hosts = scan_in(dir.path(), Some(&config));
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].source, "PuTTY");
        assert_eq!(hosts[1].source, "WinSCP");
    }
}
