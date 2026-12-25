//! Runs the server panel's engine against a real sshd. Off unless
//! AZALEA_FILES_TEST=host:port:user:password is set (CI doesn't have one).
//! The user needs sudo with that password.

mod common;

use std::time::Duration;

use azalea_core::models::HostOptions;
use azalea_core::sessions::checkup;
use azalea_core::sessions::files::{self, RootAccess};
use azalea_core::sessions::listening;
use azalea_core::sessions::logs::{self, Event, Level, Source};
use azalea_core::sessions::monitor::{self, Monitor, Stopped};
use azalea_core::sessions::sftp_ops;
use common::App;

struct World {
    app: App,
    sid: String,
    root: String,
}

impl World {
    async fn new() -> Option<Self> {
        let Ok(spec) = std::env::var("AZALEA_FILES_TEST") else {
            eprintln!("AZALEA_FILES_TEST not set; skipping");
            return None;
        };
        let parts: Vec<&str> = spec.splitn(4, ':').collect();
        let app = App::new();
        let port = parts[1].parse().unwrap();
        let host = app.host_for(parts[2], port, parts[3], HostOptions::default());
        files::open(&app.app, &app.db, &app.manager, &host.id)
            .await
            .unwrap();
        let root = files::unlock_root(&app.manager, &host.id, None).await;
        assert_eq!(root.unwrap(), RootAccess::Granted);
        Some(Self {
            sid: files::session_id(&host.id, false),
            root: files::session_id(&host.id, true),
            app,
        })
    }

