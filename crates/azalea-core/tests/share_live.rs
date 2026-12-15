//! Against a running azalea-server: AZALEA_SHARE_TEST=http://127.0.0.1:9482
//! and AZALEA_SHARE_TOKEN=<access token>.

use azalea_core::share::{self, Event, Outgoing, ShareKey, KIND_INPUT, KIND_OUTPUT};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn host_to_viewer_and_back() {
    let (Ok(base), Ok(token)) = (
        std::env::var("AZALEA_SHARE_TEST"),
        std::env::var("AZALEA_SHARE_TOKEN"),
    ) else {
        return;
    };
    let created = share::create_at(base.clone(), token.clone()).await.unwrap();
    assert!(created.link.contains("/s/") && created.link.contains("#k="));
    // The viewer only knows the link.
    let (path, key_part) = created.link.split_once("#k=").unwrap();
    let id = path.rsplit('/').next().unwrap().to_string();
    let raw = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, key_part)
        .unwrap();
    let viewer_key = ShareKey::from_bytes(raw.try_into().unwrap());

    let page = reqwest::get(format!("{base}/s/{id}")).await.unwrap();
    assert!(page.status().is_success());
    assert!(page.text().await.unwrap().contains("xterm"));

    let (out_tx, out_rx) = tokio::sync::mpsc::channel(64);
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let host_key = created.key.clone();
    tokio::spawn(share::run_host(created, out_rx, ev_tx));
    assert_eq!(ev_rx.recv().await, Some(Event::Connected));

    let view_url = format!("{}/v1/shares/{id}/view", base.replacen("http", "ws", 1));
    let (mut viewer, _) = tokio_tungstenite::connect_async(view_url).await.unwrap();
    // Wait for the join, then send output.
    loop {
        match ev_rx.recv().await.unwrap() {
            Event::Viewers {
                count: 1,
                joined: true,
            } => break,
            Event::Viewers { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    out_tx
        .send(Outgoing::Frame(
            host_key.seal(KIND_OUTPUT, b"hello from the host"),
        ))
        .await
        .unwrap();
    let frame = loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Binary(b) => break b,
            _ => continue,
        }
    };
    assert_eq!(
        viewer_key.open(&frame),
        Some((KIND_OUTPUT, b"hello from the host".to_vec()))
    );
    // The relay only ever saw ciphertext.
    assert!(!frame.windows(5).any(|w| w == b"hello"));

    viewer
        .send(Message::Binary(viewer_key.seal(KIND_INPUT, b"ls\r").into()))
        .await
        .unwrap();
    loop {
        if let Event::Input(data) = ev_rx.recv().await.unwrap() {
            assert_eq!(data, b"ls\r");
            break;
        }
    }

    out_tx.send(Outgoing::Stop).await.unwrap();
    let mut saw_end = false;
    while let Some(Ok(msg)) = viewer.next().await {
        match msg {
            Message::Text(t) if t.contains("ended") => saw_end = true,
            Message::Binary(b) => {
                if let Some((5, _)) = viewer_key.open(&b) {
                    saw_end = true;
                }
            }
            _ => {}
        }
    }
    assert!(saw_end);
    loop {
        if ev_rx.recv().await == Some(Event::Ended) {
            break;
        }
    }
    // Gone on the server.
    let gone = reqwest::Client::new()
        .delete(format!("{base}/v1/shares/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status().as_u16(), 404);
}
