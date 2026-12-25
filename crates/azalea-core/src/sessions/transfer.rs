//! Copying files to and from a server: whole folders, several small files at
//! once, resuming where an interrupted copy stopped, and going on by itself
//! after the connection was lost.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::stream::{self, StreamExt, TryStreamExt};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::manager::SharedSshSessionManager;
use super::sftp_ops::{
    explain, is_broken, join, parent, sftp, walk_attrs, SIDE_BY_SIDE, WALK_LIMIT,
};

/// Chunk size for transfers. Bigger than the old 64 KiB: fewer round trips.
const CHUNK: usize = 256 * 1024;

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

/// One file to copy, on this computer and on the server.
#[derive(Clone, Debug)]
pub struct Item {
    pub local: PathBuf,
    pub remote: String,
    pub size: u64,
    pub mtime: Option<i64>,
    /// May be run as a program.
    pub executable: bool,
    /// Nothing is there yet, so nobody has to look.
    pub fresh: bool,
}

/// Pauses between tries when a transfer loses its connection.
const TRANSFER_RETRIES: [u64; 5] = [1, 3, 6, 12, 20];

/// A transfer: how far it got, over several connections if need be.
struct Run<'a> {
    conflict: Conflict,
    cancel: &'a AtomicBool,
    state: parking_lot::Mutex<RunState<'a>>,
}

struct RunState<'a> {
    progress: Progress,
    /// Files that are done, by their place in the plan.
    finished: HashSet<usize>,
    /// Files this transfer began writing. What is there of them is ours, so a
    /// new connection goes on from there.
    begun: HashSet<usize>,
    report: Box<dyn FnMut(&Progress) + Send + 'a>,
}

/// What to do with one file.
enum Start {
    Skip,
    /// Write from this offset on.
    From(u64),
}

impl<'a> Run<'a> {
    fn new(
        conflict: Conflict,
        cancel: &'a AtomicBool,
        report: impl FnMut(&Progress) + Send + 'a,
    ) -> Self {
        Self {
            conflict,
            cancel,
            state: parking_lot::Mutex::new(RunState {
                progress: Progress::default(),
                finished: HashSet::new(),
                begun: HashSet::new(),
                report: Box::new(report),
            }),
        }
    }

    fn update(&self, change: impl FnOnce(&mut Progress)) {
        let mut state = self.state.lock();
        let state = &mut *state;
        change(&mut state.progress);
        (state.report)(&state.progress);
    }

    fn check(&self) -> anyhow::Result<()> {
        // A cancelled file stays: Resume can continue it later.
        if self.cancel.load(Ordering::SeqCst) {
            anyhow::bail!("Cancelled");
        }
        Ok(())
    }

    /// Starts (or goes on) counting for a plan.
    fn plan(&self, plan: &[Item]) {
        let done = {
            let state = self.state.lock();
            let sizes = state.finished.iter().filter_map(|i| plan.get(*i));
            sizes.map(|item| item.size).sum()
        };
        self.update(|p| {
            p.total = plan.iter().map(|f| f.size).sum();
            p.files_total = plan.len() as u64;
            p.done = done;
        });
    }

    fn is_finished(&self, index: usize) -> bool {
        self.state.lock().finished.contains(&index)
    }

    /// How to begin with a file, given the size and age of what is there.
    fn begin(&self, index: usize, item: &Item, there: Option<(u64, Option<i64>)>) -> Start {
        let mut state = self.state.lock();
        let ours = !state.begun.insert(index);
        state.progress.current = item
            .local
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let Some((size, mtime)) = there else {
            return Start::From(0);
        };
        let shorter = size < item.size;
        // A partial copy is newer than what it was made from. An older one is
        // of an earlier version, and gluing the two would ruin the file.
        let partial = shorter
            && mtime
                .zip(item.mtime)
                .is_none_or(|(there, here)| there >= here);
        if ours {
            return Start::From(if shorter { size } else { 0 });
        }
        match self.conflict {
            Conflict::Skip => Start::Skip,
            Conflict::Newer if mtime.zip(item.mtime).is_some_and(|(a, b)| a >= b) => Start::Skip,
            Conflict::Resume if size == item.size && partial_or_same(mtime, item.mtime) => {
                Start::Skip
            }
            Conflict::Resume if partial => Start::From(size),
            _ => Start::From(0),
        }
    }

