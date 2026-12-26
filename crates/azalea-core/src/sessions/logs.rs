//! Following a server's logs: the journal, one systemd service, a file or a
//! container. Lines come with their time and how bad they are, where the
//! source says so or the words give it away.

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use super::containers::{self, Engine};
use super::manager::SharedSshSessionManager;
use super::services;
use super::sftp_ops::{exec, follow as follow_command, sh_quote, CONNECTION_LOST};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// The whole journal.
    Journal,
    /// A systemd service, without ".service".
    Service(String),
    File(String),
    Container(Engine, String),
}

impl Source {
    pub fn name(&self) -> &str {
        match self {
            Source::Journal => "Everything",
            Source::Service(name) | Source::Container(_, name) => name,
            Source::File(path) => path,
        }
    }

    /// Ends with `exec`: see [`follow_command`].
    fn script(&self, lines: usize) -> String {
        match self {
            Source::Journal => journal("", lines),
            Source::Service(name) => {
                let unit = sh_quote(&format!("{name}.service"));
                journal(&format!("-u {unit} "), lines)
            }
            Source::File(path) => {
                let path = sh_quote(path);
                format!(
                    "[ -e {path} ] || {{ [ -x \"$(dirname {path})\" ] && {{ echo \"There is no such file\" >&2; exit 1; }}; exit {ROOT}; }}; [ -r {path} ] || exit {ROOT}; exec tail -n {lines} -F -- {path}"
                )
            }
            Source::Container(engine, name) => {
                let (engine, name) = (engine.command(), sh_quote(name));
                format!(
                    "PATH=\"$PATH:/usr/local/bin:/snap/bin\"; {engine} ps >/dev/null 2>&1 || exit {ROOT}; exec {engine} logs -t --tail {lines} -f {name} 2>&1"
                )
            }
        }
    }
}

/// Exit status of a script that takes root.
const ROOT: u32 = 77;

fn journal(which: &str, lines: usize) -> String {
    // Without these groups journalctl shows only the user's own lines, and
    // says so where nobody looks.
    format!(
        "export LC_ALL=C; command -v journalctl >/dev/null 2>&1 || {{ echo 'This server has no journal' >&2; exit 1; }}; \
         [ \"$(id -u)\" = 0 ] || id -nG | grep -qwE 'adm|systemd-journal|wheel' || exit {ROOT}; \
         f=--output-fields=MESSAGE,PRIORITY,SYSLOG_IDENTIFIER,_COMM; journalctl -n 0 -q $f >/dev/null 2>&1 || f=; \
         exec journalctl {which}-n {lines} -f -q -o json $f"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Normal,
    Warning,
    Error,
    /// Not from the log: a command typed beside it, or its answer.
    Own,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Unix time in milliseconds, when the source keeps it apart.
    pub time: Option<i64>,
    pub level: Level,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Lines(Vec<Line>),
    /// These are only for root.
    NeedsRoot,
    /// Nothing more comes, for this reason.
    Ended(String),
}

/// Follows `source` until the receiving end of `events` goes away. The last
/// `lines` lines come first.
pub async fn follow(
    manager: &SharedSshSessionManager,
    sid: &str,
    source: &Source,
    lines: usize,
    events: UnboundedSender<Event>,
) {
    let mut rest = Vec::new();
    let mut last = None;
    let on_out = |data: &[u8]| {
        rest.extend_from_slice(data);
        let Some(end) = rest.iter().rposition(|b| *b == b'\n') else {
            return;
        };
        let whole: Vec<u8> = rest.drain(..=end).collect();
        let text = String::from_utf8_lossy(&whole);
        let mut lines: Vec<Line> = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let mut line = match source {
                Source::Journal | Source::Service(_) => from_journal(line, source),
                Source::Container(..) => from_container(line),
                Source::File(_) => from_file(line),
            };
            // The rest of a stack trace is as bad as its start.
            if line.level == Level::Normal && goes_on(&line.text) {
                line.level = last.unwrap_or(Level::Normal);
            }
            last = Some(line.level);
            lines.push(line);
        }
        let _ = events.send(Event::Lines(lines));
    };
    let ended = follow_command(manager, sid, &source.script(lines), on_out, events.closed()).await;
    let event = match ended {
        Ok((ROOT, _)) => Event::NeedsRoot,
        Ok((status, said)) => {
            let said = said.lines().rfind(|l| !l.trim().is_empty());
            Event::Ended(match said {
                Some(said) => said.trim().to_string(),
                None if status == 0 => "The log ended.".into(),
                None => format!("Following it failed ({status})."),
            })
        }
        Err(err) if err.to_string() == CONNECTION_LOST => {
            Event::Ended("The connection was lost.".into())
        }
        Err(err) => Event::Ended(err.to_string()),
    };
    let _ = events.send(event);
}

