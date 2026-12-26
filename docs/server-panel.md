# This server

The gauge button above a terminal opens a panel about the server you are on. It works over the same SSH connection: nothing is installed on the server and no port is opened. Most of it needs Linux; other systems show less.

When something takes root, Azalea uses `sudo` with the password saved for the host, or asks for one.

## Now

Processor, memory, disks and network, looked at every two seconds while the panel is open.

**What runs** puts all processes of a program together, so nine nginx processes are one line. Click a line for its command, its owner and the service that started it. **Stop** asks the program to end. If it doesn't listen, you can end it by force.

"The host takes 20%" under the processor means the machine this virtual server runs on gives that much time to others. Nothing on your server can change that; the provider can.

## Check-up

Looks once at what goes wrong most, and sorts it by how bad it is:

- disks that are nearly full, or hold too many files
- memory that is used up, and programs that were ended because of it
- services and containers that failed or keep crashing, with the last thing they said
- disks that report errors
- certificates of the websites here (nginx, Apache, Caddy) and of mail ports
- databases and other programs that listen to everybody. Azalea tries the port from your computer, so a firewall that blocks it counts
- a processor with too much to do
- updates and restarts that wait, a clock nobody keeps right, names that can't be looked up
- programs that wrote many errors in the last day

Every line says what it means and has a button for the next step. Commands are typed into your terminal, and run only when you press Enter.

**What takes the space?** adds up the folders of a disk. On a big one that takes a minute.

## Logs

The system's journal, one service, a container, or any file. New lines come in as they are written. Errors are red and warnings yellow, by the level the program gives or by its words. The filter shows only lines with your text in them; a right click copies them.

## Websites

- **Websites** are the names nginx, Apache or Caddy are set up for.
- **Programs with a page** answer in the language of the web, like a dev server on port 3000. **Open** makes a tunnel and opens the page in your browser. The port can stay closed to the internet.
- **Other open ports** are databases and the like. **Use here** makes a tunnel and copies its address, for a program on your computer that wants to talk to it.

Tunnels close with the tab. For ones that open every time you connect, use Port forwarding.

## Minecraft

This tab shows up when there is a Java Edition server: Paper, Spigot, Fabric, Forge or Mojang's own. Azalea finds the ones that run, in tmux or screen, as a systemd service or in a container, and the ones that are stopped, by their `server.properties`. With several, pick one from the list at the top; those that run come first.

Don't need it? Settings → Terminal → **Minecraft tab** turns it off, and so does the menu with the three dots. Azalea then stops looking for games.

- **TPS** is how many steps the game makes per second. 20 is right; below 15 players notice. The time next to it is what one step takes: over 50 ms the game falls behind.
- **Console** follows the game's log. Type commands at the bottom, without the slash; the arrow keys bring back the ones from before.
- **Players** lists who plays. The dots beside a name send a message, make an operator, kick or ban. Below are the whitelist, the operators and who is banned.
- **Backups** packs the world, or everything with plugins and settings, into the `backups` folder of the server. People can go on playing: the game writes everything down first, and leaves the files alone until the backup is made. **Restore** puts one back and keeps what was there in a folder beside the backups.

Stopping asks the game to end, so it saves the world. Azalea starts it the way it ran before: its service, its container, or its start script, in a tmux session of its own.

### The remote console

Commands go to the game through its remote console (RCON), or into the tmux or screen it runs in. The names of all players and the TPS need the remote console. **Turn it on** sets it up in `server.properties` with a random password and restarts the game. Azalea reaches it over SSH, so its port (25575) can stay closed in your firewall.
