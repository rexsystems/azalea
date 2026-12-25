//! Editing a text file where it is, on the server.
//!
//! A save never leaves half a file behind: the whole text arrives first, then
//! it goes into the file that is there, which keeps its owner and permissions.
//! The version it replaces is kept, a change somebody else made in the
//! meantime is noticed, and files where a mistake would lock everybody out
//! (sudoers, sshd_config) are checked before they are touched.

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::config_check::{checker, verdict, Verdict, PATHS};
use super::manager::SharedSshSessionManager;
use super::sftp_ops::{
    acting_home, exec_with, explain, join, parent, private_dir, sftp, sh_quote, with_sftp, DENIED,
};

/// Bigger files are for a program on this computer.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Earlier versions kept of each file.
const KEEP: usize = 20;
/// Where they are, in the home folder of whoever saved the file.
const VERSIONS: &str = ".azalea-versions";
/// Said by the save script when all of it worked.
const SAVED: &str = "azalea-saved";

/// Tells one state of a file from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub mtime: Option<i64>,
}

/// Things about a text that the editor doesn't show, put back when saving.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Format {
    /// Lines end the Windows way.
    pub crlf: bool,
    /// It starts with a byte order mark.
    pub bom: bool,
}

impl Format {
    /// The text of a file, or None when it isn't one.
    pub fn decode(bytes: Vec<u8>) -> Option<(String, Self)> {
        if bytes.contains(&0) {
            return None;
        }
        let mut text = String::from_utf8(bytes).ok()?;
        let bom = text.starts_with('\u{feff}');
        if bom {
            text.remove(0);
        }
        let lines = text.matches('\n').count();
        let crlf = lines > 0 && text.matches("\r\n").count() == lines;
        if crlf {
            text = text.replace("\r\n", "\n");
        }
        Some((text, Self { crlf, bom }))
    }

    /// The file for a text.
    pub fn encode(self, text: &str) -> Vec<u8> {
        let mut out = String::with_capacity(text.len() + 3);
        if self.bom {
            out.push('\u{feff}');
        }
        if self.crlf {
            out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
        } else {
            out.push_str(text);
        }
        out.into_bytes()
    }
}

#[derive(Clone, Debug)]
pub struct TextFile {
    /// Where it really is, links followed.
    pub path: String,
    pub text: String,
    pub format: Format,
    pub stamp: Stamp,
    /// This session may write it.
    pub writable: bool,
}

/// How a save ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    Done {
        stamp: Stamp,
        /// The version it replaced.
        kept: Option<String>,
    },
    /// Somebody changed the file since it was read. Nothing was written.
    Changed,
    /// Its program found a mistake that would lock people out. Nothing was
    /// written.
    Refused { by: &'static str, said: String },
}

pub struct Save<'a> {
    pub path: &'a str,
    pub text: &'a str,
    pub format: Format,
    /// The file as it was read. None writes over whatever is there.
    pub expected: Option<Stamp>,
    /// Save even if its program finds a mistake.
    pub despite_mistakes: bool,
}

/// An earlier version of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub path: String,
    /// When it was replaced, in Unix time.
    pub replaced: i64,
    pub size: u64,
}

async fn stamp_of(s: &SftpSession, path: &str) -> anyhow::Result<Option<Stamp>> {
    if !s.try_exists(path).await? {
        return Ok(None);
    }
    let attrs = s.metadata(path).await?;
    Ok(Some(Stamp {
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.map(i64::from),
    }))
}

/// What a file looks like now, or None when it is gone.
pub async fn stamp(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
) -> anyhow::Result<Option<Stamp>> {
    with_sftp(
        manager,
        sid,
        path,
        |s| async move { stamp_of(&s, path).await },
    )
    .await
}

pub async fn read(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
) -> anyhow::Result<TextFile> {
    with_sftp(manager, sid, path, |s| async move {
        let real = s
            .canonicalize(path)
            .await
            .unwrap_or_else(|_| path.to_string());
        let attrs = s.metadata(&real).await?;
        if attrs.is_dir() {
            anyhow::bail!("{path} is a folder");
        }
        let mut bytes = Vec::new();
        let mut file = s.open(&real).await?.take(MAX_BYTES + 1);
        file.read_to_end(&mut bytes).await?;
        if bytes.len() as u64 > MAX_BYTES {
            anyhow::bail!(
                "This file is bigger than {} MB. Open it in a program on this computer instead.",
                MAX_BYTES / 1024 / 1024
            );
        }
        let Some((text, format)) = Format::decode(bytes) else {
            anyhow::bail!("This isn't a text file");
        };
        let writable = attrs.is_regular() && {
            match s.open_with_flags(&real, OpenFlags::WRITE).await {
                Ok(file) => file.close().await.is_ok(),
                Err(_) => false,
            }
        };
        Ok(TextFile {
            path: real,
            text,
            format,
            stamp: Stamp {
                size: attrs.size.unwrap_or(0),
                mtime: attrs.mtime.map(i64::from),
            },
            writable,
        })
    })
    .await
}

