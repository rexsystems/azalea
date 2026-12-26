//! The file manager's engine: everything the two-pane SFTP view does on the
//! server, over the session's (cached) SFTP channel.
//!
//! A few things SFTP can't do (copy on the server, archive, folder size) run
//! as shell commands on the same connection. Copying to and from this
//! computer is in [`super::transfer`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::stream::{self, StreamExt, TryStreamExt};
use russh::{client, ChannelMsg};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::files;
use super::manager::{open_sftp, SharedSshSessionManager, SshClientHandler};
use super::transfer::Conflict;

/// Files of a folder copied side by side. Small files spend their time
/// waiting for answers, not on the line.
pub(super) const SIDE_BY_SIDE: usize = 8;
/// How an operation ends that lost its connection. The app tries transfers
/// again when it sees this.
pub const CONNECTION_LOST: &str = "The connection was lost";
/// Part of every message about a file the user may not touch.
pub const DENIED: &str = "Permission denied";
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

/// Starts SFTP on a signed-in connection. Where sshd isn't set up for it, the
/// program may be there all the same, and is started like any other.
pub(crate) async fn open_channel<H: client::Handler>(
    session: &client::Handle<H>,
) -> anyhow::Result<SftpSession> {
    let mut channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    if agreed(&mut channel).await {
        return start_sftp(channel).await;
    }
    let mut channel = session.channel_open_session().await?;
    let run = format!("sh -c {}", sh_quote(&files::run_sftp_server()));
    channel.exec(true, run).await?;
    anyhow::ensure!(agreed(&mut channel).await, NO_SFTP);
    start_sftp(channel).await
}

const NO_SFTP: &str =
    "This server has no SFTP, which Files needs. On Linux it comes with the package openssh-sftp-server.";

/// Whether the server does what was just asked for on this channel. It says
/// so before anything else; one that never does is believed to agree.
async fn agreed(channel: &mut russh::Channel<client::Msg>) -> bool {
    let answer = async {
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => return true,
                Some(ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::Eof) | None => {
                    return false
                }
                Some(_) => {}
            }
        }
    };
    let patience = std::time::Duration::from_secs(15);
    tokio::time::timeout(patience, answer).await.unwrap_or(true)
}

pub(super) async fn start_sftp(
    channel: russh::Channel<client::Msg>,
) -> anyhow::Result<SftpSession> {
    let config = russh_sftp::client::Config {
        // As many requests on their way as OpenSSH's sftp has.
        max_concurrent_reads: 64,
        max_concurrent_writes: 64,
        // A sleeping disk or a huge folder can take a while.
        request_timeout_secs: 45,
        ..Default::default()
    };
    SftpSession::new_with_config(channel.into_stream(), config)
        .await
        .map_err(|err| match err {
            SftpError::Status(_) => err.into(),
            _ => anyhow::anyhow!(NO_SFTP),
        })
}

pub(super) async fn sftp(
    manager: &SharedSshSessionManager,
    sid: &str,
) -> anyhow::Result<std::sync::Arc<SftpSession>> {
    open_sftp(manager, sid).await
}

/// What SFTP said, also when it comes wrapped as a file's I/O error.
fn sftp_error(err: &anyhow::Error) -> Option<&SftpError> {
    err.chain().find_map(|cause| {
        cause.downcast_ref::<SftpError>().or_else(|| {
            let io = cause.downcast_ref::<std::io::Error>()?;
            io.get_ref()?.downcast_ref::<SftpError>()
        })
    })
}

/// Whether `err` means the channel is gone, as opposed to the server saying
/// no to one request.
pub(super) fn is_broken(err: &anyhow::Error) -> bool {
    match sftp_error(err) {
        Some(SftpError::Status(status)) => matches!(
            status.status_code,
            StatusCode::NoConnection | StatusCode::ConnectionLost
        ),
        Some(SftpError::Limited(_)) => false,
        Some(_) => true,
        None => err.chain().any(|cause| {
            cause
                .downcast_ref::<russh::Error>()
                .is_some_and(|err| !matches!(err, russh::Error::ChannelOpenFailure(_)))
        }),
    }
}

