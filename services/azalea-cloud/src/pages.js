// The web pages of RexSystems Cloud: create an account, sign in, approve a
// sign-in from the Azalea app, and manage the account (password, two-factor
// sign-in, deleting it). Plain HTML with a little script; the pages call the
// same /v1 API as the apps.

const CSS = `
:root { color-scheme: dark; --bg:#0a0a0a; --panel:#141414; --border:#262626; --text:#fafafa; --muted:#a3a3a3; --danger:#f87171; --ok:#4ade80; }
* { box-sizing: border-box; }
body { margin:0; min-height:100vh; background:var(--bg); color:var(--text); font:15px/1.5 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif; display:flex; align-items:center; justify-content:center; padding:24px; }
main { width:100%; max-width:420px; }
.card { background:var(--panel); border:1px solid var(--border); border-radius:14px; padding:28px; }
h1 { font-size:22px; margin:0 0 6px; letter-spacing:-0.01em; }
h2 { font-size:16px; margin:24px 0 8px; }
p { margin:0 0 14px; color:var(--muted); }
label { display:block; font-size:13px; color:var(--muted); margin:14px 0 6px; }
input { width:100%; padding:10px 12px; border-radius:9px; border:1px solid var(--border); background:#0f0f0f; color:var(--text); font:inherit; }
input:focus { outline:none; border-color:#737373; box-shadow:0 0 0 3px rgba(255,255,255,0.08); }
button, .button { display:inline-flex; align-items:center; justify-content:center; width:100%; margin-top:18px; padding:10px 14px; border-radius:9px; border:1px solid transparent; background:#fafafa; color:#000; font:inherit; font-weight:600; cursor:pointer; text-decoration:none; }
button:hover, .button:hover { background:#e5e5e5; }
button.secondary { background:transparent; color:var(--text); border-color:var(--border); }
button.secondary:hover { background:rgba(255,255,255,0.06); }
button.danger { background:transparent; color:var(--danger); border-color:#7f1d1d; }
button:disabled { opacity:0.55; cursor:default; }
a { color:var(--text); }
.links { margin-top:18px; font-size:14px; color:var(--muted); text-align:center; }
.error { color:var(--danger); font-size:14px; margin-top:14px; min-height:1em; }
.notice { color:var(--ok); font-size:14px; margin-top:14px; }
.brand { display:flex; align-items:center; gap:10px; margin-bottom:20px; font-weight:600; }
.brand img { width:28px; height:28px; }
.row { display:flex; gap:10px; }
.row button { margin-top:10px; }
code, .codes { font-family: ui-monospace, "JetBrains Mono", monospace; }
.codes { display:grid; grid-template-columns:1fr 1fr; gap:6px; padding:12px; border:1px solid var(--border); border-radius:9px; margin:10px 0; }
.qr { background:#fff; border-radius:9px; padding:8px; width:200px; margin:10px auto; }
.qr svg { display:block; width:100%; height:auto; }
.hidden { display:none !important; }
hr { border:0; border-top:1px solid var(--border); margin:24px 0; }
.foot { margin-top:16px; text-align:center; font-size:12px; color:#737373; }
`;

const LOGO = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="28" height="28" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M12 3c2.5 2.6 2.5 6 0 8.6C9.5 9 9.5 5.6 12 3Z"/><path d="M12 11.6c3.4-1.4 6.6-.3 8 2.7-3.4 1.4-6.6.3-8-2.7Z"/><path d="M12 11.6c-3.4-1.4-6.6-.3-8 2.7 3.4 1.4 6.6.3 8-2.7Z"/><path d="M12 11.6V21"/></svg>`;

