# Changelog

What changed in each stable release. Nightly builds list their commits on the [releases page](https://github.com/rexsystems/azalea/releases).

## 0.5.0

### New

- Files, made over. Pick a server and its files open, without a terminal. Buttons say what they will do ("Upload 3 files to Dev box"), a right click has the rest, and all of it works from the keyboard too. [What it can do](docs/files.md)
- Edit files where they are, with colors and line numbers. "What changed" shows your edits before you save, the last 20 versions of a file are kept on the server, and Azalea tells you when somebody else changed it meanwhile.
- Files only root may touch, like `/etc/nginx/nginx.conf`: "Edit as root" uses sudo. After saving a config of nginx, Apache, sshd, systemd and others, Azalea has the program check it. A mistake comes with the old version one click away, a good one with a button to reload the service.
- Sync two folders: it first lists what is new and what is newer, in either direction, and copies only after you say so.
- What you delete on a server goes to a trash there for 14 days, with Undo.
- Transfers go on by themselves after a dropped connection, from where they were. Folders of small files copy several at a time.
- "Open in my app" opens a server's file in the program you use, and uploads it whenever you save.
- Find files by name or by the text in them, look at pictures and text with the space bar, remember folders, and drag, copy, cut and paste between folders, servers and your desktop.
- Permissions in words: who can read, change and run it.
- "This server", a panel beside the terminal ([what it can do](docs/server-panel.md)):
  - **Now**: processor, memory, disks and network as they are this second, and the programs behind them. Click one to see where it comes from, and to stop it.
  - **Check-up**: finds what goes wrong most, says it in plain words and helps with it. Full disks and what fills them, programs that ran out of memory, services and containers that keep failing, certificates about to expire, databases open to the internet, updates that wait.
  - **Logs**: follow a service, a file or a container, with errors in red and a filter.
  - **Websites**: the pages and ports the server has open. One click opens a page in your browser through a tunnel, also when the port is closed to the world.
  - **Minecraft**: shows up where a Minecraft server is. Its console with colors and commands, who plays (kick, ban, operators, whitelist), TPS, start, stop and restart, and backups of the world while people play, which one click restores. Settings → Terminal turns the tab off.
- A link to `localhost` in an SSH terminal opens the server's page, not one of your own computer.
- Services that take root to start or stop ask for the password right there. They used to open another tab for it.
- A short look around for whoever starts Azalea the first time: four cards on the first page, three beside the first terminal. "Show me around" in the commands (Ctrl+/) brings them back.
- Settings → Accessibility: a bigger or smaller interface (90% to 150%), high contrast for every theme, and a switch that stops all animations.
- Claude and Codex are a chat in Azalea's own look: answers appear as they are written, every command shows with its output, and a card asks before it runs something in the terminal. "…" → "Show its own screen" brings back the program as it was. [How it works](docs/ai.md)
  - One quiet button under the message box picks the model, its effort (low to max) and, for Claude, the mode: ask first, edit freely, plan first or auto. Shift+Tab switches the mode, as in Claude Code; a mode other than "ask first" shows beside the box.
  - Type `/` for Claude's commands (`/compact`, `/review`, `/init` and the rest), with arrow keys and Tab.
  - What it thinks, as it thinks it. Each step it takes is one quiet line that opens on a click. Its to-do list is one line above the box. A file change shows as a diff with `+3 −1`, also in the card that asks first. A plan comes as a page to read, with "Start, ask before edits", "Start, edit freely" or "Keep planning".
  - Paste, drop or attach pictures and files. Once the conversation is half full, the box says how full it is.
  - Earlier conversations beside the same server open again from "…" at the top, with what was said, and go on there.
  - Esc stops it.
- A middle click on a host opens it in a new tab and leaves you where you are, as in a browser. Right click → "Open in a new tab" does the same.
- Things move when they open: menus and lists come in row by row, pages and server cards rise into place, panels slide in beside the terminal, a new tab grows into the bar, dialogs drop in and settle. Settings → Accessibility stops all of it.

### Changed

- When a host can't be reached, its tab says why in plain words and offers what helps: try again, sign in another way, wake the machine, allow old algorithms, or edit the host. It used to be one dialog for all tabs.
- Old routers and servers that speak only outdated SSH can be allowed one by one (Advanced in the host). Servers limited to NIST curves work without that.
- After a dropped connection the first try to reconnect comes at once.
- After an update your tabs come back, split views and text included.
- Terminal text keeps a little distance from the edge it starts at.
- The top bar fits small windows. A tab is as wide as its name, the pages fold into a menu beside Home when a terminal needs the room, and tools that don't fit wait under "…".
- "Close connection?" opens right under the X you clicked on a tab or a pane, not in the middle of the window.
- Share session, Snippets, Port forwarding, tmux, Containers and Services open under their own button. The chat's model menu is smaller and scrolls by itself, so effort and mode stay in sight.
- Azalea now counts how many people use it: once a day it sends a random ID made on your device, its version, the OS, the processor type and the platform to stats.rexsystems.me. Nothing else, and it is apart from the usage data you can turn on in Settings → Privacy.

### Removed

- Google Drive, OneDrive and Dropbox are no longer offered for sync, as signing in to them didn't work. RexSystems Cloud and your own server do the same job.
- Azalea's own AI chat. Claude Code and Codex beside a terminal do its work better. Your old chats are still on your computer: Settings → AI saves them to a file or deletes them. The voice assistant still answers with the provider you set up there.

### Fixed

- Connecting works the first time in cases where it failed now and then: names with both an IPv6 and an IPv4 address, busy servers that hang up at first, servers that allow few sign-in tries, agents with many keys (the one that worked is tried first), and servers with several host keys.
- A double click on a host connects. Its second half used to cancel the question about the server's key or your password that was already there.
- A connection lost during sign-in was shown as a wrong password. A locked system keychain was taken for "no password saved", and a backup or sync made at that moment left the passwords out.
- Closing or retrying a tab that was still connecting left the old attempt running, and its late failure could end the new one.
- One stuck server no longer holds up typing in the other terminals, and big pastes no longer hang.
- After the laptop slept, dead sessions are noticed and reconnected within seconds.
- The server always gets the terminal's real size, also after a reconnect.
- A changed host address or user is used on the next reconnect.
- When the server signs you in but gives no shell, the tab says so instead of closing. Its files still open.
- Saving a shorter text over a longer one in Files left the end of the old text in the file.
- Unpacking an archive in Files asks before it replaces what is there. It used to write over it.
- Files opens on servers whose sshd isn't set up for SFTP, and says at once when there is none.
- With many tabs open their names stay readable, and the one you go to comes into view.
- Terminals that are open take the colors of a theme you switch to. Going from a dark to a light one left white text on white.
- The name of what you drag stays beside the pointer. Taken at the right end of a row or a pane, it used to float far to the left.
- Questions like "Delete it?" and the one about a new server's key take Escape and Enter. Keys used to reach what was behind them.
- On Linux with NVIDIA's driver, Azalea no longer crashes as it quits or restarts after an update.

## 0.4.0

### New

- Claude Code and Codex beside a terminal: the AI button opens the one installed on your computer, signed in with your own account. It reads what the terminal shows, runs commands in it once you allow them, and reads and writes the server's files. A dot on the button and a notification say when it waits for you. Azalea's own chat, with an API key or a local model, is still there.
- Import from PuTTY, KiTTY, WinSCP and MobaXterm: Azalea finds their sessions on your computer, with folders and key files. Registry exports (`.reg`), `WinSCP.ini`, `.mxtsessions` and CSV files like Termius' work too. With no hosts yet, the home page offers them right away.
- "Ask before risky commands", per host: `rm -rf`, `reboot`, `DROP TABLE` and the like, and pastes of several lines, wait for a second yes. Snippets, batch commands, Terminal AI, the MCP server and people typing in a shared session go through it too.
- Snippets and batch commands can have blanks: `docker logs {{container}}` asks for the container when it runs, `{{lines:100}}` starts from 100.
- Services: the terminal toolbar lists the server's systemd services, failed ones first. Follow their logs in a new tab, and start, stop or restart them.
- Live folders in Files: what you save on your computer is uploaded a moment later. Nothing is deleted on the server.
- When Azalea starts and a new version is out, a card in the bottom right corner offers it, shows the download, and asks first if terminals are open.
- apt and dnf repositories: add Azalea once on Debian, Ubuntu or Fedora, and new versions come with your system updates.
- Saved workspaces remember the text of their terminals, encrypted on your computer. Settings → Terminal turns it off.

### Changed

- Anonymous usage data, still off unless you turn it on, now includes which pages of the app are used. If you had it on, Azalea asks you again.
- Connecting to a host with no key or password asks for either one and saves it. It used to take only a key.
- Commands an AI runs in your terminal show as you would type them, without the bookkeeping around them, and stay out of the shell's history.
- When tabs run out of room, the toolbar buttons used least move into a More menu, so tab names stay readable.

### Fixed

- AI commands work in a fish shell. fish refused them before.
- The play button on a snippet in the terminal's list runs it. Only a click on the text did.

## 0.3.1

### New

- Quick connect takes a whole ssh command line: `ssh -X -p 2222 user@host`, `-l`, `-x`, `-Y` and `ssh://` addresses.
- A host's label color follows you into the session: its terminal gets a frame and a light tint in that color. One checkbox in the host turns it off.
- Pick the terminal font in Settings → Terminal, from the fixed-width fonts on your computer.
- Pick what a local terminal runs: on Windows PowerShell, Command Prompt, WSL or Git Bash; elsewhere any shell in /etc/shells.
- RexSystems Cloud: a free hosted sync server at azalea-cloud.rexsystems.me, one choice when you add a sync account.
- The phone app signs in to accounts with two-factor sign-in.
- Settings → Connect lists the server keys you trusted, and Forget asks again on the next connection, for a server that was reinstalled.
- ERROR, FATAL and FAILED show in red and WARN in yellow in the terminal, where the program printed them without a color. Settings → Terminal turns it off.
- A host can connect through an HTTP or SOCKS5 proxy, and send environment variables with the shell (SetEnv). Both are under Advanced in the host.

### Changed

- The home page, hosts, keys, snippets, logs and settings are laid out again, with each page's actions in one place.

### Fixed

- Quick connect and jump hosts read IPv6 addresses: `root@2001:db8::1` and `[::1]:2222` connect to the right address and port, and a port outside 1-65535 is ignored.
- Updating through dnf on Fedora no longer stops at a repository that can't be reached.
- A build that the Linux updater can't install is no longer published.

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
