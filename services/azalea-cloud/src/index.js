// RexSystems Cloud: Azalea's sync server on Cloudflare Workers.
//
// It speaks azalea-server's HTTP API (the parts the apps use): accounts,
// two-factor sign-in, the end-to-end encrypted vault, sign-in from the app
// through the browser, and live terminal sharing. Data lives in D1, each
// share's relay in a Durable Object. The web pages (sign up, sign in,
// account) are in pages.js.

import {
  ACCESS_TTL_SECS,
  REFRESH_TTL_DAYS,
  b64url,
  burnPasswordCheck,
  constantTimeEqual,
  hashPassword,
  hashRecoveryCode,
  hashToken,
  issueAccessToken,
  looksLikeAppCode,
  newRecoveryCodes,
  newTotpSecret,
  otpauthUri,
  randomToken,
  sha256,
  b64urlDecode,
  verifyAccessToken,
  verifyPassword,
  verifyTotp,
} from "./crypto.js";
import { renderPage } from "./pages.js";
import { pinnedAsset } from "./assets.js";

export { ShareRoom } from "./share.js";

const VERSION = "0.3.1";
const REFRESH_COOKIE = "azalea_refresh";
/** One free tier: the D1 row limit is 2 MB, the vault stays well under it. */
const VAULT_LIMIT_BYTES = 1024 * 1024;
const MAX_SHARES_PER_USER = 5;
const SHARE_MAX_AGE_SECS = 24 * 60 * 60;
const DESKTOP_HANDLE_TTL_SECS = 5 * 60;
const DESKTOP_CODE_TTL_SECS = 60;

// ---------- responses ----------

class ApiError extends Error {
  constructor(status, code, message) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

const bad = (m) => new ApiError(400, "bad_request", m);
const unauthorized = (m) => new ApiError(401, "unauthorized", m);
const forbidden = (m) => new ApiError(403, "forbidden", m);
const notFound = (m) => new ApiError(404, "not_found", m);
const conflict = (m) => new ApiError(409, "conflict", m);
const tooMany = () => new ApiError(429, "too_many_requests", "too many requests");
const twoFactorRequired = () => new ApiError(401, "two_factor_required", "two-factor code required");

function json(body, status = 200, headers = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store", ...headers },
  });
}

function errorResponse(err) {
  if (err instanceof ApiError) return json({ error: err.code, message: err.message }, err.status);
  console.error("internal error", err?.stack || String(err));
  return json({ error: "internal", message: "internal error" }, 500);
}

const nowIso = () => new Date().toISOString();
const unixNow = () => Math.floor(Date.now() / 1000);

async function body(request) {
  try {
    return await request.json();
  } catch {
    throw bad("Invalid JSON.");
  }
}

function clientIp(request) {
  return request.headers.get("cf-connecting-ip") || "unknown";
}

function isDesktop(request) {
  return (request.headers.get("x-azalea-client") || "").trim().toLowerCase() === "desktop";
}

// ---------- rate limits (fixed windows in D1) ----------

const LIMITS = {
  login: [10, 60],
  login_id: [10, 15 * 60],
  write: [10, 60],
  refresh: [60, 60],
  share: [20, 60],
};

async function limit(env, kind, key) {
  // Only for the local test run (.dev.vars); never set on the deployed Worker.
  if (env.LOCAL_TEST_NO_LIMITS === "1") return;
  const [max, windowSecs] = LIMITS[kind];
  const now = unixNow();
  const start = now - (now % windowSecs);
  const id = `${kind}:${key}`;
  const row = await env.DB.prepare(
    `INSERT INTO rate_limits (key, window_start, count) VALUES (?1, ?2, 1)
     ON CONFLICT(key) DO UPDATE SET
       count = CASE WHEN window_start = ?2 THEN count + 1 ELSE 1 END,
       window_start = ?2
     RETURNING count`,
  )
    .bind(id, start)
    .first();
  if (row && row.count > max) throw tooMany();
}

async function identifierKey(kind, value) {
  return `${kind}:${b64url(await sha256(`${kind}:${value.trim().toLowerCase()}`))}`;
}

// ---------- sessions ----------

function refreshCookie(token, maxAge) {
  return `${REFRESH_COOKIE}=${token}; HttpOnly; Secure; SameSite=Lax; Path=/v1/auth; Max-Age=${maxAge}`;
}