    fn finish(&self, index: usize, counted: u64, size: u64) {
        self.state.lock().finished.insert(index);
        self.update(|p| {
            p.done += size.saturating_sub(counted);
            p.files_done = p.files_total.min(p.files_done + 1);
        });
    }
}

fn partial_or_same(there: Option<i64>, here: Option<i64>) -> bool {
    there.zip(here).is_none_or(|(there, here)| there >= here)
}

/// How many files to copy side by side.
fn lanes(plan: &[Item]) -> usize {
    let total: u64 = plan.iter().map(|f| f.size).sum();
    match total / plan.len().max(1) as u64 {
        0..=1_000_000 => SIDE_BY_SIDE,
        1_000_001..=20_000_000 => 3,
        _ => 1,
    }
}

/// Runs `work` again on a new connection when it loses the one it had.
async fn persist<T, F, Fut>(
    manager: &SharedSshSessionManager,
    sid: &str,
    what: &str,
    run: &Run<'_>,
    work: F,
) -> anyhow::Result<T>
where
    F: Fn(std::sync::Arc<SftpSession>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut pauses = TRANSFER_RETRIES.iter();
    loop {
        let before = run.state.lock().progress.done;
        let result = match sftp(manager, sid).await {
            Ok(s) => work(s).await,
            Err(err) => Err(err),
        };
        let err = match result {
            Ok(done) => return Ok(done),
            Err(err) => err,
        };
        let broken = is_broken(&err);
        let err = explain(manager, sid, what, err).await;
        // A failed reconnect is worth waiting out too, but not a refusal.
        let unreachable =
            super::trouble::trouble_of(&err) == Some(super::trouble::Trouble::Unreachable);
        if !broken && !unreachable {
            return Err(err);
        }
        if run.state.lock().progress.done > before {
            // It got somewhere, so the line is not hopeless.
            pauses = TRANSFER_RETRIES.iter();
        }
        let Some(pause) = pauses.next() else {
            return Err(err);
        };
        run.update(|p| p.current = "Reconnecting…".into());
        for _ in 0..*pause * 4 {
            run.check()?;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// Downloads a file or a folder to `local` (the new file's or folder's
/// path). Returns bytes written.
pub async fn download<F: FnMut(&Progress) + Send>(
    manager: &SharedSshSessionManager,
    sid: &str,
    remote: &str,
    local: &Path,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let run = Run::new(conflict, cancel, progress);
    let plan = persist(manager, sid, remote, &run, |s| async move {
        plan_download(&s, remote, local).await
    })
    .await?;
    fetch_all(manager, sid, &plan, &run).await
}

/// Downloads a list of files.
pub async fn download_items<F: FnMut(&Progress) + Send>(
    manager: &SharedSshSessionManager,
    sid: &str,
    plan: &[Item],
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let run = Run::new(Conflict::Overwrite, cancel, progress);
    fetch_all(manager, sid, plan, &run).await
}

async fn fetch_all(
    manager: &SharedSshSessionManager,
    sid: &str,
    plan: &[Item],
    run: &Run<'_>,
) -> anyhow::Result<u64> {
    let what = plan.first().map(|f| f.remote.as_str()).unwrap_or("this");
    persist(manager, sid, what, run, |s| async move {
        run.plan(plan);
        stream::iter(0..plan.len())
            .map(|index| {
                let s = s.clone();
                async move { fetch(&s, index, &plan[index], run).await }
            })
            .buffer_unordered(lanes(plan))
            .try_collect::<()>()
            .await
    })
    .await?;
    Ok(run.state.lock().progress.done)
}

/// Every file to download, with the folders made here already.
async fn plan_download(s: &SftpSession, remote: &str, local: &Path) -> anyhow::Result<Vec<Item>> {
    let top = s.metadata(remote).await?;
    let fresh = tokio::fs::symlink_metadata(local).await.is_err();
    if !top.is_dir() {
        if let Some(parent) = local.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        return Ok(vec![Item {
            local: local.to_path_buf(),
            remote: remote.to_string(),
            size: top.size.unwrap_or(0),
            mtime: top.mtime.map(|t| t as i64),
            executable: runs(&top),
            fresh,
        }]);
    }
    tokio::fs::create_dir_all(local).await?;
    let mut plan = Vec::new();
    for (rel, attrs) in walk_attrs(s, remote).await? {
        let target = rel
            .split('/')
            .fold(local.to_path_buf(), |p, part| p.join(local_name(part)));
        if attrs.is_dir() {
            tokio::fs::create_dir_all(&target).await?;
        } else {
            plan.push(Item {
                local: target,
                remote: join(remote, &rel),
                size: attrs.size.unwrap_or(0),
                mtime: attrs.mtime.map(|t| t as i64),
                executable: runs(&attrs),
                fresh,
            });
        }
    }
    Ok(plan)
}

fn runs(attrs: &FileAttributes) -> bool {
    attrs.permissions.is_some_and(|p| p & 0o100 != 0)
}

/// A file name this computer can hold. Windows refuses some characters that
/// servers allow.
pub fn local_name(name: &str) -> String {
    if !cfg!(windows) {
        return name.to_string();
    }
    let clean: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    clean.trim_end_matches([' ', '.']).to_string()
}

/// Files being downloaded carry this name until they are complete.
fn part_of(local: &Path) -> PathBuf {
    let mut name = local.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    local.with_file_name(name)
}

async fn fetch(s: &SftpSession, index: usize, item: &Item, run: &Run<'_>) -> anyhow::Result<()> {
    if run.is_finished(index) {
        return Ok(());
    }
    run.check()?;
    let part = part_of(&item.local);
    let seen = |meta: std::fs::Metadata| (meta.len(), local_mtime(&meta));
    let there = tokio::fs::metadata(&item.local).await.ok().map(seen);
    let begun = tokio::fs::metadata(&part).await.ok().map(seen);
    let offset = match run.begin(index, item, there) {
        Start::Skip => {
            run.finish(index, 0, item.size);
            return Ok(());
        }
        // What an earlier try left behind counts when it is of this version.
        Start::From(_) => begun
            .filter(|(size, mtime)| {
                *size < item.size && mtime.zip(item.mtime).is_some_and(|(a, b)| a >= b)
            })
            .map_or(0, |(size, _)| size),
    };
    let goes_on = offset > 0 && same_so_far(s, &item.remote, &part, offset).await?;
    let offset = if goes_on { offset } else { 0 };
    let mut src = s.open(&item.remote).await?;
    let mut dst = if offset > 0 {
        src.seek(std::io::SeekFrom::Start(offset)).await?;
        tokio::fs::OpenOptions::new().append(true).open(&part).await
    } else {
        tokio::fs::File::create(&part).await
    }
    .map_err(|err| local_trouble(&item.local, err))?;
    run.update(|p| p.done += offset);
    let mut counted = offset;
    let mut buf = vec![0u8; CHUNK];
    loop {
        run.check()?;
        let n = src.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])
            .await
            .map_err(|err| local_trouble(&item.local, err))?;
        counted += n as u64;
        run.update(|p| p.done += n as u64);
    }
    dst.flush()
        .await
        .map_err(|err| local_trouble(&item.local, err))?;
    let file = dst.into_std().await;
    if let Some(t) = item.mtime {
        let _ = file.set_modified(to_system_time(t));
    }
    #[cfg(unix)]
    if item.executable {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o755));
    }
    drop(file);
    tokio::fs::rename(&part, &item.local)
        .await
        .map_err(|err| local_trouble(&item.local, err))?;
    run.finish(index, counted, item.size);
    Ok(())
}

