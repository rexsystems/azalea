//! Opens a shell in a real container and reads its logs with the lines the
//! app types. Off unless AZALEA_DOCKER_TEST=host:port:user:keyfile is set to
//! a server whose user can run docker.

use std::sync::Arc;

use azalea_core::sessions::containers::{
    action_command, list_command, logs_line, parse_list, shell_line, Action, Engine, Listing,
};
use russh::client;
use russh::ChannelMsg;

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

async fn connect() -> Option<client::Handle<Accept>> {
    let spec = std::env::var("AZALEA_DOCKER_TEST").ok()?;
    let p: Vec<&str> = spec.splitn(4, ':').collect();
    let mut session = client::connect(
        Arc::new(client::Config::default()),
        (p[0], p[1].parse::<u16>().unwrap()),
        Accept,
    )
    .await
    .unwrap();
    let key = russh::keys::load_secret_key(p[3], None).unwrap();
    let auth = session
        .authenticate_publickey(
            p[2],
            russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None),
        )
        .await
        .unwrap();
    assert!(auth.success());
    Some(session)
}

/// Runs `command`; with `typed`, on a terminal with that typed into it.
async fn run(
    session: &client::Handle<Accept>,
    command: &str,
    typed: Option<&str>,
) -> (u32, String) {
    let mut channel = session.channel_open_session().await.unwrap();
    if typed.is_some() {
        channel
            .request_pty(false, "xterm-256color", 80, 24, 0, 0, &[])
            .await
            .unwrap();
    }
    channel.exec(true, command).await.unwrap();
    if let Some(typed) = typed {
        channel.data(typed.as_bytes()).await.unwrap();
    }
    let (mut out, mut status) = (Vec::new(), 0);
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                out.extend_from_slice(&data)
            }
            ChannelMsg::ExitStatus { exit_status } => status = exit_status,
            _ => {}
        }
    }
    (status, String::from_utf8_lossy(&out).into_owned())
}

#[tokio::test]
async fn lists_opens_and_restarts_a_container() {
    let Some(s) = connect().await else {
        eprintln!("AZALEA_DOCKER_TEST not set; skipping");
        return;
    };
    let name = format!("azalea-test-{}", std::process::id());
    let (status, out) = run(
        &s,
        &format!("docker run -d --name {name} -p 127.0.0.1:18080:80 busybox:stable sh -c 'echo first line; exec sleep 600'"),
        None,
    )
    .await;
    assert_eq!(status, 0, "{out}");

    let find = |out: &str| {
        let Listing::Containers(Engine::Docker, all) = parse_list(out) else {
            panic!("no docker listing in {out}");
        };
        all.into_iter().find(|c| c.name == name).unwrap()
    };
    let (_, out) = run(&s, &list_command(), None).await;
    let c = find(&out);
    assert!(c.running(), "{c:?}");
    assert_eq!(c.image, "busybox:stable");
    assert_eq!(c.ports, "127.0.0.1:18080 → 80");

    // busybox has no bash, so this also covers the sh fallback.
    let (_, out) = run(
        &s,
        &shell_line(Engine::Docker, &name),
        Some("echo in-$((40+2)); exit\n"),
    )
    .await;
    assert!(out.contains("in-42"), "{out}");

    let logs = logs_line(Engine::Docker, &name).replace(" -f ", " ");
    let (_, out) = run(&s, &logs, None).await;
    assert!(out.contains("first line"), "{out}");

    for (action, running) in [
        (Action::Stop, false),
        (Action::Start, true),
        (Action::Restart, true),
    ] {
        let (status, out) = run(&s, &action_command(Engine::Docker, &name, action), None).await;
        assert_eq!(status, 0, "{action:?}: {out}");
        let (_, out) = run(&s, &list_command(), None).await;
        assert_eq!(find(&out).running(), running, "{action:?}");
    }

    let (status, _) = run(&s, &format!("docker rm -f {name}"), None).await;
    assert_eq!(status, 0);
}
