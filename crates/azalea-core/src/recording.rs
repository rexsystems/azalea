//! Terminal session recordings in asciicast v2, the format asciinema uses:
//! a JSON header line, then one `[seconds, "o" | "r", data]` line per output
//! chunk or resize. Files live in `<data dir>/recordings`.
//!
//! Only what the terminal shows is written, never keystrokes, so passwords
//! typed at prompts that do not echo stay out of the file.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::host::AppHandle;

const FLUSH_EVERY: Duration = Duration::from_millis(500);

struct Recorder {
    path: PathBuf,
    out: BufWriter<File>,
    started: Instant,
    last_flush: Instant,
    /// Bytes of a UTF-8 character split across output chunks.
    pending: Vec<u8>,
}

impl Recorder {
    fn event(&mut self, kind: &str, data: &str) {
        let at = self.started.elapsed().as_secs_f64();
        let line = serde_json::to_string(&(round(at), kind, data)).unwrap_or_default();
        let _ = writeln!(self.out, "{line}");
        if self.last_flush.elapsed() >= FLUSH_EVERY {
            let _ = self.out.flush();
            self.last_flush = Instant::now();
        }
    }

    fn output(&mut self, data: &[u8]) {
        self.pending.extend_from_slice(data);
        let text = take_utf8(&mut self.pending);
        if !text.is_empty() {
            self.event("o", &text);
        }
    }
}

fn round(seconds: f64) -> f64 {
    (seconds * 1_000_000.0).round() / 1_000_000.0
}

/// Takes the complete UTF-8 text from the front of `buf`, replacing invalid
/// bytes, and leaves an unfinished trailing character for the next chunk.
fn take_utf8(buf: &mut Vec<u8>) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(buf) {
            Ok(text) => {
                out.push_str(text);
                buf.clear();
                return out;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                out.push_str(std::str::from_utf8(&buf[..valid]).unwrap_or_default());
                match err.error_len() {
                    Some(bad) => {
                        out.push(char::REPLACEMENT_CHARACTER);
                        buf.drain(..valid + bad);
                    }
                    None => {
                        buf.drain(..valid);
                        // A real character is never more than 4 bytes.
                        if buf.len() >= 4 {
                            out.push(char::REPLACEMENT_CHARACTER);
                            buf.clear();
                        }
                        return out;
                    }
                }
            }
        }
    }
}

fn recorders() -> &'static Mutex<HashMap<String, Recorder>> {
    static RECORDERS: OnceLock<Mutex<HashMap<String, Recorder>>> = OnceLock::new();
    RECORDERS.get_or_init(Default::default)
}

/// The asciicast header line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CastHeader {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
}

/// One recorded event: output text, or a `COLSxROWS` resize.
#[derive(Debug, Clone, PartialEq)]
pub struct CastEvent {
    pub time: f64,
    pub kind: String,
    pub data: String,
}

#[derive(Debug, Clone)]
pub struct Cast {
    pub header: CastHeader,
    pub events: Vec<CastEvent>,
}

impl Cast {
    pub fn duration(&self) -> f64 {
        self.events.last().map(|e| e.time).unwrap_or(0.0)
    }
}

/// A recording on disk, for the list.
#[derive(Debug, Clone, Serialize)]
pub struct RecordingInfo {
    pub path: String,
    pub file_name: String,
    pub title: String,
    pub created_at: i64,
    pub duration_secs: f64,
    pub size: u64,
    /// Still being written by a live session.
    pub active: bool,
}

pub fn recordings_dir(app: &AppHandle) -> anyhow::Result<PathBuf> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| anyhow::anyhow!(e.0))?
        .join("recordings"))
}

fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "session".into()
    } else {
        out
    }
}

/// Starts recording `session_id` into a new file in `dir`. Recording an
/// already recorded session returns its current file.
pub fn start_in(
    dir: &Path,
    session_id: &str,
    title: &str,
    cols: u32,
    rows: u32,
) -> anyhow::Result<PathBuf> {
    let mut all = recorders().lock();
    if let Some(existing) = all.get(session_id) {
        return Ok(existing.path.clone());
    }
    fs::create_dir_all(dir)?;
    let now = chrono::Local::now();
    let base = format!("{}-{}", now.format("%Y%m%d-%H%M%S"), slug(title));
    let mut path = dir.join(format!("{base}.cast"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base}-{n}.cast"));
        n += 1;
    }
    let file = File::create(&path)?;
    restrict(&path);
    let mut out = BufWriter::new(file);
    let header = CastHeader {
        version: 2,
        width: cols.max(1),
        height: rows.max(1),
        timestamp: Some(now.timestamp()),
        title: Some(title.to_string()),
        env: Some(HashMap::from([(
            "TERM".to_string(),
            "xterm-256color".to_string(),
        )])),
    };
    writeln!(out, "{}", serde_json::to_string(&header)?)?;
    out.flush()?;
    all.insert(
        session_id.to_string(),
        Recorder {
            path: path.clone(),
            out,
            started: Instant::now(),
            last_flush: Instant::now(),
            pending: Vec::new(),
        },
    );
    Ok(path)
}