/// An error of this computer's disk, told apart from the server's.
fn local_trouble(path: &Path, err: std::io::Error) -> anyhow::Error {
    let path = path.display();
    match err.kind() {
        ErrorKind::NotFound => anyhow::anyhow!("{path} can't be found on this computer"),
        ErrorKind::PermissionDenied => {
            anyhow::anyhow!("This computer doesn't let you use {path}")
        }
        ErrorKind::StorageFull => anyhow::anyhow!("This computer's disk is full"),
        _ => anyhow::anyhow!("{path} on this computer: {err}"),
    }
}

/// Bytes compared before a copy that stopped earlier goes on.
const OVERLAP: u64 = 64 * 1024;

/// Whether the first `offset` bytes seem to be the same on both sides, going
/// by the end of them. The start could be of another version of the file.
async fn same_so_far(
    s: &SftpSession,
    remote: &str,
    local: &Path,
    offset: u64,
) -> anyhow::Result<bool> {
    let len = offset.min(OVERLAP);
    let from = std::io::SeekFrom::Start(offset - len);
    let mut there = vec![0u8; len as usize];
    let mut here = there.clone();
    let mut file = s.open(remote).await?;
    file.seek(from).await?;
    file.read_exact(&mut there).await?;
    let read = async {
        let mut file = tokio::fs::File::open(local).await?;
        file.seek(from).await?;
        file.read_exact(&mut here).await
    };
    read.await.map_err(|err| local_trouble(local, err))?;
    Ok(there == here)
}

