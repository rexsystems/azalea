# Azalea auto-updater

The desktop app updates itself from signed releases on Windows, Linux
(AppImage, deb, rpm) and macOS. Packages and signatures are the ones
[Tauri's updater](https://v2.tauri.app/plugin/updater/) uses; the app reads
them with its own code in `apps/azalea-gpui/src/updater.rs`.

## Channels

| Channel | Published | Who gets it | Manifest |
|---|---|---|---|
| Stable | By hand: Actions → Release → Run workflow → `stable` | Everyone, unless they chose nightly | `latest.json` |
| Nightly | Every push to `master` that changes the app | Installs set to Nightly in Settings → About → Updates | `nightly.json` |

A stable release updates both manifests, so nightly installs get it too. On
GitHub, nightly builds are pre-releases and the latest stable build is the
"Latest" release.

To publish a stable release:

1. Write the version's section in [CHANGELOG.md](../CHANGELOG.md), for example
   `## 0.3.1`. The workflow stops in its first job when the section is missing.
2. Set the same version in `apps/azalea-gpui/tauri.conf.json` if it changed.
3. Run the Release workflow with the `stable` channel, or:

```bash
gh workflow run release.yml -f channel=stable
```

Releases run one at a time. If a nightly is building, the stable run waits, and
a push to `master` in the meantime cancels it: start it again.

Installer binaries and `latest.json` are published to **Cloudflare R2**
(`azalea-updates` bucket) behind the custom domain:

`https://updates.azalea.rexsystems.me`

## In the app

Azalea checks once, when it starts. If there is a newer version, a card in the
bottom right corner offers it; closing the card hides it until the next start.
Settings → About → Updates checks on demand. Copies installed from the AUR get
no card, because pacman updates them.

Debug builds don't check. To try the card in one, start it with
`AZALEA_TEST_UPDATE_MANIFEST=<address of a manifest>`. Release builds ignore it.

## R2 layout

```
latest.json                              # stable channel
nightly.json                             # nightly channel
apt/                                     # apt repository (stable only)
rpm/                                     # dnf repository (stable only)
builds/v0.1.2-build.72/
  Azalea_0.1.2+72_amd64.AppImage
  Azalea_0.1.2+72_amd64.AppImage.sig
  Azalea_0.1.2+72_amd64.deb
  …
  Azalea_aarch64.app.tar.gz
  Azalea_x86_64.app.tar.gz
  Azalea_0.1.2+72_aarch64.dmg
```

macOS updater payloads must be arch-suffixed (`Azalea_aarch64.app.tar.gz` /
`Azalea_x86_64.app.tar.gz`). Tauri emits a bare `Azalea.app.tar.gz` per target;
CI renames before publish so arm64 and Intel do not overwrite each other in the
flat R2 / GitHub asset folder (that collision made one arch fail signature
verification).

Each release lands in `builds/<git-tag>/`. CI keeps only the folders the two
manifests point at, so free-tier storage does not accumulate history. Manual
prune: Actions → **Cleanup R2**.

## Endpoints (in order)

Nightly installs ask `https://updates.azalea.rexsystems.me/nightly.json` first, then the stable endpoints:

1. `https://updates.azalea.rexsystems.me/latest.json` (primary; R2)
2. `https://azalea.rexsystems.me/updates/latest.json` (site fallback)
3. `https://github.com/rexsystems/azalea/releases/latest/download/latest.json` (GitHub fallback)

Download URLs inside the manifest point at
`updates.azalea.rexsystems.me/builds/<tag>/<artifact>`.

## Platforms in `latest.json`

| Key | Artifact |
|-----|----------|
| `windows-x86_64` | `.nsis.zip` or setup `.exe` |
| `linux-x86_64` | `.AppImage` / `.AppImage.tar.gz` |
| `linux-x86_64-rpm` | `.rpm` (Fedora / Nobara / RHEL installs) |
| `linux-x86_64-deb` | `.deb` (Debian / Ubuntu installs) |
| `linux-aarch64` | ARM64 `.AppImage` / `.AppImage.tar.gz` |
| `linux-aarch64-rpm` | ARM64 `.rpm` |
| `linux-aarch64-deb` | ARM64 `.deb` |
| `darwin-aarch64` | `Azalea_aarch64.app.tar.gz` (Apple Silicon) |
| `darwin-x86_64` | `Azalea_x86_64.app.tar.gz` (Intel) |

Linux x64 and ARM64 use separate native Blacksmith runners, architecture-specific
Rust caches and release artifacts. Both publish signed AppImage, DEB and RPM
updater entries in the same release manifest. macOS includes Apple Silicon and
Intel builds; Windows currently builds x64. ARM64 desktop packages use an
Ubuntu 22.04 build baseline for compatibility with Debian 12 / Raspberry Pi OS
64-bit. Existing x64 builds remain on Ubuntu 24.04.

## GitHub Actions secrets

Add these repository secrets on `rexsystems/azalea`:

| Secret | Value |
|--------|--------|
| `TAURI_SIGNING_PRIVATE_KEY` | Contents of `~/.azalea/tauri-signing.key` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Your key password |
| `R2_ACCESS_KEY_ID` | Cloudflare R2 API token access key id |
| `R2_SECRET_ACCESS_KEY` | Cloudflare R2 API token secret access key |
| `PACKAGES_GPG_KEY` | Armored private key, without a passphrase, that signs the apt and dnf repositories |

R2 API tokens: Cloudflare dashboard → R2 → Manage R2 API Tokens → create token
with **Object Read & Write** on bucket `azalea-updates`.

Generate a new Tauri keypair locally:

```bash
npx tauri signer generate -w ~/.azalea/tauri-signing.key -p "your-password" -f
```

The public key is `PUBKEY` in `apps/azalea-gpui/src/updater.rs`, and the same
key is in both `tauri.conf.json` files. If you rotate keys, update all three.

macOS builds from CI are **not** Apple Developer ID signed (Gatekeeper may
warn). The first time, open Azalea once and close the warning, then go to
**System Settings → Privacy & Security** and click **Open Anyway** next to
Azalea, or clear quarantine.
Auto-update still works via Tauri's own signatures.

CI builds macOS with `--bundles app` (signed `.app.tar.gz` for the updater),
then packs a DMG via `.github/create-macos-dmg.sh` (plain `hdiutil`, no Finder
AppleScript; that step is what usually breaks on GitHub Actions).

## Version + build number

Repo keeps a normal semver core in `tauri.conf.json` (e.g. `0.1.2`).

Each CI release stamps it to `core+N` before building, e.g. `0.1.2+70` or
`0.1.3+1`. `N` is per base version: CI looks at existing tags `v{base}-build.*`
and uses max+1. When you bump the core (`0.1.2` → `0.1.3`), `N` resets to `1`.

That stamped value is what the app reports and what `latest.json` publishes.
Git tags stay URL-safe as `v0.1.3-build.1` (no `+`).

Plain semver treats `+build` as ignored metadata, so Azalea uses a custom
updater comparator that compares the numeric build when major/minor/patch match.
Artifact URLs encode `+` as `%2B`.

## What a release does

1. CI resolves `0.x.y+N`, then builds Windows, Linux (deb/rpm/AppImage), and
   macOS.
2. CI merges platform fragments into `latest.json` with download URLs under
   `https://updates.azalea.rexsystems.me/builds/<tag>/…`.
3. CI uploads installers into `builds/<tag>/` and writes the channel's manifest
   at the bucket root, then prunes build folders no manifest points at.
4. CI also attaches the same files to the GitHub Release (archive / fallback).
5. After a stable release, optionally copy `latest.json` into **azalea-web** `public/updates/` so the
   marketing site fallback stays in sync:

```bash
cp artifacts/latest.json ../azalea-web/public/updates/latest.json
```

## Manual seed (first time / before next CI run)

Until the next master release uploads automatically, put the current release
assets and manifest on R2:

```bash
export AWS_ACCESS_KEY_ID=...
export AWS_SECRET_ACCESS_KEY=...
export AWS_DEFAULT_REGION=auto
ENDPOINT=https://f92074baafe52a6a6b5b47c82488090d.r2.cloudflarestorage.com

# Upload one release folder + root manifest
TAG=v0.1.2-build.72
aws s3 sync "./$TAG/" "s3://azalea-updates/builds/$TAG/" --endpoint-url "$ENDPOINT"
aws s3 cp latest.json s3://azalea-updates/latest.json \
  --endpoint-url "$ENDPOINT" \
  --content-type application/json \
  --cache-control "public, max-age=60"
# Optional: prune everything except the live build folder
node .github/cleanup-r2.mjs
```

Confirm: `https://updates.azalea.rexsystems.me/latest.json`

## apt and dnf repositories

`release.yml` calls `linux-repo.yml` right after a stable release is published.
It takes the release's `.deb` and `.rpm` files, signs the rpms, writes both
repositories and uploads them to `apt/` and `rpm/` on R2. Nightly builds are not
in them. How to add them is in the [README](../README.md#install-on-linux).

- Actions → **Linux repositories** publishes the latest stable release again.
  With `dry_run` it only builds and signs, which also checks the GPG secret.
- Packages of the previous releases stay for 14 days after they leave the index,
  for people who have not run `apt update` yet. **Cleanup R2** leaves both
  folders alone.
- Keep a backup of the GPG key. With a new key, everyone who added the
  repository has to download `azalea.asc` again.

## Package managers

Homebrew needs no work: this repository is the tap. `release.yml` calls
`homebrew.yml` after a stable release, which writes `Casks/azalea.rb`, installs
it on a Mac runner and pushes it. Actions → **Homebrew** does the same by hand.

Each stable release run has a `package-manifests` artifact with ready files for
winget and the AUR. To write them for any release:

```bash
node .github/package-manifests.mjs v0.3.0-build.4 package-manifests
```

- winget: copy `winget/` to `manifests/r/RexSystems/Azalea/<version>/` in a fork of
  [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) and open a
  pull request. Check it first with `winget validate --manifest winget`.
- AUR: push `aur/` to `ssh://aur@aur.archlinux.org/azalea-bin.git`.

## In the app

Settings → **About** → Updates: check for updates, and pick the channel.

Updates only work in **release builds** (signed installer / AppImage / app
bundle), not in debug builds.
