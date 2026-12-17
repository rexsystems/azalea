# Azalea security audit: findings and exceptions

Known third-party dependency vulnerabilities at the last security review.
Every entry has an acceptance rationale below or a tracked upgrade.

Reproduce the sweep:

```bash
cargo audit                                   # repo root: azalea-core + azalea-gpui, the desktop app that ships
cd services/azalea-server && cargo audit
cd apps/desktop/src-tauri && cargo audit      # earlier Tauri app, still built for Android and iOS
cd apps/desktop && npm audit --omit=dev
cd apps/azalea-server-web && npm audit --omit=dev
```

Since the GPUI port the desktop app is built from the root Cargo workspace
(`Cargo.lock` at the repo root), not from `apps/desktop/src-tauri`. Audit the
root workspace first; its findings go in the section below. Dependabot alerts
on the root `Cargo.lock` cover it between reviews.

`cargo audit` reads from https://github.com/RustSec/advisory-db. Install with
`cargo install cargo-audit` if it is not on your PATH.

## Desktop app (root workspace: `crates/azalea-core`, `apps/azalea-gpui`)

Not yet reviewed with `cargo audit` in this file: record the findings from the
next run here. Expect the `rsa` advisory listed for the phone app below as
well: `rsa` 0.10.0 is in the root `Cargo.lock`, and RUSTSEC-2023-0071 has no
fixed release.

## Server (`services/azalea-server`)

Currently clean. Re-run `cargo audit` before every release.

## Phone app (`apps/desktop/src-tauri`, formerly the desktop app)

### Vulnerabilities

| ID | Crate @ Version | Severity | Fixed in | Status |
|---|---|---|---|---|
| [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071) | `rsa` 0.10.0-rc.18 | medium 5.9 | no fix available | Accepted |

**RUSTSEC-2023-0071 (rsa Marvin attack).** Timing side-channel on PKCS#1 v1.5
RSA decrypt. Exploitation needs many precise timing measurements of RSA
operations. Azalea uses RSA only during SSH host-key verification and when the
user exports or imports an RSA private key locally. The attacker model is a
remote network adversary; they cannot make repeated timing measurements of
local disk-level operations. No fixed release upstream yet. We will pick up the
fix when the `rsa` crate publishes one.

**Closed - RUSTSEC-2026-015{3,4} (russh unbounded allocations).** Desktop now
depends on `russh` 0.63.3 / `russh-sftp` 3.0.1 from crates.io (keys live under
`russh::keys`; the local `patches/russh` path patch was removed). Both advisories
are fixed in russh ≥ 0.60.3. Strict KEX/cipher/MAC preferences remain in
`apps/desktop/src-tauri/src/sessions/manager.rs` `strict_ssh_preferences`.

### Warnings (unmaintained / unsound / yanked)

| ID | Crate | Category |
|---|---|---|
| [RUSTSEC-2024-0370](https://rustsec.org/advisories/RUSTSEC-2024-0370) | `proc-macro-error` 1.0.4 | unmaintained (build-time only) |
| [RUSTSEC-2025-0081](https://rustsec.org/advisories/RUSTSEC-2025-0081) | `unic-char-property` 0.9.0 | unmaintained (transitive) |
| [RUSTSEC-2025-0075](https://rustsec.org/advisories/RUSTSEC-2025-0075) | `unic-char-range` 0.9.0 | unmaintained (transitive) |
| [RUSTSEC-2025-0080](https://rustsec.org/advisories/RUSTSEC-2025-0080) | `unic-common` 0.9.0 | unmaintained (transitive) |
| [RUSTSEC-2025-0100](https://rustsec.org/advisories/RUSTSEC-2025-0100) | `unic-ucd-ident` 0.9.0 | unmaintained (transitive) |
| [RUSTSEC-2025-0098](https://rustsec.org/advisories/RUSTSEC-2025-0098) | `unic-ucd-version` 0.9.0 | unmaintained (transitive) |
| [RUSTSEC-2026-0221](https://rustsec.org/advisories/RUSTSEC-2026-0221) | `event-listener` 5.4.1 | unsound (transitive) |
| [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429) | `glib` 0.18.5 | unsound (transitive from tauri) |
| yanked | `chacha20` 0.10.1 | yanked (transitive from `aes-gcm` chain) |
| yanked | `spin` 0.9.8 | yanked (transitive) |

Azalea does not import these directly. They arrive through `tauri`, `russh`,
and the WebKit-GTK bindings. We refresh them when upstream crates publish
supported versions.

## npm

Both `apps/desktop` and `apps/azalea-server-web` report **0 production
vulnerabilities** as of the last audit run.

## How to add an exception

1. Confirm the vulnerability is not exploitable under Azalea's threat model.
   Do not paper over an actively exploitable finding.
2. Add a row to the table above with the RustSec / CVE ID, the crate and pinned
   version, severity, and either the tracked upgrade or the acceptance
   rationale.
3. If the finding is a transitive dep, note the immediate parent crate.