// Shared script: the access token lives in sessionStorage, the refresh token
// in an HttpOnly cookie the server sets.
const COMMON = `
const api = async (path, opts = {}) => {
  const headers = { "content-type": "application/json", ...(opts.headers || {}) };
  const token = sessionStorage.getItem("azalea_access");
  if (opts.auth && token) headers.authorization = "Bearer " + token;
  const res = await fetch(path, { method: opts.method || "GET", headers, body: opts.body ? JSON.stringify(opts.body) : undefined, credentials: "same-origin" });
  let data = {};
  try { data = await res.json(); } catch {}
  if (!res.ok) { const e = new Error(data.message || ("Request failed (" + res.status + ")")); e.code = data.error; e.status = res.status; throw e; }
  return data;
};
const keep = (s) => { sessionStorage.setItem("azalea_access", s.access_token); sessionStorage.setItem("azalea_email", s.user.email); };
async function ensureSession() {
  try { keep(await api("/v1/auth/refresh", { method: "POST", body: {} })); return true; } catch { return false; }
}
const $ = (id) => document.getElementById(id);
const show = (id, on = true) => $(id).classList.toggle("hidden", !on);
const err = (e) => { $("error").textContent = e ? (e.message || String(e)) : ""; };
const nextUrl = () => { const n = new URLSearchParams(location.search).get("next") || "/account"; return n.startsWith("/") && !n.startsWith("//") ? n : "/account"; };
`;

function page(title, body, script, { turnstile = false, scripts = [] } = {}) {
  const csp = [
    "default-src 'none'",
    `script-src 'self' 'unsafe-inline'${turnstile ? " https://challenges.cloudflare.com" : ""}`,
    "style-src 'unsafe-inline'",
    "img-src data:",
    "connect-src 'self' http://127.0.0.1:*",
    turnstile ? "frame-src https://challenges.cloudflare.com" : "",
    "base-uri 'none'",
    "form-action 'self'",
    "frame-ancestors 'none'",
  ]
    .filter(Boolean)
    .join("; ");
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title} · RexSystems Cloud</title><style>${CSS}</style>
${turnstile ? '<script src="https://challenges.cloudflare.com/turnstile/v0/api.js" async defer></script>' : ""}
${scripts.map((src) => `<script src="${src}"></script>`).join("")}
</head><body><main><div class="card"><div class="brand">${LOGO}<span>RexSystems Cloud</span></div>${body}</div>
<div class="foot">Sync for <a href="https://github.com/rexsystems/azalea">Azalea</a>. Your hosts and keys are encrypted on your device before they reach this server.</div></main>
<script>${COMMON}${script}</script></body></html>`;
  return new Response(html, {
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "content-security-policy": csp,
      "referrer-policy": "no-referrer",
      "x-content-type-options": "nosniff",
    },
  });
}

const HOME = () =>
  page(
    "Home",
    `<h1>Your Azalea hosts on every device</h1>
<p>RexSystems Cloud keeps your Azalea hosts, keys and snippets in sync between your computers and your phone. Everything is encrypted with your passphrase on your device first, so this server can't read it.</p>
<a class="button" href="/signup">Create an account</a>
<div class="links">Already have one? <a href="/login">Sign in</a></div>
<hr><p>In Azalea, open the account menu, choose <b>Add account</b> and then <b>RexSystems Cloud</b>.</p>`,
    `ensureSession().then((ok) => { if (ok) location.replace("/account"); });`,
  );

const LOGIN = () =>
  page(
    "Sign in",
    `<h1>Sign in</h1><p>Use your RexSystems Cloud account.</p>
<form id="form"><label for="email">Email</label><input id="email" type="email" autocomplete="username" required>
<label for="password">Password</label><input id="password" type="password" autocomplete="current-password" required>
<div id="codeBox" class="hidden"><label for="code">Two-factor code</label><input id="code" inputmode="numeric" autocomplete="one-time-code" placeholder="Code from your authenticator app, or a recovery code"></div>
<button id="submit" type="submit">Sign in</button><div id="error" class="error" role="alert"></div></form>
<div class="links">New here? <a id="signupLink" href="/signup">Create an account</a></div>`,
    `$("signupLink").href = "/signup" + location.search;