/// Turns an error into a sentence, and forgets a broken channel so that the
/// next try gets a fresh one.
pub(super) async fn explain(
    manager: &SharedSshSessionManager,
    sid: &str,
    what: &str,
    err: anyhow::Error,
) -> anyhow::Error {
    if is_broken(&err) {
        match files::parse(sid) {
            Some((host_id, root)) => files::drop_sftp(manager, host_id, root).await,
            None => manager.lock().await.clear_sftp(sid),
        }
        return anyhow::anyhow!(CONNECTION_LOST);
    }
    let status = match sftp_error(&err) {
        Some(SftpError::Status(status)) => Some(status.status_code),
        _ => None,
    };
    let text = err.to_string();
    let denied = status == Some(StatusCode::PermissionDenied) || text.contains(DENIED);
    let missing = status == Some(StatusCode::NoSuchFile);
    if denied {
        anyhow::anyhow!("{DENIED}: {what}")
    } else if missing {
        anyhow::anyhow!("{what} isn't there anymore")
    } else if status == Some(StatusCode::Failure) || text == "Failure" {
        // SFTP's one word for a full disk, a folder that isn't empty, a
        // rename across disks and more.
        anyhow::anyhow!("The server couldn't do that with {what}")
    } else {
        err
    }
}

/// Runs `work` with the session's SFTP channel. When the channel turns out to
/// be dead, `work` runs once more on a new one: only for work that can be
/// repeated.
pub(super) async fn with_sftp<T, F, Fut>(
    manager: &SharedSshSessionManager,
    sid: &str,
    what: &str,
    work: F,
) -> anyhow::Result<T>
where
    F: Fn(std::sync::Arc<SftpSession>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut tries = 0;
    loop {
        let result = match sftp(manager, sid).await {
            Ok(s) => work(s).await,
            Err(err) => return Err(err),
        };
        let Err(err) = result else { return result };
        let broken = is_broken(&err);
        let err = explain(manager, sid, what, err).await;
        tries += 1;
        if !broken || tries > 1 {
            return Err(err);
        }
    }
}

/// Lists a folder (home when `path` is None). Symlinks say where they point.
pub async fn list(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: Option<String>,
) -> anyhow::Result<(String, Vec<RemoteEntry>)> {
    let path = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let what = path.clone().unwrap_or_else(|| "your home folder".into());
    with_sftp(manager, sid, &what, |s| {
        let path = path.clone();
        async move {
            let path = match path {
                Some(p) => s.canonicalize(&p).await.unwrap_or(p),
                None => s.canonicalize(".").await?,
            };
            let entries: Vec<_> = s
                .read_dir(&path)
                .await?
                .filter(|e| !matches!(e.file_name().as_str(), "." | ".."))
                .map(|e| (e.file_name(), e.metadata()))
                .collect();
            let out = stream::iter(entries)
                .map(|(name, attrs)| {
                    let (s, path) = (&s, &path);
                    async move {
                        let is_link = attrs.is_symlink();
                        let is_dir = if is_link {
                            let target = s.metadata(join(path, &name)).await;
                            target.is_ok_and(|m| m.is_dir())
                        } else {
                            attrs.is_dir()
                        };
                        entry_from(name, &attrs, is_link, is_dir)
                    }
                })
                .buffered(16)
                .collect()
                .await;
            Ok((path, out))
        }
    })
    .await
}

pub async fn home(manager: &SharedSshSessionManager, sid: &str) -> anyhow::Result<String> {
    with_sftp(manager, sid, "your home folder", |s| async move {
        Ok(s.canonicalize(".").await?)
    })
    .await
}

pub async fn mkdir(manager: &SharedSshSessionManager, sid: &str, path: &str) -> anyhow::Result<()> {
    with_sftp(manager, sid, path, |s| async move {
        match s.create_dir(path).await {
            Ok(()) => Ok(()),
            Err(_) if s.try_exists(path).await.unwrap_or(false) => {
                anyhow::bail!("{path} already exists")
            }
            Err(err) => Err(err.into()),
        }
    })
    .await
}

pub async fn touch(manager: &SharedSshSessionManager, sid: &str, path: &str) -> anyhow::Result<()> {
    with_sftp(manager, sid, path, |s| async move {
        if s.try_exists(path).await.unwrap_or(false) {
            anyhow::bail!("{path} already exists");
        }
        let mut f = s.create(path).await?;
        f.shutdown().await?;
        Ok(())
    })
    .await
}

pub async fn rename(
    manager: &SharedSshSessionManager,
    sid: &str,
    from: &str,
    to: &str,
) -> anyhow::Result<()> {
    let moved = with_sftp(manager, sid, from, |s| async move {
        if s.try_exists(to).await.unwrap_or(false) {
            anyhow::bail!("{to} already exists");
        }
        Ok(s.rename(from, to).await?)
    })
    .await;
    match moved {
        // To another disk SFTP can't rename; mv copies.
        Err(err) if err.to_string().starts_with("The server couldn't") => {
            let command = format!("mv -n -- {} {}", sh_quote(from), sh_quote(to));
            exec_ok(manager, sid, &command).await.map(|_| ())
        }
        moved => moved,
    }
}