/// Where the earlier versions of `path` are kept.
fn versions_dir(home: &str, path: &str) -> String {
    let mut name = path.trim_start_matches('/').replace('/', "%");
    if name.len() > 180 {
        let hash = hex::encode(&Sha256::digest(path.as_bytes())[..8]);
        let end = path.rsplit('/').next().unwrap_or("file");
        let end: String = end.chars().take(40).collect();
        name = format!("{hash}-{end}");
    }
    join(&join(home, VERSIONS), &name)
}

const STAMP_FORMAT: &str = "%Y%m%d-%H%M%S";

fn replaced_at(name: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(name, STAMP_FORMAT)
        .ok()
        .map(|t| t.and_utc().timestamp())
}

pub async fn save(
    manager: &SharedSshSessionManager,
    sid: &str,
    save: Save<'_>,
) -> anyhow::Result<Saved> {
    let path = save.path;
    let bytes = save.format.encode(save.text);
    let there = stamp(manager, sid, path).await?;
    if save.expected.is_some() && there != save.expected {
        return Ok(Saved::Changed);
    }
    let home = acting_home(manager, sid).await?;
    let dir = versions_dir(&home, path);
    let kept = there.map(|_| join(&dir, &chrono::Utc::now().format(STAMP_FORMAT).to_string()));

    let first = checker(path)
        .filter(|_| !save.despite_mistakes)
        .and_then(|c| Some((c.name, c.first?)));
    let run = |check| {
        let script = script(path, bytes.len(), kept.as_deref(), check);
        let bytes = &bytes;
        async move { exec_with(manager, sid, &script, bytes).await }
    };
    let (mut status, mut out, mut err) = run(first.map(|(_, check)| check)).await?;
    if let Some((by, _)) = first.filter(|_| status == CHECK_FAILED) {
        match verdict(by, 1, &err) {
            Some(Verdict { said, .. }) => return Ok(Saved::Refused { by, said }),
            // It couldn't tell, which is no reason not to save.
            None => (status, out, err) = run(None).await?,
        }
    }
    if !out.contains(SAVED) {
        if (NO_TEMP..=CANT_WRITE).contains(&status) {
            let why = err.lines().last().unwrap_or("").trim().to_string();
            let what = anyhow::anyhow!(if why.is_empty() {
                format!("The server couldn't save {path}")
            } else {
                why
            });
            return Err(explain(manager, sid, path, what).await);
        }
        // An account without a shell: SFTP is all there is.
        write_plainly(manager, sid, path, &bytes, kept.as_deref()).await?;
    }
    let now = stamp(manager, sid, path).await?;
    let stamp = now.ok_or_else(|| anyhow::anyhow!("{path} isn't there after saving"))?;
    if stamp.size != bytes.len() as u64 {
        anyhow::bail!("Only a part of {path} was saved. Is the disk full?");
    }
    Ok(Saved::Done { stamp, kept })
}

// Exit statuses of the script.
const NO_TEMP: u32 = 90;
const CHECK_FAILED: u32 = 92;
const CANT_WRITE: u32 = 94;

