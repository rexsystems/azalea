//! Two-factor sign-in for an account: turn it on with an authenticator app,
//! turn it off, and make new recovery codes. Sign-in itself checks the code
//! in `auth_routes::login` through [`check_second_factor`].

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::auth::verify_password;
use crate::db::now_rfc3339;
use crate::error::{ApiError, ApiResult};
use crate::routes::extractors::AuthUser;
use crate::state::AppState;
use crate::totp;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/account/2fa", get(status))
        .route("/v1/account/2fa/setup", post(setup))
        .route("/v1/account/2fa/enable", post(enable))
        .route("/v1/account/2fa/disable", post(disable))
        .route("/v1/account/2fa/recovery-codes", post(regenerate_codes))
}

fn unix_now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// Whether the user has two-factor sign-in on.
pub fn is_enabled(conn: &Connection, user_id: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT totp_secret IS NOT NULL FROM users WHERE id = ?1",
        params![user_id],
        |r| r.get(0),
    )
}

/// Checks a second factor for `user_id`: a 6-digit app code (each step usable
/// once) or one of the unused recovery codes, which is then spent. Returns
/// Ok(true) when accepted, Ok(false) when the code is wrong, and Ok(true)
/// without looking at `code` when the account has no 2FA.
pub fn check_second_factor(conn: &Connection, user_id: &str, code: &str) -> anyhow::Result<bool> {
    let row: Option<(Option<String>, i64)> = conn
        .query_row(
            "SELECT totp_secret, totp_last_step FROM users WHERE id = ?1",
            params![user_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((secret, last_step)) = row else {
        return Ok(false);
    };
    let Some(secret) = secret else {
        return Ok(true);
    };
    if totp::looks_like_app_code(code) {
        let Some(step) = totp::verify(&secret, code, unix_now(), last_step.max(0) as u64) else {
            return Ok(false);
        };
        // Only one request can move the step forward, so two requests racing
        // with the same code cannot both succeed.
        let changed = conn.execute(
            "UPDATE users SET totp_last_step = ?2 WHERE id = ?1 AND totp_last_step < ?2",
            params![user_id, step as i64],
        )?;
        return Ok(changed == 1);
    }
    let hash = totp::hash_recovery_code(code);
    let changed = conn.execute(
        "UPDATE recovery_codes SET used_at = ?3
         WHERE id = (SELECT id FROM recovery_codes
                     WHERE user_id = ?1 AND code_hash = ?2 AND used_at IS NULL LIMIT 1)",
        params![user_id, hash, now_rfc3339()],
    )?;
    Ok(changed == 1)
}

fn store_new_recovery_codes(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<String>> {
    let codes = totp::generate_recovery_codes();
    let now = now_rfc3339();
    conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
    )?;
    for code in &codes {
        conn.execute(
            "INSERT INTO recovery_codes (id, user_id, code_hash, used_at, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![
                Uuid::new_v4().to_string(),
                user_id,
                totp::hash_recovery_code(code),
                now
            ],
        )?;
    }
    Ok(codes)
}

/// Turns 2FA off for a user: used by the account itself and by admins.
pub fn clear(conn: &Connection, user_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET totp_secret = NULL, totp_pending_secret = NULL, totp_last_step = 0,
                updated_at = ?2 WHERE id = ?1",
        params![user_id, now_rfc3339()],
    )?;
    conn.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1",
        params![user_id],
    )?;
    Ok(())
}

fn limit(state: &AppState, user_id: &str) -> ApiResult<()> {
    if state
        .auth_write_limiter
        .check(&format!("2fa:user:{user_id}"))
    {
        Ok(())
    } else {
        Err(ApiError::TooManyRequests)
    }
}