/// Deletes a file, or a folder with everything in it. Symlinks are removed,
/// never followed.
pub async fn remove(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    cancel: &AtomicBool,
) -> anyhow::Result<u64> {
    if !path.starts_with('/') || path.trim_matches('/').is_empty() {
        anyhow::bail!("Refusing to delete {path}");
    }
    let is_folder = with_sftp(manager, sid, path, |s| async move {
        let attrs = s.symlink_metadata(path).await?;
        if attrs.is_dir() && !attrs.is_symlink() {
            return Ok(true);
        }
        s.remove_file(path).await?;
        Ok(false)
    })
    .await?;
    if !is_folder {
        return Ok(1);
    }
    // The server does it in one go; file by file over SFTP takes ages.
    match exec_ok(manager, sid, &format!("rm -rf -- {}", sh_quote(path))).await {
        Ok(_) => Ok(1),
        Err(err) if err.to_string().contains(DENIED) => Err(err),
        Err(_) => {
            let s = sftp(manager, sid).await?;
            match remove_with(&s, path, cancel).await {
                Ok(count) => Ok(count),
                Err(err) => Err(explain(manager, sid, path, err).await),
            }
        }
    }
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

// ---------- deleting that can be undone ----------

/// Where deleted things wait, in the home folder of whoever deleted them.
const TRASH: &str = ".azalea-trash";
/// Days they wait.
pub const TRASH_DAYS: u32 = 14;

/// What [`trash`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trashed {
    /// Where each thing was, and where it waits now.
    pub moved: Vec<(String, String)>,
    /// These can't be moved there (another disk, no room).
    pub left: Vec<String>,
}

/// The home folder of whoever this session acts as.
pub(super) async fn acting_home(
    manager: &SharedSshSessionManager,
    sid: &str,
) -> anyhow::Result<String> {
    let as_root = files::parse(sid).is_some_and(|(_, root)| root);
    if as_root {
        // sudo keeps the user's $HOME; ~root is root's own.
        let home = exec_ok(manager, sid, "echo ~root").await?;
        let home = home.trim();
        if home.starts_with('/') {
            return Ok(home.to_string());
        }
    }
    home(manager, sid).await
}

/// A folder of ours in the home folder, that nobody else can look into.
pub(super) async fn private_dir(s: &SftpSession, path: &str) {
    let _ = s.create_dir(path).await;
    let attrs = FileAttributes {
        permissions: Some(0o700),
        ..FileAttributes::empty()
    };
    let _ = s.set_metadata(path, attrs).await;
}

/// Moves things out of sight instead of deleting them.
pub async fn trash(
    manager: &SharedSshSessionManager,
    sid: &str,
    paths: &[String],
) -> anyhow::Result<Trashed> {
    let base = join(&acting_home(manager, sid).await?, TRASH);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let dir = join(&base, &format!("{stamp}-{}", &unique[..6]));
    let mut done = Trashed::default();
    let s = sftp(manager, sid).await?;
    private_dir(&s, &base).await;
    private_dir(&s, &dir).await;
    for (index, path) in paths.iter().enumerate() {
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        // Never the trash itself, and nothing that holds it.
        if name.is_empty() || base.starts_with(path.as_str()) {
            done.left.push(path.clone());
            continue;
        }
        let mut to = join(&dir, name);
        if done.moved.iter().any(|(_, taken)| *taken == to) {
            to = join(&dir, &format!("{index}-{name}"));
        }
        let mut result = s.rename(path.as_str(), to.as_str()).await;
        if matches!(&result, Err(SftpError::Status(e)) if e.status_code == StatusCode::PermissionDenied)
        {
            // OpenSSH renames files by linking them, which Linux refuses for
            // files of others, though the folder would allow it. Only on the
            // same disk: this is to be quick.
            let (from, into) = (sh_quote(path), sh_quote(&dir));
            let command = format!(
                "[ \"$(stat -c %d -- {from})\" = \"$(stat -c %d -- {into})\" ] && mv -n -- {from} {} </dev/null",
                sh_quote(&to)
            );
            if matches!(exec(manager, sid, &command).await, Ok((0, ..))) {
                result = Ok(());
            }
        }
        match result {
            Ok(()) => done.moved.push((path.clone(), to)),
            Err(err) => {
                let err = explain(manager, sid, path, err.into()).await;
                let text = err.to_string();
                let hopeless = text == CONNECTION_LOST || text.contains(DENIED);
                if hopeless && done.moved.is_empty() {
                    let _ = s.remove_dir(&dir).await;
                    return Err(err);
                }
                done.left.push(path.clone());
            }
        }
    }
    if done.moved.is_empty() {
        let _ = s.remove_dir(&dir).await;
    }
    Ok(done)
}

