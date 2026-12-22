use std::collections::HashMap;
use std::path::PathBuf;

const CONFIG_KEYS: &[&str] = &[
    "AZALEA_API_URL",
    "AZALEA_WEB_URL",
    "AZALEA_GOOGLE_CLIENT_ID",
    "AZALEA_GOOGLE_CLIENT_SECRET",
    "AZALEA_MICROSOFT_CLIENT_ID",
    "AZALEA_DROPBOX_CLIENT_ID",
];

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let mut values = HashMap::new();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=azalea.public.env");
    println!("cargo:rerun-if-changed=.env");

    load_env_file(&manifest_dir.join("azalea.public.env"), &mut values);
    load_env_file(&manifest_dir.join(".env"), &mut values);

    for key in CONFIG_KEYS {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                values.insert(key.to_string(), trimmed.to_string());
            }
        }
    }

    for key in CONFIG_KEYS {
        let Some(value) = values.get(*key) else {
            continue;
        };
        println!("cargo:rustc-env={key}={value}");
    }

    println!("cargo:rustc-check-cfg=cfg(desktop)");
    println!("cargo:rustc-check-cfg=cfg(mobile)");
    // Phones build the same backend for the Tauri app; everything that needs a
    // desktop (local shells, serial ports, voice, tray) is behind cfg(desktop).
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "android" || os == "ios" {
        println!("cargo:rustc-cfg=mobile");
    } else {
        println!("cargo:rustc-cfg=desktop");
    }
}

fn load_env_file(path: &PathBuf, values: &mut HashMap<String, String>) {
    let Ok(iter) = dotenvy::from_path_iter(path) else {
        return;
    };

    for item in iter.flatten() {
        if CONFIG_KEYS.contains(&item.0.as_str()) {
            let trimmed = item.1.trim().to_string();
            if !trimmed.is_empty() {
                values.insert(item.0, trimmed);
            }
        }
    }
}
