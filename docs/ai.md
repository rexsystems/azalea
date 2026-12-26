# AI beside a terminal

The AI button on a terminal opens a chat with Claude or Codex. The button
shows when AI is on in **Settings → AI**, or when `claude` or `codex` is
installed and you have not turned AI off.

## Claude Code and Codex

Azalea starts the `claude` or `codex` program you installed, unchanged, and shows
the conversation as a chat: answers as they are written, each command with its
output, and a card with **Allow**, **Don't allow** and, where the program offers
it, **Always allow** when it asks.

### The chat

| What | How |
| --- | --- |
| Model and effort | The one button under the message box (it also holds the mode). Effort goes from low to max where the model has it; Claude starts with its own default. |
| Mode (Claude) | **Ask first** asks before each change and command. **Edit freely** changes files without asking and still asks before commands. **Plan first** looks around and writes a plan, changing nothing. **Auto** lets Claude decide what is safe. Shift+Tab goes to the next one. Each chat starts asking first; any other mode shows beside the box. |
| Commands | Type `/`: Claude's own commands (`/compact`, `/review`, `/init`, `/context` …) with arrow keys, Tab or Enter. Azalea adds `/new`, `/model`, `/mode` and `/resume`. |
| Thinking | Shown while it thinks; click it to read all of it. |
| Steps | Each command, file and search is one line; a click shows what came out. |
| To-dos | One line above the message box while it works; a click shows the list. |
| Changes | A file change shows as a diff with how many lines came and went, also in the card that asks first. |
| Plans | A plan reads as a page, with **Start, ask before edits**, **Start, edit freely** and **Keep planning**. |
| Pictures and files | Paste (Ctrl+V), drop or attach (**+**). Pictures go with the message, up to 5 MB each; other files are named for the agent to read from your computer. |
| How full it is | Once the conversation is half full, the box says so. The model button's tooltip has the tokens, what the session cost on an API key and how the last answer went. `/compact` makes room. |
| Earlier conversations | "…" at the top → **Earlier conversations** (or `/resume`) lists Claude's conversations beside this server; one opens with what was said and goes on. |
| Stop | Esc, or the square button. |

Codex has the model, effort, thinking, its plan, pictures and how full it is.
Its modes follow your Codex settings, and its earlier conversations are on its
own screen (`/resume`).

"…" at the top → **Show its own screen** switches to the program as it looks in a
terminal, with everything it can do there (`/resume`, Shift+Tab and so on), and
**Show as a chat** switches back. The conversation goes on in the other one, and
Azalea remembers which you like. In the chat you don't see what was said on the
program's own screen, but the agent knows it.

You sign in on the program's own screen, with your own account or API key. The
chat offers to open it when that is needed. Azalea does not see your password or
tokens.

What Azalea adds is a set of tools for the terminal beside it:

| Tool | What it does | Asks first |
| --- | --- | --- |
| `terminal_info` | server, user, folder, size, what is running | no |
| `read_terminal` | the last lines of the terminal, up to 2000 | no |
| `run_in_terminal` | runs a command there and returns its output and exit code | yes |
| `type_in_terminal` | answers a prompt or presses a key such as Ctrl+C | yes |
| `list_directory`, `read_file`, `write_file` | the server's files, over SFTP | yes |

The question comes from the agent, in the panel. What you always allow Claude is
remembered for that server only. Claude Code starts in the mode that asks before
each command. What Codex may do with its own shell, on your computer, follows
your Codex settings. On a host with **Ask before risky
commands**, Azalea asks as well before a risky command or a file write, whatever
the agent was allowed.

Good to know:

- Reading the terminal sends its text to the agent's provider. Close the panel,
  or don't start an agent, on a terminal you don't want read.
- The agent's own shell and file tools work on your computer, not on the
  server.
- Closing the panel hides it and the agent keeps working. Closing the terminal
  ends it. A dot on the button and a notification say when it waits for you.
- Each server has its own folder under Azalea's data folder, so earlier
  conversations (`/resume`) don't mix. On its own screen the agent asks once per
  server whether to trust that folder.
- `run_in_terminal` can't follow a full-screen program such as an editor or
  tmux. The agent then types and reads instead.
- The tools are on a port of 127.0.0.1 that is open only while an agent runs,
  with a token for that one terminal. The [MCP server](mcp.md) for other AI
  tools is separate and stays off unless you turn it on.

## The voice assistant's answers

"Hey Azalea, ask AI …" answers with a provider you set up in **Settings → AI**:
pick one, save its API key and choose a model. Ollama needs a running local
server and no key. Claude Code and Codex don't use any of this.

Models are loaded from the provider. IDs it doesn't list can be added by hand,
several at once, and are kept per provider. Amazon Bedrock Runtime has no list
of models: its built-in choices are the documented GPT-OSS IDs. What works there
depends on your account, region and the model. See the official
[OpenAI Models API](https://developers.openai.com/api/reference/resources/models/methods/list),
[Anthropic Models API](https://platform.claude.com/docs/en/api/models/list), and
[Bedrock Chat Completions documentation](https://docs.aws.amazon.com/bedrock/latest/userguide/inference-chat-completions.html).

## Where Azalea's own chat went

Until 0.4 Azalea had a chat of its own, with an API key or a local model.
Claude Code and Codex do that work better, so it is gone. Its chats are still on
your computer: **Settings → AI** saves them to a file or deletes them. The key
you saved stays in the system's keychain for the voice assistant; **Clear key**
removes it.
