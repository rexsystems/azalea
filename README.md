# Azalea

Open-source SSH client for Linux, Windows, and macOS. Local-first host and key management, with optional encrypted sync to your Drive / OneDrive / Dropbox or a self-hosted server.

![License](https://img.shields.io/badge/license-AGPL--3.0-blue)
![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-informational)
[![Release](https://img.shields.io/github/v/release/rexsystems/azalea?label=release&color=brightgreen)](https://github.com/rexsystems/azalea/releases/latest)

## Screenshots

Browse the [full screenshot gallery](docs/screenshots/README.md) for desktop pages, terminal tools, settings, account flows, all 12 themes, and the self-hosted web dashboard. Screenshots show the application UI with demo data and simulated connections.

| Home | Hosts |
| --- | --- |
| [![Home](docs/screenshots/01-home.png)](docs/screenshots/01-home.png) | [![Hosts](docs/screenshots/02-hosts.png)](docs/screenshots/02-hosts.png) |

| Terminal and SFTP | Web administration |
| --- | --- |
| [![Terminal and SFTP](docs/screenshots/25-sftp.png)](docs/screenshots/25-sftp.png) | [![Web administration](docs/screenshots/web-08-admin-users.png)](docs/screenshots/web-08-admin-users.png) |

## Features

- **SSH terminal** - native GPU-rendered terminal with multi-tab sessions, split view, search, clickable links and a local shell
- **Saved workspaces** - save tab order, split pairs, and the active tab from Home; reopen as new sessions. Stored locally per account, without credentials or terminal output. Find workspaces in the existing `Ctrl+/` command menu.
- **Hosts & groups** - password or key auth, reconnect, host key change warnings
- **SSH keys** - generate ed25519 or import existing keys; secrets stay in the OS keychain
- **SFTP** - browse, upload/download, drag-and-drop upload, edit remote text files
- **Jump hosts** - reach a server through one or more bastions, picked from your saved hosts or typed as `user@host:port` (comma-separated, like OpenSSH `ProxyJump`). `ProxyJump` is read when importing `~/.ssh/config` and written back when Azalea keeps that file in sync
- **Port forwarding** - local (`-L`), remote (`-R`) and dynamic SOCKS 4/5 proxy (`-D`) forwards, managed and started from a session
- **Session recording** - record any terminal tab, or every session of a host, as [asciicast v2](https://docs.asciinema.org/manual/asciicast/v2/) files, then play them back inside Azalea with pause, speed and idle gaps trimmed. The files are standard asciicast v2, so other players such as `asciinema play` can open them too
- **Mosh** - turn on Mosh per host for sessions that survive roaming and sleep. Azalea starts `mosh-server` over SSH and runs the local `mosh-client`; if either is missing, or the host is behind a jump host, it says why and uses SSH instead
- **Snippets** - save and run common commands
- **Batch commands** - run a command or snippet on selected hosts or a group, with separate output, exit codes, timeout and cancellation. See [batch commands](docs/batch-commands.md)
- **Import / export** - Azalea backups (passphrase-encrypted or plain), OpenSSH `config`, and JSON host lists
- **Encrypted sync** (optional) - vault encrypted on your device, stored in OneDrive / Dropbox or your self-hosted server (Google Drive is temporarily turned off). See [sync](docs/cloud-sync.md)
- **Self-hosted server** - run your own sync server with Docker, an install script, or the admin CLI. See [self-host](docs/self-host.md)
- **Web dashboard** - login, accounts, two-factor sign-in, custom plans and per-user vault quotas for a self-hosted server (`apps/azalea-server-web`). See [web apps](docs/web.md)
- **Two-factor sign-in** (self-hosted server) - authenticator app codes (TOTP) with single-use recovery codes, asked for by the web dashboard and the desktop app; admins can reset it for a locked-out user
- **Auto-update** - signed updates on Windows, Linux (AppImage) and macOS. See [updater](docs/updater.md)
- **Themes & settings** - Midnight / Noir, font size, connect screen
- **Terminal AI** (opt-in) - Ask / Agent, command approval, live output, provider model catalogs and custom model IDs. See [AI setup and behavior](docs/ai.md).
- **AI tools via MCP** (opt-in) - let Claude Code, Codex or Cursor list your hosts, create keys, run commands and read files, with a switch for each. See [MCP setup](docs/mcp.md).
- **Voice assistant** (opt-in) - local “Hey Azalea” recognition, voice replies, Wake-on-LAN and background tray support. See [voice setup](docs/voice.md).

## Development

The desktop app is a native Rust app built with [GPUI](https://www.gpui.rs/) (`apps/azalea-gpui`) on top of the shared backend in `crates/azalea-core`. See [GPUI_PORT_NOTES.md](GPUI_PORT_NOTES.md) for how it maps to the earlier Tauri app.

### Prerequisites

- [Rust](https://rustup.rs/) stable, 1.100 or newer (`rustup update stable`)
- **Linux (Debian / Ubuntu):**
  ```bash
  sudo apt install build-essential pkg-config cmake clang libclang-dev libasound2-dev libdbus-1-dev libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev
  ```
- **Linux (Fedora / Nobara / RHEL):**
  ```bash
  sudo dnf install gcc gcc-c++ pkgconf-pkg-config cmake clang clang-devel alsa-lib-devel dbus-devel fontconfig-devel freetype-devel wayland-devel libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel libX11-devel vulkan-loader-devel
  ```
- **Windows:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the C++ workload, and CMake
- **macOS:** Xcode with the Metal toolchain (`xcodebuild -downloadComponent MetalToolchain` if `xcrun -f metal` finds nothing), and CMake (`brew install cmake`)
- **Optional:** `mosh` (for Mosh sessions) and `espeak-ng` (voice replies)

### Run

```bash
git clone https://github.com/rexsystems/azalea.git
cd azalea
cargo run -p azalea-gpui
```

The app uses the same identifier as before (`me.rexsystems.azalea.desktop`), so it finds the same data folder, keychain entries and accounts.

Sync server and web dashboard (optional, for working on sync; the dashboard needs [Node.js](https://nodejs.org/) 22+):

```bash
cd services/azalea-server
AZALEA_JWT_SECRET=dev-secret cargo run    # listens on 0.0.0.0:9482, data in ./data

# second terminal, from the repo root
npm install
npm run dev:web                           # proxies /api to http://127.0.0.1:9482
```

### Test

The same checks CI runs on Linux, Windows and macOS:

```bash
cargo fmt --all --check
cargo clippy -p azalea-core -p azalea-gpui --all-targets -- -D warnings
cargo test -p azalea-core -p azalea-gpui

# Sync server
cd services/azalea-server && cargo test
```

### Build

```bash
cargo build -p azalea-gpui --release      # binary in target/release/azalea
```

Installers are built by GitHub Actions. `release.yml` builds the release binary and packages it as **Windows** (NSIS, MSI), **Linux** (deb, rpm, AppImage) and **macOS** (Apple Silicon and Intel DMG), signed for the updater and listed in `latest.json`. Every push to `master` also builds unsigned test packages (`gpui.yml`). See [docs/updater.md](docs/updater.md).

## Project structure

```
azalea/
├── apps/azalea-gpui/          # Desktop app (GPUI): UI, terminal, dialogs
├── crates/azalea-core/        # Backend: SSH, SFTP, forwards, Mosh, recording, SQLite, keychain, sync, AI, voice
├── apps/azalea-server-web/    # Next.js dashboard for self-hosted servers
├── services/azalea-server/    # Self-hostable sync API (Rust + SQLite + Docker)
├── apps/desktop/              # Earlier Tauri + React app (kept for reference, not shipped)
├── packages/shared/           # Shared TypeScript types
└── docs/                      # Sync, self-host, updater, AI, voice, security
```

## Tech stack

| Layer | Technology |
|-------|------------|
| Desktop UI | GPUI + gpui-component |
| Terminal | alacritty_terminal |
| SSH / SFTP | russh |
| Storage | SQLite + OS keychain |
| Sync | azalea-server (Rust) + client-side encryption |
| Web dashboard | Next.js (static export, served by nginx) |

## Docs

- [Sync (personal cloud & self-host)](docs/cloud-sync.md)
- [Self-host (VPS / Docker / CLI)](docs/self-host.md)
- [Sync server CLI and env](services/azalea-server/README.md)
- [Sync API v1](docs/sync-api-v1.md)
- [Updater](docs/updater.md)
- [Web apps](docs/web.md)
- [Terminal AI](docs/ai.md)
- [AI tools (MCP)](docs/mcp.md)
- [Voice assistant](docs/voice.md)
- [Security model](docs/security.md)
- [Security audit: findings and exceptions](docs/security-audit.md)

## Security

- Private keys and host passwords live in the OS keychain (Secret Service, Keychain, Credential Manager). If no keychain is available, they are stored encrypted on disk instead of in plain text
- Unknown server keys require confirmation on first connect, and key changes must be approved before the saved fingerprint is replaced
- Cloud vault is encrypted client-side (Argon2id + AES-256-GCM) before upload
- Optional anonymous telemetry (off by default): daily install ping and short crash reports, no host or key data
- Backups can be exported encrypted with a passphrase (Argon2id + AES-256-GCM). The unencrypted export, still offered for other tools, holds private keys and host passwords in plain text
- Self-hosted server accounts can require a second factor (TOTP) at sign-in
- Session recordings hold everything shown in the terminal, including anything typed that the server echoes. They stay in the `recordings` folder of Azalea's data folder and are never synced

To report a vulnerability, see [docs/security.md](docs/security.md#reporting).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[AGPL-3.0](LICENSE)
