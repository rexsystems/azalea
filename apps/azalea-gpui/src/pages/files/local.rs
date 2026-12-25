//! This computer's side: listing, copying, permissions and search on disk.

use super::*;

pub(super) fn local_home() -> String {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".into())
}

/// Windows gives real paths a prefix (`\\\\?\\C:\\…`) that nobody wants to see and
/// some programs don't take.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

pub(super) fn list_local(path: &str) -> Result<(String, Vec<Entry>), String> {
    let path = path.trim();
    let path = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            format!("{}{rest}", local_home())
        }
        _ => path.to_string(),
    };
    let dir = std::fs::canonicalize(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{path} isn't there"),
        _ => format!("{path}: {e}"),
    })?;
    let dir = plain(dir);
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        let link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata());
        let Ok(meta) = meta else { continue };
        #[cfg(unix)]
        let (mode, owner) = {
            use std::os::unix::fs::MetadataExt;
            (Some(meta.mode() & 0o7777), Some((meta.uid(), meta.gid())))
        };
        #[cfg(not(unix))]
        let (mode, owner) = (None, None);
        out.push(Entry {
            name,
            is_dir: meta.is_dir(),
            is_link: link,
            size: if meta.is_dir() { 0 } else { meta.len() },
            mtime: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
            mode,
            owner,
            hit: None,
        });
    }
    Ok((dir.to_string_lossy().to_string(), out))
}

pub(super) fn rename_local(from: &str, to: &str) -> Result<(), String> {
    // Disks of Windows and macOS see no difference between "a" and "A".
    let case_only =
        cfg!(any(windows, target_os = "macos")) && from.to_lowercase() == to.to_lowercase();
    if !case_only && std::fs::symlink_metadata(to).is_ok() {
        return Err(format!("{to} already exists"));
    }
    match std::fs::rename(from, to) {
        Err(err) if err.kind() == std::io::ErrorKind::CrossesDevices => move_across_disks(from, to),
        done => done.map_err(|e| e.to_string()),
    }
}

/// mv copies with links, permissions and times, and deletes what it copied.
#[cfg(unix)]
fn move_across_disks(from: &str, to: &str) -> Result<(), String> {
    let mv = std::process::Command::new("mv")
        .args(["-n", "--", from, to])
        .output()
        .map_err(|e| e.to_string())?;
    if mv.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&mv.stderr).trim().to_string())
}

#[cfg(not(unix))]
fn move_across_disks(_: &str, _: &str) -> Result<(), String> {
    Err("that is another drive. Copy it there, then delete it here.".into())
}

/// Recursive local copy with progress (std, run off the UI thread).
pub(super) fn copy_local(
    from: &Path,
    to: &Path,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: &api::Shared<TransferProgress>,
) -> Result<u64, String> {
    let mut plan: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    let meta = std::fs::metadata(from).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        let mut stack = vec![(from.to_path_buf(), to.to_path_buf())];
        while let Some((src, dst)) = stack.pop() {
            std::fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
            for e in std::fs::read_dir(&src).map_err(|e| e.to_string())? {
                let e = e.map_err(|e| e.to_string())?;
                let ft = e.file_type().map_err(|e| e.to_string())?;
                if ft.is_symlink() {
                    continue;
                }
                let target = dst.join(e.file_name());
                if ft.is_dir() {
                    stack.push((e.path(), target));
                } else {
                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                    plan.push((e.path(), target, len));
                }
            }
        }
    } else {
        plan.push((from.to_path_buf(), to.to_path_buf(), meta.len()));
    }
    {
        let mut p = progress.lock();
        p.total = plan.iter().map(|f| f.2).sum();
        p.files_total = plan.len() as u64;
    }
    let mut done = 0u64;
    for (src, dst, len) in plan {
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelled".into());
        }
        if dst.exists() {
            let skip = match conflict {
                Conflict::Skip => true,
                Conflict::Newer => {
                    let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
                    m(&dst).zip(m(&src)).is_some_and(|(d, s)| d >= s)
                }
                _ => false,
            };
            if skip {
                done += len;
                let mut p = progress.lock();
                p.done = done;
                p.files_done += 1;
                continue;
            }
        }
        progress.lock().current = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        std::fs::copy(&src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        if let Ok(t) = std::fs::metadata(&src).and_then(|m| m.modified()) {
            if let Ok(f) = std::fs::File::options().write(true).open(&dst) {
                let _ = f.set_modified(t);
            }
        }
        done += len;
        let mut p = progress.lock();
        p.done = done;
        p.files_done += 1;
    }
    Ok(done)
}

