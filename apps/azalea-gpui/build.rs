//! The build label shown in Settings > About (vite.config.ts resolveBuildLabel),
//! and on Windows the executable's icon and version details.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=VITE_AZALEA_BUILD");
    println!("cargo:rerun-if-env-changed=GITHUB_RUN_NUMBER");
    let from_env = std::env::var("VITE_AZALEA_BUILD")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("GITHUB_RUN_NUMBER")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
    let label = from_env.map(|v| v.trim().to_string()).unwrap_or_else(|| {
        Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "dev".into())
    });
    println!("cargo:rustc-env=AZALEA_BUILD={label}");
    windows_resources();
}

/// Resource 1 is the icon GPUI shows on the window and the taskbar, and the
/// one the tray loads at the system's small-icon size.
#[cfg(windows)]
fn windows_resources() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon_with_id("icons/icon.ico", "1")
        .set("ProductName", "Azalea")
        .set("FileDescription", "Azalea")
        .set("InternalName", "azalea")
        .set("OriginalFilename", "azalea.exe")
        .set("CompanyName", "rexsystems")
        .set("LegalCopyright", "AGPL-3.0-only");
    if let Err(error) = res.compile() {
        panic!("Could not embed the Windows icon: {error}");
    }
}

#[cfg(not(windows))]
fn windows_resources() {}