/// Recordings show everything on screen, so keep them private like keys.
fn restrict(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub fn start(
    app: &AppHandle,
    session_id: &str,
    title: &str,
    cols: u32,
    rows: u32,
) -> anyhow::Result<PathBuf> {
    let path = start_in(&recordings_dir(app)?, session_id, title, cols, rows)?;
    let _ = app.emit(
        "recording-status",
        serde_json::json!({ "session_id": session_id, "recording": true, "path": path }),
    );
    Ok(path)
}

/// Stops recording and returns the finished file.
pub fn stop(session_id: &str) -> Option<PathBuf> {
    let mut recorder = recorders().lock().remove(session_id)?;
    if !recorder.pending.is_empty() {
        let rest = String::from_utf8_lossy(&recorder.pending).into_owned();
        recorder.pending.clear();
        recorder.event("o", &rest);
    }
    let _ = recorder.out.flush();
    Some(recorder.path)
}

/// Stops recording and tells the UI.
pub fn stop_and_notify(app: &AppHandle, session_id: &str) -> Option<PathBuf> {
    let path = stop(session_id)?;
    let _ = app.emit(
        "recording-status",
        serde_json::json!({ "session_id": session_id, "recording": false, "path": path }),
    );
    Some(path)
}

pub fn is_recording(session_id: &str) -> bool {
    recorders().lock().contains_key(session_id)
}

pub fn recording_path(session_id: &str) -> Option<PathBuf> {
    recorders().lock().get(session_id).map(|r| r.path.clone())
}

/// Called with everything a session shows.
pub fn on_output(session_id: &str, data: &[u8]) {
    let mut all = recorders().lock();
    if let Some(recorder) = all.get_mut(session_id) {
        recorder.output(data);
    }
}

pub fn on_resize(session_id: &str, cols: u32, rows: u32) {
    let mut all = recorders().lock();
    if let Some(recorder) = all.get_mut(session_id) {
        recorder.event("r", &format!("{cols}x{rows}"));
    }
}

/// Reads a recording. Unknown event types are skipped; a truncated last line
/// (the app quit mid-write) is ignored.
pub fn load(path: &Path) -> anyhow::Result<Cast> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let first = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("The recording is empty."))??;
    let header: CastHeader = serde_json::from_str(&first)
        .map_err(|_| anyhow::anyhow!("This is not an asciicast recording."))?;
    if header.version != 2 {
        anyhow::bail!(
            "Only asciicast version 2 is supported (this file is version {}).",
            header.version
        );
    }
    let mut events = Vec::new();
    for line in lines {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok((time, kind, data)) = serde_json::from_str::<(f64, String, String)>(&line) else {
            continue;
        };
        if (kind == "o" || kind == "r") && time.is_finite() && time >= 0.0 {
            events.push(CastEvent { time, kind, data });
        }
    }
    Ok(Cast { header, events })
}

fn last_event_time(path: &Path) -> f64 {
    let Ok(mut file) = File::open(path) else {
        return 0.0;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(8192);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return 0.0;
    }
    let mut tail = String::new();
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_ok() {
        tail = String::from_utf8_lossy(&bytes).into_owned();
    }
    tail.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<(f64, String, String)>(line).ok())
        .map(|(time, _, _)| time)
        .next()
        .unwrap_or(0.0)
}

pub fn list_in(dir: &Path) -> Vec<RecordingInfo> {
    let active: Vec<PathBuf> = recorders()
        .lock()
        .values()
        .map(|r| r.path.clone())
        .collect();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<RecordingInfo> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("cast"))
        .filter_map(|path| {
            let meta = fs::metadata(&path).ok()?;
            let first = BufReader::new(File::open(&path).ok()?)
                .lines()
                .next()?
                .ok()?;
            let header: CastHeader = serde_json::from_str(&first).ok()?;
            let file_name = path.file_name()?.to_string_lossy().into_owned();
            Some(RecordingInfo {
                title: header
                    .title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| file_name.trim_end_matches(".cast").to_string()),
                created_at: header.timestamp.unwrap_or(0),
                duration_secs: last_event_time(&path),
                size: meta.len(),
                active: active.contains(&path),
                path: path.display().to_string(),
                file_name,
            })
        })
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.path.cmp(&a.path)));
    out
}

pub fn list(app: &AppHandle) -> anyhow::Result<Vec<RecordingInfo>> {
    Ok(list_in(&recordings_dir(app)?))
}