fn check_password(state: &AppState, user_id: &str, password: &str) -> ApiResult<()> {
    let hash: Option<String> = state.db.with_conn(|conn| {
        Ok(conn
            .query_row(
                "SELECT password_hash FROM users WHERE id = ?1",
                params![user_id],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    let Some(hash) = hash else {
        return Err(ApiError::Unauthorized("user gone".into()));
    };
    if !verify_password(password, &hash)? {
        return Err(ApiError::Unauthorized("Wrong password.".into()));
    }
    Ok(())
}

async fn status(
    State(state): State<Arc<AppState>>,
    AuthUser(claims): AuthUser,
) -> ApiResult<Json<Value>> {
    let (enabled, left): (bool, i64) = state.db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT u.totp_secret IS NOT NULL,
                    (SELECT count(*) FROM recovery_codes r WHERE r.user_id = u.id AND r.used_at IS NULL)
             FROM users u WHERE u.id = ?1",
            params![claims.sub],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    })?;
    Ok(Json(json!({
        "enabled": enabled,
        "recovery_codes_left": if enabled { left } else { 0 },
    })))
}

#[derive(Deserialize)]
struct PasswordBody {
    password: String,
}

/// Step 1: make a secret and show it (QR code and text). Nothing changes for
/// sign-in until `enable` confirms a code from the app.
async fn setup(
    State(state): State<Arc<AppState>>,
    AuthUser(claims): AuthUser,
    Json(body): Json<PasswordBody>,
) -> ApiResult<Json<Value>> {
    limit(&state, &claims.sub)?;
    check_password(&state, &claims.sub, &body.password)?;
    let (enabled, email, issuer): (bool, String, String) = state.db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT u.totp_secret IS NOT NULL, u.email, s.instance_name
             FROM users u, settings s WHERE u.id = ?1 AND s.id = 1",
            params![claims.sub],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?)
    })?;
    if enabled {
        return Err(ApiError::Conflict(
            "Two-factor sign-in is already on.".into(),
        ));
    }
    let secret = totp::generate_secret();
    state.db.with_conn(|conn| {
        conn.execute(
            "UPDATE users SET totp_pending_secret = ?2 WHERE id = ?1",
            params![claims.sub, secret],
        )?;
        Ok(())
    })?;
    let issuer = if issuer.trim().is_empty() {
        "Azalea".to_string()
    } else {
        issuer.trim().to_string()
    };
    let uri = totp::otpauth_uri(&issuer, &email, &secret);
    Ok(Json(json!({
        "secret": secret,
        "otpauth_uri": uri,
        "qr_svg": totp::qr_svg(&uri),
    })))
}

#[derive(Deserialize)]
struct CodeBody {
    code: String,
}

/// Step 2: the first code from the app turns 2FA on and returns the recovery
/// codes, shown once.
async fn enable(
    State(state): State<Arc<AppState>>,
    AuthUser(claims): AuthUser,
    Json(body): Json<CodeBody>,
) -> ApiResult<Json<Value>> {
    limit(&state, &claims.sub)?;
    let result = state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let (pending, enabled): (Option<String>, bool) = tx.query_row(
            "SELECT totp_pending_secret, totp_secret IS NOT NULL FROM users WHERE id = ?1",
            params![claims.sub],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if enabled {
            return Ok(Err(ApiError::Conflict(
                "Two-factor sign-in is already on.".into(),
            )));
        }
        let Some(pending) = pending else {
            return Ok(Err(ApiError::BadRequest("Start the setup again.".into())));
        };
        let Some(step) = totp::verify(&pending, &body.code, unix_now(), 0) else {
            return Ok(Err(ApiError::BadRequest(
                "That code is not right. Check the time on your phone and try the next code."
                    .into(),
            )));
        };
        tx.execute(
            "UPDATE users SET totp_secret = totp_pending_secret, totp_pending_secret = NULL,
                    totp_last_step = ?2, updated_at = ?3 WHERE id = ?1",
            params![claims.sub, step as i64, now_rfc3339()],
        )?;
        let codes = store_new_recovery_codes(&tx, &claims.sub)?;
        tx.commit()?;
        Ok(Ok(codes))
    })?;
    let codes = result?;
    Ok(Json(json!({ "enabled": true, "recovery_codes": codes })))
}

#[derive(Deserialize)]
struct PasswordAndCodeBody {
    password: String,
    code: String,
}

fn check_password_and_code(
    state: &AppState,
    user_id: &str,
    body: &PasswordAndCodeBody,
) -> ApiResult<()> {
    check_password(state, user_id, &body.password)?;
    let enabled = state.db.with_conn(|conn| Ok(is_enabled(conn, user_id)?))?;
    if !enabled {
        return Err(ApiError::BadRequest("Two-factor sign-in is off.".into()));
    }
    let ok = state
        .db
        .with_conn(|conn| check_second_factor(conn, user_id, &body.code))?;
    if !ok {
        return Err(ApiError::Unauthorized("invalid two-factor code".into()));
    }
    Ok(())
}

async fn disable(
    State(state): State<Arc<AppState>>,
    AuthUser(claims): AuthUser,
    Json(body): Json<PasswordAndCodeBody>,
) -> ApiResult<Json<Value>> {
    limit(&state, &claims.sub)?;
    check_password_and_code(&state, &claims.sub, &body)?;
    state.db.with_conn(|conn| Ok(clear(conn, &claims.sub)?))?;
    Ok(Json(json!({ "enabled": false })))
}

async fn regenerate_codes(
    State(state): State<Arc<AppState>>,
    AuthUser(claims): AuthUser,
    Json(body): Json<PasswordAndCodeBody>,
) -> ApiResult<Json<Value>> {
    limit(&state, &claims.sub)?;
    check_password_and_code(&state, &claims.sub, &body)?;
    let codes = state
        .db
        .with_conn(|conn| store_new_recovery_codes(conn, &claims.sub))?;
    Ok(Json(json!({ "recovery_codes": codes })))
}