/// Takes the text from stdin and puts it in place.
fn script(path: &str, len: usize, kept: Option<&str>, check: Option<&str>) -> String {
    let file = sh_quote(path);
    let mut out = vec![
        PATHS.trim_end_matches(';').to_string(),
        "t=$(mktemp 2>/dev/null || mktemp -t azalea) || exit 90".into(),
        "trap 'rm -f \"$t\"' EXIT".into(),
        "cat > \"$t\"".into(),
        format!(
            "[ \"$(wc -c < \"$t\")\" -eq {len} ] || {{ echo \"The server has no room for it\" >&2; exit 91; }}"
        ),
    ];
    if let Some(check) = check {
        out.push(format!(
            "{check} >&2; r=$?; [ $r -eq 0 ] || [ $r -eq 126 ] || [ $r -eq 127 ] || exit {CHECK_FAILED}"
        ));
    }
    match kept {
        Some(kept) => {
            let (dir, kept) = (sh_quote(&parent(kept)), sh_quote(kept));
            out.push(format!(
                "[ -w {file} ] || {{ echo \"{DENIED}\" >&2; exit {CANT_WRITE}; }}"
            ));
            out.push(format!(
                "(umask 077; mkdir -p -- {dir}) && {{ [ -e {kept} ] || cp -p -- {file} {kept}; }} || exit 93"
            ));
            // With the disk full the old text still fits.
            out.push(format!(
                "cat \"$t\" > {file} || {{ cat {kept} > {file}; exit {CANT_WRITE}; }}"
            ));
            out.push(format!(
                "ls -1 {dir} | sort -r | tail -n +{} | while read -r v; do rm -f -- {dir}/\"$v\"; done",
                KEEP + 1
            ));
        }
        None => out.push(format!("cat \"$t\" > {file} || exit {CANT_WRITE}")),
    }
    out.push(format!("echo {SAVED}"));
    out.join("; ")
}

/// Saves with SFTP alone.
async fn write_plainly(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    bytes: &[u8],
    kept: Option<&str>,
) -> anyhow::Result<()> {
    let s = sftp(manager, sid).await?;
    let work = async {
        if let Some(kept) = kept {
            let old = s.read(path).await?;
            private_dir(&s, &parent(&parent(kept))).await;
            private_dir(&s, &parent(kept)).await;
            let mut copy = s.create(kept).await?;
            copy.write_all(&old).await?;
            copy.shutdown().await?;
        }
        let mut file = s.create(path).await?;
        file.write_all(bytes).await?;
        file.shutdown().await?;
        anyhow::Ok(())
    };
    match work.await {
        Ok(()) => Ok(()),
        Err(err) => Err(explain(manager, sid, path, err).await),
    }
}

/// The versions of `path` that saving it here replaced, newest first.
pub async fn versions(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
) -> anyhow::Result<Vec<Version>> {
    let dir = versions_dir(&acting_home(manager, sid).await?, path);
    let dir = dir.as_str();
    with_sftp(manager, sid, dir, |s| async move {
        if !s.try_exists(dir).await? {
            return Ok(Vec::new());
        }
        let mut found: Vec<Version> = s
            .read_dir(dir)
            .await?
            .filter_map(|entry| {
                let name = entry.file_name();
                Some(Version {
                    replaced: replaced_at(&name)?,
                    path: join(dir, &name),
                    size: entry.metadata().size.unwrap_or(0),
                })
            })
            .collect();
        found.sort_by_key(|v| std::cmp::Reverse(v.replaced));
        Ok(found)
    })
    .await
}

/// Puts an earlier version back in place, keeping the one it replaces.
pub async fn put_back(
    manager: &SharedSshSessionManager,
    sid: &str,
    path: &str,
    version: &str,
) -> anyhow::Result<Saved> {
    let old = read(manager, sid, version).await?;
    save(
        manager,
        sid,
        Save {
            path,
            text: &old.text,
            format: old.format,
            expected: None,
            despite_mistakes: true,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_comes_back_the_way_it_was() {
        for bytes in [
            &b"a\nb\n"[..],
            b"a\r\nb\r\n",
            b"a\r\nb\n",
            "\u{feff}a\r\nb".as_bytes(),
            b"",
            b"one line",
        ] {
            let (text, format) = Format::decode(bytes.to_vec()).unwrap();
            assert_eq!(format.encode(&text), bytes, "{bytes:?}");
        }
        let (text, format) = Format::decode(b"a\r\nb\r\n".to_vec()).unwrap();
        assert!(format.crlf);
        assert_eq!(text, "a\nb\n");
        assert!(Format::decode(b"\x7fELF\0".to_vec()).is_none());
        assert!(Format::decode(vec![0xff, 0xfe, 0x41]).is_none());
    }

    #[test]
    fn versions_have_a_place_of_their_own() {
        assert_eq!(
            versions_dir("/root", "/etc/nginx/nginx.conf"),
            "/root/.azalea-versions/etc%nginx%nginx.conf"
        );
        let long = format!("/{}/x.conf", "deep/".repeat(60));
        let dir = versions_dir("/root", &long);
        assert!(dir.len() < 100 && dir.ends_with("-x.conf"), "{dir}");
        assert_eq!(replaced_at("20261225-162400"), Some(1798215840));
        assert_eq!(replaced_at("notes.txt"), None);
    }
}