function refreshFromCookie(request) {
  const cookie = request.headers.get("cookie") || "";
  for (const part of cookie.split(";")) {
    const [name, ...rest] = part.trim().split("=");
    if (name === REFRESH_COOKIE) return rest.join("=");
  }
  return null;
}

async function createSession(env, request, user) {
  const refresh = randomToken();
  const expires = new Date(Date.now() + REFRESH_TTL_DAYS * 86400_000).toISOString();
  await env.DB.prepare(
    "INSERT INTO sessions (id, user_id, refresh_token_hash, expires_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
  )
    .bind(crypto.randomUUID(), user.id, await hashToken(refresh), expires, nowIso())
    .run();
  return sessionResponse(env, request, user, refresh);
}

async function sessionResponse(env, request, user, refresh) {
  const desktop = isDesktop(request);
  const session = {
    access_token: await issueAccessToken(env.JWT_SECRET, user),
    expires_in: ACCESS_TTL_SECS,
    user: { id: user.id, email: user.email, role: user.role },
  };
  if (desktop) session.refresh_token = refresh;
  const headers = desktop ? {} : { "set-cookie": refreshCookie(refresh, REFRESH_TTL_DAYS * 86400) };
  return json(session, 200, headers);
}

async function authUser(env, request) {
  const header = request.headers.get("authorization") || "";
  if (!header) throw unauthorized("missing authorization");
  if (!header.startsWith("Bearer ")) throw unauthorized("invalid authorization");
  const claims = await verifyAccessToken(env.JWT_SECRET, header.slice(7));
  if (!claims) throw unauthorized("invalid token");
  return claims;
}

function normalizeEmail(email) {
  const e = String(email || "").trim().toLowerCase();
  if (!e.includes("@") || e.length < 3 || e.length > 254) throw bad("invalid email");
  return e;
}

function validatePassword(password) {
  if (typeof password !== "string" || password.length < 8) throw bad("password must be at least 8 characters");
  if (password.length > 1024) throw bad("password is too long");
}

async function verifyCaptcha(env, token, ip) {
  if (!env.TURNSTILE_SECRET) return;
  if (!token) throw bad("Complete the check that you're human.");
  const form = new FormData();
  form.append("secret", env.TURNSTILE_SECRET);
  form.append("response", token);
  if (ip !== "unknown") form.append("remoteip", ip);
  const res = await fetch("https://challenges.cloudflare.com/turnstile/v0/siteverify", { method: "POST", body: form });
  const out = await res.json().catch(() => ({}));
  if (!out.success) throw bad("The check that you're human failed. Try again.");
}

// ---------- accounts ----------

async function register(env, request) {
  const ip = clientIp(request);
  await limit(env, "write", `register:ip:${ip}`);
  const b = await body(request);
  const email = normalizeEmail(b.email);
  validatePassword(b.password);
  await verifyCaptcha(env, b.captcha_token, ip);
  const user = { id: crypto.randomUUID(), email, role: "user" };
  const now = nowIso();
  try {
    await env.DB.prepare(
      "INSERT INTO users (id, email, password_hash, role, disabled, created_at, updated_at) VALUES (?1, ?2, ?3, 'user', 0, ?4, ?4)",
    )
      .bind(user.id, email, await hashPassword(b.password), now)
      .run();
  } catch (err) {
    if (/UNIQUE/i.test(String(err))) throw bad("registration failed");
    throw err;
  }
  return createSession(env, request, user);
}

async function isTwoFactorOn(env, userId) {
  const row = await env.DB.prepare("SELECT totp_secret IS NOT NULL AS on_ FROM users WHERE id = ?1").bind(userId).first();
  return Boolean(row?.on_);
}

/** Accepts an authenticator code (no replays) or an unused recovery code. */
async function checkSecondFactor(env, userId, code) {
  const row = await env.DB.prepare("SELECT totp_secret, totp_last_step FROM users WHERE id = ?1").bind(userId).first();
  if (!row) return false;
  if (!row.totp_secret) return true;
  if (looksLikeAppCode(code)) {
    const step = await verifyTotp(row.totp_secret, code, unixNow(), Math.max(0, row.totp_last_step));
    if (step === null) return false;
    const res = await env.DB.prepare("UPDATE users SET totp_last_step = ?2 WHERE id = ?1 AND totp_last_step < ?2")
      .bind(userId, step)
      .run();
    return res.meta.changes === 1;
  }
  const res = await env.DB.prepare(
    `UPDATE recovery_codes SET used_at = ?3 WHERE id = (SELECT id FROM recovery_codes
       WHERE user_id = ?1 AND code_hash = ?2 AND used_at IS NULL LIMIT 1)`,
  )
    .bind(userId, await hashRecoveryCode(code), nowIso())
    .run();
  return res.meta.changes === 1;
}

