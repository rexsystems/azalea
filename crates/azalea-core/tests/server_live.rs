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
use azalea_core::sessions::minecraft::{self, Answer, Done, Terminal, What, Wire};
use azalea_core::sessions::monitor::{self, Monitor, Stopped};
use azalea_core::sessions::sftp_ops;
use common::App;

type Boxed<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>>;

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

    /// Boxed: a long test holds many of these.
    fn sh<'a>(&'a self, sid: &'a str, command: &'a str) -> Boxed<'a, String> {
        Box::pin(async move {
            let (status, out, err) = sftp_ops::exec(&self.app.manager, sid, command)
                .await
                .unwrap();
            assert_eq!(status, 0, "{command}: {err}");
            out.trim().to_string()
        })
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

/// tests/minecraft/Server.java stands in for the game: a folder with it as
/// paper.jar.
fn make_game() -> std::path::PathBuf {
    let made = std::env::temp_dir().join(format!("azmc-{}", uuid::Uuid::new_v4().simple()));
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/minecraft/Server.java");
    let here = |program: &str, args: &[&str]| {
        let done = std::process::Command::new(program)
            .current_dir(&made)
            .args(args)
            .status();
        assert!(done.expect(program).success(), "{program}");
    };
    std::fs::create_dir(&made).unwrap();
    here("javac", &["--release", "17", "-d", ".", source]);
    here("jar", &["cfe", "paper.jar", "Server", "."]);
    here("chmod", &["-R", "a+rX", "."]);
    made
}

