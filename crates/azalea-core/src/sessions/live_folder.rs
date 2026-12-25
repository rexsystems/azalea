//! A folder on this computer that follows itself onto the server: save a
//! file here and it is uploaded a moment later. One way, and nothing is ever
//! deleted on the server.
//!
//! It looks at the folder once a second instead of asking the system for
//! changes: the same on every platform, no watch limits, and folders that
//! editors and tools fill (.git, node_modules…) are skipped before a look.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{join, mkdir};
use super::transfer::{upload, Conflict};

const EVERY: Duration = Duration::from_millis(1000);
/// After a failed upload (the connection dropped, say).
const RETRY: Duration = Duration::from_secs(5);
/// A folder with more than this is not a project folder.
pub const MAX_FILES: usize = 20_000;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".cache",
    ".next",
    ".DS_Store",
];

/// Whether a path (from the folder, with `/`) is something tools make: in one
/// of their folders, or a file left by an editor.
pub fn is_skipped(path: &str) -> bool {
    path.split('/').any(|part| SKIP_DIRS.contains(&part))
        || path.rsplit('/').next().is_some_and(skip_file)
}

/// Files editors write next to the real one while saving.
fn skip_file(name: &str) -> bool {
    name == ".DS_Store"
        || name == "Thumbs.db"
        || name == "4913"
        || name.starts_with(".#")
        || name.starts_with("~$")
        || name.ends_with('~')
        || [".swp", ".swx", ".swo", ".tmp", ".part", ".crdownload"]
            .iter()
            .any(|e| name.ends_with(e))
        || name.contains(".sb-")
        || name.ends_with("___jb_tmp___")
        || name.ends_with("___jb_old___")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// By path from the folder, with `/`.
    pub files: BTreeMap<String, Stamp>,
    pub dirs: HashSet<String>,
}

/// What is in the folder now. Links are left out: they could lead anywhere.
pub fn snapshot(root: &Path) -> Result<Snapshot, String> {
    let mut out = Snapshot::default();
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            // The folder itself must be readable; one inside may vanish.
            Err(e) if rel.is_empty() => return Err(format!("{}: {e}", root.display())),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if meta.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    out.dirs.insert(child.clone());
                    stack.push((entry.path(), child));
                }
            } else if meta.is_file() && !skip_file(&name) {
                out.files.insert(
                    child,
                    Stamp {
                        modified: meta.modified().ok(),
                        size: meta.len(),
                    },
                );
                if out.files.len() > MAX_FILES {
                    return Err(format!(
                        "More than {MAX_FILES} files in this folder. Pick a smaller one."
                    ));
                }
            }
        }
    }
    Ok(out)
}

/// Decides what to upload from one look to the next.
#[derive(Debug, Default)]
pub struct Tracker {
    /// The server has these (or had them before we started).
    sent: BTreeMap<String, Stamp>,
    last: BTreeMap<String, Stamp>,
}

impl Tracker {
    /// Everything there at the start counts as already on the server.
    pub fn new(start: &Snapshot) -> Self {
        Self {
            sent: start.files.clone(),
            last: start.files.clone(),
        }
    }

    /// Files that changed and have been still for one look, so half-written
    /// ones wait for the next.
    pub fn due(&mut self, now: &Snapshot) -> Vec<String> {
        let due = now
            .files
            .iter()
            .filter(|(path, stamp)| {
                self.sent.get(*path) != Some(*stamp) && self.last.get(*path) == Some(*stamp)
            })
            .map(|(path, _)| path.clone())
            .collect();
        self.last = now.files.clone();
        // Forgotten when deleted here, so the same file coming back uploads.
        self.sent.retain(|path, _| now.files.contains_key(path));
        due
    }