async function login(env, request) {
  const ip = clientIp(request);
  await limit(env, "login", `ip:${ip}`);
  const b = await body(request);
  const email = normalizeEmail(b.email);
  await limit(env, "login_id", await identifierKey("login", email));
  const row = await env.DB.prepare("SELECT id, email, password_hash, role, disabled FROM users WHERE email = ?1")
    .bind(email)
    .first();
  if (!row) {
    await burnPasswordCheck(String(b.password || ""));
    throw unauthorized("invalid credentials");
  }
  if (row.disabled) throw forbidden("account disabled");
  const check = await verifyPassword(String(b.password || ""), row.password_hash);
  if (!check.ok) throw unauthorized("invalid credentials");
  if (await isTwoFactorOn(env, row.id)) {
    const code = String(b.totp_code || "").trim();
    if (!code) throw twoFactorRequired();
    if (!(await checkSecondFactor(env, row.id, code))) throw unauthorized("invalid two-factor code");
  }
  if (check.upgrade) {
    await env.DB.prepare("UPDATE users SET password_hash = ?2 WHERE id = ?1").bind(row.id, await hashPassword(b.password)).run();
  }
  return createSession(env, request, row);
}

async function refresh(env, request) {
  await limit(env, "refresh", `ip:${clientIp(request)}`);
  let token = refreshFromCookie(request);
  if (!token) {
    const b = await request.json().catch(() => ({}));
    token = b?.refresh_token;
  }
  if (!token) throw unauthorized("missing refresh token");
  const row = await env.DB.prepare(
    `SELECT s.id AS sid, s.expires_at, u.id, u.email, u.role, u.disabled
     FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.refresh_token_hash = ?1`,
  )
    .bind(await hashToken(token))
    .first();
  if (!row) throw unauthorized("invalid refresh token");
  if (row.disabled) throw forbidden("account disabled");
  if (row.expires_at < nowIso()) {
    await env.DB.prepare("DELETE FROM sessions WHERE id = ?1").bind(row.sid).run();
    throw unauthorized("refresh token expired");
  }
  const next = randomToken();
  const expires = new Date(Date.now() + REFRESH_TTL_DAYS * 86400_000).toISOString();
  await env.DB.prepare("UPDATE sessions SET refresh_token_hash = ?2, expires_at = ?3 WHERE id = ?1")
    .bind(row.sid, await hashToken(next), expires)
    .run();
  return sessionResponse(env, request, row, next);
}

async function logout(env, request) {
  const claims = await authUser(env, request);
  await env.DB.prepare("DELETE FROM sessions WHERE user_id = ?1").bind(claims.sub).run();
  const headers = isDesktop(request) ? {} : { "set-cookie": refreshCookie("deleted", 0) };
  return json({ ok: true }, 200, headers);
}

async function checkPassword(env, userId, password) {
  const row = await env.DB.prepare("SELECT password_hash FROM users WHERE id = ?1").bind(userId).first();
  if (!row) throw unauthorized("user gone");
  if (!(await verifyPassword(String(password || ""), row.password_hash)).ok) throw unauthorized("Wrong password.");
}

async function changePassword(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `password:user:${claims.sub}`);
  const b = await body(request);
  await checkPassword(env, claims.sub, b.current_password);
  validatePassword(b.new_password);
  await env.DB.batch([
    env.DB.prepare("UPDATE users SET password_hash = ?2, updated_at = ?3 WHERE id = ?1").bind(
      claims.sub,
      await hashPassword(b.new_password),
      nowIso(),
    ),
    env.DB.prepare("DELETE FROM sessions WHERE user_id = ?1").bind(claims.sub),
  ]);
  return json({ ok: true });
}

