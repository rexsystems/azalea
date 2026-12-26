//! Runs Files' engine against a real sshd. Off unless
//! AZALEA_FILES_TEST=host:port:user:password is set (CI doesn't have one).
//! The user needs sudo with that password.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use azalea_core::models::HostOptions;
use azalea_core::sessions::files::{self, RootAccess};
use azalea_core::sessions::remote_text::{self, Save, Saved};
use azalea_core::sessions::sftp_ops;
use azalea_core::sessions::transfer::{self, Conflict, Progress};
use common::App;
use tokio::net::{TcpListener, TcpStream};

/// A road to the server that can be cut.
struct Road {
    port: u16,
    cars: Arc<parking_lot::Mutex<Vec<tokio::task::AbortHandle>>>,
    /// Bytes per 10 ms, to have time to cut it.
    trips: Arc<std::sync::atomic::AtomicUsize>,
}

impl Road {
    async fn to(server: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cars = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let trips = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (all, count) = (cars.clone(), trips.clone());
        tokio::spawn(async move {
            while let Ok((mut here, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                let server = server.clone();
                let car = tokio::spawn(async move {
                    let mut there = TcpStream::connect(server).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
                });
                all.lock().push(car.abort_handle());
            }
        });
        Self { port, cars, trips }
    }

    fn cut(&self) {
        for car in self.cars.lock().drain(..) {
            car.abort();
        }
    }
}

struct World {
    app: App,
    road: Road,
    host: String,
    sid: String,
    root: String,
    local: tempfile::TempDir,
    remote: String,
    password: String,
}

static GO: AtomicBool = AtomicBool::new(false);

impl World {
    async fn new() -> Option<Self> {
        Self::at("AZALEA_FILES_TEST").await
    }

    /// The server a variable names, if it is set.
    async fn at(variable: &str) -> Option<Self> {
        let Ok(spec) = std::env::var(variable) else {
            eprintln!("{variable} not set; skipping");
            return None;
        };
        let parts: Vec<&str> = spec.splitn(4, ':').collect();
        let road = Road::to(format!("{}:{}", parts[0], parts[1])).await;
        let app = App::new();
        let host = app.host_for(parts[2], road.port, parts[3], HostOptions::default());
        files::open(&app.app, &app.db, &app.manager, &host.id)
            .await
            .unwrap();
        let sid = files::session_id(&host.id, false);
        let remote = format!("/tmp/azalea-files-{}", uuid::Uuid::new_v4().simple());
        sftp_ops::mkdir(&app.manager, &sid, &remote).await.unwrap();
        Some(Self {
            root: files::session_id(&host.id, true),
            host: host.id,
            app,
            road,
            sid,
            local: tempfile::tempdir().unwrap(),
            remote,
            password: parts[3].to_string(),
        })
    }

    async fn upload(&self, local: &Path, remote: &str, conflict: Conflict) -> Progress {
        let mut last = Progress::default();
        let sent = transfer::upload(
            &self.app.manager,
            &self.sid,
            local,
            remote,
            conflict,
            &GO,
            |p| last = p.clone(),
        )
        .await
        .unwrap();
        assert_eq!(sent, last.done);
        last
    }

    async fn download(&self, remote: &str, local: &Path, conflict: Conflict) -> Progress {
        let mut last = Progress::default();
        transfer::download(
            &self.app.manager,
            &self.sid,
            remote,
            local,
            conflict,
            &GO,
            |p| last = p.clone(),
        )
        .await
        .unwrap();
        last
    }

    async fn sh(&self, sid: &str, command: &str) -> String {
        let (status, out, err) = sftp_ops::exec(&self.app.manager, sid, command)
            .await
            .unwrap();
        assert_eq!(status, 0, "{command}: {err}");
        out.trim().to_string()
    }