/// Uploads a local file or folder to `remote` (the new file's or folder's
/// path). Returns bytes written.
pub async fn upload<F: FnMut(&Progress) + Send>(
    manager: &SharedSshSessionManager,
    sid: &str,
    local: &Path,
    remote: &str,
    conflict: Conflict,
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let run = Run::new(conflict, cancel, progress);
    let plan = persist(manager, sid, remote, &run, |s| async move {
        plan_upload(&s, local, remote).await
    })
    .await?;
    send_all(manager, sid, &plan, &run).await
}

/// Uploads a list of files, making the folders they go to.
pub async fn upload_items<F: FnMut(&Progress) + Send>(
    manager: &SharedSshSessionManager,
    sid: &str,
    plan: &[Item],
    cancel: &AtomicBool,
    progress: F,
) -> anyhow::Result<u64> {
    let run = Run::new(Conflict::Overwrite, cancel, progress);
    let mut dirs: Vec<String> = plan.iter().map(|item| parent(&item.remote)).collect();
    dirs.sort();
    dirs.dedup();
    for dir in &dirs {
        persist(manager, sid, dir, &run, |s| async move {
            make_dirs(&s, dir).await
        })
        .await?;
    }
    send_all(manager, sid, plan, &run).await
}

/// Makes `dir` and what is missing above it.
async fn make_dirs(s: &SftpSession, dir: &str) -> anyhow::Result<()> {
    let mut missing = Vec::new();
    let mut at = dir.to_string();
    while at != "/" && !s.try_exists(&at).await? {
        missing.push(at.clone());
        at = parent(&at);
    }
    for dir in missing.iter().rev() {
        s.create_dir(dir).await?;
    }
    Ok(())
}

async fn send_all(
    manager: &SharedSshSessionManager,
    sid: &str,
    plan: &[Item],
    run: &Run<'_>,
) -> anyhow::Result<u64> {
    let what = plan.first().map(|f| f.remote.as_str()).unwrap_or("this");
    persist(manager, sid, what, run, |s| async move {
        run.plan(plan);
        stream::iter(0..plan.len())
            .map(|index| {
                let s = s.clone();
                async move { send(&s, index, &plan[index], run).await }
            })
            .buffer_unordered(lanes(plan))
            .try_collect::<()>()
            .await
    })
    .await?;
    Ok(run.state.lock().progress.done)
}

fn local_item(local: PathBuf, remote: String, meta: &std::fs::Metadata, fresh: bool) -> Item {
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o100 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    Item {
        local,
        remote,
        size: meta.len(),
        mtime: local_mtime(meta),
        executable,
        fresh,
    }
}