// ---------- one line ----------

fn from_journal(line: &str, source: &Source) -> Line {
    let Ok(entry) = serde_json::from_str::<Value>(line) else {
        return from_file(line);
    };
    let field = |name: &str| entry.get(name).and_then(Value::as_str);
    // Bytes that aren't text come as a list of numbers.
    let message = match entry.get("MESSAGE") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(bytes)) => {
            let bytes = bytes.iter().filter_map(|b| Some(b.as_u64()? as u8));
            String::from_utf8_lossy(&bytes.collect::<Vec<u8>>()).into_owned()
        }
        _ => String::new(),
    };
    let message = plain(&message);
    let level = match field("PRIORITY").and_then(|p| p.parse::<u8>().ok()) {
        Some(0..=3) => Level::Error,
        Some(4) => Level::Warning,
        // Most programs just print, and all of it counts as "info".
        _ => level_of(&message),
    };
    let who = field("SYSLOG_IDENTIFIER").or_else(|| field("_COMM"));
    let text = match (source, who) {
        (Source::Journal, Some(who)) => format!("{who}: {message}"),
        _ => message,
    };
    let micros = field("__REALTIME_TIMESTAMP").and_then(|t| t.parse::<i64>().ok());
    Line {
        time: micros.map(|t| t / 1000),
        level,
        text,
    }
}

/// `2026-12-26T00:26:56.123456789Z message`
fn from_container(line: &str) -> Line {
    let (stamp, text) = line.split_once(' ').unwrap_or((line, ""));
    match chrono::DateTime::parse_from_rfc3339(stamp) {
        Ok(at) => Line {
            time: Some(at.timestamp_millis()),
            ..from_file(text)
        },
        Err(_) => from_file(line),
    }
}

fn from_file(line: &str) -> Line {
    let text = plain(line);
    Line {
        time: None,
        level: level_of(&text),
        text,
    }
}

/// Without colors and other terminal codes, and not endless.
pub fn plain(text: &str) -> String {
    const LONGEST: usize = 4000;
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_code(&mut chars),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
        if out.len() >= LONGEST {
            out.push('…');
            break;
        }
    }
    out.trim_end().to_string()
}

/// The rest of a terminal code, after its escape.
fn skip_code(chars: &mut std::str::Chars) {
    match chars.next() {
        // Ends with a letter.
        Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
        // A title. Ends with a bell, or another escape and a backslash.
        Some(']') => {
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    chars.next();
                }
                if matches!(c, '\u{7}' | '\u{1b}') {
                    break;
                }
            }
        }
        _ => {}
    }
}

/// Lines that belong to the one before: stack traces and wrapped text.
fn goes_on(text: &str) -> bool {
    text.starts_with([' ', '\t'])
        || text.starts_with("at ")
        || text.starts_with("Caused by")
        || text.starts_with("... ")
}

