//! Signs in with an OpenSSH user certificate through the same checks the
//! app uses (`certificate_for`). Off unless AZALEA_CERT_TEST is set to
//! host:port:user:keyfile:certfile:wrongcertfile.

use std::sync::Arc;

use azalea_core::models::{Host, HostOptions};
use azalea_core::sessions::connect::certificate_for;
use russh::client;
use russh::keys::PrivateKeyWithHashAlg;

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

fn host(user: &str, cert: String) -> Host {
    Host {
        id: "t".into(),
        name: "t".into(),
        hostname: "127.0.0.1".into(),
        port: 22,
        username: user.into(),
        auth_type: "key".into(),
        key_id: None,
        group_id: None,
        mac_address: None,
        os_id: None,
        last_connected_at: None,
        created_at: 0,
        updated_at: 0,
        options: HostOptions {
            certificate: Some(cert),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn certificate_sign_in() {
    let Ok(spec) = std::env::var("AZALEA_CERT_TEST") else {
        eprintln!("AZALEA_CERT_TEST not set; skipping");
        return;
    };
    let p: Vec<&str> = spec.split(':').collect();
    let (addr, port, user, keyfile, certfile, wrong) =
        (p[0], p[1].parse::<u16>().unwrap(), p[2], p[3], p[4], p[5]);
    let key = russh::keys::load_secret_key(keyfile, None).unwrap();

    // Wrong principal and wrong user are caught before anything is sent.
    let bad = host(user, std::fs::read_to_string(wrong).unwrap());
    let err = certificate_for(&bad, key.public_key()).unwrap_err();
    assert!(err.contains("isn't valid for user"), "{err}");
    let good_text = std::fs::read_to_string(certfile).unwrap();
    assert!(certificate_for(&host("root", good_text.clone()), key.public_key()).is_err());

    let h = host(user, good_text);
    let cert = certificate_for(&h, key.public_key()).unwrap().unwrap();
    let mut session = client::connect(Arc::new(client::Config::default()), (addr, port), Accept)
        .await
        .unwrap();
    // The key alone isn't authorized on this server; the certificate is.
    let plain = session
        .authenticate_publickey(
            user,
            PrivateKeyWithHashAlg::new(Arc::new(key.clone()), None),
        )
        .await
        .unwrap();
    assert!(!plain.success());
    let auth = session
        .authenticate_openssh_cert(user, PrivateKeyWithHashAlg::new(Arc::new(key), None), cert)
        .await
        .unwrap();
    assert!(auth.success());
}
