// The web pages (sign up, sign in, approve the app's sign-in, account) are
// plain HTML files in public/, served as pinned assets with a strict CSP.

import { pinnedAsset } from "./assets.js";

const PAGES = {
  "/": "index.html",
  "/login": "login.html",
  "/signup": "signup.html",
  "/forgot-password": "forgot-password.html",
  "/authorize": "authorize.html",
  "/account": "account.html",
};

function csp(file) {
  // Only the sign-up page loads Turnstile; only the sign-in approval talks
  // to the app on 127.0.0.1.
  const turnstile = file === "signup.html";
  return [
    "default-src 'none'",
    `script-src 'self' 'unsafe-inline'${turnstile ? " https://challenges.cloudflare.com" : ""}`,
    "style-src 'unsafe-inline'",
    "img-src data:",
    `connect-src 'self'${file === "authorize.html" ? " http://127.0.0.1:*" : ""}`,
    turnstile ? "frame-src https://challenges.cloudflare.com" : "",
    "base-uri 'none'",
    "form-action 'self'",
    "frame-ancestors 'none'",
  ]
    .filter(Boolean)
    .join("; ");
}

export async function renderPage(path) {
  const file = PAGES[path];
  if (!file) return null;
  return new Response(await pinnedAsset(file), {
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "content-security-policy": csp(file),
      "referrer-policy": "no-referrer",
      "x-content-type-options": "nosniff",
    },
  });
}