#[tokio::test(flavor = "multi_thread")]
async fn looks_after_a_minecraft_server() {
    let Some(w) = World::new().await else { return };
    let (m, sid) = (&w.app.manager, w.sid.as_str());
    let made = make_game();

    let home = w.sh(sid, "echo $HOME").await;
    let (port, console) = (
        20_000 + (std::process::id() % 1000) as u16,
        21_000 + (std::process::id() % 1000) as u16,
    );
    let folder = format!("{home}/my servers/smp{port}");
    let in_it = |script: &str| format!("cd '{folder}' && {{ {script}; }}");
    w.sh(
        sid,
        &format!("rm -rf '{home}/my servers'; mkdir -p '{folder}'"),
    )
    .await;
    // Starts it again whenever it ends, like many do.
    let script = "#!/bin/sh\nwhile true; do java -Xmx256M -jar paper.jar nogui; sleep 1; done\n";
    let set_up = format!(
        "cp {}/paper.jar .; printf '{script}' > start.sh; printf 'server-port={port}\nrcon.port={console}\nmotd=Hi all' > server.properties",
        made.display()
    );
    w.sh(sid, &in_it(&set_up)).await;
    let folder = folder.as_str();
    let find = |sid: &str| {
        let sid = sid.to_string();
        Box::pin(async move {
            let found = minecraft::find(m, &sid).await.unwrap();
            found.servers.into_iter().find(|s| s.folder == folder)
        })
    };
    let find = &find;
    let wait = |up: bool| {
        Box::pin(async move {
            for _ in 0..60 {
                let server = find(sid).await.unwrap();
                let look = minecraft::look(m, sid, &server, &Wire::default(), None).await;
                if look.status.is_some() == up && server.running.is_some() == up {
                    return (server, look);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            panic!("up: {up}");
        })
    };

    let server = find(sid).await.unwrap();
    assert_eq!((server.name(), server.eula), (format!("smp{port}"), false));
    assert!(server.running.is_none() && server.keeper.is_none());
    // Nobody accepted the terms: it says so and ends, and the script goes on.
    w.sh(sid, &in_it("echo eula=true > eula.txt")).await;
    let started = minecraft::start(m, sid, &server, None).await.unwrap();
    assert_eq!(started, Done::Yes);
    let (server, look) = wait(true).await;
    let running = server.running.clone().unwrap();
    assert_eq!(
        running.terminal,
        Some(Terminal::Tmux(format!("mc-smp{port}:0.0")))
    );
    assert_eq!(running.most_memory(), Some(256 << 20));
    assert!(!running.scripts.is_empty());
    let status = look.status.unwrap();
    assert_eq!(
        (status.version.as_str(), status.motd.as_str()),
        ("Paper 26.4.1", "Hi all")
    );
    assert_eq!((status.online, status.sample.len()), (2, 2));
    assert!(look.usage.unwrap().memory > 1 << 20 && look.players.is_none());

    // Without the remote console commands go into its terminal.
    let wire = Wire::default();
    let typed = wire.run(m, sid, &server, "/say it's $HOME & \\ fine").await;
    assert_eq!(typed.unwrap(), Answer::Typed);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let log = w.sh(sid, &in_it("cat logs/latest.log")).await;
    assert!(log.contains("[Rcon] it's $HOME & \\ fine"), "{log}");
    let pack = |sid: &str, server: &minecraft::Server, what: What| {
        let (sid, server, wire) = (sid.to_string(), server.clone(), wire.clone());
        Box::pin(async move {
            let never = std::future::pending();
            let done = minecraft::back_up(m, &sid, &server, &wire, what, |_| {}, never).await;
            assert_eq!(done.unwrap(), Done::Yes);
            minecraft::backups(m, &sid, &server.folder).await.unwrap()
        })
    };
    let backups = pack(sid, &server, What::World).await;
    assert_eq!(backups.len(), 1);
    let inside = in_it(&format!(
        "cat saving; echo; tar -tzf backups/{} | sort -u",
        backups[0].name
    ));
    let inside = w.sh(sid, &inside).await;
    assert!(inside.starts_with("true\n"), "saving is on again");
    assert!(inside.contains("world/level.dat") && inside.contains("world_nether/region/"));

    // Nothing is left of one that was given up.
    let soon = tokio::time::sleep(Duration::from_millis(400));
    let _ = minecraft::back_up(m, sid, &server, &wire, What::World, |_| {}, soon).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let left = in_it("ls backups | wc -l; cat saving");
    assert_eq!(w.sh(sid, &left).await, "1\ntrue");

    // Stopped is stopped, whatever its script thinks.
    assert_eq!(minecraft::stop(m, sid, &server).await.unwrap(), Done::Yes);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(find(sid).await.unwrap().running.is_none());
    let log = w.sh(sid, &in_it("cat logs/latest.log")).await;
    assert!(log.contains("Saving worlds"), "{log}");

    // Somebody else's way to keep it: in a screen, in its second window.
    let screen = format!("screen -dmS {port} sh -c 'sleep 600'; sleep 0.5; screen -S {port} -X screen java -jar paper.jar nogui");
    w.sh(sid, &in_it(&screen)).await;
    let (server, _) = wait(true).await;
    let terminal = server.running.as_ref().unwrap().terminal.clone();
    assert!(matches!(terminal, Some(Terminal::Screen(_, window)) if window == "1"));
    let typed = "say 2^3 \\ $HOME";
    wire.run(m, sid, &server, typed).await.unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    let log = w.sh(sid, &in_it("cat logs/latest.log")).await;
    assert!(log.contains("[Rcon] 2^3 \\ $HOME"), "{log}");
    assert_eq!(minecraft::stop(m, sid, &server).await.unwrap(), Done::Yes);
    w.sh(sid, &format!("screen -S {port} -X quit")).await;

    let on = minecraft::turn_on_console(m, sid, folder).await.unwrap();
    assert_eq!(on, Done::Yes);
    let server = find(sid).await.unwrap();
    assert_eq!(server.settings.rcon.as_ref().unwrap().0, console);
    minecraft::start(m, sid, &server, None).await.unwrap();
    let (server, look) = wait(true).await;
    assert_eq!(look.trouble, None);
    assert_eq!(look.players.unwrap(), ["Ana", ".Bob_1"]);
    let pace = look.pace.unwrap();
    assert_eq!((pace.tps, pace.ms), (19.87, Some(12.5)));
    let said = |command: &'static str| {
        let (server, wire) = (server.clone(), wire.clone());
        Box::pin(async move {
            match wire.run(m, sid, &server, command).await.unwrap() {
                Answer::Said(text) => text,
                Answer::Typed => panic!("{command} was typed"),
            }
        })
    };
    assert_eq!(said("help").await.matches("/thing").count(), 300);
    assert_eq!(said("kick .Bob_1 bye").await, "Kicked .Bob_1: bye");
    for command in [
        "op Ana",
        "ban Max too loud",
        "whitelist add Ana",
        "whitelist on",
    ] {
        said(command).await;
    }
    let lists = minecraft::lists(m, sid, folder).await.unwrap();
    assert_eq!(
        (lists.ops.as_slice(), lists.only_allowed),
        (["Ana".to_string()].as_slice(), true)
    );
    assert_eq!(lists.banned, [("Max".to_string(), "too loud".to_string())]);
    let look = Box::pin(minecraft::look(m, sid, &server, &wire, None)).await;
    assert_eq!(look.players.unwrap(), ["Ana"]);
    // One console for all of that.
    let consoles = in_it("grep -c 'RCON Client .* started' logs/latest.log");
    assert_eq!(
        w.sh(sid, &consoles).await,
        "2",
        "this one and the one of `wait`"
    );

    // Root does the same, and what it makes belongs to the user.
    let theirs = find(&w.root).await.unwrap();
    assert_eq!(theirs.running.as_ref().unwrap().terminal, running.terminal);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let backups = pack(&w.root, &theirs, What::All).await;
    assert_eq!(backups.len(), 2);
    let owner = in_it(&format!("stat -c %U backups/{}", backups[0].name));
    assert_eq!(w.sh(sid, &owner).await, w.sh(sid, "id -un").await);
    assert_eq!(
        minecraft::stop(m, &w.root, &theirs).await.unwrap(),
        Done::Yes
    );
    let (server, _) = wait(false).await;
    minecraft::start(m, &w.root, &server, None).await.unwrap();
    let (server, _) = wait(true).await;
    // The wire was cut and mends itself.
    let list = wire.run(m, sid, &server, "list").await.unwrap();
    assert!(matches!(list, Answer::Said(text) if text.contains("Ana")));
    // A window lets go of an open one, and that isn't in the runtime.
    let other = Wire::default();
    other.run(m, sid, &server, "list").await.unwrap();
    let window = std::thread::spawn(move || drop(other));
    window.join().unwrap();
    minecraft::stop(m, sid, &server).await.unwrap();

    // The oldest backup comes back, and what was there stays aside.
    w.sh(
        sid,
        &in_it("echo new > world/level.dat; rm -r world_nether; mkdir other"),
    )
    .await;
    let oldest = backups.last().unwrap();
    let back = minecraft::restore(m, sid, folder, oldest).await.unwrap();
    assert_eq!(back, Done::Yes);
    let now = in_it(
        "cat world/level.dat world_nether/level.dat backups/before-*/world/level.dat; ls -d other",
    );
    assert_eq!(
        w.sh(sid, &now).await,
        "level worldlevel world_nethernew\nother"
    );
    minecraft::delete_backup(m, sid, oldest).await.unwrap();
    assert_eq!(minecraft::backups(m, sid, folder).await.unwrap().len(), 1);

    // One of root's can't be seen into.
    let theirs = format!("mkdir -p /root/azmc && cd /root/azmc && cp {}/paper.jar . && echo eula=true > eula.txt && printf 'server-port={}\n' > server.properties && {{ java -jar paper.jar nogui >/dev/null 2>&1 </dev/null & echo $!; }}", made.display(), port + 2000);
    let pid = w.sh(&w.root, &theirs).await;
    let hidden = minecraft::find(m, sid).await.unwrap().hidden;
    assert_eq!(hidden.as_deref(), Some("root"));
    let found = minecraft::find(m, &w.root).await.unwrap();
    let theirs = found.servers.iter().find(|s| s.folder == "/root/azmc");
    assert!(theirs.unwrap().running.is_some());
    w.sh(&w.root, &format!("kill {pid}; sleep 1; rm -r /root/azmc"))
        .await;
    w.sh(sid, &format!("rm -r '{home}/my servers'")).await;
    let _ = std::fs::remove_dir_all(&made);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_minecraft_server_in_a_container() {
    let Some(w) = World::new().await else { return };
    let (m, sid) = (&w.app.manager, w.sid.as_str());
    let docker = sftp_ops::exec(m, sid, "docker ps").await.unwrap().0 == 0;
    if !docker {
        eprintln!("no docker here for this user");
        return;
    }
    let image = std::env::var("AZALEA_JAVA_IMAGE");
    let image = image.unwrap_or_else(|_| "eclipse-temurin:21-jre".into());
    let made = make_game();
    let name = format!("azmc-{}", std::process::id());
    let set_up = format!(
        "d=$HOME/{name}; mkdir $d; cp {}/paper.jar $d/; echo eula=true > $d/eula.txt; printf 'server-ip=0.0.0.0\nenable-rcon=true\nrcon.password=a b' > $d/server.properties; docker run -d --init --name {name} -u $(id -u) -v $d:/data -w /data -e PATH=/opt/java/openjdk/bin:/usr/lib/jvm/java-21-openjdk-amd64/bin:/bin {image} java -jar paper.jar nogui >&2; echo $d",
        made.display()
    );
    let folder = w.sh(sid, &set_up).await;
    let find = || async {
        let found = minecraft::find(m, sid).await.unwrap();
        found
            .servers
            .into_iter()
            .find(|s| s.folder == folder)
            .unwrap()
    };
    let wire = Wire::default();
    let mut look = Default::default();
    for _ in 0..40 {
        look = minecraft::look(m, sid, &find().await, &wire, None).await;
        if look.players.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let server = find().await;
    eprintln!("{server:?} {look:?}");
    assert_eq!(server.name(), name);
    assert_eq!(look.players.unwrap(), ["Ana", ".Bob_1"]);
    assert!(server.address != "127.0.0.1" && look.usage.is_some());
    let running = server.running.as_ref().unwrap();
    assert!(
        running.command.starts_with("java -jar"),
        "the game, not what started it"
    );
    assert_eq!(minecraft::stop(m, sid, &server).await.unwrap(), Done::Yes);
    let server = find().await;
    assert!(server.running.is_none() && server.keeper.is_some());
    assert_eq!(
        minecraft::start(m, sid, &server, None).await.unwrap(),
        Done::Yes
    );
    assert!(find().await.running.is_some());
    w.sh(sid, &format!("docker rm -f {name}; rm -r {folder}"))
        .await;
    let _ = std::fs::remove_dir_all(&made);
}