    async fn save(&self, sid: &str, path: &str, text: &str) -> Saved {
        let save = Save {
            path,
            text,
            format: Default::default(),
            expected: None,
            despite_mistakes: false,
        };
        remote_text::save(&self.app.manager, sid, save)
            .await
            .unwrap()
    }
}

fn bytes(len: u32) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// sshd isn't set up for SFTP, but the program for it is there.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_was_not_set_up_for_files() {
    let started = std::time::Instant::now();
    let Some(w) = World::at("AZALEA_NO_SFTP_TEST").await else {
        return;
    };
    let took = started.elapsed();
    assert!(took < Duration::from_secs(10), "it waited {took:?}");
    std::fs::write(w.local.path().join("a.txt"), b"hello").unwrap();
    let there = format!("{}/a.txt", w.remote);
    w.upload(&w.local.path().join("a.txt"), &there, Conflict::Overwrite)
        .await;
    assert_eq!(w.sh(&w.sid, &format!("cat {there}")).await, "hello");
    sftp_ops::remove(&w.app.manager, &w.sid, &w.remote, &GO)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_there_and_back() {
    let Some(w) = World::new().await else { return };
    let src = w.local.path().join("src");
    std::fs::create_dir_all(src.join("sub/deeper")).unwrap();
    std::fs::create_dir_all(src.join("empty")).unwrap();
    let big = bytes(3_000_000);
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("sub/a.txt"), b"hello").unwrap();
    std::fs::write(src.join("sub/deeper/b.txt"), b"world").unwrap();
    for i in 0..200 {
        std::fs::write(src.join(format!("sub/{i}.txt")), format!("{i}")).unwrap();
    }
    let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let a = std::fs::File::options()
        .write(true)
        .open(src.join("sub/a.txt"))
        .unwrap();
    a.set_modified(old).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(src.join("sub/deeper/b.txt"), run).unwrap();
    }

    let there = format!("{}/copy", w.remote);
    let last = w.upload(&src, &there, Conflict::Overwrite).await;
    assert_eq!((last.files_done, last.files_total), (203, 203));
    assert_eq!(last.done, last.total);
    let tree = sftp_ops::walk(&w.app.manager, &w.sid, &there)
        .await
        .unwrap();
    assert_eq!(tree.len(), 206);
    let a = tree.iter().find(|t| t.0 == "sub/a.txt").unwrap();
    assert_eq!(a.3, Some(1_600_000_000), "upload keeps the time");
    let mode = w
        .sh(&w.sid, &format!("stat -c %a {there}/sub/deeper/b.txt"))
        .await;
    assert_eq!(mode, "755", "a script stays a script");

    let back = w.local.path().join("back");
    let last = w.download(&there, &back, Conflict::Overwrite).await;
    assert_eq!(last.files_done, 203);
    assert_eq!(std::fs::read(back.join("big.bin")).unwrap(), big);
    assert_eq!(std::fs::read(back.join("sub/199.txt")).unwrap(), b"199");
    assert!(back.join("empty").is_dir());
    let time = std::fs::metadata(back.join("sub/a.txt")).unwrap();
    assert_eq!(time.modified().unwrap(), old, "download keeps the time");

    // An unfinished download goes on where it stopped.
    std::fs::remove_file(back.join("big.bin")).unwrap();
    std::fs::write(back.join("big.bin.part"), &big[..1_000_000]).unwrap();
    let mut first = 0;
    transfer::download(
        &w.app.manager,
        &w.sid,
        &format!("{there}/big.bin"),
        &back.join("big.bin"),
        Conflict::Overwrite,
        &GO,
        |p| {
            if first == 0 {
                first = p.done
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(first, 1_000_000);
    assert_eq!(std::fs::read(back.join("big.bin")).unwrap(), big);
    assert!(!back.join("big.bin.part").exists());

    // So does an upload.
    w.sh(&w.sid, &format!("truncate -s 123456 {there}/big.bin"))
        .await;
    let part = format!("{there}/big.bin");
    w.upload(&src.join("big.bin"), &part, Conflict::Resume)
        .await;
    w.download(&part, &back.join("again"), Conflict::Overwrite)
        .await;
    assert_eq!(std::fs::read(back.join("again")).unwrap(), big);

    // Something else of that name isn't glued to the rest.
    w.sh(&w.sid, &format!("head -c 200000 /dev/urandom > {part}"))
        .await;
    w.upload(&src.join("big.bin"), &part, Conflict::Resume)
        .await;
    w.download(&part, &back.join("again"), Conflict::Overwrite)
        .await;
    assert_eq!(std::fs::read(back.join("again")).unwrap(), big);
    std::fs::write(back.join("again.part"), vec![7; 100_000]).unwrap();
    w.download(&part, &back.join("again"), Conflict::Overwrite)
        .await;
    assert_eq!(std::fs::read(back.join("again")).unwrap(), big);

    // Packed for a download: complete, and for the user alone.
    let (m, sid) = (&w.app.manager, w.sid.as_str());
    let names = ["sub".to_string(), "big.bin".to_string()];
    let pack = sftp_ops::pack_apart(m, sid, &there, &names).await.unwrap();
    let about = format!("stat -c %a {pack}; tar -tzf {pack} | grep -c .; rm {pack}");
    assert_eq!(w.sh(sid, &about).await, "600\n205");
    let names = ["not there".to_string()];
    let err = sftp_ops::pack_apart(m, sid, &there, &names).await;
    assert!(err.is_err());
    let left = "ls ${TMPDIR:-/tmp}/azalea-???????? 2>/dev/null | wc -l";
    assert_eq!(w.sh(sid, left).await, "0");

    // Skip and Newer leave files alone.
    std::fs::write(back.join("sub/a.txt"), b"mine").unwrap();
    for conflict in [Conflict::Skip, Conflict::Newer] {
        w.download(&there, &back, conflict).await;
        assert_eq!(std::fs::read(back.join("sub/a.txt")).unwrap(), b"mine");
    }

    // A shorter text replaces a longer one whole.
    std::fs::write(src.join("sub/a.txt"), b"hi").unwrap();
    w.upload(
        &src.join("sub/a.txt"),
        &format!("{there}/sub/a.txt"),
        Conflict::Overwrite,
    )
    .await;
    assert_eq!(w.sh(&w.sid, &format!("cat {there}/sub/a.txt")).await, "hi");

    let gone = sftp_ops::remove(&w.app.manager, &w.sid, &w.remote, &GO).await;
    assert!(gone.is_ok());
    let left = sftp_ops::list(&w.app.manager, &w.sid, Some(w.remote.clone())).await;
    assert!(left.unwrap_err().to_string().contains("isn't there"));
}

/// What an archive brings waits beside what is there until somebody decides.
#[tokio::test(flavor = "multi_thread")]
async fn an_archive_replaces_nothing_by_itself() {
    let Some(w) = World::new().await else { return };
    let (m, sid, dir) = (&w.app.manager, w.sid.as_str(), w.remote.as_str());
    let make = "mkdir -p 'my site/css' && echo old > 'my site/index.html' && \
        echo old > 'my site/css/a.css' && ln -s index.html 'my site/link' && \
        echo hidden > .env && echo \"it's\" > \"it's.txt\" && \
        touch -d '2020-01-01' 'my site/index.html' && \
        tar -czf pack.tar.gz 'my site' .env \"it's.txt\" && \
        rm .env \"it's.txt\" 'my site/css/a.css' && \
        echo newer > 'my site/index.html' && echo mine > 'my site/mine.txt'";
    w.sh(sid, &format!("mkdir -p {dir} && cd {dir} && {make}"))
        .await;
    let archive = format!("{dir}/pack.tar.gz");
    let state = format!(
        "cd {dir} && cat 'my site/index.html' 'my site/mine.txt' && ls -A . 'my site' | grep -c ."
    );
    let before = w.sh(sid, &state).await;
    let read = async |file: &str| w.sh(sid, &format!("cat {dir}/{file}")).await;

    let unpacked = sftp_ops::unpack(m, sid, &archive).await.unwrap();
    let mut names: Vec<_> = unpacked.entries.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(names, [".env", "it's.txt", "my site"]);
    sftp_ops::drop_unpacked(m, sid, &unpacked.folder)
        .await
        .unwrap();
    assert_eq!(w.sh(sid, &state).await, before, "as if nothing happened");
    let other = sftp_ops::drop_unpacked(m, sid, dir).await;
    assert!(other.is_err(), "only its own folders");

    // Only what is missing, or older.
    for conflict in [Conflict::Skip, Conflict::Newer] {
        let unpacked = sftp_ops::unpack(m, sid, &archive).await.unwrap();
        let folder = unpacked.folder.as_str();
        sftp_ops::put_unpacked(m, sid, folder, dir, &[], conflict)
            .await
            .unwrap();
        assert_eq!(read("'my site/index.html'").await, "newer");
        assert_eq!(read("'my site/css/a.css'").await, "old");
        assert_eq!(read("\"it's.txt\"").await, "it's");
        assert_eq!(read(".env").await, "hidden");
    }

    // Under another name.
    let unpacked = sftp_ops::unpack(m, sid, &archive).await.unwrap();
    let both = [("my site".to_string(), "my site-2".to_string())];
    let folder = unpacked.folder.as_str();
    sftp_ops::put_unpacked(m, sid, folder, dir, &both, Conflict::Overwrite)
        .await
        .unwrap();
    assert_eq!(read("'my site/index.html'").await, "newer");
    assert_eq!(read("'my site-2/index.html'").await, "old");
    let link = w.sh(sid, &format!("readlink '{dir}/my site-2/link'")).await;
    assert_eq!(link, "index.html");

    // Replaced, once that is wanted. What only is there stays.
    let unpacked = sftp_ops::unpack(m, sid, &archive).await.unwrap();
    let folder = unpacked.folder.as_str();
    sftp_ops::put_unpacked(m, sid, folder, dir, &[], Conflict::Overwrite)
        .await
        .unwrap();
    assert_eq!(read("'my site/index.html'").await, "old");
    assert_eq!(read("'my site/mine.txt'").await, "mine");

    // One file on its own, a zip, and something that only looks like one.
    let more = "echo line > app.log && gzip app.log && echo no > broken.tar.gz";
    w.sh(sid, &format!("cd {dir} && {more}")).await;
    sftp_ops::compress(m, sid, dir, &["my site".into()], &format!("{dir}/a.zip"))
        .await
        .unwrap();
    for (name, holds) in [("app.log.gz", "app.log"), ("a.zip", "my site")] {
        let unpacked = sftp_ops::unpack(m, sid, &format!("{dir}/{name}")).await;
        let unpacked = unpacked.unwrap();
        assert_eq!(unpacked.entries.len(), 1);
        assert_eq!(unpacked.entries[0].name, holds);
        sftp_ops::drop_unpacked(m, sid, &unpacked.folder)
            .await
            .unwrap();
    }
    let err = sftp_ops::unpack(m, sid, &format!("{dir}/broken.tar.gz")).await;
    let err = err.unwrap_err().to_string();
    assert!(err.contains("gzip"), "{err}");
    let left = format!("ls -A {dir} | grep unpack | wc -l");
    assert_eq!(w.sh(sid, &left).await, "0");
    sftp_ops::remove(m, sid, dir, &GO).await.unwrap();
}

/// The connection dies again and again; the files arrive all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_survives_a_cut_line() {
    let Some(w) = World::new().await else { return };
    let src = w.local.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    let big = bytes(120_000_000);
    std::fs::write(src.join("big.bin"), &big).unwrap();
    for i in 0..500 {
        std::fs::write(src.join(format!("{i}.txt")), format!("{i}")).unwrap();
    }
    let there = format!("{}/copy", w.remote);
    let cut = |at: u64| {
        let mut done = false;
        move |road: &Road, p: &Progress| {
            if !done && p.done > at {
                done = true;
                road.cut();
            }
        }
    };
    let (mut one, mut two) = (cut(20_000_000), cut(70_000_000));
    transfer::upload(
        &w.app.manager,
        &w.sid,
        &src,
        &there,
        Conflict::Overwrite,
        &GO,
        |p| {
            one(&w.road, p);
            two(&w.road, p);
        },
    )
    .await
    .unwrap();
    assert!(w.road.trips.load(Ordering::SeqCst) >= 3);
    let sum = w.sh(&w.sid, &format!("cd {there} && ls | wc -l")).await;
    assert_eq!(sum, "501");

    let back = w.local.path().join("back");
    let (mut one, mut two) = (cut(20_000_000), cut(70_000_000));
    transfer::download(
        &w.app.manager,
        &w.sid,
        &there,
        &back,
        Conflict::Overwrite,
        &GO,
        |p| {
            one(&w.road, p);
            two(&w.road, p);
        },
    )
    .await
    .unwrap();
    assert!(std::fs::read(back.join("big.bin")).unwrap() == big);
    assert_eq!(std::fs::read_dir(&back).unwrap().count(), 501);
    assert!(w.road.trips.load(Ordering::SeqCst) >= 5);

    // A look around after a cut just works.
    w.road.cut();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (_, entries) = sftp_ops::list(&w.app.manager, &w.sid, Some(there.clone()))
        .await
        .unwrap();
    assert_eq!(entries.len(), 501);
    w.sh(&w.sid, &format!("rm -rf {}", w.remote)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_can_be_undone() {
    let Some(w) = World::new().await else { return };
    let (m, sid) = (&w.app.manager, w.sid.as_str());
    // The trash is in the home folder, so these need to be on its disk.
    let home = sftp_ops::home(m, sid).await.unwrap();
    let dir = format!("{home}/azalea-trash-test");
    w.sh(sid, &format!("rm -rf {dir}; mkdir -p {dir}/a/b {dir}/c; echo 1 > {dir}/a/b/x; echo 2 > {dir}/y; ln -s {dir}/a {dir}/link")).await;
    let paths: Vec<String> = ["a", "c", "y", "link"]
        .iter()
        .map(|n| format!("{dir}/{n}"))
        .collect();
    let done = sftp_ops::trash(m, sid, &paths).await.unwrap();
    assert_eq!((done.moved.len(), done.left.len()), (4, 0));
    assert_eq!(w.sh(sid, &format!("ls -A {dir} | wc -l")).await, "0");
    sftp_ops::untrash(m, sid, &done.moved).await.unwrap();
    assert_eq!(w.sh(sid, &format!("cat {dir}/a/b/x {dir}/y")).await, "1\n2");
    assert_eq!(
        w.sh(sid, &format!("readlink {dir}/link")).await,
        format!("{dir}/a")
    );
    sftp_ops::tidy_trash(m, sid).await;

    let removed = sftp_ops::remove(m, sid, &format!("{dir}/link"), &GO).await;
    assert!(removed.is_ok());
    assert_eq!(w.sh(sid, &format!("cat {dir}/a/b/x")).await, "1");
    // Not ours to move.
    let err = sftp_ops::trash(m, sid, &["/etc/hostname".to_string()])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Permission denied"), "{err}");
    assert!(sftp_ops::remove(m, sid, "/", &GO).await.is_err());
    w.sh(sid, &format!("rm -rf {dir} {}", w.remote)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn as_root() {
    let Some(w) = World::new().await else { return };
    let m = &w.app.manager;
    // Not without asking.
    assert!(sftp_ops::list(m, &w.root, None).await.is_err());
    let wrong = files::unlock_root(m, &w.host, Some("nope".into())).await;
    assert_eq!(wrong.unwrap(), RootAccess::WrongPassword);
    // The saved password is the one sudo wants.
    let got = files::unlock_root(m, &w.host, None).await.unwrap();
    assert_eq!(got, RootAccess::Granted);
    assert_eq!(w.sh(&w.root, "id -u").await, "0");

    let file = format!("{}/root only.conf", w.remote);
    let quoted = sftp_ops::sh_quote(&file);
    w.sh(
        &w.root,
        &format!("printf 'port 80\\n' > {quoted}; chmod 640 {quoted}"),
    )
    .await;
    let mine = remote_text::read(m, &w.sid, &file).await.unwrap_err();
    assert!(mine.to_string().contains("Permission denied"), "{mine}");
    let text = remote_text::read(m, &w.root, &file).await.unwrap();
    assert_eq!((text.text.as_str(), text.writable), ("port 80\n", true));

    let Saved::Done { kept, .. } = w.save(&w.root, &file, "port 81\n").await else {
        panic!("not saved")
    };
    assert!(kept.unwrap().starts_with("/root/.azalea-versions/"));
    assert_eq!(
        w.sh(&w.root, &format!("cat {quoted}; stat -c '%U %a' {quoted}"))
            .await,
        "port 81\nroot 640"
    );
    // The connection comes back with root still open.
    w.road.cut();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (_, entries) = sftp_ops::list(m, &w.root, Some(w.remote.clone()))
        .await
        .unwrap();
    assert_eq!(entries[0].uid, Some(0));

    // A broken sudoers never gets in place.
    let sudoers = "/etc/sudoers.d/azalea-test";
    let refused = w.save(&w.root, sudoers, "this is not sudoers\n").await;
    assert!(
        matches!(&refused, Saved::Refused { said, .. } if said.contains("syntax")),
        "{refused:?}"
    );
    let missing = sftp_ops::exec(m, &w.root, &format!("test -e {sudoers}")).await;
    assert_eq!(missing.unwrap().0, 1);

    files::close(m, &w.host).await;
    let after = sftp_ops::list(m, &w.root, None).await;
    assert!(after.is_err());
    files::open(&w.app.app, &w.app.db, m, &w.host)
        .await
        .unwrap();
    let password = Some(w.password.clone());
    let again = files::unlock_root(m, &w.host, password).await.unwrap();
    assert_eq!(again, RootAccess::Granted);
    w.sh(&w.root, &format!("rm -rf {}", w.remote)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_a_file() {
    let Some(w) = World::new().await else { return };
    let (m, sid) = (&w.app.manager, w.sid.as_str());
    let file = format!("{}/it's a.conf", w.remote);
    let made = w.save(sid, &file, "one\n").await;
    assert!(
        matches!(made, Saved::Done { kept: None, .. }),
        "nothing to keep"
    );
    let first = remote_text::read(m, sid, &file).await.unwrap();
    assert_eq!(first.text, "one\n");

    let Saved::Done { kept, stamp } = w.save(sid, &file, "two and more\n").await else {
        panic!("not saved")
    };
    assert!(kept.is_some());
    assert_eq!(stamp.size, 13);

    // Changed since `first` was read.
    let late = Save {
        path: &file,
        text: "three\n",
        format: Default::default(),
        expected: Some(first.stamp),
        despite_mistakes: false,
    };
    let late = remote_text::save(m, sid, late).await.unwrap();
    assert_eq!(late, Saved::Changed);

    let versions = remote_text::versions(m, sid, &file).await.unwrap();
    assert_eq!(versions.len(), 1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    remote_text::put_back(m, sid, &file, &versions[0].path)
        .await
        .unwrap();
    let back = remote_text::read(m, sid, &file).await.unwrap();
    assert_eq!(back.text, "one\n");
    assert_eq!(remote_text::versions(m, sid, &file).await.unwrap().len(), 2);

    let hostname = remote_text::read(m, sid, "/etc/hostname").await.unwrap();
    assert!(!hostname.writable);
    let refused = Save {
        path: "/etc/hostname",
        text: "evil\n",
        format: Default::default(),
        expected: None,
        despite_mistakes: false,
    };
    let err = remote_text::save(m, sid, refused).await.unwrap_err();
    assert!(err.to_string().contains("Permission denied"), "{err}");
    let kept = remote_text::versions(m, sid, "/etc/hostname").await;
    assert!(kept.unwrap().is_empty(), "nothing was replaced");
    assert!(remote_text::read(m, sid, "/bin/sh")
        .await
        .unwrap_err()
        .to_string()
        .contains("text"));

    // Finding things.
    w.sh(sid, &format!("cd {}; mkdir -p in/side; echo 'Listen 8080' > in/side/site.conf; printf 'a\\0Listen' > in/bin; echo x > '[odd] name'", w.remote)).await;
    let found = sftp_ops::search(m, sid, &w.remote, "SITE", 10)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].0.as_str(), found[0].2), ("in/side/site.conf", 12));
    let odd = sftp_ops::search(m, sid, &w.remote, "[odd]", 10)
        .await
        .unwrap();
    assert_eq!(odd[0].0, "[odd] name");
    let none = sftp_ops::search(m, sid, &w.remote, "nothing", 10).await;
    assert!(none.unwrap().is_empty());
    let hits = sftp_ops::search_text(m, sid, &w.remote, "listen", 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        (hits[0].path.as_str(), hits[0].line, hits[0].text.as_str()),
        ("in/side/site.conf", 1, "Listen 8080")
    );
    w.sh(sid, &format!("rm -rf {}", w.remote)).await;
}