ensureSession().then((ok) => { if (ok) location.replace(nextUrl()); });
$("form").addEventListener("submit", async (e) => {
  e.preventDefault(); err(); $("submit").disabled = true;
  try {
    const body = { email: $("email").value, password: $("password").value };
    if (!$("codeBox").classList.contains("hidden")) body.totp_code = $("code").value;
    keep(await api("/v1/auth/login", { method: "POST", body }));
    location.replace(nextUrl());
  } catch (e2) {
    if (e2.code === "two_factor_required") { show("codeBox"); $("code").focus(); err(); }
    else err(e2);
  } finally { $("submit").disabled = false; }
});`,
  );

const SIGNUP = (env) =>
  page(
    "Create an account",
    `<h1>Create an account</h1><p>Free. Your data is encrypted on your device with a passphrase you choose in Azalea.</p>
<form id="form"><label for="email">Email</label><input id="email" type="email" autocomplete="username" required>
<label for="password">Password</label><input id="password" type="password" autocomplete="new-password" minlength="8" required>
<label for="password2">Password again</label><input id="password2" type="password" autocomplete="new-password" minlength="8" required>
${env.TURNSTILE_SITE_KEY && env.TURNSTILE_SECRET ? `<div class="cf-turnstile" data-sitekey="${env.TURNSTILE_SITE_KEY}" data-theme="dark" style="margin-top:14px"></div>` : ""}
<button id="submit" type="submit">Create account</button><div id="error" class="error" role="alert"></div></form>
<div class="links">Already have one? <a id="loginLink" href="/login">Sign in</a></div>`,
    `$("loginLink").href = "/login" + location.search;
$("form").addEventListener("submit", async (e) => {
  e.preventDefault(); err();
  if ($("password").value !== $("password2").value) { err(new Error("The passwords don't match.")); return; }
  $("submit").disabled = true;
  try {
    const token = document.querySelector('[name="cf-turnstile-response"]')?.value;
    keep(await api("/v1/auth/register", { method: "POST", body: { email: $("email").value, password: $("password").value, captcha_token: token || null } }));
    location.replace(nextUrl());
  } catch (e2) {
    err(e2);
    if (window.turnstile) window.turnstile.reset();
  } finally { $("submit").disabled = false; }
});`,
    { turnstile: Boolean(env.TURNSTILE_SITE_KEY && env.TURNSTILE_SECRET) },
  );

const FORGOT = () =>
  page(
    "Forgot password",
    `<h1>Forgot your password?</h1>
<p>RexSystems Cloud can't send email yet, so a password can't be reset by email.</p>
<p>If you're still signed in on a device, you can change it on your account page. Otherwise you can make a new account and set up sync again; your hosts stay on your devices.</p>
<a class="button" href="/login">Back to sign in</a>`,
    "",
  );

const AUTHORIZE = () =>
  page(
    "Sign in to Azalea",
    `<div id="checking"><h1>One moment…</h1></div>
<div id="ready" class="hidden"><h1>Sign in to Azalea?</h1><p>The Azalea app on this device asked to sign in as <b id="who"></b>.</p>
<p>Only continue if you just started the sign-in in Azalea.</p>
<button id="approve">Sign in to Azalea</button><button id="cancel" class="secondary">Cancel</button></div>
<div id="manual" class="hidden"><h1>Enter this code in Azalea</h1><p>The app didn't answer. Paste this code into the sign-in window in Azalea. It works for one minute.</p>
<div class="codes" style="grid-template-columns:1fr"><code id="code"></code></div></div>
<div id="done" class="hidden"><h1>You're signed in</h1><p>Go back to Azalea. You can close this tab.</p></div>
<div id="error" class="error" role="alert"></div>`,
    `const q = new URLSearchParams(location.search);
