# RexSystems Cloud (azalea-cloud)

Azalea's sync server as a Cloudflare Worker, at
<https://azalea-cloud.rexsystems.me>. It speaks the same HTTP API as
[`azalea-server`](../azalea-server) for everything the apps use, so the
"RexSystems Cloud" choice in Azalea is the self-hosted flow with this address
filled in.

| Part | Where |
| --- | --- |
| Accounts, sessions, two-factor sign-in, vaults | D1 (`schema.sql`) |
| Live terminal sharing | one Durable Object per share (`src/share.js`) |
| Web pages: sign up, sign in, approve the app's sign-in, account | `src/pages.js` |
| xterm.js, the share viewer and the QR code script | fetched from this repo at a pinned commit and checked against SHA-256 (`src/assets.js`) |

What it does not have, compared with `azalea-server`: email (no password
reset by mail), the admin dashboard, plans other than one free tier (1 MB of
synced data), and the AI proxy. Passwords are hashed with PBKDF2-SHA256 in
WebCrypto instead of Argon2, which does not fit the CPU time of a Worker on
the free plan; hashes carry their iteration count and are upgraded at sign-in
when it rises.

Everything runs on Cloudflare's free plan: Workers, D1, SQLite-backed Durable
Objects with hibernating WebSockets, Turnstile and a daily cron that clears
expired rows.

## Local run and tests

```sh
npx wrangler d1 execute azalea-cloud --local --file schema.sql
printf 'JWT_SECRET=dev\nLOCAL_TEST_NO_LIMITS=1\n' > .dev.vars
npx wrangler dev --local
node test/e2e.mjs http://127.0.0.1:8787
```

`LOCAL_TEST_NO_LIMITS` turns the rate limits off for the test run only; it is
never set on the deployed Worker.

## Deploying

`wrangler.toml` describes the deployment. Set `database_id` to the D1
database's id, then:

```sh
npx wrangler d1 execute azalea-cloud --remote --file schema.sql
npx wrangler secret put JWT_SECRET
npx wrangler secret put TURNSTILE_SECRET   # optional: a check on sign-up
npx wrangler deploy
```

The pages in `public/`, the share viewer and the vendored scripts are served
from this repository at the commit named in `src/assets.js`, and each one is
checked against its SHA-256 there. After changing one of them, push it, then
set `COMMIT` to that commit and update the hash (`sha256sum public/*.html`)
before deploying.

The live instance is https://azalea-cloud.rexsystems.me (Workers free plan,
D1, one Durable Object class for live shares).

`TURNSTILE_SITE_KEY` is a plain variable next to it. Changing `JWT_SECRET`
signs everyone out of the web pages; the apps sign in again with their refresh
tokens.