/// Deletes a recording, refusing anything outside the recordings folder.
pub fn delete_in(dir: &Path, path: &Path) -> anyhow::Result<()> {
    let dir = fs::canonicalize(dir)?;
    let target = fs::canonicalize(path)?;
    if target.parent() != Some(dir.as_path())
        || target.extension().and_then(|e| e.to_str()) != Some("cast")
    {
        anyhow::bail!("Only recordings in Azalea's recordings folder can be deleted.");
    }
    if recorders().lock().values().any(|r| {
        fs::canonicalize(&r.path)
            .map(|p| p == target)
            .unwrap_or(false)
    }) {
        anyhow::bail!("Stop the recording before deleting it.");
    }
    fs::remove_file(target)?;
    Ok(())
}

pub fn delete(app: &AppHandle, path: &Path) -> anyhow::Result<()> {
    delete_in(&recordings_dir(app)?, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split_across_chunks_is_kept_whole() {
        let mut buf = Vec::new();
        let bytes = "ț✓".as_bytes();
        buf.extend_from_slice(&bytes[..1]);
        assert_eq!(take_utf8(&mut buf), "");
        buf.extend_from_slice(&bytes[1..3]);
        assert_eq!(take_utf8(&mut buf), "ț");
        buf.extend_from_slice(&bytes[3..]);
        assert_eq!(take_utf8(&mut buf), "✓");
        buf.extend_from_slice(&[b'a', 0xff, b'b']);
        assert_eq!(take_utf8(&mut buf), "a\u{fffd}b");
        assert!(buf.is_empty());
    }

    #[test]
    fn record_list_load_and_delete() {
        let dir = std::env::temp_dir().join(format!("azalea-rec-{}", uuid::Uuid::new_v4()));
        let sid = format!("test-{}", uuid::Uuid::new_v4());
        let path = start_in(&dir, &sid, "web-01 (prod)", 80, 24).unwrap();
        assert!(is_recording(&sid));
        assert_eq!(start_in(&dir, &sid, "again", 1, 1).unwrap(), path);
        on_output(&sid, b"hello ");
        on_output(&sid, &"ț".as_bytes()[..1]);
        on_output(&sid, &"ț".as_bytes()[1..]);
        on_resize(&sid, 100, 30);
        on_output(&sid, b"\x1b[1mbold\x1b[0m\r\n");
        assert!(path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("-web-01-prod.cast"));

        let listed = list_in(&dir);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].active);
        assert!(delete_in(&dir, &path).is_err(), "live recordings stay");

        assert_eq!(stop(&sid), Some(path.clone()));
        assert!(!is_recording(&sid));
        on_output(&sid, b"ignored");

        let cast = load(&path).unwrap();
        assert_eq!((cast.header.width, cast.header.height), (80, 24));
        assert_eq!(cast.header.title.as_deref(), Some("web-01 (prod)"));
        let kinds: Vec<(&str, &str)> = cast
            .events
            .iter()
            .map(|e| (e.kind.as_str(), e.data.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("o", "hello "),
                ("o", "ț"),
                ("r", "100x30"),
                ("o", "\x1b[1mbold\x1b[0m\r\n")
            ]
        );
        assert!(cast.events.windows(2).all(|w| w[0].time <= w[1].time));

        let listed = list_in(&dir);
        assert!(!listed[0].active);
        assert_eq!(listed[0].title, "web-01 (prod)");

        let outside = std::env::temp_dir().join(format!("{sid}.cast"));
        fs::write(&outside, "{}").unwrap();
        assert!(delete_in(&dir, &outside).is_err());
        fs::remove_file(&outside).ok();

        delete_in(&dir, &path).unwrap();
        assert!(list_in(&dir).is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn asciinema_files_load() {
        let dir = std::env::temp_dir().join(format!("azalea-cast-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.cast");
        fs::write(
            &path,
            "{\"version\": 2, \"width\": 120, \"height\": 40}\n\
             [0.5, \"o\", \"$ \"]\n[0.9, \"i\", \"l\"]\n[1.25, \"m\", \"\"]\n[2.0, \"o\", \"ls\\r\\n\"]\n[3.0, \"o\", \"cut",
        )
        .unwrap();
        let cast = load(&path).unwrap();
        assert_eq!(cast.events.len(), 2);
        assert_eq!(cast.duration(), 2.0);
        fs::write(&path, "{\"version\": 1, \"width\": 1, \"height\": 1}\n").unwrap();
        assert!(load(&path).unwrap_err().to_string().contains("version 2"));
        fs::write(&path, "not json\n").unwrap();
        assert!(load(&path).is_err());
        fs::remove_dir_all(&dir).ok();
    }
}