    pub fn uploaded(&mut self, path: &str, now: &Snapshot) {
        if let Some(stamp) = now.files.get(path) {
            self.sent.insert(path.to_string(), *stamp);
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Uploading(String),
    Uploaded(String),
    /// Tried again until it works or the folder is let go.
    Failed(String, String),
    /// The local folder can't be read any more; it stopped.
    Stopped(String),
}

fn parents(path: &str) -> Vec<&str> {
    path.match_indices('/').map(|(i, _)| &path[..i]).collect()
}

/// Follows the folder until `cancel`.
pub async fn run(
    manager: SharedSshSessionManager,
    sid: String,
    local: PathBuf,
    remote: String,
    cancel: std::sync::Arc<AtomicBool>,
    mut on_event: impl FnMut(Event) + Send,
) {
    let look = |dir: PathBuf| async move {
        tokio::task::spawn_blocking(move || snapshot(&dir))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };
    let start = match look(local.clone()).await {
        Ok(s) => s,
        Err(e) => return on_event(Event::Stopped(e)),
    };
    // Folders the server has: those here at the start may not be there.
    let mut made: HashSet<String> = HashSet::new();
    let mut tracker = Tracker::new(&start);
    loop {
        tokio::time::sleep(EVERY).await;
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let now = match look(local.clone()).await {
            Ok(s) => s,
            Err(e) => return on_event(Event::Stopped(e)),
        };
        for path in tracker.due(&now) {
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            on_event(Event::Uploading(path.clone()));
            for dir in parents(&path) {
                if made.insert(dir.to_string()) {
                    // Usually there already. If not makeable, the upload says why.
                    let _ = mkdir(&manager, &sid, &join(&remote, dir)).await;
                }
            }
            let result = upload(
                &manager,
                &sid,
                &local.join(&path),
                &join(&remote, &path),
                Conflict::Overwrite,
                &cancel,
                |_| {},
            )
            .await;
            match result {
                Ok(_) => {
                    tracker.uploaded(&path, &now);
                    on_event(Event::Uploaded(path));
                }
                Err(e) => {
                    // Gone again before it could be read: nothing to send.
                    if !local.join(&path).exists() {
                        continue;
                    }
                    for dir in parents(&path) {
                        made.remove(dir);
                    }
                    on_event(Event::Failed(path, e.to_string()));
                    tokio::time::sleep(RETRY).await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn uploads_changes_once_they_settle() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "old.txt", "a");
        let mut t = Tracker::new(&snapshot(d).unwrap());
        assert!(t.due(&snapshot(d).unwrap()).is_empty());

        write(d, "sub/new.txt", "one");
        write(d, "old.txt", "changed");
        // First seen: could still be being written.
        assert!(t.due(&snapshot(d).unwrap()).is_empty());
        write(d, "sub/new.txt", "one two");
        assert_eq!(t.due(&snapshot(d).unwrap()), ["old.txt"]);
        let now = snapshot(d).unwrap();
        t.uploaded("old.txt", &now);
        assert_eq!(t.due(&now), ["sub/new.txt"]);
        // Not sent yet: due again.
        assert_eq!(t.due(&now), ["sub/new.txt"]);
        t.uploaded("sub/new.txt", &now);
        assert!(t.due(&now).is_empty());
    }

    #[test]
    fn deleted_here_and_back_uploads_again() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "a", "1");
        let first = snapshot(d).unwrap();
        let mut t = Tracker::new(&first);
        std::fs::remove_file(d.join("a")).unwrap();
        assert!(t.due(&snapshot(d).unwrap()).is_empty());
        write(d, "a", "1");
        let now = snapshot(d).unwrap();
        t.due(&now);
        assert_eq!(t.due(&now), ["a"]);
    }

    #[test]
    fn skips_what_tools_write() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for f in [
            ".git/HEAD",
            "node_modules/x/i.js",
            ".a.txt.swp",
            "a.txt~",
            ".#a.txt",
            "4913",
            "src/a.txt",
            ".env",
        ] {
            write(d, f, "x");
        }
        let s = snapshot(d).unwrap();
        let files: Vec<_> = s.files.keys().map(String::as_str).collect();
        assert_eq!(files, [".env", "src/a.txt"]);
        assert!(snapshot(&d.join("missing")).is_err());
    }

    #[test]
    fn parent_folders_outermost_first() {
        assert_eq!(parents("a/b/c.txt"), ["a", "a/b"]);
        assert!(parents("c.txt").is_empty());
    }
}