    async fn sh(&self, sid: &str, command: &str) -> String {
        let (status, out, err) = sftp_ops::exec(&self.app.manager, sid, command)
            .await
            .unwrap();
        assert_eq!(status, 0, "{command}: {err}");
        out.trim().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sees_what_runs_and_stops_it() {
    let Some(w) = World::new().await else { return };
    let m = &w.app.manager;
    // Something busy, of the user's and of root's.
    let busy = "cp /bin/sh /tmp/azbusy-$$; (exec /tmp/azbusy-$$ -c 'while :; do :; done') >/dev/null 2>&1 & echo $! /tmp/azbusy-$$";
    let mine = w.sh(&w.sid, busy).await;
    let (pid, path) = mine.split_once(' ').unwrap();
    let pid: u32 = pid.parse().unwrap();

    let (monitor, first) = monitor::look(m, &w.sid, Monitor::default()).await;
    let first = first.unwrap();
    assert!(first.cpu.is_none() && first.memory.is_some() && !first.disks.is_empty());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (monitor, next) = monitor::look(m, &w.sid, monitor).await;
    let next = next.unwrap();
    let find = |r: &monitor::Reading| {
        let all = r.apps.iter().flat_map(|a| a.processes.clone());
        all.into_iter().find(|p| p.pid == pid)
    };
    let seen = find(&next).unwrap();
    let whole = 100. / next.cores as f32;
    assert!((whole * 0.6..whole * 1.3).contains(&seen.cpu), "{seen:?}");
    assert_eq!(seen.user, w.sh(&w.sid, "id -un").await);
    assert!(next.cpu.unwrap() >= seen.cpu * 0.9);

    // Not one that only has the same number.
    let other = monitor::stop(m, &w.sid, &[(pid, seen.start + 1)], false).await;
    assert_eq!(other.unwrap(), Stopped::Gone);
    let same = [(pid, seen.start)];
    let asked = monitor::stop(m, &w.sid, &same, false).await;
    assert_eq!(asked.unwrap(), Stopped::Asked);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, after) = monitor::look(m, &w.sid, monitor).await;
    assert!(find(&after.unwrap()).is_none());

    // One of root's takes root.
    let theirs =
        "sleep 300 >/dev/null 2>&1 & p=$!; set -- $(sed 's/^.*) //' /proc/$p/stat); echo $p ${20}";
    let theirs = w.sh(&w.root, theirs).await;
    let (pid, start) = theirs.split_once(' ').unwrap();
    let same = [(pid.parse().unwrap(), start.parse().unwrap())];
    let no = monitor::stop(m, &w.sid, &same, false).await.unwrap();
    assert_eq!(no, Stopped::NotAllowed);
    let yes = monitor::stop(m, &w.root, &same, true).await.unwrap();
    assert_eq!(yes, Stopped::Asked);
    w.sh(&w.sid, &format!("rm -f {path}")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_a_log_until_nobody_looks() {
    let Some(w) = World::new().await else { return };
    let path = format!("/tmp/azlog-{}.log", uuid::Uuid::new_v4().simple());
    w.sh(&w.sid, &format!("printf 'one\\ntwo\\n' > {path}"))
        .await;
    let watch = |sid: &str| {
        let (events, seen) = tokio::sync::mpsc::unbounded_channel();
        let (m, sid) = (w.app.manager.clone(), sid.to_string());
        let source = Source::File(path.clone());
        tokio::spawn(async move { logs::follow(&m, &sid, &source, 1, events).await });
        seen
    };
    let mut seen = watch(&w.sid);
    let next = |event: Option<Event>| match event {
        Some(Event::Lines(lines)) => lines,
        other => panic!("{other:?}"),
    };
    assert_eq!(next(seen.recv().await)[0].text, "two", "the last one first");
    w.sh(&w.sid, &format!("echo 'ERROR it broke' >> {path}"))
        .await;
    let line = next(seen.recv().await).remove(0);
    assert_eq!(
        (line.level, line.text.as_str()),
        (Level::Error, "ERROR it broke")
    );

    // Closed on this side, it ends on the server.
    let tails = format!("pgrep -fc '^tail .*{path}' || true");
    assert_eq!(w.sh(&w.sid, &tails).await, "1");
    drop(seen);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.sh(&w.sid, &tails).await, "0");

    // What only root may read says so, and root can.
    w.sh(&w.root, &format!("chown root {path}; chmod 600 {path}"))
        .await;
    assert_eq!(watch(&w.sid).recv().await, Some(Event::NeedsRoot));
    let mut seen = watch(&w.root);
    assert_eq!(next(seen.recv().await)[0].text, "ERROR it broke");
    drop(seen);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.sh(&w.root, &tails).await, "0");
    w.sh(&w.root, &format!("rm {path}")).await;
    assert!(matches!(
        watch(&w.sid).recv().await,
        Some(Event::Ended(why)) if why.contains("no such file")
    ));

    let sources = logs::sources(&w.app.manager, &w.root).await;
    assert!(sources.files.iter().any(|f| f.starts_with("/var/log/")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkup_finds_something_to_say() {
    let Some(w) = World::new().await else { return };
    let m = &w.app.manager;
    let found = checkup::check(m, &w.root, |_| async { None })
        .await
        .unwrap();
    for f in &found {
        eprintln!("{:?} {} | {} | {:?}", f.level, f.title, f.detail, f.help);
    }
    assert!(found.iter().any(|f| f.title.contains("isk")));
    let heaps = checkup::space(m, &w.root, "/var").await.unwrap();
    assert!(!heaps.is_empty() && heaps.iter().all(|h| h.size > 0));
    eprintln!("{heaps:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_on_the_server_opens_here() {
    let Some(w) = World::new().await else { return };
    let m = &w.app.manager;
    let port = 18_000 + (std::process::id() % 1000) as u16;
    let serve = format!(
        "d=$(mktemp -d); echo '<title>Shop &amp; more</title>' > $d/index.html; cd $d; python3 -m http.server {port} --bind 127.0.0.1 >/dev/null 2>&1 & echo $!; sleep 1"
    );
    let pid = w.sh(&w.sid, &serve).await;
    let found = listening::list(m, &w.sid).await.unwrap();
    let page = found.ports.iter().find(|p| p.port == port).unwrap();
    assert!(!page.public && !found.no_tunnels);
    assert_eq!(page.program.as_deref(), Some("python3"));
    let web = page.web.as_ref().unwrap();
    assert_eq!(
        (web.title.as_deref(), web.https),
        (Some("Shop & more"), false)
    );
    let ssh = found
        .ports
        .iter()
        .find(|p| p.usual.is_none() && p.web.is_none());
    assert!(ssh.is_some(), "an sshd on an odd port isn't a page");

    // Taken here, since the "server" is this machine: another one is used.
    let tunnel = listening::tunnel(m, &w.sid, &page.address, port).await;
    let tunnel = tunnel.unwrap();
    assert_ne!(tunnel.local_port, port);
    for host in ["127.0.0.1", "::1"] {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok(mut here) = tokio::net::TcpStream::connect((host, tunnel.local_port)).await else {
            assert_eq!(host, "::1", "not every machine has IPv6");
            continue;
        };
        here.write_all(b"GET / HTTP/1.0\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        here.read_to_string(&mut answer).await.unwrap();
        assert!(answer.contains("Shop &amp; more"), "{answer}");
    }
    let local = tunnel.local_port;
    drop(tunnel);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", local))
        .await
        .is_err());
    w.sh(&w.sid, &format!("kill {pid}")).await;
}