/// How bad a line is, going by its words.
pub fn level_of(text: &str) -> Level {
    // `… HTTP/1.1" 502 157 "-"`: a web server's own log.
    if let Some(at) = text.find(" HTTP/") {
        let status = text[at + 1..].split_whitespace().nth(1);
        match status.and_then(|s| s.parse::<u16>().ok()) {
            Some(500..=599) => return Level::Error,
            Some(400..=499) => return Level::Warning,
            Some(_) => return Level::Normal,
            None => {}
        }
    }
    let words = || {
        text.split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
    };
    // Where most programs put the level themselves.
    for word in words().take(14) {
        let shouted = word.len() > 2 && word.bytes().all(|b| b.is_ascii_uppercase());
        let marked = ["[", "=", "\"", "<"]
            .iter()
            .any(|before| text.contains(&format!("{before}{word}")));
        if !shouted && !marked {
            continue;
        }
        match word.to_ascii_lowercase().as_str() {
            "error" | "err" | "severe" | "fatal" | "crit" | "critical" | "emerg" | "alert"
            | "panic" => return Level::Error,
            "warn" | "warning" => return Level::Warning,
            "info" | "debug" | "notice" | "trace" | "log" => return Level::Normal,
            _ => {}
        }
    }
    let lower = text.to_lowercase();
    if [
        "0 error",
        "no error",
        "errors: 0",
        "errors=0",
        "error: 0",
        "without error",
    ]
    .iter()
    .any(|fine| lower.contains(fine))
    {
        return Level::Normal;
    }
    let has = |list: &[&str]| words().any(|w| list.contains(&w.to_lowercase().as_str()));
    let named = |end: &str| words().any(|w| w.len() > end.len() && w.ends_with(end));
    if has(&[
        "error",
        "errors",
        "fatal",
        "panic",
        "panicked",
        "exception",
        "failed",
        "failure",
        "critical",
        "segfault",
        "traceback",
        "denied",
        "refused",
        "oom",
    ]) || named("Exception")
        || named("Error")
        || lower.contains("out of memory")
    {
        Level::Error
    } else if has(&[
        "warn",
        "warning",
        "deprecated",
        "timeout",
        "retrying",
        "invalid",
    ]) || lower.contains("timed out")
    {
        Level::Warning
    } else {
        Level::Normal
    }
}

// ---------- what there is ----------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sources {
    pub journal: bool,
    /// Name and whether it failed, those first.
    pub services: Vec<(String, bool)>,
    /// The ones written to last come first.
    pub files: Vec<String>,
    pub containers: Vec<(Engine, String)>,
}