async function deleteAccount(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `delete:user:${claims.sub}`);
  const b = await body(request);
  await checkPassword(env, claims.sub, b.password);
  if (await isTwoFactorOn(env, claims.sub)) {
    if (!b.code || !(await checkSecondFactor(env, claims.sub, String(b.code)))) {
      throw unauthorized("invalid two-factor code");
    }
  }
  await env.DB.batch(
    ["sessions", "vaults", "recovery_codes", "desktop_auth_codes", "shares"].map((t) =>
      env.DB.prepare(`DELETE FROM ${t} WHERE ${t === "shares" ? "owner" : "user_id"} = ?1`).bind(claims.sub),
    ).concat([env.DB.prepare("DELETE FROM users WHERE id = ?1").bind(claims.sub)]),
  );
  return json({ ok: true }, 200, { "set-cookie": refreshCookie("deleted", 0) });
}

async function account(env, request) {
  const claims = await authUser(env, request);
  const row = await env.DB.prepare(
    `SELECT u.email, u.role, u.totp_secret IS NOT NULL AS tfa,
       COALESCE(length(v.kdf_salt)+length(v.verifier)+length(ifnull(v.recovery_envelope,''))+length(v.ciphertext),0) AS bytes
     FROM users u LEFT JOIN vaults v ON v.user_id = u.id WHERE u.id = ?1`,
  )
    .bind(claims.sub)
    .first();
  if (!row) throw unauthorized("user gone");
  return json({
    email: row.email,
    role: row.role,
    plan: "free",
    plan_name: "Free",
    vault_bytes: row.bytes,
    vault_limit_bytes: VAULT_LIMIT_BYTES,
    two_factor_enabled: Boolean(row.tfa),
  });
}

// ---------- two-factor sign-in ----------

async function twoFactorStatus(env, request) {
  const claims = await authUser(env, request);
  const row = await env.DB.prepare(
    `SELECT u.totp_secret IS NOT NULL AS on_,
       (SELECT count(*) FROM recovery_codes r WHERE r.user_id = u.id AND r.used_at IS NULL) AS left_
     FROM users u WHERE u.id = ?1`,
  )
    .bind(claims.sub)
    .first();
  return json({ enabled: Boolean(row?.on_), recovery_codes_left: row?.on_ ? row.left_ : 0 });
}

async function twoFactorSetup(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `2fa:user:${claims.sub}`);
  const b = await body(request);
  await checkPassword(env, claims.sub, b.password);
  if (await isTwoFactorOn(env, claims.sub)) throw conflict("Two-factor sign-in is already on.");
  const secret = newTotpSecret();
  await env.DB.prepare("UPDATE users SET totp_pending_secret = ?2 WHERE id = ?1").bind(claims.sub, secret).run();
  const uri = otpauthUri("RexSystems Cloud", claims.email, secret);
  // The account page draws the QR code itself (qrcode.js), so qr_svg stays empty.
  return json({ secret, otpauth_uri: uri, qr_svg: null });
}

async function storeRecoveryCodes(env, userId) {
  const codes = newRecoveryCodes();
  const now = nowIso();
  const statements = [env.DB.prepare("DELETE FROM recovery_codes WHERE user_id = ?1").bind(userId)];
  for (const code of codes) {
    statements.push(
      env.DB.prepare("INSERT INTO recovery_codes (id, user_id, code_hash, used_at, created_at) VALUES (?1, ?2, ?3, NULL, ?4)").bind(
        crypto.randomUUID(),
        userId,
        await hashRecoveryCode(code),
        now,
      ),
    );
  }
  return { codes, statements };
}

async function twoFactorEnable(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `2fa:user:${claims.sub}`);
  const b = await body(request);
  const row = await env.DB.prepare("SELECT totp_pending_secret, totp_secret IS NOT NULL AS on_ FROM users WHERE id = ?1")
    .bind(claims.sub)
    .first();
  if (row?.on_) throw conflict("Two-factor sign-in is already on.");
  if (!row?.totp_pending_secret) throw bad("Start the setup again.");
  const step = await verifyTotp(row.totp_pending_secret, String(b.code || ""), unixNow(), 0);
  if (step === null) throw bad("That code is not right. Check the time on your phone and try the next code.");
  const { codes, statements } = await storeRecoveryCodes(env, claims.sub);
  await env.DB.batch([
    env.DB.prepare(
      `UPDATE users SET totp_secret = totp_pending_secret, totp_pending_secret = NULL,
         totp_last_step = ?2, updated_at = ?3 WHERE id = ?1 AND totp_secret IS NULL`,
    ).bind(claims.sub, step, nowIso()),
    ...statements,
  ]);
  return json({ enabled: true, recovery_codes: codes });
}

