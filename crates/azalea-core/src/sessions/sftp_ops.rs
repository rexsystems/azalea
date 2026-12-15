//! The file manager's engine: everything the two-pane SFTP view does on the
//! server, over the session's (cached) SFTP channel.
//!
//! Transfers walk folders, resume a partial file instead of starting over,
//! keep modification times (so "compare" and "sync" mean something), report
//! progress, and stop cleanly when cancelled. A few things SFTP can't do
//! (copy on the server, archive, folder size) run as shell commands on the
//! same connection.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::manager::{open_sftp, SharedSshSessionManager};

/// Chunk size for transfers. Bigger than the old 64 KiB: fewer round trips.
const CHUNK: usize = 256 * 1024;
/// Folder walks (download, compare, search) stop here.
pub const WALK_LIMIT: usize = 100_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub mtime: Option<i64>,
    /// Unix mode bits (permissions only, 0o7777).
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

fn entry_from(
    name: String,
    attrs: &FileAttributes,
    is_link: bool,
    target_is_dir: bool,
) -> RemoteEntry {
    RemoteEntry {
        name,
        is_dir: target_is_dir,
        is_link,
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.map(|t| t as i64),
        mode: attrs.permissions.map(|p| p & 0o7777),
        uid: attrs.uid,
        gid: attrs.gid,
    }
}

pub fn join(base: &str, name: &str) -> String {
    if name.starts_with('/') {
        return name.to_string();
    }
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

pub fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => trimmed[..i].to_string(),
    }
}

async fn sftp(
    manager: &SharedSshSessionManager,
    sid: &str,
) -> anyhow::Result<std::sync::Arc<SftpSession>> {
    open_sftp(manager, sid).await
}

/// Lists a folder (home when `path` is None). Symlinks say where they point.
pub async fn list(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: Option<String>,
) -> anyhow::Result<(String, Vec<RemoteEntry>)> {
    let result = async {
        let s = sftp(manager, sid).await?;
        let path = match path {
            Some(p) if !p.trim().is_empty() => s.canonicalize(p.trim()).await.unwrap_or(p),
            _ => s.canonicalize(".").await?,
        };
        let mut out = Vec::new();
        for entry in s.read_dir(&path).await? {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let attrs = entry.metadata();
            let is_link = attrs.is_symlink();
            let is_dir = if is_link {
                s.metadata(join(&path, &name))
                    .await
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
            } else {
                attrs.is_dir()
            };
            out.push(entry_from(name, &attrs, is_link, is_dir));
        }
        Ok::<_, anyhow::Error>((path, out))
    }
    .await;
    if result.is_err() {
        manager.lock().await.clear_sftp(sid);
    }
    result
}

