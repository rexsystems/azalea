# Changelog

What changed in each stable release. Nightly builds list their commits on the [releases page](https://github.com/rexsystems/azalea/releases).

## 0.3.0

### New

- Containers: the terminal toolbar lists the server's Docker or Podman containers. Open a shell or follow the logs in a new tab, and start, stop or restart them.
- Live sharing: share a terminal as a link that opens in any browser, end-to-end encrypted. Viewers can type only if you allow it.
- Files: a file manager with two panes, for your computer and servers, with a transfer queue, resume, folder compare, permissions and archives.
- tmux: list, attach and create sessions from the toolbar, or keep a host in the same session on every connect.
- Split view for up to nine terminals, with four layouts and drag and drop.
- Serial consoles and Telnet hosts.
- SSH certificates, FIDO/U2F security keys and X11 forwarding.
- Pictures in the terminal (kitty graphics, iTerm2 images, sixel).
- Shell integration: prompt marks, folder tracking, and a notification when a long command finishes.
- Command suggestions from history. Off by default, in Settings → Terminal.
- Encrypted backups: export your hosts and keys with a passphrase. Importing the file asks for it.
- Two-factor sign-in for self-hosted accounts, with an authenticator app and single-use recovery codes. Update the server first.
- Release channels: Settings → About → Updates switches between stable and nightly.

### Changed

- New installs and updates come from the stable channel, which gets fewer, tested releases.
- SSH sessions send keepalives every 30 seconds, so idle connections stay open.

### Fixed

- Text was invisible on macOS.
- Updating on Linux asks for the password once, and says what went wrong when it fails.

### Security

- SQLite is updated for CVE-2026-119375, in the app and in the sync server.
- The sync server's dependencies are updated. One of the fixed problems let deeply nested JSON crash a program that parses it.
