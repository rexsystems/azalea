// Hashing, tokens, JWTs and TOTP on WebCrypto, matching azalea-server's
// formats so the apps cannot tell the two apart.

const enc = new TextEncoder();

export function hex(bytes) {
  return [...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export function b64url(bytes) {
  let s = "";
  for (const b of new Uint8Array(bytes)) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function b64urlDecode(text) {
  const s = text.replace(/-/g, "+").replace(/_/g, "/");
  const padded = s + "=".repeat((4 - (s.length % 4)) % 4);
  const bin = atob(padded);
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}

export function randomBytes(n) {
  return crypto.getRandomValues(new Uint8Array(n));
}

/** 64 hex characters, like azalea-server's random_token(). */
export function randomToken() {
  return hex(randomBytes(32));
}

export async function sha256(data) {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", typeof data === "string" ? enc.encode(data) : data));
}

/** SHA-256 hex of a token, how tokens are stored. */
export async function hashToken(token) {
  return hex(await sha256(token));
}

export function constantTimeEqual(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

// ---------- passwords ----------
//
// PBKDF2-SHA256 in WebCrypto: Argon2 does not fit the CPU time a Worker gets.
// Stored as pbkdf2-sha256$<iterations>$<salt b64url>$<hash b64url>, so the
// count can rise later (hashes are upgraded at the next sign-in).

export const PASSWORD_ITERATIONS = 40000;

async function pbkdf2(password, salt, iterations) {
  const key = await crypto.subtle.importKey("raw", enc.encode(password), "PBKDF2", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations }, key, 256);
  return new Uint8Array(bits);
}

export async function hashPassword(password) {
  const salt = randomBytes(16);
  const hash = await pbkdf2(password, salt, PASSWORD_ITERATIONS);
  return `pbkdf2-sha256$${PASSWORD_ITERATIONS}$${b64url(salt)}$${b64url(hash)}`;
}

/** Returns { ok, upgrade } where upgrade means the hash should be redone. */
export async function verifyPassword(password, stored) {
  const parts = String(stored).split("$");
  if (parts.length !== 4 || parts[0] !== "pbkdf2-sha256") return { ok: false, upgrade: false };
  const iterations = Number(parts[1]);
  if (!Number.isInteger(iterations) || iterations < 1000 || iterations > 100000) {
    return { ok: false, upgrade: false };
  }
  const hash = await pbkdf2(password, b64urlDecode(parts[2]), iterations);
  const ok = constantTimeEqual(b64url(hash), parts[3]);
  return { ok, upgrade: ok && iterations < PASSWORD_ITERATIONS };
}

/** Spends the same time as a real check, for unknown accounts. */
export async function burnPasswordCheck(password) {
  await pbkdf2(password, new Uint8Array(16), PASSWORD_ITERATIONS);
}

// ---------- access tokens (HS256 JWT) ----------

export const ACCESS_TTL_SECS = 600;
export const REFRESH_TTL_DAYS = 30;

async function hmacKey(secret) {
  return crypto.subtle.importKey("raw", enc.encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
}

export async function issueAccessToken(secret, user) {
  const now = Math.floor(Date.now() / 1000);
  const header = b64url(enc.encode(JSON.stringify({ alg: "HS256", typ: "JWT" })));
  const payload = b64url(
    enc.encode(JSON.stringify({ sub: user.id, email: user.email, role: user.role, iat: now, exp: now + ACCESS_TTL_SECS })),
  );
  const sig = await crypto.subtle.sign("HMAC", await hmacKey(secret), enc.encode(`${header}.${payload}`));
  return `${header}.${payload}.${b64url(sig)}`;
}

/** The token's claims, or null when it is forged, malformed or expired. */
export async function verifyAccessToken(secret, token) {
  const parts = String(token).split(".");
  if (parts.length !== 3) return null;
  let header;
  try {
    header = JSON.parse(new TextDecoder().decode(b64urlDecode(parts[0])));
  } catch {
    return null;
  }
  if (header?.alg !== "HS256") return null;
  const ok = await crypto.subtle.verify(
    "HMAC",
    await hmacKey(secret),
    b64urlDecode(parts[2]),
    enc.encode(`${parts[0]}.${parts[1]}`),
  );
  if (!ok) return null;
  let claims;
  try {
    claims = JSON.parse(new TextDecoder().decode(b64urlDecode(parts[1])));
  } catch {
    return null;
  }
  if (typeof claims?.exp !== "number" || claims.exp < Math.floor(Date.now() / 1000)) return null;
  return claims;
}

// ---------- TOTP (RFC 6238, SHA-1, 6 digits, 30 s) ----------

const B32 = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

export function base32Encode(bytes) {
  let bits = 0;
  let value = 0;
  let out = "";
  for (const b of bytes) {
    value = (value << 8) | b;
    bits += 8;
    while (bits >= 5) {
      out += B32[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
  }
  if (bits > 0) out += B32[(value << (5 - bits)) & 31];
  return out;
}

export function base32Decode(text) {
  const clean = text.replace(/[\s=]/g, "").toUpperCase();
  let bits = 0;
  let value = 0;
  const out = [];
  for (const c of clean) {
    const i = B32.indexOf(c);
    if (i < 0) return null;
    value = (value << 5) | i;
    bits += 5;
    if (bits >= 8) {
      out.push((value >>> (bits - 8)) & 255);
      bits -= 8;
    }
  }
  return new Uint8Array(out);
}

export function newTotpSecret() {
  return base32Encode(randomBytes(20));
}

async function codeAt(secret, step) {
  const key = await crypto.subtle.importKey("raw", secret, { name: "HMAC", hash: "SHA-1" }, false, ["sign"]);
  const msg = new Uint8Array(8);
  let s = BigInt(step);
  for (let i = 7; i >= 0; i--) {
    msg[i] = Number(s & 255n);
    s >>= 8n;
  }
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", key, msg));
  const offset = mac[19] & 15;
  const bin = ((mac[offset] & 127) << 24) | (mac[offset + 1] << 16) | (mac[offset + 2] << 8) | mac[offset + 3];
  return bin % 1000000;
}

export function normalizeCode(code) {
  return String(code).replace(/[\s-]/g, "").toLowerCase();
}

export function looksLikeAppCode(code) {
  return /^\d{6}$/.test(normalizeCode(code));
}

/** The step the code matched (one step of drift each way), newer than lastStep, or null. */
export async function verifyTotp(secretB32, code, unixSecs, lastStep) {
  const secret = base32Decode(secretB32);
  const c = normalizeCode(code);
  if (!secret || !/^\d{6}$/.test(c)) return null;
  const wanted = Number(c);
  const now = Math.floor(unixSecs / 30);
  let matched = null;
  for (let step = Math.max(0, now - 1); step <= now + 1; step++) {
    const ok = (await codeAt(secret, step)) === wanted;
    if (ok && step > lastStep && matched === null) matched = step;
  }
  return matched;
}

export { codeAt as totpCodeAt };

export function otpauthUri(issuer, account, secret) {
  const pe = (s) =>
    [...enc.encode(s)]
      .map((b) => (/[A-Za-z0-9\-._~@]/.test(String.fromCharCode(b)) ? String.fromCharCode(b) : `%${b.toString(16).toUpperCase().padStart(2, "0")}`))
      .join("");
  return `otpauth://totp/${pe(issuer)}:${pe(account)}?secret=${secret}&issuer=${pe(issuer)}&algorithm=SHA1&digits=6&period=30`;
}

export function newRecoveryCodes() {
  const alphabet = "abcdefghjkmnpqrstuvwxyz23456789";
  const fair = 256 - (256 % alphabet.length);
  const codes = [];
  for (let n = 0; n < 10; n++) {
    let s = "";
    while (s.length < 10) {
      // Bytes past the last full round of the alphabet would make its first
      // letters more likely.
      for (const b of randomBytes(16)) {
        if (b < fair && s.length < 10) s += alphabet[b % alphabet.length];
      }
    }
    s = `${s.slice(0, 5)}-${s.slice(5)}`;
    codes.push(s);
  }
  return codes;
}

export async function hashRecoveryCode(code) {
  return hashToken(`recovery:${normalizeCode(code)}`);
}