pub async fn home(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<String> {
    Ok(sftp(manager, sid).await?.canonicalize(".").await?)
}

pub async fn mkdir(manager: &SharedSshSessionManager, sid: &str, path: &str) -> anyhow::Result<()> {
    Ok(sftp(manager, sid).await?.create_dir(path).await?)
}

pub async fn touch(manager: &SharedSshSessionManager, sid: &str, path: &str) -> anyhow::Result<()> {
    let s = sftp(manager, sid).await?;
    if s.try_exists(path).await.unwrap_or(false) {
        anyhow::bail!("{path} already exists");
    }
    let mut f = s.create(path).await?;
    f.shutdown().await?;
    Ok(())
}

pub async fn rename(
    manager: &SharedSshSessionManager,
    sid: &str,
    from: &str,
    to: &str,
) -> anyhow::Result<()> {
    let s = sftp(manager, sid).await?;
    if s.try_exists(to).await.unwrap_or(false) {
        anyhow::bail!("{to} already exists");
    }
    Ok(s.rename(from, to).await?)
}

/// Deletes a file, or a folder with everything in it. Symlinks are removed,
/// never followed.
pub async fn remove(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    cancel: &AtomicBool,
) -> anyhow::Result<u64> {
    let s = sftp(manager, sid).await?;
    remove_with(&s, path, cancel).await
}

pub async fn remove_with(s: &SftpSession, path: &str, cancel: &AtomicBool) -> anyhow::Result<u64> {
    let attrs = s.symlink_metadata(path).await?;
    if !attrs.is_dir() || attrs.is_symlink() {
        s.remove_file(path).await?;
        return Ok(1);
    }
    // Depth first: files, then folders bottom-up.
    let mut dirs = vec![path.to_string()];
    let mut stack = vec![path.to_string()];
    let mut count = 0u64;
    while let Some(dir) = stack.pop() {
        for entry in s.read_dir(&dir).await? {
            if cancel.load(Ordering::SeqCst) {
                anyhow::bail!("Cancelled");
            }
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let full = join(&dir, &name);
            let m = entry.metadata();
            if m.is_dir() && !m.is_symlink() {
                dirs.push(full.clone());
                stack.push(full);
            } else {
                s.remove_file(&full).await?;
                count += 1;
            }
        }
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for dir in dirs {
        s.remove_dir(&dir).await?;
        count += 1;
    }
    Ok(count)
}

/// chmod, optionally through a whole folder (folders keep their x bits
/// where files get them only if asked: `dir_mode` for folders).
pub async fn chmod(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    mode: u32,
    dir_mode: Option<u32>,
    recursive: bool,
) -> anyhow::Result<u64> {
    let s = sftp(manager, sid).await?;
    let set = |p: String, m: u32| {
        let s = s.clone();
        async move {
            let attrs = FileAttributes {
                permissions: Some(m & 0o7777),
                ..FileAttributes::empty()
            };
            s.set_metadata(p, attrs).await
        }
    };
    let top = s.symlink_metadata(path).await?;
    let top_mode = if top.is_dir() {
        dir_mode.unwrap_or(mode)
    } else {
        mode
    };
    set(path.to_string(), top_mode).await?;
    let mut count = 1;
    if recursive && top.is_dir() && !top.is_symlink() {
        for (rel, is_dir, _, _) in walk_with(&s, path).await? {
            let m = if is_dir {
                dir_mode.unwrap_or(mode)
            } else {
                mode
            };
            set(join(path, &rel), m).await?;
            count += 1;
        }
    }
    Ok(count)
}

/// Everything under `root`: (relative path, is_dir, size, mtime). Symlinks
/// are skipped so a link loop can't run forever.
pub async fn walk(
    manager: &SharedSshSessionManager,
    sid: &str,
    root: &str,
) -> anyhow::Result<Vec<(String, bool, u64, Option<i64>)>> {
    let s = sftp(manager, sid).await?;
    walk_with(&s, root).await
}

pub async fn walk_with(
    s: &SftpSession,
    root: &str,
) -> anyhow::Result<Vec<(String, bool, u64, Option<i64>)>> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let dir = if rel.is_empty() {
            root.to_string()
        } else {
            join(root, &rel)
        };
        for entry in s.read_dir(&dir).await? {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let m = entry.metadata();
            if m.is_symlink() {
                continue;
            }
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if m.is_dir() {
                stack.push(child.clone());
            }
            out.push((
                child,
                m.is_dir(),
                m.size.unwrap_or(0),
                m.mtime.map(|t| t as i64),
            ));
            if out.len() >= WALK_LIMIT {
                anyhow::bail!("More than {WALK_LIMIT} items under {root}");
            }
        }
    }
    Ok(out)
}

/// Finds names containing `needle` (case-insensitive) under `root`.
pub async fn search(
    manager: &SharedSshSessionManager,
    sid: &str,
    root: &str,
    needle: &str,
    max: usize,
) -> anyhow::Result<Vec<(String, bool, u64, Option<i64>)>> {
    let needle = needle.to_lowercase();
    let all = walk(manager, sid, root).await?;
    Ok(all
        .into_iter()
        .filter(|(rel, ..)| {
            rel.rsplit('/')
                .next()
                .is_some_and(|n| n.to_lowercase().contains(&needle))
        })
        .take(max)
        .collect())
}

// ---------- transfers ----------

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub current: String,
    pub files_done: u64,
    pub files_total: u64,
}

/// What to do when the target file exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Conflict {
    #[default]
    Overwrite,
    Skip,
    /// Continue a shorter target from where it stopped; overwrite otherwise.
    Resume,
    /// Only when the source is newer than the target.
    Newer,
}

