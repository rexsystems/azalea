//! lib/updater.ts. The Tauri updater plugin read `latest.json` from these
//! endpoints and installed the bundle for this platform. The GPUI build
//! does the check the same way; see GPUI_PORT_NOTES.md for installing.

const ENDPOINTS: &[&str] = &[
    "https://updates.azalea.rexsystems.me/latest.json",
    "https://azalea.rexsystems.me/updates/latest.json",
    "https://github.com/rexsystems/azalea/releases/latest/download/latest.json",
];

pub enum UpdateCheck {
    Current,
    Available { version: String },
    Unavailable { message: String },
}

/// isUpdaterSupported: release builds only.
pub fn supported() -> bool {
    !cfg!(debug_assertions)
}

fn platform_key() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// formatUpdateError
pub fn format_error(message: &str) -> String {
    let lower = message.to_lowercase();
    if message.contains("valid release JSON")
        || message.contains("404")
        || message.contains("Not Found")
    {
        return "No published release yet. Updates appear after the first signed release is uploaded.".into();
    }
    if message.contains("network") || message.contains("fetch") {
        return "Could not reach the update server. Check your internet connection and try again."
            .into();
    }
    if lower.contains("unexpected os")
        || lower.contains("unsupported os")
        || lower.contains("unknown os")
    {
        return "Auto-updates are not available on this platform.".into();
    }
    if message.contains("fallback platforms")
        || message.contains("were found in the response")
        || message.contains("was not found in the response")
    {
        return "No update package for this install type yet. Try again after the next release, or download from azalea.rexsystems.me.".into();
    }
    message.trim_start_matches("Error: ").to_string()
}

async fn fetch_release() -> Result<serde_json::Value, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("azalea/{}", crate::APP_VERSION))
        .build()
        .map_err(|e| e.to_string())?;
    let mut last = String::from("Could not fetch a valid release JSON from the remote");
    for url in ENDPOINTS {
        match client.get(*url).send().await {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<serde_json::Value>().await {
                    Ok(json) => return Ok(json),
                    Err(_) => last = "Could not fetch a valid release JSON from the remote".into(),
                }
            }
            Ok(resp) => {
                last = format!(
                    "Could not fetch a valid release JSON from the remote ({})",
                    resp.status()
                )
            }
            Err(_) => last = "network request failed".into(),
        }
    }
    Err(last)
}

/// checkForUpdate
pub async fn check() -> UpdateCheck {
    if !supported() {
        return UpdateCheck::Unavailable {
            message: "Auto-updates work in release builds only, not in dev mode.".into(),
        };
    }
    let release = match fetch_release().await {
        Ok(r) => r,
        Err(err) => {
            return UpdateCheck::Unavailable {
                message: format_error(&err),
            }
        }
    };
    let Some(version) = release.get("version").and_then(|v| v.as_str()) else {
        return UpdateCheck::Unavailable {
            message: format_error("Could not fetch a valid release JSON from the remote"),
        };
    };
    let version = version.trim_start_matches('v').to_string();
    let newer = match (
        semver::Version::parse(&version),
        semver::Version::parse(crate::APP_VERSION),
    ) {
        (Ok(remote), Ok(local)) => remote > local,
        _ => false,
    };
    if !newer {
        return UpdateCheck::Current;
    }
    let key = platform_key();
    let has_platform = release
        .get("platforms")
        .and_then(|p| p.as_object())
        .is_some_and(|p| p.keys().any(|k| k.starts_with(&key)));
    if !has_platform {
        return UpdateCheck::Unavailable {
            message: format_error(&format!(
                "the platform `{key}` was not found in the response `platforms` object"
            )),
        };
    }
    UpdateCheck::Available { version }
}