async function checkPasswordAndCode(env, claims, b) {
  await checkPassword(env, claims.sub, b.password);
  if (!(await isTwoFactorOn(env, claims.sub))) throw bad("Two-factor sign-in is off.");
  if (!(await checkSecondFactor(env, claims.sub, String(b.code || "")))) throw unauthorized("invalid two-factor code");
}

async function twoFactorDisable(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `2fa:user:${claims.sub}`);
  await checkPasswordAndCode(env, claims, await body(request));
  await env.DB.batch([
    env.DB.prepare(
      "UPDATE users SET totp_secret = NULL, totp_pending_secret = NULL, totp_last_step = 0, updated_at = ?2 WHERE id = ?1",
    ).bind(claims.sub, nowIso()),
    env.DB.prepare("DELETE FROM recovery_codes WHERE user_id = ?1").bind(claims.sub),
  ]);
  return json({ enabled: false });
}

async function twoFactorNewCodes(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "write", `2fa:user:${claims.sub}`);
  await checkPasswordAndCode(env, claims, await body(request));
  const { codes, statements } = await storeRecoveryCodes(env, claims.sub);
  await env.DB.batch(statements);
  return json({ recovery_codes: codes });
}

// ---------- vault ----------

async function getVault(env, request) {
  const claims = await authUser(env, request);
  const v = await env.DB.prepare(
    "SELECT version, kdf_salt, verifier, recovery_envelope, ciphertext, updated_at FROM vaults WHERE user_id = ?1",
  )
    .bind(claims.sub)
    .first();
  if (!v) return json({ exists: false });
  const size = v.kdf_salt.length + v.verifier.length + (v.recovery_envelope || "").length + v.ciphertext.length;
  const out = { exists: true, version: v.version, kdf_salt: v.kdf_salt, verifier: v.verifier, ciphertext: v.ciphertext, updated_at: v.updated_at, size_bytes: size };
  if (v.recovery_envelope !== null) out.recovery_envelope = v.recovery_envelope;
  return json(out);
}

async function putVault(env, request) {
  const claims = await authUser(env, request);
  const type = (request.headers.get("content-type") || "").split(";")[0].trim().toLowerCase();
  if (type !== "application/json" && !(type.startsWith("application/") && type.endsWith("+json"))) {
    throw bad("Send the vault as JSON.");
  }
  const declared = Number(request.headers.get("content-length") || "0");
  if (declared > VAULT_LIMIT_BYTES + 65536) {
    throw new ApiError(413, "storage_limit", "Vault request exceeds this account's quota.");
  }
  const text = await request.text();
  if (text.length > VAULT_LIMIT_BYTES + 65536) {
    throw new ApiError(413, "storage_limit", "Vault request exceeds this account's quota.");
  }
  let b;
  try {
    b = JSON.parse(text);
  } catch {
    throw bad("Invalid vault JSON.");
  }
  for (const k of ["kdf_salt", "verifier", "ciphertext"]) {
    if (typeof b[k] !== "string") throw bad("Invalid vault JSON.");
  }
  if (b.recovery_envelope != null && typeof b.recovery_envelope !== "string") throw bad("Invalid vault JSON.");
  const size = b.kdf_salt.length + b.verifier.length + (b.recovery_envelope || "").length + b.ciphertext.length;
  if (size > VAULT_LIMIT_BYTES) {
    throw new ApiError(413, "storage_limit", `vault exceeds limit (${size} > ${VAULT_LIMIT_BYTES} bytes)`);
  }
  const expected = Number.isInteger(b.expected_version) ? b.expected_version : 0;
  const now = nowIso();
  // One statement, so the version check and the write cannot interleave.
  const res =
    expected === 0
      ? await env.DB.prepare(
          `INSERT INTO vaults (user_id, version, kdf_salt, verifier, recovery_envelope, ciphertext, updated_at)
           VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(user_id) DO NOTHING`,
        )
          .bind(claims.sub, b.kdf_salt, b.verifier, b.recovery_envelope ?? null, b.ciphertext, now)
          .run()
      : await env.DB.prepare(
          `UPDATE vaults SET version = version + 1, kdf_salt = ?3, verifier = ?4, recovery_envelope = ?5,
             ciphertext = ?6, updated_at = ?7 WHERE user_id = ?1 AND version = ?2`,
        )
          .bind(claims.sub, expected, b.kdf_salt, b.verifier, b.recovery_envelope ?? null, b.ciphertext, now)
          .run();
  if (res.meta.changes !== 1) throw conflict("version_conflict");
  return json({ version: expected + 1 });
}