fn to_system_time(secs: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs.max(0) as u64)
}

fn local_mtime(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// Downloads a file or a folder to `local` (the new file's or folder's
/// path). Returns bytes written.
pub async fn download<F: FnMut(&Progress)>(
    manager: &SharedSshSessionManager,
    sid: &str,
    remote: &str,
    local: &Path,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let s = sftp(manager, sid).await?;
    download_with(&s, remote, local, conflict, cancel, progress).await
}

pub async fn download_with<F: FnMut(&Progress)>(
    s: &SftpSession,
    remote: &str,
    local: &Path,
    conflict: Conflict,
    cancel: &AtomicBool,
    mut progress: F,
) -> anyhow::Result<u64> {
    let top = s.metadata(remote).await?;
    let mut plan: Vec<(String, PathBuf, u64, Option<i64>)> = Vec::new();
    if top.is_dir() {
        tokio::fs::create_dir_all(local).await?;
        for (rel, is_dir, size, mtime) in walk_with(s, remote).await? {
            let target = rel
                .split('/')
                .fold(local.to_path_buf(), |p, part| p.join(part));
            if is_dir {
                tokio::fs::create_dir_all(&target).await?;
            } else {
                plan.push((join(remote, &rel), target, size, mtime));
            }
        }
    } else {
        if let Some(parent) = local.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        plan.push((
            remote.to_string(),
            local.to_path_buf(),
            top.size.unwrap_or(0),
            top.mtime.map(|t| t as i64),
        ));
    }
    let mut p = Progress {
        total: plan.iter().map(|f| f.2).sum(),
        files_total: plan.len() as u64,
        ..Default::default()
    };
    progress(&p);
    for (rpath, lpath, size, mtime) in plan {
        if cancel.load(Ordering::SeqCst) {
            anyhow::bail!("Cancelled");
        }
        p.current = rpath.rsplit('/').next().unwrap_or(&rpath).to_string();
        let existing = tokio::fs::metadata(&lpath).await.ok();
        let mut offset = 0u64;
        if let Some(meta) = &existing {
            match conflict {
                Conflict::Skip => {
                    p.done += size;
                    p.files_done += 1;
                    progress(&p);
                    continue;
                }
                Conflict::Newer => {
                    if local_mtime(meta).zip(mtime).is_some_and(|(l, r)| l >= r) {
                        p.done += size;
                        p.files_done += 1;
                        progress(&p);
                        continue;
                    }
                }
                Conflict::Resume if meta.len() < size => offset = meta.len(),
                _ => {}
            }
        }
        let mut src = s.open(&rpath).await?;
        let mut dst = if offset > 0 {
            src.seek(std::io::SeekFrom::Start(offset)).await?;
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(&lpath)
                .await?
        } else {
            tokio::fs::File::create(&lpath).await?
        };
        p.done += offset;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::SeqCst) {
                // A cancelled file stays: Resume can continue it later.
                anyhow::bail!("Cancelled");
            }
            let n = src.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await?;
            p.done += n as u64;
            progress(&p);
        }
        dst.flush().await?;
        drop(dst);
        if let Some(t) = mtime {
            if let Ok(f) = std::fs::File::options().write(true).open(&lpath) {
                let _ = f.set_modified(to_system_time(t));
            }
        }
        p.files_done += 1;
        progress(&p);
    }
    Ok(p.done)
}

/// Uploads a local file or folder to `remote` (the new file's or folder's
/// path). Returns bytes written.
pub async fn upload<F: FnMut(&Progress)>(
    manager: &SharedSshSessionManager,
    sid: &str,
    local: &Path,
    remote: &str,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let s = sftp(manager, sid).await?;
    upload_with(&s, local, remote, conflict, cancel, progress).await
}

