export type SettingsTabId =
  | "appearance"
  | "connect"
  | "terminal"
  | "ai"
  | "voice"
  | "account"
  | "import"
  | "backup"
  | "privacy"
  | "about";

export interface SettingsEntry {
  /** What the result shows. */
  title: string;
  description: string;
  tab: SettingsTabId;
  /** Label of the SettingRow to scroll to. Omitted when the tab has no rows. */
  row?: string;
  /** Extra words people might type, including other languages' common terms. */
  keywords?: string;
  desktopOnly?: boolean;
}

export const SETTINGS_INDEX: SettingsEntry[] = [
  {
    title: "Close to system tray",
    description: "Hide Azalea in the tray instead of quitting.",
    tab: "appearance",
    row: "Desktop",
    keywords: "tray minimize quit close window background",
    desktopOnly: true,
  },
  {
    title: "Show Home",
    description: "Turn the start page on or off.",
    tab: "appearance",
    row: "Home",
    keywords: "home start page launcher dashboard recent hide disable",
  },
  {
    title: "Layout",
    description: "Command, Columns or Classic navigation.",
    tab: "appearance",
    row: "Layout",
    keywords: "layout sidebar navigation rail columns classic command",
    desktopOnly: true,
  },
  {
    title: "Theme",
    description: "Color scheme for the whole UI.",
    tab: "appearance",
    row: "Theme",
    keywords: "theme color colour dark light mode appearance",
  },
  {
    title: "Icons",
    description: "Icon pack used across the app.",
    tab: "appearance",
    row: "Icons",
    keywords: "icons icon pack pixel art",
  },
  {
    title: "Custom CSS",
    description: "Restyle Azalea with your own CSS.",
    tab: "appearance",
    row: "Custom CSS",
    keywords: "css style stylesheet custom theme override",
  },
  {
    title: "Session open",
    description: "Animated connect screen or straight to the terminal.",
    tab: "connect",
    row: "Session open",
    keywords: "connect screen instant terminal loading logs animation",
  },
  {
    title: "Online status",
    description: "Show which hosts answer on their SSH port.",
    tab: "connect",
    row: "Online status",
    keywords: "online offline status ping reachable dot latency",
  },
  {
    title: "Clipboard",
    description: "Select to copy and right-click to paste.",
    tab: "terminal",
    row: "Clipboard",
    keywords: "copy paste select right click clipboard mouse",
  },
  {
    title: "Font size",
    description: "Terminal text size.",
    tab: "terminal",
    row: "Font size",
    keywords: "font size text zoom bigger smaller terminal",
  },
  {
    title: "Batch commands",
    description: "Timeout for commands sent to several hosts.",
    tab: "terminal",
    row: "Batch commands",
    keywords: "batch timeout multiple hosts run command group",
  },
  {
    title: "Terminal AI",
    description: "Provider, model, mode and terminal context.",
    tab: "ai",
    row: "Terminal AI",
    keywords: "ai assistant agent ask provider model api key openai anthropic claude bedrock",
  },
  {
    title: "AI tools (MCP)",
    description: "Let an AI tool on this computer use your hosts and keys.",
    tab: "ai",
    row: "AI tools (MCP)",
    keywords: "mcp claude code ai tools server port token permissions",
    desktopOnly: true,
  },
  {
    title: "Voice assistant",
    description: "Speech recognition, spoken replies and microphone.",
    tab: "voice",
    row: "Setup",
    keywords: "voice speech microphone whisper language tts replies wake listen",
    desktopOnly: true,
  },
  {
    title: "Account and sync",
    description: "Sign-in, encrypted vault sync and master passphrase.",
    tab: "account",
    keywords: "account sync login sign in vault passphrase cloud selfhost google drive onedrive dropbox",
  },
  {
    title: "Import",
    description: "Import from ~/.ssh, a backup or a config file.",
    tab: "import",
    keywords: "import ssh config openssh known hosts restore backup vs code export",
  },
  {
    title: "Local backup",
    description: "Export hosts, keys and settings to a file.",
    tab: "backup",
    row: "Local backup",
    keywords: "backup export archive save restore",
  },
  {
    title: "Diagnostics",
    description: "Anonymous usage and crash reports.",
    tab: "privacy",
    row: "Diagnostics",
    keywords: "telemetry crash reports analytics usage privacy",
  },
  {
    title: "Hide addresses on host cards",
    description: "Show the username only on Home and Hosts.",
    tab: "privacy",
    row: "Hosts",
    keywords: "hide ip address hostname privacy streamer screen share",
  },
  {
    title: "Activity log",
    description: "Record typed commands on the Logs page.",
    tab: "privacy",
    row: "Activity log",
    keywords: "logs history commands audit record typed activity",
  },
  {
    title: "Discord",
    description: "Rich Presence on your Discord profile.",
    tab: "privacy",
    row: "Discord",
    keywords: "discord rich presence status activity profile",
    desktopOnly: true,
  },
  {
    title: "Version",
    description: "App version and build number.",
    tab: "about",
    row: "Application",
    keywords: "version build about",
  },
  {
    title: "Updates",
    description: "Check for and install the latest release.",
    tab: "about",
    row: "Updates",
    keywords: "update upgrade release download new version",
  },
];

function normalize(text: string): string {
  return text
    .toLowerCase()
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "");
}

/** Every word of the query must appear; title matches rank above keyword matches. */
export function searchSettings(
  query: string,
  { mobile = false, entries = SETTINGS_INDEX }: { mobile?: boolean; entries?: SettingsEntry[] } = {},
): SettingsEntry[] {
  const words = normalize(query).split(/\s+/).filter(Boolean);
  if (words.length === 0) return [];
  return entries
    .filter((entry) => !(mobile && entry.desktopOnly))
    .map((entry) => {
      const title = normalize(entry.title);
      const rest = normalize(`${entry.row ?? ""} ${entry.description} ${entry.keywords ?? ""}`);
      let score = 0;
      for (const word of words) {
        if (title.startsWith(word)) score += 3;
        else if (title.includes(word)) score += 2;
        else if (rest.includes(word)) score += 1;
        else return null;
      }
      return { entry, score };
    })
    .filter((match): match is { entry: SettingsEntry; score: number } => match !== null)
    .sort((a, b) => b.score - a.score)
    .map((match) => match.entry);
}