async function deleteVault(env, request) {
  const claims = await authUser(env, request);
  await env.DB.prepare("DELETE FROM vaults WHERE user_id = ?1").bind(claims.sub).run();
  return json({ ok: true });
}

// ---------- sign-in from the app through the browser (PKCE) ----------

async function pruneDesktopCodes(env) {
  await env.DB.prepare("DELETE FROM desktop_auth_codes WHERE expires_at < ?1").bind(nowIso()).run();
}

async function desktopBegin(env, request) {
  await limit(env, "write", `dbegin:ip:${clientIp(request)}`);
  const b = await body(request);
  const method = String(b.code_challenge_method || "S256").toUpperCase();
  if (method !== "S256") throw bad("unsupported code_challenge_method");
  const challenge = String(b.code_challenge || "");
  if (challenge.length < 43 || challenge.length > 128) throw bad("invalid code_challenge");
  const state = String(b.client_state || "");
  if (state.length < 8 || state.length > 128) throw bad("invalid client_state");
  await pruneDesktopCodes(env);
  const handle = randomToken();
  await env.DB.prepare(
    `INSERT INTO desktop_auth_codes (handle_hash, code_challenge, client_state, code_hash, user_id, created_at, approved_at, expires_at)
     VALUES (?1, ?2, ?3, NULL, NULL, ?4, NULL, ?5)`,
  )
    .bind(await hashToken(handle), challenge, state, nowIso(), new Date(Date.now() + DESKTOP_HANDLE_TTL_SECS * 1000).toISOString())
    .run();
  return json({ handle, expires_in: DESKTOP_HANDLE_TTL_SECS });
}

async function desktopApprove(env, request) {
  await limit(env, "write", `dapprove:ip:${clientIp(request)}`);
  const claims = await authUser(env, request);
  const b = await body(request);
  await pruneDesktopCodes(env);
  const handleHash = await hashToken(String(b.handle || ""));
  const row = await env.DB.prepare(
    "SELECT client_state FROM desktop_auth_codes WHERE handle_hash = ?1 AND approved_at IS NULL",
  )
    .bind(handleHash)
    .first();
  if (!row) throw bad("invalid or expired handle");
  if (row.client_state !== String(b.client_state || "")) throw bad("client_state mismatch");
  const code = randomToken();
  await env.DB.prepare(
    "UPDATE desktop_auth_codes SET code_hash = ?2, user_id = ?3, approved_at = ?4, expires_at = ?5 WHERE handle_hash = ?1",
  )
    .bind(handleHash, await hashToken(code), claims.sub, nowIso(), new Date(Date.now() + DESKTOP_CODE_TTL_SECS * 1000).toISOString())
    .run();
  return json({ code, expires_in: DESKTOP_CODE_TTL_SECS });
}

async function desktopExchange(env, request) {
  await limit(env, "login", `dexchange:ip:${clientIp(request)}`);
  const b = await body(request);
  await pruneDesktopCodes(env);
  const handleHash = await hashToken(String(b.handle || ""));
  const row = await env.DB.prepare(
    "SELECT code_challenge, code_hash, user_id, expires_at FROM desktop_auth_codes WHERE handle_hash = ?1 AND approved_at IS NOT NULL",
  )
    .bind(handleHash)
    .first();
  if (!row) throw bad("invalid or expired code");
  // Spent either way.
  await env.DB.prepare("DELETE FROM desktop_auth_codes WHERE handle_hash = ?1").bind(handleHash).run();
  if (row.expires_at < nowIso() || !row.code_hash || !row.user_id) throw bad("invalid or expired code");
  if (!constantTimeEqual(await hashToken(String(b.code || "")), row.code_hash)) throw bad("invalid or expired code");
  const verifierHash = await sha256(String(b.code_verifier || ""));
  let matches = b64url(verifierHash) === row.code_challenge;
  if (!matches) {
    try {
      const decoded = b64urlDecode(row.code_challenge);
      matches = decoded.length === verifierHash.length && decoded.every((x, i) => x === verifierHash[i]);
    } catch {
      matches = false;
    }
  }
  if (!matches) throw bad("pkce mismatch");
  const user = await env.DB.prepare("SELECT id, email, role, disabled FROM users WHERE id = ?1").bind(row.user_id).first();
  if (!user) throw unauthorized("user gone");
  if (user.disabled) throw forbidden("account disabled");
  return createSession(env, request, user);
}

