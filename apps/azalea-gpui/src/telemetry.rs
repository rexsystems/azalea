//! lib/telemetry.ts: the opt-in flags for anonymous usage pings and crash
//! reports, and the daily install ping.

use crate::kv;

const ENABLED_KEY: &str = "azalea-telemetry-enabled";
const ASKED_KEY: &str = "azalea-telemetry-asked";
/// Set by the question that mentions pages and location; older answers agreed
/// to less.
const PAGES_KEY: &str = "azalea-telemetry-pages";
const INSTALL_ID_KEY: &str = "azalea-telemetry-install-id";
const LAST_PING_DAY_KEY: &str = "azalea-telemetry-last-ping-day";

pub const TELEMETRY_BASE_URL: &str = "https://azalea-penguin.694206767.xyz";

pub fn asked() -> bool {
    kv::get(ASKED_KEY).as_deref() == Some("1")
}

pub fn set_asked() {
    kv::set(ASKED_KEY, "1");
}

pub fn is_enabled() -> bool {
    kv::get(ENABLED_KEY).as_deref() == Some("1")
}

/// People who said no are not asked again. People who said yes to less are,
/// once.
pub fn should_ask() -> bool {
    !asked() || (is_enabled() && !pages_allowed())
}

pub fn pages_allowed() -> bool {
    kv::get(PAGES_KEY).as_deref() == Some("1")
}

pub fn set_enabled(enabled: bool) {
    let value = if enabled { "1" } else { "0" };
    kv::set(ENABLED_KEY, value);
    kv::set(PAGES_KEY, value);
    set_asked();
    crate::api::set_crash_reporting_enabled(enabled);
}

/// installCrashReporting: sync the crash-report flag at startup.
pub fn install_crash_reporting() {
    crate::api::set_crash_reporting_enabled(is_enabled());
}

pub fn get_or_create_install_id() -> String {
    if let Some(existing) = kv::get(INSTALL_ID_KEY).map(|v| v.trim().to_string()) {
        if existing.chars().count() >= 8 {
            return existing;
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    kv::set(INSTALL_ID_KEY, id.clone());
    id
}

pub fn today_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// detectOs: the same names the web read from the user agent.
pub fn detect_os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => "unknown",
    }
}

/// detectArch: the CPU the app was built for. The web read this from the
/// WebView's user agent, which says "Intel Mac OS X" on both kinds of Mac, so
/// macOS used to report "unknown"; the native build knows its own target.
pub fn detect_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        "x86" => "x86",
        _ => "unknown",
    }
}

fn ping_body(install_id: &str, app_version: &str) -> serde_json::Value {
    serde_json::json!({
        "install_id": install_id,
        "app_version": app_version.chars().take(32).collect::<String>(),
        "os": detect_os(),
        "arch": detect_arch(),
    })
}

/// maybeTelemetryPing: at most one successful ping per UTC day when enabled.
pub fn maybe_ping() {
    if !is_enabled() {
        return;
    }
    let day = today_utc();
    if kv::get(LAST_PING_DAY_KEY).as_deref() == Some(day.as_str()) {
        return;
    }
    let body = ping_body(&get_or_create_install_id(), crate::APP_VERSION);
    azalea_core::host::async_runtime::spawn(async move {
        let Ok(client) = reqwest::Client::builder().build() else {
            return;
        };
        let sent = client
            .post(format!("{TELEMETRY_BASE_URL}/v1/ping"))
            .json(&body)
            .send()
            .await;
        // Offline or blocked: try again next launch.
        if sent.is_ok_and(|res| res.status().is_success()) {
            kv::set(LAST_PING_DAY_KEY, day);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_body_matches_the_web() {
        let body = ping_body("abc", &"9".repeat(40));
        let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["install_id", "app_version", "os", "arch"]);
        assert_eq!(body["app_version"].as_str().unwrap().len(), 32);
        assert_eq!(today_utc().len(), 10);
    }

    #[test]
    fn arch_is_known_on_release_targets() {
        if matches!(std::env::consts::ARCH, "aarch64" | "x86_64") {
            assert_ne!(detect_arch(), "unknown");
        }
    }
}
