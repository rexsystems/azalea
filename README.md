# Azalea

Open-source SSH client for Linux, Windows, and macOS. Local-first host and key management, with optional encrypted sync to RexSystems Cloud or a self-hosted server.

![License](https://img.shields.io/badge/license-AGPL--3.0-blue)
![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-informational)
[![Release](https://img.shields.io/github/v/release/rexsystems/azalea?label=release&color=brightgreen)](https://github.com/rexsystems/azalea/releases/latest)

## Screenshots

| Four servers side by side | Files, with an upload just done |
| --- | --- |
| [![Four terminals in one window](docs/screenshots/0.5/split.png)](docs/screenshots/0.5/split.png) | [![A folder on this computer next to one on a server](docs/screenshots/0.5/files.png)](docs/screenshots/0.5/files.png) |

| What is wrong with a server | A Minecraft server |
| --- | --- |
| [![The check-up of a server](docs/screenshots/0.5/checkup.png)](docs/screenshots/0.5/checkup.png) | [![The console of a Minecraft server](docs/screenshots/0.5/minecraft.png)](docs/screenshots/0.5/minecraft.png) |

These show version 0.5.0 with demo servers. The [older gallery](docs/screenshots/README.md) has 75 more, of settings, account pages, all 12 themes and the self-hosted web dashboard. The desktop app has changed since those were taken.

## Features

### Terminal

- GPU-rendered terminal with tabs, search, clickable links and a local shell
- Split view with up to nine terminals, in a grid, columns, rows or one main pane with a stack. Drag panes and tabs to rearrange them
- Type into every open terminal at once, or connect a whole host group in one grid
- Pictures in the terminal: kitty graphics, iTerm2 images and sixel, so `kitty icat`, `timg` and `yazi` work
- Shell integration for bash, zsh and fish: jump between prompts, copy the last command's output, open new panes in the same folder, and get a notification when a long command finishes
- Command suggestions from your history and the server's (off by default)
- Session recording as [asciicast v2](https://docs.asciinema.org/manual/asciicast/v2/) files, with a player inside Azalea. `asciinema play` opens them too
- Saved workspaces: tab order, splits, the active tab and the terminals' earlier text, reopened as new sessions

### Share a session

Share a terminal as a link that opens in any browser. Viewers watch live, and can type if you allow it. The key is only in the link, so the Azalea server passes on frames it cannot read. Sharing needs a [self-hosted server](docs/self-host.md).

### Connections

- SSH with passwords, keys, the SSH agent, OpenSSH certificates and FIDO/U2F security keys
- Jump hosts, from your saved hosts or typed as `user@host:port`. `ProxyJump` is read from `~/.ssh/config` and written back
- Port forwarding: local (`-L`), remote (`-R`) and a SOCKS 4/5 proxy (`-D`)
- X11 forwarding, so programs on the server open their windows on your computer
- Mosh per host, for connections that survive roaming and sleep. Azalea uses SSH instead, and says why, when Mosh is missing on either side or the host is behind a jump host
- Serial consoles (USB adapters and COM ports) and Telnet, for switches, routers and boards
- Keepalives, reconnecting, and a warning when a server's host key changes

### On the server

- Docker and Podman containers: see what is running, open a shell or follow the logs in a new tab, start, stop and restart
- systemd services: what runs and what failed, logs in a new tab, start, stop and restart
- tmux sessions: list, attach and create them, or have a host always come back to the same one
- [Files](docs/files.md): your computer beside a server, or two servers. Edit files in place with earlier versions kept, as root when it takes that, and have the config checked after saving. Transfers survive a dropped connection, deleting can be undone, folders sync either way, and a live folder uploads what you save
- ["This server"](docs/server-panel.md) beside a terminal: what it is doing right now and which programs do it, a check-up in plain words, logs with errors in red, its websites in your browser through a tunnel, and its Minecraft server
- Snippets with blanks to fill in (`docker logs {{container}}`), and [batch commands](docs/batch-commands.md) that run on many hosts with separate output and exit codes

### Hosts, keys and sync

- "Ask before risky commands" for servers that matter: `rm -rf`, `reboot` or `DROP TABLE` wait for a second yes
- Import from PuTTY, WinSCP, MobaXterm, an SSH config or a CSV
- Host groups, and import or export as Azalea backups (encrypted with a passphrase, or plain), OpenSSH `config` or JSON
- Generate ed25519 keys or import existing ones. Secrets stay in the OS keychain
- Optional [sync](docs/cloud-sync.md), encrypted on your device, through RexSystems Cloud or your own server
- [Self-hosted server](docs/self-host.md) with a [web dashboard](docs/web.md) for accounts, plans and quotas. Two-factor sign-in with an authenticator app and recovery codes

### AI and voice, if you turn them on

- [Claude Code or Codex beside a terminal](docs/ai.md#claude-code-and-codex), installed and signed in by you. It sees the terminal and runs what you allow, on the server
- [MCP server](docs/mcp.md) so Claude Code, Codex or Cursor can work with your hosts, with a separate switch for each kind of access
- [Voice assistant](docs/voice.md) with local "Hey Azalea" recognition

12 themes, two icon sets and custom CSS. Signed updates on Windows, Linux and macOS, from a stable or a nightly channel ([updater](docs/updater.md)).

## Install on Linux

### Debian and Ubuntu

```bash
sudo curl -fsSLo /usr/share/keyrings/azalea.asc https://updates.azalea.rexsystems.me/apt/azalea.asc
sudo curl -fsSLo /etc/apt/sources.list.d/azalea.sources https://updates.azalea.rexsystems.me/apt/azalea.sources
sudo apt update && sudo apt install azalea
```

### Fedora

```bash
sudo curl -fsSLo /etc/yum.repos.d/azalea.repo https://updates.azalea.rexsystems.me/rpm/azalea.repo
sudo dnf install azalea
```

New versions then come with `apt upgrade` and `dnf upgrade`.

## Install on macOS

```bash
brew tap rexsystems/azalea https://github.com/rexsystems/azalea
brew install --cask rexsystems/azalea/azalea
```

Azalea is not notarized by Apple. If macOS blocks the first start, open System Settings → Privacy & Security and click **Open Anyway**.

Everything else is on the [releases page](https://github.com/rexsystems/azalea/releases/latest).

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

CI also runs the file transfer, certificate, container and server panel tests against a real OpenSSH server. To run them on Linux, with Docker, tmux, screen and a JDK installed:

```bash
eval "$(.github/start-test-sshd.sh | sed 's/^/export /')"
cargo test -p azalea-core --test files_live --test server_live --test ssh_cert_live --test containers_live
```

### Build

```bash
cargo build -p azalea-gpui --release      # binary in target/release/azalea
```

Installers are built by GitHub Actions. `release.yml` packages the app for Windows (NSIS, MSI), Linux (deb, rpm, AppImage) and macOS (Apple Silicon and Intel DMG), signed for the updater. Every push to `master` becomes a nightly pre-release; stable releases are started by hand and take their notes from [CHANGELOG.md](CHANGELOG.md). See [docs/updater.md](docs/updater.md).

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
- [Updater and release channels](docs/updater.md)
- [Changelog](CHANGELOG.md)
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
- One anonymous ping a day to `stats.rexsystems.me` so we know how many people use Azalea: a random ID made on your device (not tied to any account), the version, OS and CPU type. No hosts, keys, commands or IP addresses are stored. Always on in release builds
- Optional anonymous telemetry (off by default): daily install ping, which pages of the app are used, and short crash reports, no host or key data
- Backups can be exported encrypted with a passphrase (Argon2id + AES-256-GCM). The unencrypted export, still offered for other tools, holds private keys and host passwords in plain text
- Self-hosted server accounts can require a second factor (TOTP) at sign-in
- Session recordings hold everything shown in the terminal, including anything typed that the server echoes. They stay in the `recordings` folder of Azalea's data folder and are never synced

To report a vulnerability, see [docs/security.md](docs/security.md#reporting).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[AGPL-3.0](LICENSE)