// ---------- live sharing ----------

const SHARE_ID = /^[0-9a-f]{32}$/;

function shareStub(env, id) {
  return env.SHARES.get(env.SHARES.idFromName(id));
}

async function createShare(env, request) {
  const claims = await authUser(env, request);
  await limit(env, "share", `user:${claims.sub}`);
  const since = unixNow() - SHARE_MAX_AGE_SECS;
  const open = await env.DB.prepare("SELECT count(*) AS n FROM shares WHERE owner = ?1 AND ended = 0 AND created_at > ?2")
    .bind(claims.sub, since)
    .first();
  if ((open?.n ?? 0) >= MAX_SHARES_PER_USER) {
    throw conflict(`You can share up to ${MAX_SHARES_PER_USER} sessions at once. Stop one first.`);
  }
  const id = randomToken().slice(0, 32);
  const hostToken = randomToken();
  await env.DB.prepare("INSERT INTO shares (id, owner, created_at, ended) VALUES (?1, ?2, ?3, 0)").bind(id, claims.sub, unixNow()).run();
  const res = await shareStub(env, id).fetch("https://share/init", {
    method: "POST",
    body: JSON.stringify({ id, owner: claims.sub, host_token_hash: await hashToken(hostToken) }),
  });
  if (!res.ok) throw new Error(`share init failed: ${res.status}`);
  return json({ id, hostToken });
}

async function endShare(env, request, id) {
  const claims = await authUser(env, request);
  const row = await env.DB.prepare("SELECT owner, ended FROM shares WHERE id = ?1").bind(id).first();
  if (!row || row.owner !== claims.sub || row.ended) throw notFound("share not found");
  await shareStub(env, id).fetch("https://share/end", { method: "POST" });
  await env.DB.prepare("UPDATE shares SET ended = 1 WHERE id = ?1").bind(id).run();
  return new Response(null, { status: 204 });
}

function shareSocket(env, request, id, role) {
  if (!SHARE_ID.test(id)) return new Response("share not found", { status: 404 });
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
    return new Response("expected a WebSocket", { status: 426 });
  }
  const url = new URL(request.url);
  const forward = new URL(`https://share/${role}`);
  if (role === "host") forward.searchParams.set("token", url.searchParams.get("token") || "");
  return shareStub(env, id).fetch(new Request(forward, request));
}

async function viewerPage(id) {
  if (!SHARE_ID.test(id)) return new Response("not found", { status: 404 });
  return new Response(await pinnedAsset("viewer.html"), {
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
      "content-security-policy":
        "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'self' ws: wss:; font-src data:; img-src data:; base-uri 'none'; frame-ancestors 'none'",
    },
  });
}

async function asset(name, type) {
  return new Response(await pinnedAsset(name), { headers: { "content-type": type, "cache-control": "public, max-age=86400" } });
}

// ---------- routing ----------

