//! Anonymous usage statistics (Umami, self-hosted): that the app was opened,
//! its version and platform, and which pages are used. Page names only: no
//! hosts, addresses, searches or IDs. Off unless the user turned on "Share
//! anonymous usage & crash reports".
//!
//! Umami tells visitors apart by a hash of the IP address and user agent that
//! changes over time, so nothing that identifies the install is sent.

use std::sync::{Mutex, OnceLock};

use crate::{kv, pages::NavPage, telemetry};

const HOST: &str = "https://stats.694206767.xyz";
/// Umami website "Azalea App".
const WEBSITE_ID: &str = "a5f00fb5-30d0-4b25-a6b7-0242d80e8443";
const HOSTNAME: &str = "app.azalea.rexsystems.me";
const LAST_OPEN_DAY_KEY: &str = "azalea-analytics-last-open-day";

/// Development builds would count as users.
fn enabled() -> bool {
    !cfg!(debug_assertions) && telemetry::is_enabled() && telemetry::pages_allowed()
}

/// Umami reads the platform from the user agent and drops anything that looks
/// like a bot, so this is a regular browser's.
fn user_agent() -> &'static str {
    match std::env::consts::OS {
        "windows" => {
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
        }
        "macos" => {
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15"
        }
        _ => {
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
        }
    }
}

fn page_name(page: NavPage) -> &'static str {
    match page {
        NavPage::Home => "home",
        NavPage::Hosts => "hosts",
        NavPage::Files => "files",
        NavPage::Keys => "keys",
        NavPage::Snippets => "snippets",
        NavPage::Logs => "logs",
        NavPage::Settings => "settings",
    }
}

fn view_body(path: &str, title: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "event",
        "payload": {
            "website": WEBSITE_ID,
            "hostname": HOSTNAME,
            "url": path,
            "title": title,
        },
    })
}

fn open_body() -> serde_json::Value {
    let mut body = view_body("/", "Azalea");
    body["payload"]["name"] = "app-open".into();
    body["payload"]["data"] = serde_json::json!({
        "version": crate::APP_VERSION,
        "os": telemetry::detect_os(),
        "arch": telemetry::detect_arch(),
    });
    body
}

async fn send(body: serde_json::Value) -> bool {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default()
    });
    client
        .post(format!("{HOST}/api/send"))
        .header(reqwest::header::USER_AGENT, user_agent())
        .json(&body)
        .send()
        .await
        .is_ok_and(|res| res.status().is_success())
}

/// Once per UTC day, like the install ping.
pub fn app_opened() {
    if !enabled() {
        return;
    }
    let day = telemetry::today_utc();
    if kv::get(LAST_OPEN_DAY_KEY).as_deref() == Some(day.as_str()) {
        return;
    }
    azalea_core::host::async_runtime::spawn(async move {
        if send(open_body()).await {
            kv::set(LAST_OPEN_DAY_KEY, day);
        }
    });
}

/// A page was opened.
pub fn page_viewed(page: NavPage) {
    static LAST: Mutex<Option<NavPage>> = Mutex::new(None);
    if !enabled() {
        return;
    }
    if let Ok(mut last) = LAST.lock() {
        if last.replace(page) == Some(page) {
            return;
        }
    }
    let name = page_name(page);
    azalea_core::host::async_runtime::spawn(async move {
        send(view_body(&format!("/{name}"), name)).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_version_and_platform_are_sent() {
        let body = open_body();
        let mut payload: Vec<_> = body["payload"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        payload.sort();
        assert_eq!(
            payload,
            ["data", "hostname", "name", "title", "url", "website"]
        );
        let mut data: Vec<_> = body["payload"]["data"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        data.sort();
        assert_eq!(data, ["arch", "os", "version"]);
    }

    #[test]
    fn nothing_is_sent_from_development_builds() {
        assert!(!enabled());
    }
}