/// Every file to upload, with the folders made on the server already.
async fn plan_upload(s: &SftpSession, local: &Path, remote: &str) -> anyhow::Result<Vec<Item>> {
    let meta = tokio::fs::metadata(local)
        .await
        .map_err(|err| local_trouble(local, err))?;
    let fresh = !s.try_exists(remote).await?;
    if !meta.is_dir() {
        return Ok(vec![local_item(
            local.to_path_buf(),
            remote.to_string(),
            &meta,
            fresh,
        )]);
    }
    let mut plan = Vec::new();
    // Folders by depth: each level needs the one above it.
    let mut levels: Vec<Vec<String>> = vec![vec![remote.to_string()]];
    let mut stack = vec![(local.to_path_buf(), String::new(), 1)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let trouble = |err| local_trouble(&dir, err);
        let mut entries = tokio::fs::read_dir(&dir).await.map_err(trouble)?;
        while let Some(entry) = entries.next_entry().await.map_err(trouble)? {
            let name = entry.file_name().to_string_lossy().to_string();
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let kind = entry.file_type().await.map_err(trouble)?;
            // A link to a file is copied as the file; one to a folder could
            // lead in circles.
            let Ok(meta) = tokio::fs::metadata(entry.path()).await else {
                continue;
            };
            if kind.is_dir() {
                if levels.len() <= depth {
                    levels.push(Vec::new());
                }
                levels[depth].push(join(remote, &child));
                stack.push((entry.path(), child, depth + 1));
            } else if meta.is_file() {
                plan.push(local_item(entry.path(), join(remote, &child), &meta, fresh));
                if plan.len() >= WALK_LIMIT {
                    anyhow::bail!("More than {WALK_LIMIT} files in {}", local.display());
                }
            }
        }
    }
    for level in levels {
        stream::iter(level)
            .map(|dir| async move {
                match s.create_dir(&dir).await {
                    Ok(()) => Ok(()),
                    // Usually it is there already.
                    Err(_) if s.metadata(&dir).await.is_ok_and(|m| m.is_dir()) => Ok(()),
                    Err(err) => Err(anyhow::Error::from(err)),
                }
            })
            .buffer_unordered(SIDE_BY_SIDE)
            .try_collect::<()>()
            .await?;
    }
    Ok(plan)
}

async fn send(s: &SftpSession, index: usize, item: &Item, run: &Run<'_>) -> anyhow::Result<()> {
    if run.is_finished(index) {
        return Ok(());
    }
    run.check()?;
    let ours = run.state.lock().begun.contains(&index);
    let there = if item.fresh && !ours {
        None
    } else {
        let attrs = s.metadata(&item.remote).await.ok();
        attrs.map(|a| (a.size.unwrap_or(0), a.mtime.map(|t| t as i64)))
    };
    let offset = match run.begin(index, item, there) {
        Start::Skip => {
            run.finish(index, 0, item.size);
            return Ok(());
        }
        Start::From(offset) => offset,
    };
    let goes_on = ours || offset > 0 && same_so_far(s, &item.remote, &item.local, offset).await?;
    let offset = if goes_on { offset } else { 0 };
    let mut src = tokio::fs::File::open(&item.local)
        .await
        .map_err(|err| local_trouble(&item.local, err))?;
    let mut dst = if offset > 0 {
        src.seek(std::io::SeekFrom::Start(offset)).await?;
        let mut f = s.open_with_flags(&item.remote, OpenFlags::WRITE).await?;
        f.seek(std::io::SeekFrom::Start(offset)).await?;
        f
    } else {
        s.open_with_flags(
            &item.remote,
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        )
        .await?
    };
    run.update(|p| p.done += offset);
    let mut counted = offset;
    let mut buf = vec![0u8; CHUNK];
    loop {
        run.check()?;
        let n = src
            .read(&mut buf)
            .await
            .map_err(|err| local_trouble(&item.local, err))?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n]).await?;
        counted += n as u64;
        run.update(|p| p.done += n as u64);
    }
    dst.shutdown().await?;
    let attrs = FileAttributes {
        atime: item.mtime.map(|t| t as u32),
        mtime: item.mtime.map(|t| t as u32),
        // Scripts stay scripts; a file that was there keeps its permissions.
        permissions: (item.executable && there.is_none()).then_some(0o755),
        ..FileAttributes::empty()
    };
    let _ = s.set_metadata(item.remote.clone(), attrs).await;
    run.finish(index, counted, item.size);
    Ok(())
}
