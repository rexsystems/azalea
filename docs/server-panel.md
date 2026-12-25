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