pub async fn sources(manager: &SharedSshSessionManager, sid: &str) -> Sources {
    // Logs, but not the archived ones and the ones that aren't text.
    const FILES: &str = "find /var/log /opt/*/logs /srv/*/logs \"$HOME\"/logs \"$HOME\"/*/logs -maxdepth 4 -type f -size +0 \
        ! -name '*.gz' ! -name '*.xz' ! -name '*.zst' ! -name '*.bz2' ! -name '*.[0-9]' ! -name '*-20[0-9]*' \
        ! -name '*.journal*' ! -name '*.db' ! -name wtmp ! -name btmp ! -name lastlog ! -name faillog ! -name '*.lock' \
        -exec ls -t {} + 2>/dev/null | head -300; command -v journalctl >/dev/null 2>&1 && echo @journal; exit 0";
    let (files, services, containers) = futures_util::join!(
        exec(manager, sid, FILES),
        services::list(manager, sid),
        containers::list(manager, sid),
    );
    let mut sources = Sources::default();
    for line in files.map(|(_, out, _)| out).unwrap_or_default().lines() {
        if line == "@journal" {
            sources.journal = true;
        } else if line.starts_with('/') {
            sources.files.push(line.to_string());
        }
    }
    if let Ok(services::Listing::Services(list)) = services {
        let list = list
            .into_iter()
            .filter(|s| s.failed() || s.active == "active");
        sources.services = list.map(|s| (s.name.clone(), s.failed())).collect();
    }
    if let Ok(containers::Listing::Containers(engine, list)) = containers {
        sources.containers = list.into_iter().map(|c| (engine, c.name)).collect();
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_and_codes_go() {
        assert_eq!(plain("\u{1b}[32mok\u{1b}[0m done"), "ok done");
        assert_eq!(plain("\u{1b}]0;title\u{7}text"), "text");
        assert_eq!(plain("a\tb\r"), "a    b");
        assert_eq!(
            plain("[12:00:00 INFO]: \u{1b}[38;2;1;2;3mHi\u{1b}[m"),
            "[12:00:00 INFO]: Hi"
        );
        assert_eq!(plain(&"x".repeat(9000)).chars().count(), 4001);
    }

    #[test]
    fn bad_lines_are_found() {
        for (text, wanted) in [
            ("connect() failed (111: Connection refused)", Level::Error),
            ("2026/12/26 00:00:00 [error] 12#12: *1 open()", Level::Error),
            (
                "2026/12/26 00:00:00 [notice] 12#12: failed over",
                Level::Normal,
            ),
            ("[00:12:01 INFO]: Done (3.2s)! No errors", Level::Normal),
            ("[00:12:01 WARN]: Can't keep up!", Level::Warning),
            ("[00:12:01 ERROR]: Could not load", Level::Error),
            ("java.lang.NullPointerException: x", Level::Error),
            ("level=info msg=\"error rate is 0\"", Level::Normal),
            ("{\"level\":\"error\",\"msg\":\"x\"}", Level::Error),
            ("Finished with 0 errors", Level::Normal),
            ("Listening on port 3000", Level::Normal),
            ("The information desk", Level::Normal),
            ("upstream timed out", Level::Warning),
            (
                "1.2.3.4 - - [26/Dec] \"GET / HTTP/1.1\" 200 12 \"-\" \"error\"",
                Level::Normal,
            ),
            (
                "1.2.3.4 - - [26/Dec] \"GET /x HTTP/1.1\" 404 12",
                Level::Warning,
            ),
            (
                "1.2.3.4 - - [26/Dec] \"GET /x HTTP/2.0\" 502 12",
                Level::Error,
            ),
            ("Failed password for root from 1.2.3.4", Level::Error),
        ] {
            assert_eq!(level_of(text), wanted, "{text}");
        }
    }

    #[test]
    fn the_journal_says_when_and_how_bad() {
        let line = r#"{"__REALTIME_TIMESTAMP":"1798236946568123","PRIORITY":"3","SYSLOG_IDENTIFIER":"nginx","MESSAGE":"bind() to 0.0.0.0:80"}"#;
        let service = from_journal(line, &Source::Service("nginx".into()));
        assert_eq!(service.time, Some(1_798_236_946_568));
        assert_eq!(service.level, Level::Error);
        assert_eq!(service.text, "bind() to 0.0.0.0:80");
        let all = from_journal(line, &Source::Journal);
        assert_eq!(all.text, "nginx: bind() to 0.0.0.0:80");
        let bytes = r#"{"MESSAGE":[104,105,27,91,109],"PRIORITY":"6"}"#;
        assert_eq!(from_journal(bytes, &Source::Journal).text, "hi");
    }

    #[test]
    fn containers_say_when() {
        let line = from_container("2026-12-26T00:00:01.500000000Z GET / 200");
        assert_eq!(
            (line.time, line.text.as_str()),
            (Some(1_798_243_201_500), "GET / 200")
        );
        assert_eq!(from_container("no stamp here").text, "no stamp here");
    }

    #[test]
    #[cfg(unix)]
    fn scripts_are_valid_sh() {
        for source in [
            Source::Journal,
            Source::Service("it's".into()),
            Source::File("/var/log/it's.log".into()),
            Source::Container(Engine::Docker, "web".into()),
        ] {
            let ok = std::process::Command::new("sh")
                .args(["-n", "-c", &source.script(10)])
                .status()
                .unwrap()
                .success();
            assert!(ok, "{source:?}");
        }
    }
}
