//! One Azalea per user: a second launch asks the running one to show its
//! window and exits (tauri-plugin-single-instance did this before).
//!
//! The socket takes one line: `show`, or `connect <host id>`, which Islet sends
//! to open a saved server.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use azalea_core::host::AppHandle;
use gpui::App;

#[cfg(unix)]
type Listener = std::os::unix::net::UnixListener;
#[cfg(not(unix))]
type Listener = std::net::TcpListener;

static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

fn endpoint(app: &AppHandle) -> PathBuf {
    let dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir());
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(unix)]
    {
        dir.join("instance.sock")
    }
    #[cfg(not(unix))]
    {
        dir.join("instance.port")
    }
}

/// Set by the updater on the copy it starts: the old one is still exiting,
/// so its socket may answer for a moment. Wait for it instead of waking it.
pub const RELAUNCH_ENV: &str = "AZALEA_RELAUNCHED";

/// After an update the old process exits right after starting the new one.
/// Until it's gone, its socket can still take a connection; give it a few
/// seconds so the new copy doesn't hand itself to the dying one and quit.
fn wait_for_old_instance(path: &std::path::Path) {
    if std::env::var_os(RELAUNCH_ENV).is_none() {
        return;
    }
    // Not for anything started from this one (local shells inherit env).
    std::env::remove_var(RELAUNCH_ENV);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        #[cfg(unix)]
        let alive = std::os::unix::net::UnixStream::connect(path).is_ok();
        #[cfg(not(unix))]
        let alive = std::fs::read_to_string(path)
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
            .is_some_and(|port| std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        if !alive {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// True when this process is the only Azalea; false after waking the other one.
pub fn acquire(app: &AppHandle) -> bool {
    let path = endpoint(app);
    wait_for_old_instance(&path);
    #[cfg(unix)]
    {
        use std::os::unix::net::{UnixListener, UnixStream};
        if let Ok(mut stream) = UnixStream::connect(&path) {
            let _ = stream.write_all(b"show\n");
            return false;
        }
        let _ = std::fs::remove_file(&path);
        match UnixListener::bind(&path) {
            Ok(listener) => {
                *LISTENER.lock().unwrap() = Some(listener);
            }
            Err(error) => eprintln!("Single-instance lock unavailable: {error}"),
        }
        true
    }
    #[cfg(not(unix))]
    {
        use std::net::{TcpListener, TcpStream};
        if let Ok(port) = std::fs::read_to_string(&path) {
            if let Ok(port) = port.trim().parse::<u16>() {
                if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
                    let mut hello = [0u8; 6];
                    let _ = stream.write_all(b"show\n");
                    if stream.read(&mut hello).is_ok() && &hello[..6] == b"azalea" {
                        return false;
                    }
                }
            }
        }
        match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => {
                if let Ok(addr) = listener.local_addr() {
                    let _ = std::fs::write(&path, addr.port().to_string());
                }
                *LISTENER.lock().unwrap() = Some(listener);
            }
            Err(error) => eprintln!("Single-instance lock unavailable: {error}"),
        }
        true
    }
}

/// Shows the main window whenever another launch knocks.
pub fn listen(cx: &mut App) {
    let Some(listener) = LISTENER.lock().unwrap().take() else {
        return;
    };
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<String>>();
    std::thread::Builder::new()
        .name("azalea-single-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 128];
                let n = stream.read(&mut buf).unwrap_or(0);
                let _ = stream.write_all(b"azalea");
                if tx.unbounded_send(connect_target(&buf[..n])).is_err() {
                    break;
                }
            }
        })
        .ok();
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while let Some(target) = rx.next().await {
            cx.update(|cx| {
                crate::app::show_main_window(cx);
                let Some(id) = target else { return };
                let Some(view) = cx
                    .try_global::<crate::app::MainWindow>()
                    .map(|m| m.view.clone())
                else {
                    return;
                };
                view.update(cx, |state, cx| {
                    if let Some(host) = state.hosts.iter().find(|h| h.id == id).cloned() {
                        state.connect_host(host, cx);
                    }
                });
            });
        }
    })
    .detach();
}

/// The host id from a `connect <id>` line. Ids are UUIDs; anything else is ignored.
fn connect_target(line: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(line).ok()?.trim();
    let id = line.strip_prefix("connect ")?.trim();
    let plain = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    plain.then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::connect_target;

    #[test]
    fn reads_connect_lines() {
        assert_eq!(connect_target(b"show\n"), None);
        assert_eq!(
            connect_target(b"connect 3f1c2a9e-0b7d-4c1e-9a55-2d6f1b8e7c40\n").as_deref(),
            Some("3f1c2a9e-0b7d-4c1e-9a55-2d6f1b8e7c40")
        );
        assert_eq!(connect_target(b"connect ../etc\n"), None);
        assert_eq!(connect_target(b"connect \n"), None);
    }
}