const port = q.get("port"), state = q.get("state"), handle = q.get("handle");
const valid = /^\\d+$/.test(port || "") && +port >= 1024 && +port <= 65535 && state && state.length >= 8 && state.length <= 128 && /^[a-f0-9]{16,128}$/i.test(handle || "");
(async () => {
  if (!valid) { show("checking", false); err(new Error("This link is missing its sign-in details. Start the sign-in again from Azalea.")); return; }
  if (!(await ensureSession())) { location.replace("/login?next=" + encodeURIComponent(location.pathname + location.search)); return; }
  $("who").textContent = sessionStorage.getItem("azalea_email") || "you";
  show("checking", false); show("ready");
})();
$("cancel").onclick = () => { show("ready", false); err(new Error("Sign-in cancelled. You can close this tab.")); };
$("approve").onclick = async () => {
  $("approve").disabled = true; err();
  let code;
  try {
    code = (await api("/v1/auth/desktop/approve", { method: "POST", auth: true, body: { handle, client_state: state } })).code;
  } catch (e) { $("approve").disabled = false; err(e); return; }
  try {
    const res = await fetch("http://127.0.0.1:" + port + "/callback", { method: "POST", headers: { "content-type": "text/plain;charset=UTF-8" }, body: JSON.stringify({ state, code }), signal: AbortSignal.timeout(8000) });
    if (!res.ok) throw new Error("rejected");
    show("ready", false); show("done");
  } catch {
    show("ready", false); $("code").textContent = code; show("manual");
  }
};`,
  );

const ACCOUNT = () =>
  page(
    "Account",
    `<div id="main" class="hidden"><h1>Your account</h1><p id="email"></p><p id="usage"></p>
<h2>Two-factor sign-in</h2><p id="tfaState"></p>
<div id="tfaOff" class="hidden"><label for="tfaPass">Password</label><input id="tfaPass" type="password" autocomplete="current-password"><button id="tfaStart" class="secondary">Turn on two-factor sign-in</button></div>
<div id="tfaSetup" class="hidden"><p>Scan this with your authenticator app, or type the key into it. Then enter the code it shows.</p><div class="qr" id="qr"></div>
<p style="text-align:center"><code id="secret"></code></p><label for="tfaCode">Code</label><input id="tfaCode" inputmode="numeric" autocomplete="one-time-code"><button id="tfaEnable">Turn it on</button></div>
<div id="tfaCodes" class="hidden"><p>Save these recovery codes somewhere safe. Each one signs you in once if you lose your phone.</p><div class="codes" id="codes"></div></div>
<div id="tfaOn" class="hidden"><label for="tfaOnPass">Password</label><input id="tfaOnPass" type="password" autocomplete="current-password"><label for="tfaOnCode">Code</label><input id="tfaOnCode" autocomplete="one-time-code" placeholder="Authenticator or recovery code">
<div class="row"><button id="tfaNewCodes" class="secondary">New recovery codes</button><button id="tfaDisable" class="danger">Turn off</button></div></div>
<h2>Password</h2><label for="curPass">Current password</label><input id="curPass" type="password" autocomplete="current-password"><label for="newPass">New password</label><input id="newPass" type="password" autocomplete="new-password" minlength="8"><button id="changePass" class="secondary">Change password</button>
<h2>Delete account</h2><p>Deletes this account and the synced copy of your data. What's on your devices stays.</p><label for="delPass">Password</label><input id="delPass" type="password" autocomplete="current-password"><div id="delCodeBox" class="hidden"><label for="delCode">Two-factor code</label><input id="delCode" autocomplete="one-time-code"></div><button id="delete" class="danger">Delete my account</button>
<hr><button id="logout" class="secondary">Sign out everywhere</button>
<div id="notice" class="notice"></div></div><div id="error" class="error" role="alert"></div>`,
    `const kb = (n) => n < 1024 ? n + " bytes" : (n / 1024).toFixed(1) + " KB";