/// Puts things back where [`trash`] took them from.
pub async fn untrash(
    manager: &SharedSshSessionManager,
    sid: &str,
    moved: &[(String, String)],
) -> anyhow::Result<()> {
    for (from, to) in moved {
        rename(manager, sid, to, from).await?;
    }
    if let Some((_, to)) = moved.first() {
        let _ = sftp(manager, sid).await?.remove_dir(parent(to)).await;
    }
    Ok(())
}

/// Empties what has waited in the trash long enough.
pub async fn tidy_trash(manager: &SharedSshSessionManager, sid: &str) {
    let Ok(home) = acting_home(manager, sid).await else {
        return;
    };
    let trash = sh_quote(&join(&home, TRASH));
    let command = format!(
        "[ -d {trash} ] && find {trash} -mindepth 1 -maxdepth 1 -mtime +{TRASH_DAYS} -exec rm -rf {{}} +"
    );
    let _ = exec(manager, sid, &command).await;
}

/// Names of the server's users and groups, by number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    pub users: HashMap<u32, String>,
    pub groups: HashMap<u32, String>,
    /// Who the session acts as: the user, and the groups they are in.
    pub me: Option<(u32, Vec<u32>)>,
}

pub async fn names(manager: &SharedSshSessionManager, sid: &str) -> Names {
    let read = |path: &'static str| async move {
        with_sftp(
            manager,
            sid,
            path,
            |s| async move { Ok(s.read(path).await?) },
        )
        .await
        .map(|bytes| parse_names(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
    };
    let id = exec(manager, sid, "id -u; id -G").await;
    Names {
        users: read("/etc/passwd").await,
        groups: read("/etc/group").await,
        me: id.ok().and_then(|(_, out, _)| parse_id(&out)),
    }
}

/// What `id -u; id -G` prints.
fn parse_id(out: &str) -> Option<(u32, Vec<u32>)> {
    let mut lines = out.lines();
    let user = lines.next()?.trim().parse().ok()?;
    let groups = lines.next().unwrap_or("").split_whitespace();
    Some((user, groups.filter_map(|g| g.parse().ok()).collect()))
}

/// `name:x:number:…`, the start of a line in passwd and group alike.
fn parse_names(text: &str) -> HashMap<u32, String> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            let name = parts.next().filter(|n| !n.is_empty())?;
            Some((parts.nth(1)?.parse().ok()?, name.to_string()))
        })
        .collect()
}

/// Gives files to another user or group: `user`, `user:group` or `:group`.
pub async fn chown(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    owner: &str,
    recursive: bool,
) -> anyhow::Result<()> {
    let deep = if recursive { "-R " } else { "" };
    let command = format!("chown {deep}-h -- {} {}", sh_quote(owner), sh_quote(path));
    match exec_ok(manager, sid, &command).await {
        Ok(_) => Ok(()),
        Err(err) if err.to_string().contains("not permitted") => {
            anyhow::bail!("{DENIED}: only root can give files to somebody else")
        }
        // GNU says "invalid user", busybox and the BSDs "unknown user".
        Err(err)
            if err.to_string().contains("invalid ") || err.to_string().contains("unknown ") =>
        {
            anyhow::bail!("This server has no user or group called that: {owner}")
        }
        Err(err) => Err(err),
    }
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
    with_sftp(manager, sid, path, |s| async move {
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
        let mode_of = |is_dir: bool| {
            if is_dir {
                dir_mode.unwrap_or(mode)
            } else {
                mode
            }
        };
        set(path.to_string(), mode_of(top.is_dir())).await?;
        if !recursive || !top.is_dir() || top.is_symlink() {
            return Ok(1);
        }
        let below = walk_with(&s, path).await?;
        let count = below.len() as u64;
        stream::iter(below)
            .map(|(rel, is_dir, _, _)| set(join(path, &rel), mode_of(is_dir)))
            .buffer_unordered(16)
            .try_collect::<()>()
            .await?;
        Ok(count + 1)
    })
    .await
}

/// Everything under `root`: (relative path, is_dir, size, mtime). Symlinks
/// are skipped so a link loop can't run forever.
pub async fn walk(
    manager: &SharedSshSessionManager,
    sid: &str,
    root: &str,
) -> anyhow::Result<Vec<(String, bool, u64, Option<i64>)>> {
    with_sftp(
        manager,
        sid,
        root,
        |s| async move { walk_with(&s, root).await },
    )
    .await
}