pub async fn upload_with<F: FnMut(&Progress)>(
    s: &SftpSession,
    local: &Path,
    remote: &str,
    conflict: Conflict,
    cancel: &AtomicBool,
    mut progress: F,
) -> anyhow::Result<u64> {
    let meta = tokio::fs::metadata(local).await?;
    let mut plan: Vec<(PathBuf, String, u64, Option<i64>)> = Vec::new();
    if meta.is_dir() {
        let mut dirs = vec![String::new()];
        let mut stack = vec![(local.to_path_buf(), String::new())];
        while let Some((dir, rel)) = stack.pop() {
            let mut rd = tokio::fs::read_dir(&dir).await?;
            while let Some(entry) = rd.next_entry().await? {
                let ft = entry.file_type().await?;
                if ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let child = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                if ft.is_dir() {
                    dirs.push(child.clone());
                    stack.push((entry.path(), child));
                } else if ft.is_file() {
                    let m = entry.metadata().await?;
                    plan.push((entry.path(), join(remote, &child), m.len(), local_mtime(&m)));
                    if plan.len() >= WALK_LIMIT {
                        anyhow::bail!("More than {WALK_LIMIT} files in {}", local.display());
                    }
                }
            }
        }
        dirs.sort_by_key(|d| d.len());
        for rel in dirs {
            let dir = if rel.is_empty() {
                remote.to_string()
            } else {
                join(remote, &rel)
            };
            if !s.try_exists(&dir).await.unwrap_or(false) {
                s.create_dir(&dir).await?;
            }
        }
    } else {
        plan.push((
            local.to_path_buf(),
            remote.to_string(),
            meta.len(),
            local_mtime(&meta),
        ));
    }
    let mut p = Progress {
        total: plan.iter().map(|f| f.2).sum(),
        files_total: plan.len() as u64,
        ..Default::default()
    };
    progress(&p);
    for (lpath, rpath, size, mtime) in plan {
        if cancel.load(Ordering::SeqCst) {
            anyhow::bail!("Cancelled");
        }
        p.current = lpath
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let existing = s.metadata(&rpath).await.ok();
        let mut offset = 0u64;
        if let Some(attrs) = &existing {
            let rsize = attrs.size.unwrap_or(0);
            match conflict {
                Conflict::Skip => {
                    p.done += size;
                    p.files_done += 1;
                    progress(&p);
                    continue;
                }
                Conflict::Newer => {
                    if attrs
                        .mtime
                        .map(|t| t as i64)
                        .zip(mtime)
                        .is_some_and(|(r, l)| r >= l)
                    {
                        p.done += size;
                        p.files_done += 1;
                        progress(&p);
                        continue;
                    }
                }
                Conflict::Resume if rsize < size => offset = rsize,
                _ => {}
            }
        }
        let mut src = tokio::fs::File::open(&lpath).await?;
        let mut dst = if offset > 0 {
            src.seek(std::io::SeekFrom::Start(offset)).await?;
            let mut f = s.open_with_flags(&rpath, OpenFlags::WRITE).await?;
            f.seek(std::io::SeekFrom::Start(offset)).await?;
            f
        } else {
            s.open_with_flags(
                &rpath,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
            )
            .await?
        };
        p.done += offset;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if cancel.load(Ordering::SeqCst) {
                anyhow::bail!("Cancelled");
            }
            let n = src.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n]).await?;
            p.done += n as u64;
            progress(&p);
        }
        dst.shutdown().await?;
        if let Some(t) = mtime {
            let attrs = FileAttributes {
                atime: Some(t as u32),
                mtime: Some(t as u32),
                ..FileAttributes::empty()
            };
            let _ = s.set_metadata(rpath.clone(), attrs).await;
        }
        p.files_done += 1;
        progress(&p);
    }
    Ok(p.done)
}

// ---------- things SFTP can't do: shell commands on the connection ----------

/// Single-quotes for a POSIX shell.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Runs a command on the session's connection (its own channel; the
/// terminal is untouched). Returns (exit status, stdout, stderr).
pub async fn exec(
    manager: &SharedSshSessionManager,
    sid: &str,
    command: &str,
) -> anyhow::Result<(u32, String, String)> {
    let handle = manager.lock().await.session_handle(sid)?;
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, command).await?;
    let (mut out, mut err, mut status) = (Vec::new(), Vec::new(), 0u32);
    while let Some(msg) = channel.wait().await {
        match msg {
            russh::ChannelMsg::Data { data } => out.extend_from_slice(&data),
            russh::ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
            russh::ChannelMsg::ExitStatus { exit_status } => status = exit_status,
            _ => {}
        }
        if out.len() > 8 * 1024 * 1024 {
            break;
        }
    }
    Ok((
        status,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    ))
}

