//! Making a folder on one side like the one on the other. [`plan`] only
//! looks and says what would be copied and what would go; the copying is
//! [`super::transfer`]'s.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::live_folder::is_skipped;
use super::manager::SharedSshSessionManager;
use super::sftp_ops::{join, walk_attrs, with_sftp, WALK_LIMIT};
use super::transfer::{local_name, Item};

/// Clocks and file systems round times; closer than this counts as the same.
const SLACK: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// This computer's folder is the one to follow.
    ToServer,
    ToComputer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Not there yet.
    New,
    /// The one there is older.
    Newer,
    /// They differ, and the one there is the newer one: copying would undo a
    /// change.
    Backwards,
}

#[derive(Clone, Debug)]
pub struct Change {
    /// From the folder, with `/`.
    pub path: String,
    pub kind: Kind,
    pub item: Item,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// Files and folders only the other side has, outermost only.
    pub extra: Vec<String>,
    /// Files that are the same already.
    pub same: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Seen {
    is_dir: bool,
    size: u64,
    mtime: Option<i64>,
    executable: bool,
}

type Tree = BTreeMap<String, Seen>;

/// Compares the two folders. `skip_tools` leaves out what tools make (.git,
/// node_modules…).
pub async fn plan(
    manager: &SharedSshSessionManager,
    sid: &str,
    local: &Path,
    remote: &str,
    direction: Direction,
    skip_tools: bool,
) -> anyhow::Result<Plan> {
    let root = local.to_path_buf();
    let here = tokio::task::spawn_blocking(move || walk_local(&root));
    let there = with_sftp(manager, sid, remote, |s| async move {
        if !s.try_exists(remote).await? {
            return Ok(Vec::new());
        }
        walk_attrs(&s, remote).await
    });
    let (here, there) = tokio::join!(here, there);
    let mut here = here??;
    let mut there: Tree = there?
        .into_iter()
        .map(|(path, attrs)| {
            let seen = Seen {
                is_dir: attrs.is_dir(),
                size: attrs.size.unwrap_or(0),
                mtime: attrs.mtime.map(i64::from),
                executable: attrs.permissions.is_some_and(|p| p & 0o100 != 0),
            };
            (path, seen)
        })
        .collect();
    if skip_tools {
        here.retain(|path, _| !is_skipped(path));
        there.retain(|path, _| !is_skipped(path));
    }
    Ok(match direction {
        Direction::ToServer => compare(&here, &there, local, remote),
        Direction::ToComputer => compare(&there, &here, local, remote),
    })
}

fn compare(from: &Tree, to: &Tree, local: &Path, remote: &str) -> Plan {
    let mut plan = Plan::default();
    for (path, new) in from.iter().filter(|(_, seen)| !seen.is_dir) {
        let kind = match to.get(path) {
            None => Kind::New,
            // A folder in the way of a file is for the user to sort out.
            Some(old) if old.is_dir => continue,
            Some(old) => {
                let age = new.mtime.zip(old.mtime).map_or(0, |(new, old)| new - old);
                if new.size == old.size && age <= SLACK {
                    plan.same += 1;
                    continue;
                }
                if age < -SLACK {
                    Kind::Backwards
                } else {
                    Kind::Newer
                }
            }
        };
        let place = |p: PathBuf, part| p.join(local_name(part));
        plan.changes.push(Change {
            path: path.clone(),
            kind,
            item: Item {
                local: path.split('/').fold(local.to_path_buf(), place),
                remote: join(remote, path),
                size: new.size,
                mtime: new.mtime,
                executable: new.executable,
                fresh: kind == Kind::New,
            },
        });
    }
    // What is inside an extra folder goes with it.
    let extra = to.keys().filter(|path| {
        let known = |dir: &str| from.contains_key(dir);
        !known(path) && path.rsplit_once('/').is_none_or(|(dir, _)| known(dir))
    });
    plan.extra = extra.cloned().collect();
    plan
}

/// Everything under `root`. Links to files count as the files, links to
/// folders are left out: the same as on the server.
fn walk_local(root: &Path) -> anyhow::Result<Tree> {
    let mut out = Tree::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if rel.is_empty() => anyhow::bail!("{}: {err}", root.display()),
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                if is_link {
                    continue;
                }
                stack.push((entry.path(), path.clone()));
            }
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o100 != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            let seen = Seen {
                is_dir: meta.is_dir(),
                size: meta.len(),
                mtime,
                executable,
            };
            out.insert(path, seen);
            if out.len() >= WALK_LIMIT {
                anyhow::bail!("More than {WALK_LIMIT} items in {}", root.display());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(items: &[(&str, u64, i64)]) -> Tree {
        items
            .iter()
            .map(|(path, size, mtime)| {
                let is_dir = path.ends_with('/');
                let seen = Seen {
                    is_dir,
                    size: *size,
                    mtime: Some(*mtime),
                    executable: false,
                };
                (path.trim_end_matches('/').to_string(), seen)
            })
            .collect()
    }

    #[test]
    fn says_what_would_be_copied_and_what_would_go() {
        let from = tree(&[
            ("css/", 0, 0),
            ("css/new.css", 5, 100),
            ("index.html", 10, 200),
            ("same.txt", 7, 101),
            ("theirs.txt", 7, 100),
        ]);
        let to = tree(&[
            ("css/", 0, 0),
            ("index.html", 10, 100),
            ("old/", 0, 0),
            ("old-b", 1, 1),
            ("old/a", 1, 1),
            ("old/b/", 0, 0),
            ("older.txt", 1, 1),
            ("same.txt", 7, 100),
            ("theirs.txt", 9, 300),
        ]);
        let plan = compare(&from, &to, Path::new("site"), "/srv/www");
        let changes: Vec<_> = plan
            .changes
            .iter()
            .map(|c| (c.path.as_str(), c.kind))
            .collect();
        assert_eq!(
            changes,
            [
                ("css/new.css", Kind::New),
                ("index.html", Kind::Newer),
                ("theirs.txt", Kind::Backwards)
            ]
        );
        assert_eq!(plan.changes[0].item.remote, "/srv/www/css/new.css");
        assert_eq!(
            plan.changes[0].item.local,
            Path::new("site").join("css").join("new.css")
        );
        assert_eq!(plan.extra, ["old", "old-b", "older.txt"]);
        assert_eq!(plan.same, 1);
    }
}
