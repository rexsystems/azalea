//! Connecting against servers that misbehave the way real ones do: they hang
//! up, stay silent, run out of patience, or let you in and close the door.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use azalea_core::host::{AppHandle, HostBackend};
use azalea_core::models::{Host, HostOptions};
use azalea_core::sessions::manager::{init_session_manager, resolve_host_key_prompt};
use azalea_core::sessions::SharedSshSessionManager;
use azalea_core::store::{db::Database, SharedDatabase};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::{TcpListener, TcpStream};

// ---------- a server with moods ----------

/// What the server does with one incoming connection.
#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Normal,
    /// Closes the connection before saying anything (MaxStartups).
    Drop,
    /// Takes the connection and never speaks.
    Silent,
}

#[derive(Clone)]
struct Rules {
    password: &'static str,
    max_tries: usize,
    /// Prints this and ends the shell at once.
    nologin: Option<&'static str>,
}

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    size: parking_lot::Mutex<Option<(u32, u32)>>,
    typed: parking_lot::Mutex<Vec<u8>>,
    users: parking_lot::Mutex<Vec<String>>,
}

struct Server {
    rules: Rules,
    seen: Arc<Seen>,
}

impl russh::server::Handler for Server {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, russh::Error> {
        self.seen.users.lock().push(user.to_string());
        Ok(if password == self.rules.password {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), russh::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        cols: u32,
        rows: u32,
        _px_w: u32,
        _px_h: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        *self.seen.size.lock() = Some((cols, rows));
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        session.channel_success(channel)?;
        if let Some(words) = self.rules.nologin {
            session.data(channel, format!("{words}\r\n").into_bytes())?;
            session.exit_status_request(channel, 1)?;
            session.eof(channel)?;
            session.close(channel)?;
        } else {
            session.data(channel, b"$ ".to_vec())?;
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        self.seen.typed.lock().extend_from_slice(data);
        if data == b"exit\r" {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }
}

/// Starts a server. Connections go through `moods` in order, then all normal.
async fn serve(rules: Rules, moods: &[Mood]) -> (u16, Arc<Seen>) {
    let key = russh::keys::PrivateKey::random(
        &mut russh::keys::key::safe_rng(),
        russh::keys::Algorithm::Ed25519,
    )
    .unwrap();
    let config = Arc::new(russh::server::Config {
        keys: vec![key],
        max_auth_attempts: rules.max_tries,
        auth_rejection_time: Duration::from_millis(10),
        methods: MethodSet::from(&[MethodKind::PublicKey, MethodKind::Password][..]),
        ..Default::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Seen::default());
    let mut moods: VecDeque<Mood> = moods.iter().copied().collect();
    let shared = seen.clone();
    tokio::spawn(async move {
        let mut silent: Vec<TcpStream> = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            shared.connections.fetch_add(1, Ordering::SeqCst);
            match moods.pop_front().unwrap_or(Mood::Normal) {
                Mood::Drop => drop(socket),
                Mood::Silent => silent.push(socket),
                Mood::Normal => {
                    let server = Server {
                        rules: rules.clone(),
                        seen: shared.clone(),
                    };
                    let config = config.clone();
                    tokio::spawn(async move {
                        if let Ok(session) = russh::server::run_stream(config, socket, server).await
                        {
                            let _ = session.await;
                        }
                    });
                }
            }
        }
    });
    (port, seen)
}

const RULES: Rules = Rules {
    password: "right",
    max_tries: 6,
    nologin: None,
};

// ---------- the app around it ----------

type Events = Arc<parking_lot::Mutex<Vec<(String, serde_json::Value)>>>;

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

struct App {
    app: AppHandle,
    db: SharedDatabase,
    manager: SharedSshSessionManager,
    events: Events,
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
    fn new() -> Self {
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

    fn host(&self, port: u16, password: &str, options: HostOptions) -> Host {
        let host = Host {
            id: uuid::Uuid::new_v4().to_string(),
            name: "web".into(),
            hostname: "127.0.0.1".into(),
            port: port.into(),
            username: "deploy".into(),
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

    async fn prepare(&self, host: &Host) -> String {
        let mut manager = self.manager.lock().await;
        manager.prepare(self.db.clone(), host.id.clone()).unwrap()
    }

    async fn start(&self, session: &str) {
        let (app, db, manager) = (self.app.clone(), self.db.clone(), self.manager.clone());
        let mut sessions = self.manager.lock().await;
        sessions
            .start(app, db, manager, session.to_string(), 120, 30)
            .await
            .unwrap();
    }

    async fn reconnect(&self, session: &str) {
        let (app, db, manager) = (self.app.clone(), self.db.clone(), self.manager.clone());
        let mut sessions = self.manager.lock().await;
        sessions
            .reconnect(app, db, manager, session.to_string(), 120, 30)
            .await
            .unwrap();
    }

    async fn open(&self, host: &Host) -> String {
        let session = self.prepare(host).await;
        self.start(&session).await;
        session
    }

    fn statuses(&self, session: &str) -> Vec<String> {
        let events = self.events.lock();
        events
            .iter()
            .filter(|(name, p)| name == "terminal-status" && p["session_id"] == session)
            .map(|(_, p)| p["status"].as_str().unwrap().to_string())
            .collect()
    }

    /// Waits until the session reports `status` for the `nth` time.
    async fn wait_nth(&self, session: &str, status: &str, nth: usize) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let events = self.events.lock();
                let mut hits = events.iter().filter(|(name, p)| {
                    name == "terminal-status" && p["session_id"] == session && p["status"] == status
                });
                if let Some((_, payload)) = hits.nth(nth - 1) {
                    return payload.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "no {status}: {:?}",
                self.events.lock()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait(&self, session: &str, status: &str) -> serde_json::Value {
        self.wait_nth(session, status, 1).await
    }
}

// ---------- the tests ----------

#[tokio::test]
async fn a_busy_server_is_tried_again() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[Mood::Drop, Mood::Drop]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    app.wait(&session, "connected").await;
    assert_eq!(app.statuses(&session), ["connecting", "connected"]);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_server_that_keeps_hanging_up_is_given_up_on() {
    let app = App::new();
    let (port, _) = serve(RULES, &[Mood::Drop; 20]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    let error = app.wait(&session, "error").await;
    let text = error["error"].as_str().unwrap();
    assert!(
        text.contains("closed the connection before sign-in"),
        "{text}"
    );
}

/// The server hangs up after one refusal, and counts the first question as
/// one. The key and the password still get their turns, on new connections.
#[tokio::test]
async fn the_password_gets_its_turn_after_the_key_used_up_the_tries() {
    let app = App::new();
    let rules = Rules {
        max_tries: 1,
        ..RULES
    };
    let (port, seen) = serve(rules, &[]).await;
    let mut host = app.host(port, "right", HostOptions::default());
    let key = azalea_core::keys::generate_key("laptop", Some("ed25519")).unwrap();
    app.db.lock().insert_key(&key).unwrap();
    host.key_id = Some(key.id.clone());
    host.auth_type = "key".into();
    app.db.lock().update_host(&host).unwrap();
    let session = app.open(&host).await;
    app.wait(&session, "connected").await;
    assert_eq!(app.statuses(&session), ["connecting", "connected"]);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 3);
    assert_eq!(seen.users.lock().len(), 1, "the password was sent once");
}

#[tokio::test]
async fn a_wrong_password_says_so_and_is_sent_once() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[]).await;
    let session = app
        .open(&app.host(port, "wrong", HostOptions::default()))
        .await;
    let error = app.wait(&session, "error").await;
    assert_eq!(
        error["error"],
        "web didn't accept the saved password for deploy."
    );
    assert_eq!(error["trouble"], "sign_in");
    assert_eq!(seen.users.lock().len(), 1);
}

/// Closing a tab that is still connecting ends the attempt at once, and
/// nothing of it is heard again.
#[tokio::test]
async fn closing_while_connecting_is_quiet() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[Mood::Silent]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    while seen.connections.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    app.manager.lock().await.disconnect(&session);
    app.events.lock().clear();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(app.events.lock().is_empty(), "{:?}", app.events.lock());
}

/// "Retry" while the first attempt hangs: only the new one counts.
#[tokio::test]
async fn a_replaced_attempt_does_not_disturb_the_new_one() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[Mood::Silent]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    while seen.connections.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    app.reconnect(&session).await;
    app.wait(&session, "connected").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.statuses(&session),
        ["connecting", "connecting", "connected"]
    );
}

/// A session that hangs must not hold up typing in the others.
#[tokio::test]
async fn one_stuck_session_leaves_the_others_alone() {
    let app = App::new();
    let (stuck_port, _) = serve(RULES, &[Mood::Silent; 4]).await;
    let (port, seen) = serve(RULES, &[]).await;
    let stuck = app
        .open(&app.host(stuck_port, "right", HostOptions::default()))
        .await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    app.wait(&session, "connected").await;
    let typing = async {
        for _ in 0..2000 {
            let mut manager = app.manager.lock().await;
            manager.write(&stuck, b"x".to_vec()).unwrap();
            manager.resize(&stuck, 90, 30, 0, 0).unwrap();
        }
        let manager = app.manager.lock().await;
        manager.write(&session, b"hello".to_vec()).unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), typing)
        .await
        .expect("typing got stuck");
    let deadline = Instant::now() + Duration::from_secs(5);
    while seen.typed.lock().as_slice() != b"hello" {
        assert!(Instant::now() < deadline, "{:?}", seen.typed.lock());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The terminal measures itself before it has a session, and keeps its size
/// over a reconnect.
#[tokio::test]
async fn the_server_gets_the_real_terminal_size() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[]).await;
    let session = app
        .prepare(&app.host(port, "right", HostOptions::default()))
        .await;
    let sized = app.manager.lock().await.resize(&session, 203, 51, 0, 0);
    sized.unwrap();
    app.start(&session).await;
    app.wait(&session, "connected").await;
    let size = |seen: &Seen| seen.size.lock().take();
    let deadline = Instant::now() + Duration::from_secs(5);
    let first = loop {
        if let Some(size) = size(&seen) {
            break size;
        }
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(first, (203, 51));
    app.reconnect(&session).await;
    app.wait_nth(&session, "connected", 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(size(&seen), Some((203, 51)));
}

#[tokio::test]
async fn a_login_without_a_shell_is_explained_once() {
    let app = App::new();
    let rules = Rules {
        nologin: Some("This account is currently not available."),
        ..RULES
    };
    let (port, _) = serve(rules, &[]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    let error = app.wait(&session, "error").await;
    assert_eq!(error["trouble"], "no_terminal");
    assert_eq!(
        error["error"],
        "web signed you in, then closed the terminal: \"This account is currently not available.\""
    );
}

#[tokio::test]
async fn typing_exit_ends_the_session_for_good() {
    let app = App::new();
    let (port, _) = serve(RULES, &[]).await;
    let session = app
        .open(&app.host(port, "right", HostOptions::default()))
        .await;
    app.wait(&session, "connected").await;
    let typed = app.manager.lock().await.write(&session, b"exit\r".to_vec());
    typed.unwrap();
    app.wait(&session, "exited").await;
    assert_eq!(
        app.statuses(&session),
        ["connecting", "connected", "exited"]
    );
}

/// The host may have been fixed since the session was opened.
#[tokio::test]
async fn reconnecting_uses_the_host_as_it_is_now() {
    let app = App::new();
    let (port, seen) = serve(RULES, &[]).await;
    let mut host = app.host(1, "right", HostOptions::default());
    let session = app.open(&host).await;
    let error = app.wait(&session, "error").await;
    assert_eq!(error["trouble"], "unreachable");
    host.port = port.into();
    host.username = "fixed".into();
    app.db.lock().update_host(&host).unwrap();
    app.reconnect(&session).await;
    app.wait(&session, "connected").await;
    assert_eq!(*seen.users.lock(), ["fixed"]);
}

#[test]
fn what_was_learned_about_a_server_goes_with_its_address() {
    let app = App::new();
    let mut host = app.host(22, "right", HostOptions::default());
    let db = app.db.lock();
    let fact = || db.host_fact(&host.id, "agent-key");
    db.set_host_fact(&host.id, "agent-key", "SHA256:a").unwrap();
    db.set_host_fact(&host.id, "agent-key", "SHA256:b").unwrap();
    assert_eq!(fact().as_deref(), Some("SHA256:b"));
    let mut renamed = host.clone();
    renamed.name = "other".into();
    db.update_host(&renamed).unwrap();
    assert_eq!(fact().as_deref(), Some("SHA256:b"));
    host.hostname = "10.0.0.9".into();
    db.update_host(&host).unwrap();
    assert_eq!(db.host_fact(&host.id, "agent-key"), None);
}
