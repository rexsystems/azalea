//! lib/settingsIndex.ts: the entries the settings search looks through.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Tab {
    #[default]
    Appearance,
    Accessibility,
    Connect,
    Terminal,
    Ai,
    Voice,
    Account,
    Import,
    Backup,
    Privacy,
    About,
}

impl Tab {
    pub const ALL: [Tab; 11] = [
        Tab::Appearance,
        Tab::Accessibility,
        Tab::Connect,
        Tab::Terminal,
        Tab::Ai,
        Tab::Voice,
        Tab::Account,
        Tab::Import,
        Tab::Backup,
        Tab::Privacy,
        Tab::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Appearance => "Appearance",
            Tab::Accessibility => "Accessibility",
            Tab::Connect => "Connect",
            Tab::Terminal => "Terminal",
            Tab::Ai => "AI",
            Tab::Voice => "Voice",
            Tab::Account => "Account",
            Tab::Import => "Import",
            Tab::Backup => "Backup",
            Tab::Privacy => "Privacy",
            Tab::About => "About",
        }
    }
}

pub struct Entry {
    pub title: &'static str,
    pub description: &'static str,
    pub tab: Tab,
    pub row: Option<&'static str>,
    pub keywords: &'static str,
}

const fn e(
    title: &'static str,
    description: &'static str,
    tab: Tab,
    row: Option<&'static str>,
    keywords: &'static str,
) -> Entry {
    Entry {
        title,
        description,
        tab,
        row,
        keywords,
    }
}