pub async fn walk_with(
    s: &SftpSession,
    root: &str,
) -> anyhow::Result<Vec<(String, bool, u64, Option<i64>)>> {
    let all = walk_attrs(s, root).await?;
    Ok(all
        .into_iter()
        .map(|(rel, attrs)| {
            let mtime = attrs.mtime.map(|t| t as i64);
            (rel, attrs.is_dir(), attrs.size.unwrap_or(0), mtime)
        })
        .collect())
}

/// Everything under `root`. A link to a file counts as the file; one to a
/// folder is left out, so a link loop can't run forever.
pub(super) async fn walk_attrs(
    s: &SftpSession,
    root: &str,
) -> anyhow::Result<Vec<(String, FileAttributes)>> {
    let mut out: Vec<(String, FileAttributes)> = Vec::new();
    let mut level = vec![String::new()];
    while !level.is_empty() {
        let found: Vec<Vec<(String, FileAttributes)>> = stream::iter(level)
            .map(|rel| async move {
                let dir = if rel.is_empty() {
                    root.to_string()
                } else {
                    join(root, &rel)
                };
                let mut found = Vec::new();
                for entry in s.read_dir(&dir).await? {
                    let name = entry.file_name();
                    if name == "." || name == ".." {
                        continue;
                    }
                    let mut attrs = entry.metadata();
                    if attrs.is_symlink() {
                        match s.metadata(join(&dir, &name)).await {
                            Ok(target) if target.is_regular() => attrs = target,
                            _ => continue,
                        }
                    }
                    let child = if rel.is_empty() {
                        name
                    } else {
                        format!("{rel}/{name}")
                    };
                    found.push((child, attrs));
                }
                Ok::<_, SftpError>(found)
            })
            .buffer_unordered(SIDE_BY_SIDE)
            .try_collect()
            .await?;
        level = found
            .iter()
            .flatten()
            .filter(|(_, attrs)| attrs.is_dir())
            .map(|(rel, _)| rel.clone())
            .collect();
        out.extend(found.into_iter().flatten());
        if out.len() >= WALK_LIMIT {
            anyhow::bail!("More than {WALK_LIMIT} items under {root}");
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
    // GNU find is quick; without it the folders are read one by one.
    let pattern: String = needle
        .chars()
        .flat_map(|c| match c {
            '*' | '?' | '[' | ']' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect();
    let command = format!(
        "find {} -mindepth 1 -iname {} -printf '%y\\t%s\\t%T@\\t%P\\0' 2>/dev/null | head -z -n {max} | tr '\\0' '\\n'; echo :end",
        sh_quote(root),
        sh_quote(&format!("*{pattern}*")),
    );
    if let Ok((_, out, _)) = exec(manager, sid, &command).await {
        let hits: Vec<_> = out.lines().filter_map(parse_found).collect();
        // Nothing found, or a find without -printf: they look the same.
        if !hits.is_empty() {
            return Ok(hits);
        }
    }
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

/// A line of `find -printf '%y\t%s\t%T@\t%P'`.
fn parse_found(line: &str) -> Option<(String, bool, u64, Option<i64>)> {
    let mut parts = line.splitn(4, '\t');
    let kind = parts.next()?;
    let size = parts.next()?.parse().ok()?;
    let mtime = parts.next()?.split('.').next()?.parse().ok();
    let path = parts.next().filter(|p| !p.is_empty())?;
    Some((path.to_string(), kind == "d", size, mtime))
}

/// A line of a file that contains what was searched for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Relative to the folder searched.
    pub path: String,
    pub line: u32,
    pub text: String,
}

/// Finds text inside the files under `root`, ignoring case. Binary files are
/// left out.
pub async fn search_text(
    manager: &SharedSshSessionManager,
    sid: &str,
    root: &str,
    needle: &str,
    max: usize,
) -> anyhow::Result<Vec<Hit>> {
    let quoted = sh_quote(needle);
    // The second grep is for systems (BusyBox) that know fewer options.
    let command = format!(
        "cd {} && {{ grep -rnIiF -m 20 --exclude-dir=.git --exclude-dir=node_modules -- {quoted} . 2>/dev/null; [ $? -le 1 ] || grep -rniF -- {quoted} . 2>/dev/null; }} | head -n {max} | cut -c 1-600",
        sh_quote(root)
    );
    let out = exec_ok(manager, sid, &command).await?;
    Ok(out.lines().filter_map(parse_hit).collect())
}

/// `./path:12:text`. A path may hold colons; the first `:number:` ends it.
fn parse_hit(line: &str) -> Option<Hit> {
    let line = line.strip_prefix("./").unwrap_or(line);
    let mut from = 0;
    while let Some(at) = line[from..].find(':').map(|i| i + from) {
        let rest = &line[at + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with(':') {
            return Some(Hit {
                path: line[..at].to_string(),
                line: rest[..digits].parse().ok()?,
                text: rest[digits + 1..].trim().to_string(),
            });
        }
        from = at + 1;
    }
    None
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
    exec_with(manager, sid, command, &[]).await
}

/// [`exec`] with `input` typed into the command.
pub async fn exec_with(
    manager: &SharedSshSessionManager,
    sid: &str,
    command: &str,
    input: &[u8],
) -> anyhow::Result<(u32, String, String)> {
    // sh, whatever the user's own shell is: fish and csh read these
    // differently.
    let command = format!("sh -c {}", sh_quote(command));
    if let Some((host_id, root)) = files::parse(sid) {
        return files::exec(manager, host_id, root, &command, input).await;
    }
    let handle = manager.lock().await.session_handle(sid)?;
    files::run(&handle, &command, input).await
}

/// The connection behind a session, of a terminal or of Files.
pub(super) async fn connection(
    manager: &SharedSshSessionManager,
    sid: &str,
) -> anyhow::Result<std::sync::Arc<client::Handle<SshClientHandler>>> {
    match files::parse(sid) {
        Some((host_id, _)) => Ok(files::prepare(manager, host_id, false, "").await?.0),
        None => manager.lock().await.session_handle(sid),
    }
}

/// Runs a script that goes on until `stopped`, handing over what it prints.
/// It has to end with `exec`, so that what runs is the one that gets stopped.
/// Returns its exit status and what it said on the side.
pub async fn follow(
    manager: &SharedSshSessionManager,
    sid: &str,
    script: &str,
    mut on_out: impl FnMut(&[u8]),
    stopped: impl std::future::Future<Output = ()>,
) -> anyhow::Result<(u32, String)> {
    // Closing the channel tells a program nothing until it prints again. So
    // it ends with its input, which closes along.
    let script = format!(
        "exec 3<&0; ({script}) </dev/null & p=$!; (cat <&3; kill $p) >/dev/null 2>&1 & wait $p"
    );
    let command = format!("sh -c {}", sh_quote(&script));
    let (handle, command, input, _kept) = match files::parse(sid) {
        Some((host_id, root)) => files::prepare(manager, host_id, root, &command).await?,
        None => {
            let handle = manager.lock().await.session_handle(sid)?;
            (handle, command, Vec::new(), Default::default())
        }
    };
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, command).await?;
    if !input.is_empty() {
        channel.data(input.as_slice()).await?;
    }
    let (mut err, mut status) = (Vec::new(), None);
    tokio::pin!(stopped);
    loop {
        let message = tokio::select! {
            _ = &mut stopped => {
                let _ = channel.close().await;
                return Ok((0, String::new()));
            }
            message = channel.wait() => message,
            _ = tokio::time::sleep(std::time::Duration::from_secs(1)), if status.is_some() => None,
        };
        match message {
            Some(ChannelMsg::Data { data }) => on_out(&data),
            Some(ChannelMsg::ExtendedData { data, .. }) if err.len() < 16 * 1024 => {
                err.extend_from_slice(&data)
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status),
            Some(ChannelMsg::Failure) => {
                anyhow::bail!("This server doesn't run commands for this account")
            }
            Some(_) => {}
            None => break,
        }
    }
    let _ = channel.close().await;
    let Some(status) = status else {
        anyhow::bail!("{CONNECTION_LOST}");
    };
    Ok((status, String::from_utf8_lossy(&err).into_owned()))
}

pub(super) async fn exec_ok(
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

/// Copies on the server (cp -a), so nothing travels through this machine. A
/// folder that is there already is added to.
pub async fn remote_copy(
    manager: &SharedSshSessionManager,
    sid: &str,
    from: &str,
    to: &str,
    conflict: Conflict,
) -> anyhow::Result<()> {
    let cp = match conflict {
        Conflict::Newer => "cp -au --",
        Conflict::Skip => "cp -an --",
        Conflict::Overwrite | Conflict::Resume => "cp -a --",
    };
    let (from, to) = (sh_quote(from), sh_quote(to));
    let command = format!(
        "if [ -d {from} ] && [ ! -L {from} ] && [ -d {to} ]; then {cp} {from}/. {to}/; else {cp} {from} {to}; fi"
    );
    match exec_ok(manager, sid, &command).await {
        // Some versions of cp count what they left alone as a failure.
        Err(err) if conflict == Conflict::Skip && err.to_string().contains("not replacing") => {
            Ok(())
        }
        done => done.map(|_| ()),
    }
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
    let to = sh_quote(archive);
    let cmd = if archive.ends_with(".zip") {
        let items = quoted(names);
        format!(
            "cd {} || exit 1; if command -v zip >/dev/null; then zip -qr {to} -- {items}; \
             elif command -v python3 >/dev/null; then python3 -m zipfile -c {to} {items}; \
             else echo 'This server has no zip. A name ending in .tar.gz works' >&2; false; fi",
            sh_quote(dir)
        )
    } else {
        tar_into(&to, dir, names)
    };
    exec_ok(manager, sid, &cmd).await?;
    Ok(())
}

/// Packs `names` (in `dir`) into a new file nobody else on the server can
/// read, and returns where it is. For a download; whoever takes it deletes it.
pub async fn pack_apart(
    manager: &SharedSshSessionManager,
    sid: &str,
    dir: &str,
    names: &[String],
) -> anyhow::Result<String> {
    let pack = tar_into("\"$f\"", dir, names);
    let cmd = format!(
        "f=$(mktemp \"${{TMPDIR:-/tmp}}/azalea-XXXXXXXX\") || exit 1; \
         ({pack}); code=$?; \
         if [ $code = 0 ]; then printf '%s\\n' \"$f\"; else rm -f \"$f\"; fi; exit $code"
    );
    let out = exec_ok(manager, sid, &cmd).await?;
    let path = out.trim();
    if !path.starts_with('/') {
        anyhow::bail!("The server didn't say where it packed it");
    }
    Ok(path.to_string())
}

fn quoted(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|n| sh_quote(n)).collect();
    names.join(" ")
}

/// The command that packs `names` (in `dir`) into `to`, a shell word. Files
/// that change while they are packed are fine: tar only warns about them.
fn tar_into(to: &str, dir: &str, names: &[String]) -> String {
    format!(
        "cd {} || exit 1; said=$(tar -czf {to} -- {} 2>&1); code=$?; \
         if [ $code = 1 ] && printf %s \"$said\" | grep -q 'as we read it\\|before we read it'; \
         then code=0; fi; printf '%s\\n' \"$said\" >&2; (exit $code)",
        sh_quote(dir),
        quoted(names)
    )
}

/// The command that unpacks `archive`, a shell word, into the current folder.
fn unpacker(archive: &str) -> Option<String> {
    let from = sh_quote(archive);
    let lower = archive.to_lowercase();
    let is = |ends: &[&str]| ends.iter().any(|end| lower.ends_with(end));
    Some(if is(&[".zip"]) {
        // unzip answers 1 when it only had a remark. Small servers often have
        // Python and no unzip.
        format!(
            "if command -v unzip >/dev/null; then unzip -q {from}; [ $? -le 1 ]; \
             elif command -v bsdtar >/dev/null; then bsdtar -xf {from}; \
             elif command -v python3 >/dev/null; then python3 -m zipfile -e {from} .; \
             else echo 'This server has no unzip. Install it there first' >&2; false; fi"
        )
    } else if is(&[".tar.gz", ".tgz"]) {
        format!("tar -xzf {from}")
    } else if is(&[".tar.xz", ".txz"]) {
        format!("tar -xJf {from}")
    } else if is(&[".tar.bz2", ".tbz2"]) {
        format!("tar -xjf {from}")
    } else if is(&[".tar.zst"]) {
        format!("tar --zstd -xf {from}")
    } else if is(&[".tar"]) {
        format!("tar -xf {from}")
    } else if is(&[".gz"]) {
        let name = archive.rsplit('/').next().unwrap_or(archive);
        format!("gzip -dc {from} > {}", sh_quote(&name[..name.len() - 3]))
    } else {
        return None;
    })
}

/// What was in an archive, in a folder of its own for now.
#[derive(Debug, Clone)]
pub struct Unpacked {
    pub folder: String,
    pub entries: Vec<RemoteEntry>,
}

/// How the folders begin that [`unpack`] makes.
const APART: &str = ".azalea-unpack-";

/// Unpacks an archive into a new folder beside it, so that nothing already
/// there is touched. [`put_unpacked`] brings the things to their place.
pub async fn unpack(
    manager: &SharedSshSessionManager,
    sid: &str,
    archive: &str,
) -> anyhow::Result<Unpacked> {
    let Some(tool) = unpacker(archive) else {
        anyhow::bail!("Not an archive Azalea knows how to unpack");
    };
    // What a dropped connection left behind goes after a day.
    let command = format!(
        "cd {dir} || exit 1; \
         find . -maxdepth 1 -name '{APART}*' -mmin +1440 -exec rm -rf {{}} + 2>/dev/null; \
         f=$(mktemp -d ./{APART}XXXXXXXX) && cd \"$f\" || exit 1; \
         if ({tool}); then pwd; else cd ..; rm -rf \"$f\"; exit 1; fi",
        dir = sh_quote(&parent(archive)),
    );
    let (status, out, err) = exec(manager, sid, &command).await?;
    if status != 0 {
        // The last line of tar only says that it gave up.
        let why = err.lines().map(str::trim).find(|line| !line.is_empty());
        anyhow::bail!("{}", why.unwrap_or("the archive can't be read"));
    }
    let folder = out.trim().to_string();
    let (_, entries) = list(manager, sid, Some(folder.clone())).await?;
    Ok(Unpacked { folder, entries })
}

/// Moves what [`unpack`] left in `folder` into `dir`, and removes the folder.
/// `renames` get another name on the way. Folders that are already there are
/// added to; `conflict` says what happens to files that are.
pub async fn put_unpacked(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
    dir: &str,
    renames: &[(String, String)],
    conflict: Conflict,
) -> anyhow::Result<()> {
    let renames: String = renames
        .iter()
        .map(|(from, to)| format!("mv -- {} {} || exit 1; ", sh_quote(from), sh_quote(to)))
        .collect();
    let cp = match conflict {
        Conflict::Newer => "cp -au",
        Conflict::Skip => "cp -an",
        // -f: also over a program that is running.
        Conflict::Overwrite | Conflict::Resume => "cp -af",
    };
    // Some versions of cp count what they left alone as a failure.
    let command = format!(
        "cd {folder} || exit 1; to={dir}; {renames}\
         for f in * .[!.]* ..?*; do \
           [ -e \"$f\" ] || [ -L \"$f\" ] || continue; \
           if [ ! -e \"$to/$f\" ] && [ ! -L \"$to/$f\" ]; then \
             mv -- \"$f\" \"$to/\" || exit 1; continue; fi; \
           if [ -d \"$f\" ] && [ ! -L \"$f\" ] && [ -d \"$to/$f\" ]; \
           then said=$({cp} -- \"$f/.\" \"$to/$f/\" 2>&1); \
           elif [ -d \"$to/$f\" ]; then \
             printf '%s is a folder there and a file in the archive\\n' \"$f\" >&2; exit 1; \
           else said=$({cp} -- \"$f\" \"$to/$f\" 2>&1); fi || \
             case $said in *'not replacing'*) ;; *) printf '%s\\n' \"$said\" >&2; exit 1;; esac; \
         done; cd / && rm -rf {folder}",
        folder = sh_quote(folder),
        dir = sh_quote(dir),
    );
    exec_ok(manager, sid, &command).await?;
    Ok(())
}

/// Forgets what [`unpack`] left in `folder`.
pub async fn drop_unpacked(
    manager: &SharedSshSessionManager,
    sid: &str,
    folder: &str,
) -> anyhow::Result<()> {
    let ours = folder
        .rsplit('/')
        .next()
        .is_some_and(|n| n.starts_with(APART));
    anyhow::ensure!(ours, "not a folder of an archive");
    exec_ok(manager, sid, &format!("rm -rf {}", sh_quote(folder))).await?;
    Ok(())
}

/// The start of a file, at most `max` bytes.
pub async fn read_head(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    max: usize,
) -> anyhow::Result<Vec<u8>> {
    with_sftp(manager, sid, path, |s| async move {
        let mut bytes = Vec::new();
        let mut file = s.open(path).await?.take(max as u64);
        file.read_to_end(&mut bytes).await?;
        Ok(bytes)
    })
    .await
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
    fn users_by_number() {
        let names = parse_names("root:x:0:0:root:/root:/bin/sh\n\nwww-data:x:33:33::/:\nbad\n");
        assert_eq!(names.get(&33).map(String::as_str), Some("www-data"));
        assert_eq!(names.len(), 2);
        assert_eq!(
            parse_id("1000\n1000 27 33\n"),
            Some((1000, vec![1000, 27, 33]))
        );
        assert_eq!(parse_id("not found\n"), None);
    }

    #[test]
    fn found_lines() {
        assert_eq!(
            parse_found("d\t4096\t1700000000.5000000000\tsrc/my\tdir"),
            Some(("src/my\tdir".into(), true, 4096, Some(1700000000)))
        );
        assert_eq!(parse_found(":end"), None);
        let hit = parse_hit("./a:b/c.conf:12:  listen 80: yes").unwrap();
        assert_eq!((hit.path.as_str(), hit.line), ("a:b/c.conf", 12));
        assert_eq!(hit.text, "listen 80: yes");
        assert_eq!(parse_hit("Binary file x matches"), None);
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }
}
