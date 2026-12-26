# Files

The Files page shows a folder on each side: this computer, or any server you saved. It needs only SSH, no FTP server and no open terminal.

Space shows a picture or the start of a text beside the list, and goes along as you select other files.

Click the name above a side to show another place there. The star next to it holds the usual folders (`/var/www`, `/etc`, `/var/log`) and the ones you remember. The button at the top right switches between two sides and one.

## Copying

Select files and use the white button under the list, F5, or drag them across. Ctrl+C and Ctrl+V work too, also between servers and with your desktop's file manager.

- If something of that name is there, Azalea asks once before anything is copied: replace, keep both, only older ones, or only what is missing.
- When the connection drops, the copy waits, reconnects and goes on from where it was. One you stopped goes on with the round arrow in the list of transfers.
- "Download as one archive" packs a folder on the server first. For thousands of small files that is much faster.
- **Pack into one file** and **Unpack here** (right click) work on the server itself, with zip and tar archives. Unpacking asks too before it replaces something.

## Editing

Double click a text file, or press F4. Ctrl+S saves.

- **What changed** shows your edits next to the old text before you save.
- **Earlier versions** has the last 20 saves of that file. They are kept in `~/.azalea-versions` on the server.
- If somebody else saved the file while you had it open, Azalea says so before writing over it.
- **Open in my app** (right click) opens the file in the program your computer uses for it, and uploads it each time you save there.

### As root

A file your user can't change offers **Edit as root**, and a folder it can't open **Open as root**. To do everything as root for a while, use **Work as root** in the menu with three dots. It uses `sudo` with the password saved for the host, or asks for one. A red mark shows on that side until you stop.

Your user needs to be allowed to use sudo on that server. Azalea signs in as you and never needs root to be able to log in over SSH.

### Checked configs

After a save, these are checked by the program they belong to: nginx, Apache, HAProxy, Postfix, Caddy, PHP-FPM, sshd, sudoers, fstab, systemd units and docker compose files. If there is a mistake you see the program's own words, and one click puts the old version back. If it is fine, one click reloads the service. A broken `sudoers` is never saved at all, since that would lock you out.

## Sync, Compare, Live

These three work with the two folders on screen.

- **Compare** marks what is only on one side and what is newer.
- **Sync** makes a list first: new files, newer ones, and those where the other side is newer. Untick what you don't want, then start. Deleting what is only on the other side is off unless you turn it on.
- **Live** uploads files a moment after you save them on this computer. It never deletes anything on the server.

## Deleting

Delete moves things to `~/.azalea-trash` on the server, where they stay for 14 days, and **Undo** brings them back. Shift+Delete skips the trash and asks first. On this computer, things go to its own trash.

## Keys

| Key | |
|---|---|
| Enter, Backspace | Open, go up |
| Space or F3 | Quick look |
| F4 | Edit |
| F5, F6 | Copy or move to the other side |
| F7 | New folder |
| F2 | Rename |
| Delete, Shift+Delete | Delete, delete for good |
| Alt+Enter | Permissions and size |
| Tab | The other side |
| Ctrl+L | Type a path |
| Ctrl+F | Filter this folder |
| Ctrl+R | Look again |
| Alt+Left, Alt+Right | Back, forward |

On a Mac, use Cmd instead of Ctrl.