pub static SETTINGS_INDEX: &[Entry] = &[
    e(
        "Close to system tray",
        "Hide Azalea in the tray instead of quitting.",
        Tab::Appearance,
        Some("Desktop"),
        "tray minimize quit close window background",
    ),
    e(
        "Show Home",
        "Turn the start page on or off.",
        Tab::Appearance,
        Some("Home"),
        "home start page launcher dashboard recent hide disable",
    ),
    e(
        "Layout",
        "Command, Columns or Classic navigation.",
        Tab::Appearance,
        Some("Layout"),
        "layout sidebar navigation rail columns classic command",
    ),
    e(
        "Theme",
        "Color scheme for the whole UI.",
        Tab::Appearance,
        Some("Theme"),
        "theme color colour dark light mode appearance",
    ),
    e(
        "Icons",
        "Icon pack used across the app.",
        Tab::Appearance,
        Some("Icons"),
        "icons icon pack pixel art",
    ),
    e(
        "Custom CSS",
        "Restyle Azalea with your own CSS.",
        Tab::Appearance,
        Some("Custom CSS"),
        "css style stylesheet custom theme override",
    ),
    e(
        "Animations",
        "Turn movement in the interface on or off.",
        Tab::Accessibility,
        Some("Motion"),
        "accessibility a11y animation motion reduce movement transitions disable effects",
    ),
    e(
        "Interface size",
        "Bigger or smaller text, buttons and icons.",
        Tab::Accessibility,
        Some("Interface size"),
        "accessibility a11y zoom scale bigger smaller text ui large size",
    ),
    e(
        "High contrast",
        "Stronger text and lines in every theme.",
        Tab::Accessibility,
        Some("Contrast"),
        "accessibility a11y contrast readable vision text borders",
    ),
    e(
        "Session open",
        "Animated connect screen or straight to the terminal.",
        Tab::Connect,
        Some("Session open"),
        "connect screen instant terminal loading logs animation",
    ),
    e(
        "Online status",
        "Show which hosts answer on their SSH port.",
        Tab::Connect,
        Some("Online status"),
        "online offline status ping reachable dot latency",
    ),
    e(
        "Known hosts",
        "Server keys you trusted; forget one to be asked again.",
        Tab::Connect,
        Some("Known hosts"),
        "known hosts host key fingerprint trust forget reinstalled changed server key",
    ),
    e(
        "Clipboard",
        "Select to copy, right-click or Ctrl+V to paste.",
        Tab::Terminal,
        Some("Clipboard"),
        "copy paste select right click clipboard mouse ctrl v nano vim highlight error warn color log words workspace remember text history scrollback",
    ),
    e(
        "Font",
        "Terminal font, or a Nerd Font picked for you.",
        Tab::Terminal,
        Some("Font"),
        "font family typeface nerd monospace jetbrains fira cascadia terminal",
    ),
    e(
        "Font size",
        "Terminal text size.",
        Tab::Terminal,
        Some("Font size"),
        "font size text zoom bigger smaller terminal",
    ),
    e(
        "Local shell",
        "The shell a local terminal starts.",
        Tab::Terminal,
        Some("Local shell"),
        "local shell wsl cmd command prompt powershell pwsh git bash zsh fish terminal",
    ),
    e(
        "Minecraft tab",
        "Turn the Minecraft part of the server panel on or off.",
        Tab::Terminal,
        Some("Server panel"),
        "minecraft server panel game tab hide disable turn off addon",
    ),
    e(
        "Batch commands",
        "Timeout for commands sent to several hosts.",
        Tab::Terminal,
        Some("Batch commands"),
        "batch timeout multiple hosts run command group",
    ),
    e(
        "Terminal AI",
        "Claude Code or Codex beside a terminal, and what the voice assistant answers with.",
        Tab::Ai,
        Some("Terminal AI"),
        "ai assistant agent chat provider model api key openai anthropic claude code codex bedrock ollama",
    ),
    e(
        "AI tools (MCP)",
        "Let an AI tool on this computer use your hosts and keys.",
        Tab::Ai,
        Some("AI tools (MCP)"),
        "mcp claude code ai tools server port token permissions",
    ),
    e(
        "Voice assistant",
        "Speech recognition, spoken replies and microphone.",
        Tab::Voice,
        Some("Setup"),
        "voice speech microphone whisper language tts replies wake listen",
    ),
    e(
        "Account and sync",
        "Sign-in, encrypted vault sync and master passphrase.",
        Tab::Account,
        None,
        "account sync login sign in vault passphrase cloud selfhost rexsystems",
    ),
    e(
        "Import",
        "Import from ~/.ssh, a backup or a config file.",
        Tab::Import,
        None,
        "import ssh config openssh known hosts restore backup vs code export",
    ),
    e(
        "Local backup",
        "Export hosts, keys and settings to a file.",
        Tab::Backup,
        Some("Local backup"),
        "backup export archive save restore encrypted passphrase",
    ),
    e(
        "Diagnostics",
        "Anonymous usage and crash reports.",
        Tab::Privacy,
        Some("Diagnostics"),
        "telemetry crash reports analytics usage privacy",
    ),
    e(
        "Hide addresses on host cards",
        "Show the username only on Home and Hosts.",
        Tab::Privacy,
        Some("Hosts"),
        "hide ip address hostname privacy streamer screen share",
    ),
    e(
        "Activity log",
        "Record typed commands on the Logs page.",
        Tab::Privacy,
        Some("Activity log"),
        "logs history commands audit record typed activity",
    ),
    e(
        "Discord",
        "Rich Presence on your Discord profile.",
        Tab::Privacy,
        Some("Discord"),
        "discord rich presence status activity profile",
    ),
    e(
        "Version",
        "App version and build number.",
        Tab::About,
        Some("Application"),
        "version build about",
    ),
    e(
        "Updates",
        "Check for and install the latest release.",
        Tab::About,
        Some("Updates"),
        "update upgrade release download new version channel stable nightly",
    ),
];

/// Lowercase with accents removed (`normalize("NFD")` and dropping the
/// combining marks) for the Latin letters people type.
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
            'ď' => 'd',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
            'ĥ' => 'h',
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
            'ĵ' => 'j',
            'ķ' => 'k',
            'ĺ' | 'ļ' | 'ľ' => 'l',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' => 'o',
            'ŕ' | 'ŗ' | 'ř' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' => 's',
            'ţ' | 'ť' => 't',
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'ŵ' => 'w',
            'ý' | 'ÿ' | 'ŷ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            other => other,
        })
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

/// searchSettings: every word must appear; title matches rank above keyword matches.
pub fn search(query: &str) -> Vec<&'static Entry> {
    let q = normalize(query);
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, &'static Entry)> = SETTINGS_INDEX
        .iter()
        .filter_map(|entry| {
            let title = normalize(entry.title);
            let rest = normalize(&format!(
                "{} {} {}",
                entry.row.unwrap_or(""),
                entry.description,
                entry.keywords
            ));
            let mut score = 0;
            for word in &words {
                if title.starts_with(word) {
                    score += 3;
                } else if title.contains(word) {
                    score += 2;
                } else if rest.contains(word) {
                    score += 1;
                } else {
                    return None;
                }
            }
            Some((score, entry))
        })
        .collect();
    // Array.prototype.sort is stable, like sort_by.
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored.into_iter().map(|(_, e)| e).collect()
}
