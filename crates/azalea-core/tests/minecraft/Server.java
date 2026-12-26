import java.io.*;
import java.net.*;
import java.nio.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.time.LocalTime;
import java.time.format.DateTimeFormatter;
import java.util.*;
import java.util.concurrent.*;

/**
 * Stands in for a Minecraft server in the live tests: the files, the log, the
 * console, the remote console and the answer to the server list, the way the
 * game does them. It has no world to walk in.
 */
public class Server {
    static final Properties settings = new Properties();
    static final Path log = Path.of("logs/latest.log");
    /** It answers one thing at a time, like the game's own thread does. */
    static final ExecutorService game = Executors.newSingleThreadExecutor(work -> {
        Thread thread = new Thread(work);
        thread.setDaemon(true);
        return thread;
    });
    static final Set<String> players = new LinkedHashSet<>(List.of("Ana", ".Bob_1"));
    static final Map<String, Map<String, String>> lists = new HashMap<>();
    static boolean saving = true;

    public static void main(String[] args) throws Exception {
        Path eula = Path.of("eula.txt");
        if (!Files.exists(eula) || !Files.readString(eula).contains("eula=true")) {
            Files.writeString(eula, "eula=false\n");
            log("WARN", "You need to agree to the EULA in order to run the server. Go to eula.txt for more info.");
            return;
        }
        Files.createDirectories(log.getParent());
        Files.deleteIfExists(log);
        try (Reader in = Files.newBufferedReader(Path.of("server.properties"))) {
            settings.load(in);
        }
        log("INFO", "Starting minecraft server version 26.4.1");
        for (String name : List.of("ops", "banned-players", "whitelist")) {
            lists.put(name, new LinkedHashMap<>());
            write(name);
        }
        String world = settings.getProperty("level-name", "world");
        for (String each : List.of(world, world + "_nether")) {
            Files.createDirectories(Path.of(each, "region"));
            Files.writeString(Path.of(each, "level.dat"), "level " + each);
            byte[] region = new byte[3 << 20];
            new Random(1).nextBytes(region);
            Files.write(Path.of(each, "region/r.0.0.mca"), region);
        }
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            log("INFO", "Stopping server");
            pause(700);
            log("INFO", "Saving worlds");
            log("INFO", "ThreadedAnvilChunkStorage: All dimensions are saved");
        }));
        listen(Integer.parseInt(settings.getProperty("server-port", "25565")), Server::serverList);
        String password = settings.getProperty("rcon.password", "");
        if ("true".equals(settings.getProperty("enable-rcon")) && !password.isEmpty()) {
            listen(Integer.parseInt(settings.getProperty("rcon.port", "25575")), socket -> remoteConsole(socket, password));
        }
        log("INFO", "Done (0.421s)! For help, type \"help\"");
        BufferedReader typed = new BufferedReader(new InputStreamReader(System.in));
        for (String line; (line = typed.readLine()) != null; ) {
            String answer = run(line.trim());
            if (!answer.isEmpty()) log("INFO", answer);
        }
        // Without a terminal it goes on.
        Thread.sleep(Long.MAX_VALUE);
    }

    static synchronized void log(String level, String text) {
        String time = LocalTime.now().format(DateTimeFormatter.ofPattern("HH:mm:ss"));
        String line = "[" + time + " " + level + "]: " + text + "\n";
        System.out.print(line);
        try {
            if (Files.exists(log.getParent())) Files.writeString(log, line, StandardOpenOption.CREATE, StandardOpenOption.APPEND);
        } catch (IOException e) {
            throw new UncheckedIOException(e);
        }
    }

    static void pause(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    static void write(String name) throws IOException {
        List<String> all = new ArrayList<>();
        lists.get(name).forEach((player, reason) -> all.add("  {\"uuid\": \"0\", \"name\": \"" + player + "\", \"reason\": \"" + reason + "\"}"));
        Files.writeString(Path.of(name + ".json"), "[\n" + String.join(",\n", all) + "\n]");
    }

    static String run(String command) throws Exception {
        return game.submit(() -> answer(command)).get();
    }

    static String answer(String command) throws IOException {
        String[] words = command.split(" ", 3);
        String who = words.length > 1 ? words[1] : "";
        String rest = words.length > 2 ? words[2] : "";
        switch (words[0]) {
            case "":
                return "";
            case "minecraft:list":
            case "list": {
                List<String> names = new ArrayList<>();
                for (String name : players) names.add(who.equals("uuids") ? name + " (" + new UUID(0, name.hashCode()) + ")" : name);
                return "There are " + players.size() + " of a max of " + settings.getProperty("max-players", "20") + " players online: " + String.join(", ", names);
            }
            case "tps":
                return "§6TPS from last 1m, 5m, 15m: §a19.87, §a*20.0, §a*20.0";
            case "mspt":
                return "§6Server tick times §e(§7avg§e/§7min§e/§7max§e)§6 from last 5s, 10s, 1m§6:\n§6◴ §a12.5§7/§a8.2§7/§a20.3§e, §a12.4§7/§a8.0§7/§a21.0§e, §a12.1§7/§a7.9§7/§a30.2";
            case "say":
                log("INFO", "[Rcon] " + command.substring(4));
                return "";
            case "kick":
                if (!players.remove(who)) return "No player was found";
                log("INFO", who + " left the game");
                return "Kicked " + who + ": " + rest;
            case "ban":
                players.remove(who);
                return list("banned-players", who, rest, "Banned " + who + ": " + rest);
            case "pardon":
                return list("banned-players", who, null, "Unbanned " + who);
            case "op":
                return list("ops", who, "", "Made " + who + " a server operator");
            case "deop":
                return list("ops", who, null, "Made " + who + " no longer a server operator");
            case "whitelist":
                if (who.equals("add")) return list("whitelist", rest, "", "Added " + rest + " to the whitelist");
                if (who.equals("remove")) return list("whitelist", rest, null, "Removed " + rest + " from the whitelist");
                settings.setProperty("white-list", String.valueOf(who.equals("on")));
                // The game writes the whole file from what it has in mind.
                try (Writer out = Files.newBufferedWriter(Path.of("server.properties"))) {
                    settings.store(out, "Minecraft server properties");
                }
                return "Whitelist is now turned " + who;
            case "save-off":
            case "save-on": {
                saving = words[0].equals("save-on");
                Files.writeString(Path.of("saving"), String.valueOf(saving));
                return "Automatic saving is now " + (saving ? "enabled" : "disabled");
            }
            case "save-all":
                pause(300);
                return "Saving the game (this may take a moment!)Saved the game";
            case "help":
                return "§e--------- §fHelp: Index §e---------\n" + "§6/thing: §fDoes a thing.\n".repeat(300);
            case "stop":
                new Thread(() -> System.exit(0)).start();
                return "Stopping the server";
            default:
                return "Unknown or incomplete command, see below for error\n" + command + "<--[HERE]";
        }
    }

    static String list(String name, String player, String reason, String answer) throws IOException {
        if (reason == null) lists.get(name).remove(player);
        else lists.get(name).put(player, reason);
        write(name);
        return answer;
    }

    interface Guest {
        void talk(Socket socket) throws Exception;
    }

    static void listen(int port, Guest guest) throws IOException {
        String at = settings.getProperty("server-ip", "");
        ServerSocket door = new ServerSocket(port, 50, InetAddress.getByName(at.isEmpty() ? "127.0.0.1" : at));
        start(() -> {
            while (true) {
                Socket socket = door.accept();
                start(() -> {
                    try (socket) {
                        guest.talk(socket);
                    } catch (EOFException | SocketException e) {
                        // They hung up.
                    }
                });
            }
        });
    }

    interface Work {
        void run() throws Exception;
    }

    static void start(Work work) {
        Thread thread = new Thread(() -> {
            try {
                work.run();
            } catch (Exception e) {
                e.printStackTrace();
            }
        });
        thread.setDaemon(true);
        thread.start();
    }

    /** What it reads at once has to be exactly one packet, like in the game. */
    static void remoteConsole(Socket socket, String password) throws Exception {
        log("INFO", "Thread RCON Client /127.0.0.1 started");
        byte[] buffer = new byte[1460];
        boolean signedIn = false;
        while (true) {
            int length = socket.getInputStream().read(buffer);
            if (length < 10) break;
            ByteBuffer packet = ByteBuffer.wrap(buffer, 0, length).order(ByteOrder.LITTLE_ENDIAN);
            if (packet.getInt() != length - 4) break;
            int id = packet.getInt();
            int kind = packet.getInt();
            String text = new String(buffer, 12, length - 14, StandardCharsets.UTF_8);
            if (kind == 3) {
                signedIn = text.equals(password);
                say(socket, signedIn ? id : -1, 2, "");
            } else if (kind != 2) {
                sayAll(socket, id, "Unknown request " + Integer.toHexString(kind));
            } else if (signedIn) {
                sayAll(socket, id, run(text));
            } else {
                say(socket, -1, 2, "");
            }
        }
        log("INFO", "Thread RCON Client /127.0.0.1 shutting down");
    }

    static void sayAll(Socket socket, int id, String text) throws IOException {
        do {
            String piece = text.substring(0, Math.min(4096, text.length()));
            say(socket, id, 0, piece);
            text = text.substring(piece.length());
        } while (!text.isEmpty());
    }

    static void say(Socket socket, int id, int kind, String text) throws IOException {
        byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
        ByteBuffer packet = ByteBuffer.allocate(bytes.length + 14).order(ByteOrder.LITTLE_ENDIAN);
        packet.putInt(bytes.length + 10).putInt(id).putInt(kind).put(bytes).put((byte) 0).put((byte) 0);
        socket.getOutputStream().write(packet.array());
    }

    static void serverList(Socket socket) throws Exception {
        DataInputStream in = new DataInputStream(socket.getInputStream());
        in.readFully(new byte[number(in)]);
        in.readFully(new byte[number(in)]);
        List<String> sample = new ArrayList<>();
        for (String name : players) sample.add("{\"name\":\"" + name + "\",\"id\":\"0\"}");
        String json = "{\"version\":{\"name\":\"Paper 26.4.1\",\"protocol\":1},\"players\":{\"max\":" + settings.getProperty("max-players", "20") + ",\"online\":" + players.size()
            + ",\"sample\":[" + String.join(",", sample) + "]},\"description\":\"" + settings.getProperty("motd", "") + "\"" + picture() + "}";
        byte[] text = json.getBytes(StandardCharsets.UTF_8);
        ByteArrayOutputStream body = new ByteArrayOutputStream();
        body.write(0);
        number(body, text.length);
        body.write(text);
        ByteArrayOutputStream all = new ByteArrayOutputStream();
        number(all, body.size());
        body.writeTo(all);
        socket.getOutputStream().write(all.toByteArray());
    }

    static String picture() throws IOException {
        Path icon = Path.of("server-icon.png");
        if (!Files.exists(icon)) return "";
        return ",\"favicon\":\"data:image/png;base64," + Base64.getEncoder().encodeToString(Files.readAllBytes(icon)) + "\"";
    }

    static int number(DataInputStream in) throws IOException {
        int n = 0;
        for (int i = 0; ; i += 7) {
            int b = in.readUnsignedByte();
            n |= (b & 0x7f) << i;
            if (b < 0x80) return n;
        }
    }

    static void number(OutputStream out, int n) throws IOException {
        for (; n >= 0x80; n >>>= 7) out.write(n | 0x80);
        out.write(n);
    }
}
