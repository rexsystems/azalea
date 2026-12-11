//! lib/telemetry.ts: the opt-in flags for anonymous usage pings and crash
//! reports. The daily ping itself is not sent by the GPUI port yet.

use crate::kv;

const ENABLED_KEY: &str = "azalea-telemetry-enabled";
const ASKED_KEY: &str = "azalea-telemetry-asked";

pub fn asked() -> bool {
    kv::get(ASKED_KEY).as_deref() == Some("1")
}

pub fn set_asked() {
    kv::set(ASKED_KEY, "1");
}

pub fn is_enabled() -> bool {
    kv::get(ENABLED_KEY).as_deref() == Some("1")
}

pub fn set_enabled(enabled: bool) {
    kv::set(ENABLED_KEY, if enabled { "1" } else { "0" });
    set_asked();
    crate::api::set_crash_reporting_enabled(enabled);
}
