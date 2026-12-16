# Azalea dependency audit: findings and exceptions

The [Audit workflow](../.github/workflows/audit.yml) checks every lockfile that
ships, each Monday and whenever one changes. It fails on a known vulnerability.
This page lists what we accept and why. Last reviewed on 2026-12-17.

To run it yourself (`cargo install cargo-audit` first):

```bash
cargo audit                                        # desktop app
(cd services/azalea-server && cargo audit)         # sync server
(cd apps/azalea-server-web && npm audit --omit=dev --no-workspaces)
```

## Desktop app (`Cargo.lock`)

No known vulnerabilities.

The app ships `glib` 0.18.5 with the fix for
[RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429) applied on
top, because the GTK 3 tray icon stops at that version. See
[AZALEA-PATCH.md](../apps/desktop/src-tauri/patches/glib/AZALEA-PATCH.md).
Scanners that only read version numbers may still report it.

Unmaintained crates, all without a known vulnerability:

| Advisory | Crate |
|---|---|
| [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543) | `chrono` (used directly) |
| [RUSTSEC-2025-0057](https://rustsec.org/advisories/RUSTSEC-2025-0057) | `fxhash` |
| [RUSTSEC-2024-0384](https://rustsec.org/advisories/RUSTSEC-2024-0384) | `instant` |
| [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436) | `paste` |
| [RUSTSEC-2024-0370](https://rustsec.org/advisories/RUSTSEC-2024-0370) | `proc-macro-error` (build time only) |
| [RUSTSEC-2025-0134](https://rustsec.org/advisories/RUSTSEC-2025-0134) | `rustls-pemfile` |
| [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192) | `ttf-parser` |
| [RUSTSEC-2026-0371](https://rustsec.org/advisories/RUSTSEC-2026-0371) | `zbus_names` |
| [RUSTSEC-2026-0370](https://rustsec.org/advisories/RUSTSEC-2026-0370), [RUSTSEC-2026-0372](https://rustsec.org/advisories/RUSTSEC-2026-0372) | `zvariant`, `zvariant_derive` |

## Sync server (`services/azalea-server/Cargo.lock`)

No known vulnerabilities. `chrono` is unmaintained, as above.

Fixed in the 2026-12-17 review:

- `serde_json` ([RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650)
  and two more): parsing deeply nested JSON could overflow the stack
- SQLite ([RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459),
  CVE-2026-119375), through `rusqlite` 0.44. The desktop app had it too
- `rustls-webpki` and `webpki-roots`: certificates from distrusted issuers could
  be accepted
- `quinn-proto`, `quinn-udp`, `url` and `tokio`

## Web dashboard (`apps/azalea-server-web`)

No known vulnerabilities in production dependencies.

## Earlier Tauri app (`apps/desktop`)

Not part of desktop releases, and not covered by the workflow. The unsigned
phone test builds still come from it.

## Adding an exception

1. Check that the problem cannot be reached in Azalea. An exploitable finding
   gets a fix, not an exception.
2. Add the advisory to `.cargo/audit.toml` next to the lockfile, and a row here
   with the crate, the version and the reason.
3. If another crate brings it in, name that crate.
