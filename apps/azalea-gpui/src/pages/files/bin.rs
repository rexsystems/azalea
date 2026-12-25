//! This computer's own trash.

use std::path::Path;

/// Moves a file or folder to the trash. An error means it is still where it
/// was.
pub(super) fn trash(path: &Path) -> Result<(), String> {
    platform::trash(path)
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;

    use objc2_foundation::{NSFileManager, NSString, NSURL};

    pub fn trash(path: &Path) -> Result<(), String> {
        let path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&path);
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|err| err.localizedDescription().to_string())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
    };

    pub fn trash(path: &Path) -> Result<(), String> {
        // Ends with two zeros: it is a list of paths.
        let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
        // SAFETY: every field of the struct may be zero.
        let mut job: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        job.wFunc = FO_DELETE;
        job.pFrom = from.as_ptr();
        job.fFlags =
            (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING)
                as u16;
        // SAFETY: `from` outlives the call, and the struct is filled in.
        let status = unsafe { SHFileOperationW(&mut job) };
        if status != 0 || job.fAnyOperationsAborted != 0 {
            return Err(format!(
                "Windows couldn't move it to the Recycle Bin ({status})"
            ));
        }
        Ok(())
    }
}

/// The freedesktop.org trash, which every Linux file manager shows.
#[cfg(target_os = "linux")]
mod platform {
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    pub fn trash(path: &Path) -> Result<(), String> {
        let home = dirs::data_dir().ok_or("There is no home folder")?;
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        put(&path, &home.join("Trash"), None).or_else(|_| {
            // Another disk: it has a trash of its own, at its top.
            let top = top_of_disk(&path)?;
            // SAFETY: no arguments, can't fail.
            let user = unsafe { libc::getuid() };
            put(&path, &top.join(format!(".Trash-{user}")), Some(&top))
        })
    }

    fn top_of_disk(path: &Path) -> Result<PathBuf, String> {
        let disk = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev());
        let start = path.parent().ok_or("It has no folder")?;
        let here = disk(start).map_err(|e| e.to_string())?;
        let same = |p: &&Path| disk(p).is_ok_and(|d| d == here);
        let top = start.ancestors().take_while(same).last();
        Ok(top.unwrap_or(start).to_path_buf())
    }

    /// Puts `path` into `trash`, with a note of where it was. Paths are noted
    /// from `top` when the trash belongs to a disk.
    pub(super) fn put(path: &Path, trash: &Path, top: Option<&Path>) -> Result<(), String> {
        let text = |e: std::io::Error| e.to_string();
        let (files, notes) = (trash.join("files"), trash.join("info"));
        std::fs::create_dir_all(&files).map_err(text)?;
        std::fs::create_dir_all(&notes).map_err(text)?;
        let name = path.file_name().ok_or("It has no name")?.to_string_lossy();
        let from = top
            .and_then(|top| path.strip_prefix(top).ok())
            .unwrap_or(path);
        let when = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S");
        let note = format!("[Trash Info]\nPath={}\nDeletionDate={when}\n", encode(from));
        for n in 1..10_000 {
            let name = crate::clipboard::numbered_name(&name, n);
            let info = notes.join(format!("{name}.trashinfo"));
            let mut open = std::fs::OpenOptions::new();
            let mut file = match open.write(true).create_new(true).open(&info) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            };
            let target = files.join(&name);
            if std::fs::symlink_metadata(&target).is_ok() {
                let _ = std::fs::remove_file(&info);
                continue;
            }
            let moved = file
                .write_all(note.as_bytes())
                .and_then(|()| std::fs::rename(path, &target));
            return moved.map_err(|e| {
                let _ = std::fs::remove_file(&info);
                e.to_string()
            });
        }
        Err("The trash is full of files with this name".into())
    }

    fn encode(path: &Path) -> String {
        path.as_os_str()
            .as_bytes()
            .iter()
            .map(|b| match b {
                b'/' | b'-' | b'_' | b'.' | b'~' => (*b as char).to_string(),
                b if b.is_ascii_alphanumeric() => (*b as char).to_string(),
                b => format!("%{b:02X}"),
            })
            .collect()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn trashed_files_say_where_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let (file, bin) = (dir.path().join("my notes.txt"), dir.path().join("Trash"));
        for text in ["one", "two"] {
            std::fs::write(&file, text).unwrap();
            super::platform::put(&file, &bin, None).unwrap();
            assert!(!file.exists());
        }
        let read = |p: &str| std::fs::read_to_string(bin.join(p)).unwrap();
        assert_eq!(read("files/my notes.txt"), "one");
        assert_eq!(read("files/my notes-2.txt"), "two");
        let note = read("info/my notes-2.txt.trashinfo");
        assert!(note.starts_with("[Trash Info]\nPath=/"), "{note}");
        assert!(note.contains("/my%20notes.txt\nDeletionDate=20"), "{note}");

        std::fs::write(&file, "three").unwrap();
        super::platform::put(&file, &bin, Some(dir.path())).unwrap();
        assert!(read("info/my notes-3.txt.trashinfo").contains("Path=my%20notes.txt\n"));
        assert!(
            super::platform::put(&file, &bin, None).is_err(),
            "gone already"
        );
        assert!(!bin.join("info/my notes-4.txt.trashinfo").exists());
    }
}
