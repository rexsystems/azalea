//! This computer's side: listing, copying, permissions and search on disk.

use super::*;

pub(super) fn local_home() -> String {
    dirs::home_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "/".into())
}

pub(super) fn list_local(path: &str) -> Result<(String, Vec<Entry>), String> {
    let dir = std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        let link = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
        let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata());
        let Ok(meta) = meta else { continue };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let mode = None;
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
            owner: None,
        });
    }
    Ok((dir.to_string_lossy().to_string(), out))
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

pub(super) fn search_local(
    root: &Path,
    needle: &str,
    max: usize,
) -> Vec<(String, bool, u64, Option<i64>)> {
    let needle = needle.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut seen = 0usize;
    while let Some((dir, rel)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > crate::pages::files::WALK_CAP || out.len() >= max {
                return out;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if name.to_lowercase().contains(&needle) {
                let meta = e.metadata().ok();
                out.push((
                    child.clone(),
                    ft.is_dir(),
                    meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    meta.and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64),
                ));
            }
            if ft.is_dir() {
                stack.push((e.path(), child));
            }
        }
    }
    out
}

pub const WALK_CAP: usize = 200_000;