const ROUTES = [
  ["GET", /^\/v1\/health$/, (env) => json({ ok: true, version: VERSION, revision: "cloud", mail_configured: false, instance_name: env.INSTANCE_NAME || "RexSystems Cloud" })],
  [
    "GET",
    /^\/v1\/auth\/config$/,
    (env) =>
      json({
        signup_enabled: true,
        captcha_provider: env.TURNSTILE_SECRET && env.TURNSTILE_SITE_KEY ? "turnstile" : "none",
        captcha_site_key: env.TURNSTILE_SECRET ? env.TURNSTILE_SITE_KEY || "" : "",
      }),
  ],
  ["POST", /^\/v1\/auth\/register$/, register],
  ["POST", /^\/v1\/auth\/login$/, login],
  ["POST", /^\/v1\/auth\/refresh$/, refresh],
  ["POST", /^\/v1\/auth\/logout$/, logout],
  [
    "POST",
    /^\/v1\/auth\/(forgot|reset)-password$/,
    () => {
      throw bad("RexSystems Cloud can't send email yet, so passwords can't be reset by email. Sign in and change it on your account page.");
    },
  ],
  ["POST", /^\/v1\/auth\/desktop\/begin$/, desktopBegin],
  ["POST", /^\/v1\/auth\/desktop\/approve$/, desktopApprove],
  ["POST", /^\/v1\/auth\/desktop\/exchange$/, desktopExchange],
  ["GET", /^\/v1\/account$/, account],
  ["POST", /^\/v1\/account\/password$/, changePassword],
  ["POST", /^\/v1\/account\/delete$/, deleteAccount],
  ["GET", /^\/v1\/account\/2fa$/, twoFactorStatus],
  ["POST", /^\/v1\/account\/2fa\/setup$/, twoFactorSetup],
  ["POST", /^\/v1\/account\/2fa\/enable$/, twoFactorEnable],
  ["POST", /^\/v1\/account\/2fa\/disable$/, twoFactorDisable],
  ["POST", /^\/v1\/account\/2fa\/recovery-codes$/, twoFactorNewCodes],
  ["GET", /^\/v1\/vault$/, getVault],
  ["PUT", /^\/v1\/vault$/, putVault],
  ["DELETE", /^\/v1\/vault$/, deleteVault],
  ["GET", /^\/v1\/ai\/config$/, async (env, request) => (await authUser(env, request), json({ enabled: false, default_model: "", models: [] }))],
  ["POST", /^\/v1\/shares$/, createShare],
  ["DELETE", /^\/v1\/shares\/([0-9a-f]{32})$/, (env, request, m) => endShare(env, request, m[1])],
  ["GET", /^\/v1\/shares\/([^/]+)\/host$/, (env, request, m) => shareSocket(env, request, m[1], "host")],
  ["GET", /^\/v1\/shares\/([^/]+)\/view$/, (env, request, m) => shareSocket(env, request, m[1], "view")],
  ["GET", /^\/s\/assets\/xterm\.js$/, () => asset("xterm.js", "text/javascript; charset=utf-8")],
  ["GET", /^\/s\/assets\/xterm\.css$/, () => asset("xterm.css", "text/css; charset=utf-8")],
  ["GET", /^\/assets\/qrcode\.js$/, () => asset("qrcode.js", "text/javascript; charset=utf-8")],
  ["GET", /^\/s\/([^/]+)\/?$/, (env, request, m) => viewerPage(m[1])],
];

async function handle(request, env) {
  const url = new URL(request.url);
  // The apps reach a server on its own domain at /api (the self-hosted layout
  // behind a reverse proxy), so /api/v1/... is the same API as /v1/....
  const pathname = /^\/api(\/|$)/.test(url.pathname) ? url.pathname.slice(4) || "/" : url.pathname;
  const path = pathname.replace(/\/+$/, "") || "/";
  let pathMatched = false;
  for (const [method, pattern, handler] of ROUTES) {
    const m = path.match(pattern) || pathname.match(pattern);
    if (!m) continue;
    pathMatched = true;
    if (method !== request.method && !(method === "GET" && request.method === "HEAD")) continue;
    return handler(env, request, m);
  }
  if (pathMatched) return json({ error: "method_not_allowed", message: "method not allowed" }, 405);
  if (request.method === "GET" || request.method === "HEAD") {
    const page = await renderPage(path);
    if (page) return page;
  }
  if (path.startsWith("/v1/")) throw notFound("not found");
  return new Response("Not found", { status: 404, headers: { "content-type": "text/plain" } });
}

export default {
  async fetch(request, env) {
    try {
      return await handle(request, env);
    } catch (err) {
      return errorResponse(err);
    }
  },

  // Daily clean-up of what expires.
  async scheduled(_event, env) {
    const now = nowIso();
    await env.DB.batch([
      env.DB.prepare("DELETE FROM sessions WHERE expires_at < ?1").bind(now),
      env.DB.prepare("DELETE FROM desktop_auth_codes WHERE expires_at < ?1").bind(now),
      env.DB.prepare("DELETE FROM rate_limits WHERE window_start < ?1").bind(unixNow() - 86400),
      env.DB.prepare("DELETE FROM shares WHERE ended = 1 OR created_at < ?1").bind(unixNow() - SHARE_MAX_AGE_SECS),
    ]);
  },
};