pub(super) fn local_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| local_size(&e.path())).sum())
        .unwrap_or(0)
}

#[cfg(unix)]
pub(super) fn local_chmod(
    path: &Path,
    mode: u32,
    file_mode: u32,
    recursive: bool,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let set = |p: &Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m))
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    set(path, mode)?;
    if recursive {
        let mut stack = vec![path.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir)
                .map_err(|e| e.to_string())?
                .flatten()
            {
                let ft = e.file_type().map_err(|e| e.to_string())?;
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    set(&e.path(), mode)?;
                    stack.push(e.path());
                } else {
                    set(&e.path(), file_mode)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn local_chmod(_: &Path, _: u32, _: u32, _: bool) -> Result<(), String> {
    Err("Permissions are a Unix thing; Windows files don't have them".into())
}

/// Things found or looked at before a search gives up.
const WALK_CAP: usize = 200_000;

/// Walks everything under `root`, files and folders, until `visit` says stop.
fn walk_local(root: &Path, mut visit: impl FnMut(String, &std::fs::DirEntry, bool) -> bool) {
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut seen = 0usize;
    while let Some((dir, rel)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if seen > WALK_CAP || !visit(child.clone(), &entry, kind.is_dir()) {
                return;
            }
            if kind.is_dir() {
                stack.push((entry.path(), child));
            }
        }
    }
}

pub(super) fn search_local(root: &Path, needle: &str, max: usize) -> Vec<Entry> {
    let needle = needle.to_lowercase();
    let mut out = Vec::new();
    walk_local(root, |rel, entry, is_dir| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.contains(&needle) {
            let meta = entry.metadata().ok();
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            out.push(Entry {
                name: rel,
                is_dir,
                size: meta.map_or(0, |m| m.len()),
                mtime: modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64),
                ..Entry::default()
            });
        }
        out.len() < max
    });
    out
}

/// Lines with `needle` in the text files under `root`.
pub(super) fn search_local_text(root: &Path, needle: &str, max: usize) -> Vec<Entry> {
    let needle = needle.to_lowercase();
    let mut out = Vec::new();
    walk_local(root, |rel, entry, is_dir| {
        let small = entry.metadata().is_ok_and(|m| m.len() < 5 << 20);
        if is_dir || !small || azalea_core::sessions::live_folder::is_skipped(&rel) {
            return true;
        }
        let Some(text) = std::fs::read(entry.path())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
        else {
            return true;
        };
        let lines = text.lines().enumerate();
        let hits = lines.filter(|(_, line)| line.to_lowercase().contains(&needle));
        for (i, line) in hits.take(20) {
            let line: String = line.trim().chars().take(300).collect();
            out.push(Entry {
                name: rel.clone(),
                hit: Some((i as u32 + 1, line)),
                ..Entry::default()
            });
        }
        out.len() < max
    });
    out.truncate(max);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths_without_their_prefix() {
        let p = |s: &str| plain(PathBuf::from(s)).to_string_lossy().to_string();
        assert_eq!(p(r"\\?\C:\Users\al"), r"C:\Users\al");
        assert_eq!(p(r"\\?\UNC\nas\x"), r"\\?\UNC\nas\x");
        assert_eq!(p("/home/al"), "/home/al");
    }

    #[test]
    fn finds_names_and_lines() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/node_modules")).unwrap();
        std::fs::write(dir.path().join("a/Site.conf"), "one\n  Listen 80\n").unwrap();
        std::fs::write(dir.path().join("a/node_modules/x"), "listen").unwrap();
        let found = search_local(dir.path(), "site", 10);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].name.as_str(), found[0].size), ("a/Site.conf", 16));
        let lines = search_local_text(dir.path(), "listen", 10);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].hit, Some((2, "Listen 80".into())));
        assert!(list_local("~").is_ok());
        assert!(list_local("/no/such/folder")
            .unwrap_err()
            .contains("isn't there"));
    }
}
