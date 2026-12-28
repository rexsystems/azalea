//! Counts how many people use Azalea: one anonymous ping a day to
//! stats.rexsystems.me with a random install ID (made on this device, not tied
//! to any account), the version, OS and CPU. No hosts, addresses, keys or
//! commands, and the IP address is not stored. Always on, unlike the optional
//! usage data in telemetry.rs and analytics.rs; development builds don't count.

use std::time::Duration;

use azalea_core::host::async_runtime;

use crate::{kv, telemetry};

const URL: &str = "https://stats.rexsystems.me/v1/ping";
const ID_KEY: &str = "azalea-usage-id";
const DAY_KEY: &str = "azalea-usage-day";
/// Azalea can stay open for days, so the day is checked again now and then.
const RECHECK: Duration = Duration::from_secs(3 * 60 * 60);

fn install_id() -> String {
    if let Some(id) = kv::get(ID_KEY) {
        if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return id;
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    kv::set(ID_KEY, id.clone());
    id
}

fn body(install_id: &str) -> serde_json::Value {
    serde_json::json!({
        "app": "azalea",
        "install_id": install_id,
        "version": crate::APP_VERSION,
        "os": telemetry::detect_os(),
        "arch": telemetry::detect_arch(),
        "platform": "desktop",
    })
}

async fn ping_once(client: &reqwest::Client) {
    let day = telemetry::today_utc();
    if kv::get(DAY_KEY).as_deref() == Some(day.as_str()) {
        return;
    }
    let sent = client.post(URL).json(&body(&install_id())).send().await;
    // Offline or blocked: try again at the next check.
    if sent.is_ok_and(|res| res.status().is_success()) {
        kv::set(DAY_KEY, day);
    }
}

/// Called once at start, after kv::init: pings today, then checks again
/// every few hours.
pub fn start() {
    if cfg!(debug_assertions) {
        return;
    }
    drop(async_runtime::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        loop {
            ping_once(&client).await;
            tokio::time::sleep(RECHECK).await;
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_counted_fields_are_sent() {
        let b = body("0123456789abcdef0123456789abcdef");
        let mut keys: Vec<_> = b.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["app", "arch", "install_id", "os", "platform", "version"]
        );
        assert_eq!(b["app"], "azalea");
    }
}
