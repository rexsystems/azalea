//! Replacement for the web front end's `localStorage`.
//!
//! Keys and values are the same strings the React app stored, so settings
//! code ports over line for line. Everything lives in one JSON file in the
//! app data directory and is written on every change.

use std::{collections::BTreeMap, path::PathBuf, sync::OnceLock};

use parking_lot::Mutex;

struct Store {
    path: PathBuf,
    map: Mutex<BTreeMap<String, String>>,
}

static STORE: OnceLock<Store> = OnceLock::new();

pub fn init(data_dir: PathBuf) {
    let path = data_dir.join("ui-storage.json");
    let map = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, String>>(&bytes).ok())
        .unwrap_or_default();
    let _ = STORE.set(Store {
        path,
        map: Mutex::new(map),
    });
}

fn store() -> &'static Store {
    STORE.get_or_init(|| Store {
        path: std::env::temp_dir().join("azalea-ui-storage.json"),
        map: Mutex::new(BTreeMap::new()),
    })
}

/// The app data directory (where ui-storage.json lives).
pub fn data_dir() -> PathBuf {
    store()
        .path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

pub fn get(key: &str) -> Option<String> {
    store().map.lock().get(key).cloned()
}

pub fn set(key: &str, value: impl Into<String>) {
    let s = store();
    let mut map = s.map.lock();
    map.insert(key.to_string(), value.into());
    persist(&s.path, &map);
}

pub fn remove(key: &str) {
    let s = store();
    let mut map = s.map.lock();
    if map.remove(key).is_some() {
        persist(&s.path, &map);
    }
}

pub fn get_json<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    get(key).and_then(|raw| serde_json::from_str(&raw).ok())
}

pub fn set_json<T: serde::Serialize>(key: &str, value: &T) {
    if let Ok(raw) = serde_json::to_string(value) {
        set(key, raw);
    }
}

pub fn get_flag(key: &str) -> bool {
    get(key).as_deref() == Some("1")
}

pub fn set_flag(key: &str, enabled: bool) {
    set(key, if enabled { "1" } else { "0" });
}

fn persist(path: &PathBuf, map: &BTreeMap<String, String>) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec_pretty(map) {
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}
