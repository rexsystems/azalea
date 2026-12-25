//! The app around the tests: a database, sessions and a user who says yes.
#![allow(dead_code)]

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use azalea_core::host::{AppHandle, HostBackend};
use azalea_core::models::{Host, HostOptions};
use azalea_core::sessions::manager::{init_session_manager, resolve_host_key_prompt};
use azalea_core::sessions::SharedSshSessionManager;
use azalea_core::store::{db::Database, SharedDatabase};

pub type Events = Arc<parking_lot::Mutex<Vec<(String, serde_json::Value)>>>;

struct Recorder(Events);

impl HostBackend for Recorder {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        if event == "host-key-unknown" {
            let id = payload["session_id"].as_str().unwrap().to_string();
            // The way a user would: a moment later.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                assert!(resolve_host_key_prompt(&id, true));
            });
        }
        self.0.lock().push((event.to_string(), payload));
    }
    fn show_main_window(&self) {}
    fn exit(&self, _: i32) {}
    fn set_tray(&self, _: bool, _: &str) {}
}

pub struct App {
    pub app: AppHandle,
    pub db: SharedDatabase,
    pub manager: SharedSshSessionManager,
    pub events: Events,
}

/// Secrets go to encrypted files in a temporary folder, never to the keychain
/// of whoever runs the tests.
fn storage() {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        std::env::set_var("AZALEA_NO_KEYCHAIN", "1");
        let dir = tempfile::tempdir().unwrap();
        let app = AppHandle::with_data_dir("azalea-test", Some(dir.path().to_path_buf()));
        azalea_core::keys::keyring::init_storage(&app).unwrap();
        dir
    });
}

impl App {
    pub fn new() -> Self {
        storage();
        let path = std::env::temp_dir().join(format!("azalea-dial-{}.db", uuid::Uuid::new_v4()));
        let app = AppHandle::new("azalea-test");
        let events = Events::default();
        app.set_backend(Arc::new(Recorder(events.clone())));
        Self {
            app,
            db: Arc::new(parking_lot::Mutex::new(Database::open_path(path).unwrap())),
            manager: init_session_manager(),
            events,
        }
    }

    pub fn host(&self, port: u16, password: &str, options: HostOptions) -> Host {
        self.host_for("deploy", port, password, options)
    }

    pub fn host_for(&self, user: &str, port: u16, password: &str, options: HostOptions) -> Host {
        let host = Host {
            id: uuid::Uuid::new_v4().to_string(),
            name: "web".into(),
            hostname: "127.0.0.1".into(),
            port: port.into(),
            username: user.into(),
            auth_type: "password".into(),
            key_id: None,
            group_id: None,
            mac_address: None,
            os_id: Some("debian".into()),
            last_connected_at: None,
            created_at: 0,
            updated_at: 0,
            options,
        };
        azalea_core::keys::store_host_password(&host.id, password).unwrap();
        self.db.lock().insert_host(&host).unwrap();
        host
    }
}
