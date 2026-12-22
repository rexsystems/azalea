# Azalea on GPUI: port notes

This branch (`gpui`) ports the Azalea desktop app from Tauri + React to
[GPUI](https://www.gpui.rs/). The goal was the same app, screen for screen and
behaviour for behaviour. This file lists where the GPUI build is not an exact
match yet, and why.

## Layout of the port

- `crates/azalea-core`: the Rust backend that used to live in
  `apps/desktop/src-tauri`, moved out of Tauri. The UI talks to it through a
  small host shim (`azalea_core::host`) instead of Tauri commands and events.
  The command and event names are unchanged.
- `apps/azalea-gpui`: the GPUI app. Every React component in `apps/desktop/src`
  has a GPUI counterpart, named after it in the module's doc comment.
- `apps/desktop` is the phone app (Tauri). Its backend is `azalea-core` too.
  It is excluded from the Cargo workspace.

Data stays where it was. The app uses the same identifier
(`me.rexsystems.azalea.desktop`), so the same data directory, database,
keychain entries and accounts are found. What the web kept in `localStorage`
is kept in `ui-storage.json` in that directory, under the same keys and in the
same format.

## Building and running

```sh
cargo run -p azalea-gpui            # debug
cargo build -p azalea-gpui --release
```

On Linux GPUI needs the usual X11/Wayland, xkbcommon, Vulkan, fontconfig,
freetype and ALSA development packages. The tray icon on Linux uses a
StatusNotifierItem over D-Bus, so it needs no GTK.

## Windows notes
- In the Command layout the nav links and terminal tabs sit in the title bar's
  drag region. On Windows that region is the window caption, so each button
  handles the mouse press itself (`shell::keep_click`); otherwise Windows
  starts moving the window and the click is lost.
- The window, taskbar and tray icon come from `icons/icon.ico`, embedded by
  `build.rs` as resource 1, which is where GPUI loads the window icon from.

## Releases and updates

- **What ships.** `release.yml` builds the GPUI app (`cargo build -p
  azalea-gpui --release`) and packages it with the Tauri bundler (`tauri
  bundle`, using `apps/azalea-gpui/tauri.conf.json`). That config has the
  Tauri app's product name, identifier, icons, installer types, macOS plist
  and updater key, so the release has the same files as before: NSIS and MSI
  on Windows, deb, rpm and AppImage on Linux, and the `.app.tar.gz` and DMG on
  macOS, all signed for the updater and listed in the same `latest.json`.
- **Tauri installs move over by themselves.** A Tauri build checks
  `latest.json`, sees a newer `<base>+<build>`, and installs the package for
  its install type (deb, rpm, AppImage, NSIS, MSI or the macOS app) the way it
  always has. The package now holds the GPUI app under the same name and
  identifier, so it replaces the Tauri app in place and the data folder stays
  the same. Nothing extra is needed from users: Settings > About > Install,
  or a fresh download from the site.
- **The GPUI app updates itself the same way.** `updater.rs` reads the same
  endpoints, picks `{os}-{arch}-{installer}` then `{os}-{arch}`, checks the
  minisign signature and the signed version against the same public key, and
  installs like the Tauri plugin: the NSIS or MSI installer in passive mode,
  the AppImage swapped in place, `pkexec dpkg -i` / `pkexec rpm -U` for deb
  and rpm, and the `.app` replaced on macOS; then it restarts. The bundler
  patches `__TAURI_BUNDLE_TYPE` in each package, which is how the app knows
  its install type.
- **Versions.** `resolve-release-build.mjs` and `stamp-release-version.mjs`
  take the base version from `apps/azalea-gpui/tauri.conf.json` and stamp
  `<base>+<build>` into it, the GPUI `Cargo.toml`, and the Tauri app's files.
  Bump the base in both `tauri.conf.json` files together.
- **CI and packages.** `ci.yml` checks the GPUI app (fmt, clippy with
  `-D warnings`, tests) on Linux, Windows and macOS. `gpui.yml` still builds
  unsigned test packages (Windows zip, Linux tar.gz and deb, macOS DMG) on
  every push to `master` or `gpui` and keeps them as workflow artifacts.
  `release.yml` can be run by hand with `dry_run` to build every package
  without publishing.

## Not matched yet, and why

### Mobile
- **Android and iOS.** GPUI is desktop only, so the phones run the Tauri app in
  `apps/desktop`. Its Rust side is now a thin shell over `azalea-core`, the
  same backend the GPUI app uses: `src-tauri/src/commands.rs` wraps the core's
  commands under their old names (made by `src-tauri/codegen/gen_commands.py`
  from `codegen/commands.json`), and the core is built with `cfg(mobile)` on
  phones, which leaves out local shells, serial ports, voice and the tray.

### Window and shell
- On Linux the window draws its own 20px shadow inset around the client area
  (GPUI's client-side decorations), where WebKitGTK had none.
- Closing the command palette gives focus back to what had it before it
  opened (usually the terminal), and to the app root only when nothing else
  had focus.
- `report_client_error` (JavaScript errors and the React crash boundary) has
  nothing to report in a Rust UI. Rust panics still go to crash reporting
  when telemetry is on.

### Text and inputs
- Multi-line text boxes cannot be resized by dragging their corner.
- The batch command box has no 64 KiB `maxLength`; the backend still rejects
  longer commands with the same error.
- Accent-insensitive search uses a fixed table of accented letters instead of
  Unicode normalization.
- Chat and markdown text in the AI panel cannot be selected with the mouse.

### Look
- Search results scroll into view instantly rather than smoothly.
- The Settings tab list stays in view by being offset from the last frame's
  scroll position, as GPUI has no `position: sticky`.
- The voice status dot pulses its opacity only, not its size.
- Choices that used the `--bg-elevated` background are drawn transparent.
- The recovery key is dimmed until revealed instead of blurred.
- The first-run wizard title has no `tracking-tight` letter spacing.
- `<details>` disclosure markers are drawn with SVG icons.
- The account switcher panel has no slide-in animation, and opens below the
  button when there is no room above it.
- The file browser and AI side panels sit in a row beside the terminal, as
  they look on screen in the web app; the web nested them in a column.

### AI panel
- Inline code is not drawn in a monospace 12px font, and in the AMOLED theme
  its background is close to the panel colour.
- The `memory` code-fence hint in the Memory view is not in a code font.
- Markdown tables size columns by the longest text in each column (clamped),
  close to a browser's automatic table layout, rather than measuring the
  rendered text.
- The letter wave in the "working" line is a phase shift per letter rather
  than a CSS animation delay; it looks the same.
- The settings popover is placed from the previous frame's layout, so it can
  lag one frame behind a resize.
- The agent's command approval and web search flows are covered by unit
  tests but were not run end to end against a live model during the port.

### Settings and dialogs
- MCP, import and export status polls run only while their Settings tab is
  visible.
- Changes to AI preferences redraw the windows instead of sending a DOM
  event.
- The web search test in Settings → AI is not cancelled when the tab closes;
  its result is ignored.
- The "Discard changes?" prompt in the file editor uses the system prompt
  (GPUI's own fallback on Linux).
- The file browser's path field tracks focus between frames, because the
  input's focus events did not arrive.

### Platform pieces
- Discord presence sends the same counts and flags as before.
- The tray icon has the same menu (Open Azalea, Disable voice assistant, Quit
  Azalea) and left click opens the window. On Linux it was checked over D-Bus;
  the macOS and Windows code uses the `tray-icon` crate Tauri used but was
  not run on those systems during the port.
- The telemetry ping sends the same body. The `arch` field now comes from
  the build target on every system, so macOS reports `aarch64` or `x86_64`
  instead of the `unknown` the web sent there.

## Checked during the port

Each screen was compared with the React source and checked on screen under
Xvfb on Linux. Real SSH and SFTP sessions to a server, cloud sign-in, sync
with live data and network features (AI providers, Gravatar, telemetry,
update downloads) were not exercised end to end, because the build machine
had no SSH server and network calls were kept off during testing.