async fn exec_ok(
    manager: &SharedSshSessionManager,
    sid: &str,
    command: &str,
) -> anyhow::Result<String> {
    let (status, out, err) = exec(manager, sid, command).await?;
    if status != 0 {
        let msg = err.lines().last().unwrap_or("").trim().to_string();
        anyhow::bail!(if msg.is_empty() {
            format!("exit status {status}")
        } else {
            msg
        });
    }
    Ok(out)
}

/// Copies on the server (cp -a), so nothing travels through this machine.
pub async fn remote_copy(
    manager: &SharedSshSessionManager,
    sid: &str,
    from: &str,
    to: &str,
) -> anyhow::Result<()> {
    exec_ok(
        manager,
        sid,
        &format!("cp -a -- {} {}", sh_quote(from), sh_quote(to)),
    )
    .await?;
    Ok(())
}

/// Bytes under a folder (du), or None when du isn't there.
pub async fn folder_size(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
) -> anyhow::Result<u64> {
    let out = exec_ok(
        manager,
        sid,
        &format!("du -sk -- {} 2>/dev/null | cut -f1", sh_quote(path)),
    )
    .await?;
    out.trim()
        .parse::<u64>()
        .map(|k| k * 1024)
        .map_err(|_| anyhow::anyhow!("du gave no size"))
}

/// Packs `names` (in `dir`) into `archive` (.tar.gz / .zip) on the server.
pub async fn compress(
    manager: &SharedSshSessionManager,
    sid: &str,
    dir: &str,
    names: &[String],
    archive: &str,
) -> anyhow::Result<()> {
    let items = names
        .iter()
        .map(|n| sh_quote(n))
        .collect::<Vec<_>>()
        .join(" ");
    let cmd = if archive.ends_with(".zip") {
        format!(
            "cd {} && zip -qr {} -- {items}",
            sh_quote(dir),
            sh_quote(archive)
        )
    } else {
        format!(
            "cd {} && tar -czf {} -- {items}",
            sh_quote(dir),
            sh_quote(archive)
        )
    };
    exec_ok(manager, sid, &cmd).await?;
    Ok(())
}

/// Unpacks an archive next to itself on the server.
pub async fn extract(
    manager: &SharedSshSessionManager,
    sid: &str,
    archive: &str,
) -> anyhow::Result<()> {
    let dir = parent(archive);
    let lower = archive.to_lowercase();
    let tool = if lower.ends_with(".zip") {
        format!("unzip -oq {}", sh_quote(archive))
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        format!("tar -xzf {}", sh_quote(archive))
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        format!("tar -xJf {}", sh_quote(archive))
    } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        format!("tar -xjf {}", sh_quote(archive))
    } else if lower.ends_with(".tar.zst") {
        format!("tar --zstd -xf {}", sh_quote(archive))
    } else if lower.ends_with(".tar") {
        format!("tar -xf {}", sh_quote(archive))
    } else if lower.ends_with(".gz") {
        format!("gunzip -k {}", sh_quote(archive))
    } else {
        anyhow::bail!("Not an archive Azalea knows how to unpack");
    };
    exec_ok(manager, sid, &format!("cd {} && {tool}", sh_quote(&dir))).await?;
    Ok(())
}

/// Free space where `path` lives, from the statvfs extension: (free, total).
pub async fn disk_space(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
) -> Option<(u64, u64)> {
    let s = sftp(manager, sid).await.ok()?;
    let st = s.fs_info(path).await.ok()??;
    Some((
        st.blocks_avail * st.fragment_size,
        st.blocks * st.fragment_size,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join("/srv", "a"), "/srv/a");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("/srv/", "a/b"), "/srv/a/b");
        assert_eq!(join("/srv", "/abs"), "/abs");
        assert_eq!(parent("/srv/app/"), "/srv");
        assert_eq!(parent("/srv"), "/");
        assert_eq!(parent("/"), "/");
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }
}
