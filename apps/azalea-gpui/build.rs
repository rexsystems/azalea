//! The build label shown in Settings > About (vite.config.ts resolveBuildLabel).

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=VITE_AZALEA_BUILD");
    println!("cargo:rerun-if-env-changed=GITHUB_RUN_NUMBER");
    let from_env = std::env::var("VITE_AZALEA_BUILD")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| std::env::var("GITHUB_RUN_NUMBER").ok().filter(|v| !v.trim().is_empty()));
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
}