let tfa = false;
async function load() {
  if (!(await ensureSession())) { location.replace("/login?next=/account"); return; }
  const a = await api("/v1/account", { auth: true });
  $("email").textContent = "Signed in as " + a.email + ".";
  $("usage").textContent = a.vault_bytes ? "Synced data: " + kb(a.vault_bytes) + " of " + kb(a.vault_limit_bytes) + "." : "Nothing synced yet. Turn on sync in Azalea.";
  const s = await api("/v1/account/2fa", { auth: true });
  tfa = s.enabled;
  $("tfaState").textContent = s.enabled ? "On. " + s.recovery_codes_left + " recovery codes left." : "Off. Turn it on to ask for a code from your phone when you sign in.";
  show("tfaOff", !s.enabled); show("tfaOn", s.enabled); show("tfaSetup", false); show("delCodeBox", s.enabled);
  show("main");
}
const note = (t) => { $("notice").textContent = t; err(); };
const act = (id, fn) => $(id).addEventListener("click", async () => { $(id).disabled = true; err(); $("notice").textContent = ""; try { await fn(); } catch (e) { err(e); } finally { $(id).disabled = false; } });
const showCodes = (codes) => { $("codes").innerHTML = ""; for (const c of codes) { const el = document.createElement("code"); el.textContent = c; $("codes").appendChild(el); } show("tfaCodes"); };
act("tfaStart", async () => {
  const r = await api("/v1/account/2fa/setup", { method: "POST", auth: true, body: { password: $("tfaPass").value } });
  if (r.qr_svg) $("qr").innerHTML = r.qr_svg;
  else if (window.qrcode) { const qr = qrcode(0, "M"); qr.addData(r.otpauth_uri, "Byte"); qr.make(); $("qr").innerHTML = qr.createSvgTag({ cellSize: 4, margin: 4, scalable: true }); }
  $("secret").textContent = r.secret; show("tfaOff", false); show("tfaSetup"); $("tfaCode").focus();
});
act("tfaEnable", async () => {
  const r = await api("/v1/account/2fa/enable", { method: "POST", auth: true, body: { code: $("tfaCode").value } });
  await load(); showCodes(r.recovery_codes); note("Two-factor sign-in is on.");
});
act("tfaNewCodes", async () => {
  const r = await api("/v1/account/2fa/recovery-codes", { method: "POST", auth: true, body: { password: $("tfaOnPass").value, code: $("tfaOnCode").value } });
  showCodes(r.recovery_codes); await load(); note("New recovery codes made. The old ones no longer work.");
});
act("tfaDisable", async () => {
  await api("/v1/account/2fa/disable", { method: "POST", auth: true, body: { password: $("tfaOnPass").value, code: $("tfaOnCode").value } });
  show("tfaCodes", false); await load(); note("Two-factor sign-in is off.");
});
act("changePass", async () => {
  await api("/v1/account/password", { method: "POST", auth: true, body: { current_password: $("curPass").value, new_password: $("newPass").value } });
  sessionStorage.clear(); location.replace("/login?next=/account");
});
act("delete", async () => {
  if (!confirm("Delete this account and its synced data? This can't be undone.")) return;
  await api("/v1/account/delete", { method: "POST", auth: true, body: { password: $("delPass").value, code: tfa ? $("delCode").value : undefined } });
  sessionStorage.clear(); location.replace("/");
});
act("logout", async () => { await api("/v1/auth/logout", { method: "POST", auth: true }); sessionStorage.clear(); location.replace("/login"); });
load().catch(err);`,
    { scripts: ["/assets/qrcode.js"] },
  );

const PAGES = {
  "/": HOME,
  "/login": LOGIN,
  "/signup": SIGNUP,
  "/forgot-password": FORGOT,
  "/authorize": AUTHORIZE,
  "/account": ACCOUNT,
};

export function renderPage(path, env) {
  const make = PAGES[path];
  return make ? make(env) : null;
}
