//! Runs the file manager's engine against a real sshd. Off unless
//! AZALEA_SFTP_TEST=host:port:user:keyfile is set (CI doesn't have one).

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use azalea_core::sessions::sftp_ops::{self, Conflict};
use russh::client;
use russh_sftp::client::SftpSession;

struct Accept;
impl client::Handler for Accept {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        _: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

async fn connect() -> Option<SftpSession> {
    let spec = std::env::var("AZALEA_SFTP_TEST").ok()?;
    let parts: Vec<&str> = spec.splitn(4, ':').collect();
    let (host, port, user, key) = (parts[0], parts[1].parse().unwrap(), parts[2], parts[3]);
    let mut session = client::connect(Arc::new(client::Config::default()), (host, port), Accept)
        .await
        .unwrap();
    let key = russh::keys::load_secret_key(key, None).unwrap();
    let auth = session
        .authenticate_publickey(
            user,
            russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None),
        )
        .await
        .unwrap();
    assert!(auth.success());
    let channel = session.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    let sftp = SftpSession::new(channel.into_stream()).await.unwrap();
    std::mem::forget(session);
    Some(sftp)
}

#[tokio::test]
async fn round_trip_folder_resume_and_mtime() {
    let Some(s) = connect().await else {
        eprintln!("AZALEA_SFTP_TEST not set; skipping");
        return;
    };
    let cancel = AtomicBool::new(false);
    let local = tempfile::tempdir().unwrap();
    let src = local.path().join("src");
    std::fs::create_dir_all(src.join("sub/deeper")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("sub/a.txt"), b"hello").unwrap();
    std::fs::write(src.join("sub/deeper/b.txt"), b"world").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    std::fs::File::options()
        .write(true)
        .open(src.join("sub/a.txt"))
        .unwrap()
        .set_modified(old)
        .unwrap();

    let remote = format!("/tmp/azalea-sftp-test-{}", std::process::id());
    let _ = sftp_ops::remove_with(&s, &remote, &cancel).await;

    // Upload a folder.
    let mut last = sftp_ops::Progress::default();
    let sent = sftp_ops::upload_with(&s, &src, &remote, Conflict::Overwrite, &cancel, |p| {
        last = p.clone()
    })
    .await
    .unwrap();
    assert_eq!(sent, 3_000_010);
    assert_eq!((last.files_done, last.files_total), (3, 3));
    let tree = sftp_ops::walk_with(&s, &remote).await.unwrap();
    assert_eq!(tree.len(), 5); // big.bin, sub, sub/a.txt, sub/deeper, sub/deeper/b.txt
    let a = tree.iter().find(|t| t.0 == "sub/a.txt").unwrap();
    assert_eq!(a.3, Some(1_600_000_000), "upload keeps mtime");

    // Download it back, then resume a truncated copy.
    let back = local.path().join("back");
    sftp_ops::download_with(&s, &remote, &back, Conflict::Overwrite, &cancel, |_| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(back.join("big.bin")).unwrap(), big);
    assert_eq!(
        std::fs::read(back.join("sub/deeper/b.txt")).unwrap(),
        b"world"
    );
    let mtime = std::fs::metadata(back.join("sub/a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(mtime, old, "download keeps mtime");

    std::fs::write(back.join("big.bin"), &big[..1_000_000]).unwrap();
    let mut first = None;
    sftp_ops::download_with(
        &s,
        &format!("{remote}/big.bin"),
        &back.join("big.bin"),
        Conflict::Resume,
        &cancel,
        |p| {
            first.get_or_insert(p.done);
        },
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(back.join("big.bin")).unwrap(),
        big,
        "resumed file is whole"
    );

    // Skip leaves an existing file alone.
    std::fs::write(back.join("sub/a.txt"), b"local edit").unwrap();
    sftp_ops::download_with(&s, &remote, &back, Conflict::Skip, &cancel, |_| {})
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(back.join("sub/a.txt")).unwrap(),
        b"local edit"
    );

    // Upload resume: cut the remote file short, resume, compare.
    {
        use tokio::io::AsyncWriteExt;
        let mut f = s
            .open_with_flags(
                format!("{remote}/big.bin"),
                russh_sftp::protocol::OpenFlags::WRITE | russh_sftp::protocol::OpenFlags::TRUNCATE,
            )
            .await
            .unwrap();
        f.write_all(&big[..123_456]).await.unwrap();
        f.shutdown().await.unwrap();
    }
    sftp_ops::upload_with(
        &s,
        &src.join("big.bin"),
        &format!("{remote}/big.bin"),
        Conflict::Resume,
        &cancel,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(s.read(format!("{remote}/big.bin")).await.unwrap(), big);

    // Delete the whole tree.
    let removed = sftp_ops::remove_with(&s, &remote, &cancel).await.unwrap();
    assert_eq!(removed, 6);
    assert!(!s.try_exists(&remote).await.unwrap());
}
