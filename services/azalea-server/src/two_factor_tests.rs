//! Two-factor sign-in end to end against a real router: setup, enable,
//! sign-in with and without a code, replay, recovery codes, disable and the
//! admin reset.

use crate::{auth::hash_password, auth::issue_access_token, db::Database, state::AppState};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::Arc;

struct Fixture {
    state: Arc<AppState>,
    url: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

const PASSWORD: &str = "correct horse battery";

impl Fixture {
    async fn new() -> Self {
        let db = Database::open(std::path::Path::new(":memory:")).unwrap();
        db.migrate().unwrap();
        let hash = hash_password(PASSWORD).unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO users(id,email,password_hash,role,created_at,updated_at)
                 VALUES('admin','admin@example.com',?1,'admin','now','now'),
                       ('user','user@example.com',?1,'user','now','now')",
                [&hash],
            )?;
            Ok(())
        })
        .unwrap();
        // Generous limits: these tests sign in many times from one address.
        let loose = || crate::ratelimit::RateLimiter::new(1000, std::time::Duration::from_secs(60));
        let state = Arc::new(AppState {
            ai: crate::ai::AiRuntime::new("tests").unwrap(),
            db,
            jwt_secret: "test-secret".into(),
            mail: None,
            allowed_origins: vec![],
            allow_insecure_cookie: true,
            cookie_path: "/".into(),
            auth_login_limiter: loose(),
            auth_write_limiter: loose(),
            auth_refresh_limiter: loose(),
            auth_identifier_limiter: loose(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::routes::router().with_state(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { state, url, server }
    }

    fn token(&self, user: &str) -> String {
        let role = if user == "admin" { "admin" } else { "user" };
        issue_access_token(&self.state.jwt_secret, user, user, role, 600).unwrap()
    }

    async fn post(&self, path: &str, user: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut req = reqwest::Client::new()
            .post(format!("{}{path}", self.url))
            .header("x-azalea-client", "desktop")
            .json(&body);
        if let Some(user) = user {
            req = req.bearer_auth(self.token(user));
        }
        let res = req.send().await.unwrap();
        let status = res.status();
        (status, res.json().await.unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str, user: &str) -> Value {
        reqwest::Client::new()
            .get(format!("{}{path}", self.url))
            .bearer_auth(self.token(user))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn login(&self, code: Option<&str>) -> (StatusCode, Value) {
        let mut body = json!({"email":"user@example.com","password":PASSWORD});
        if let Some(code) = code {
            body["totp_code"] = json!(code);
        }
        self.post("/v1/auth/login", None, body).await
    }

    fn set_last_step(&self, step: i64) {
        self.state
            .db
            .with_conn(|conn| {
                conn.execute("UPDATE users SET totp_last_step=?1 WHERE id='user'", [step])?;
                Ok(())
            })
            .unwrap();
    }
}

fn code_for(secret: &str, step: u64) -> String {
    let raw = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .unwrap();
    format!("{:06}", crate::totp::code_at(&raw, step))
}

fn now_step() -> u64 {
    crate::totp::step_for(chrono::Utc::now().timestamp() as u64)
}

#[tokio::test]
async fn two_factor_sign_in_end_to_end() {
    let f = Fixture::new().await;

    // Off by default: password alone signs in.
    assert_eq!(f.login(None).await.0, StatusCode::OK);
    assert_eq!(
        f.get("/v1/account", "user").await["two_factor_enabled"],
        false
    );

    // Setup needs the password.
    let (status, _) = f
        .post(
            "/v1/account/2fa/setup",
            Some("user"),
            json!({"password":"nope nope"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, setup) = f
        .post(
            "/v1/account/2fa/setup",
            Some("user"),
            json!({"password":PASSWORD}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let secret = setup["secret"].as_str().unwrap().to_string();
    assert!(setup["otpauth_uri"]
        .as_str()
        .unwrap()
        .starts_with("otpauth://totp/"));
    assert!(setup["qr_svg"].as_str().unwrap().contains("<svg"));

    // Setup alone changes nothing for sign-in.
    assert_eq!(f.login(None).await.0, StatusCode::OK);

    // A wrong code does not enable it.
    let step = now_step();
    let window: Vec<String> = (step - 2..=step + 2)
        .map(|s| code_for(&secret, s))
        .collect();
    let wrong = (0..1_000_000u32)
        .map(|n| format!("{n:06}"))
        .find(|c| !window.contains(c))
        .unwrap();
    let (status, _) = f
        .post(
            "/v1/account/2fa/enable",
            Some("user"),
            json!({"code": wrong}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, enabled) = f
        .post(
            "/v1/account/2fa/enable",
            Some("user"),
            json!({"code": code_for(&secret, step)}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{enabled}");
    let codes: Vec<String> = enabled["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), crate::totp::RECOVERY_CODE_COUNT);
    assert_eq!(
        f.get("/v1/account", "user").await["two_factor_enabled"],
        true
    );
    assert_eq!(
        f.get("/v1/account/2fa", "user").await["recovery_codes_left"],
        10
    );

    // Password alone: asked for the code.
    let (status, body) = f.login(None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "two_factor_required");

    // The code that enabled it cannot be replayed.
    let (status, body) = f.login(Some(&code_for(&secret, step))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "unauthorized");

    // Pretend time moved on: the next code works once.
    f.set_last_step(step as i64 - 5);
    let fresh = code_for(&secret, step);
    let (status, body) = f.login(Some(&fresh)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["refresh_token"].is_string());
    assert_eq!(f.login(Some(&fresh)).await.0, StatusCode::UNAUTHORIZED);

    // A recovery code works once, typed any way.
    let typed = codes[0].to_uppercase().replace('-', " ");
    assert_eq!(f.login(Some(&typed)).await.0, StatusCode::OK);
    assert_eq!(f.login(Some(&codes[0])).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        f.get("/v1/account/2fa", "user").await["recovery_codes_left"],
        9
    );

    // New recovery codes replace the old ones.
    let (status, again) = f
        .post(
            "/v1/account/2fa/recovery-codes",
            Some("user"),
            json!({"password":PASSWORD,"code":codes[1]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.login(Some(&codes[2])).await.0, StatusCode::UNAUTHORIZED);
    let new_codes = again["recovery_codes"].as_array().unwrap();

    // Disabling needs password and a code.
    let (status, _) = f
        .post(
            "/v1/account/2fa/disable",
            Some("user"),
            json!({"password":PASSWORD,"code":"bad-code"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = f
        .post(
            "/v1/account/2fa/disable",
            Some("user"),
            json!({"password":PASSWORD,"code":new_codes[0]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.login(None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn admin_can_reset_two_factor() {
    let f = Fixture::new().await;
    let (_, setup) = f
        .post(
            "/v1/account/2fa/setup",
            Some("user"),
            json!({"password":PASSWORD}),
        )
        .await;
    let secret = setup["secret"].as_str().unwrap().to_string();
    let (status, _) = f
        .post(
            "/v1/account/2fa/enable",
            Some("user"),
            json!({"code": code_for(&secret, now_step())}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.login(None).await.0, StatusCode::UNAUTHORIZED);

    let users = f.get("/v1/admin/users", "admin").await;
    let row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["id"] == "user")
        .unwrap();
    assert_eq!(row["two_factor_enabled"], true);

    let res = reqwest::Client::new()
        .patch(format!("{}/v1/admin/users/user", f.url))
        .bearer_auth(f.token("admin"))
        .json(&json!({"reset_two_factor": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(f.login(None).await.0, StatusCode::OK);
}
