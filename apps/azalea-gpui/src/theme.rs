//! Theme tokens, ported one to one from `apps/desktop/src/styles/globals.css`.
//!
//! Every component reads colors from [`Tokens`] through `cx.az()`, the same way
//! the web front end reads CSS variables such as `var(--bg-panel)`.

use gpui::{App, Global, Hsla, Rgba};

use crate::kv;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeId {
    Noir,
    Dark,
    Midnight,
    Graphite,
    Ocean,
    Lilac,
    Ember,
    Forest,
    Rose,
    White,
    Snow,
    Pearl,
}

pub struct ThemeDefinition {
    pub id: ThemeId,
    pub name: &'static str,
    pub preview: &'static str,
}

pub const THEMES: &[ThemeDefinition] = &[
    ThemeDefinition {
        id: ThemeId::Noir,
        name: "Noir",
        preview: "#0a0a0a",
    },
    ThemeDefinition {
        id: ThemeId::Dark,
        name: "Dark",
        preview: "#1c1c1e",
    },
    ThemeDefinition {
        id: ThemeId::Midnight,
        name: "Midnight",
        preview: "#3d4556",
    },
    ThemeDefinition {
        id: ThemeId::Graphite,
        name: "Graphite",
        preview: "#52525b",
    },
    ThemeDefinition {
        id: ThemeId::Ocean,
        name: "Ocean",
        preview: "#0891b2",
    },
    ThemeDefinition {
        id: ThemeId::Lilac,
        name: "Lilac",
        preview: "#7c3aed",
    },
    ThemeDefinition {
        id: ThemeId::Ember,
        name: "Ember",
        preview: "#d97706",
    },
    ThemeDefinition {
        id: ThemeId::Forest,
        name: "Forest",
        preview: "#166534",
    },
    ThemeDefinition {
        id: ThemeId::Rose,
        name: "Rose",
        preview: "#e11d48",
    },
    ThemeDefinition {
        id: ThemeId::White,
        name: "White",
        preview: "#ffffff",
    },
    ThemeDefinition {
        id: ThemeId::Snow,
        name: "Snow",
        preview: "#c7d7f0",
    },
    ThemeDefinition {
        id: ThemeId::Pearl,
        name: "Pearl",
        preview: "#f3ebe3",
    },
];

impl ThemeId {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeId::Noir => "noir",
            ThemeId::Dark => "dark",
            ThemeId::Midnight => "midnight",
            ThemeId::Graphite => "graphite",
            ThemeId::Ocean => "ocean",
            ThemeId::Lilac => "lilac",
            ThemeId::Ember => "ember",
            ThemeId::Forest => "forest",
            ThemeId::Rose => "rose",
            ThemeId::White => "white",
            ThemeId::Snow => "snow",
            ThemeId::Pearl => "pearl",
        }
    }

    pub fn parse(value: &str) -> Option<ThemeId> {
        match value {
            // Old ids, mapped the same way lib/theme.ts maps them.
            "glossy" => Some(ThemeId::Midnight),
            "fluent" => Some(ThemeId::Dark),
            other => THEMES.iter().find(|t| t.id.as_str() == other).map(|t| t.id),
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, ThemeId::White | ThemeId::Snow | ThemeId::Pearl)
    }
}

const THEME_KEY: &str = "azalea-theme";

pub fn stored_theme() -> ThemeId {
    kv::get(THEME_KEY)
        .and_then(|v| ThemeId::parse(&v))
        .unwrap_or(ThemeId::Noir)
}

/// Colors for one theme. Field names follow the CSS custom properties.
#[derive(Clone, Debug)]
pub struct Tokens {
    pub bg_base: Hsla,
    pub bg_panel: Hsla,
    pub bg_card: Hsla,
    pub bg_card_hover: Hsla,
    pub bg_input: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_muted: Hsla,
    pub danger: Hsla,
    pub accent_fg: Hsla,
    pub nav_active: Hsla,
    pub terminal_bg: Hsla,
    /// `--shadow`: only the light themes set one. Kept with the theme
    /// tables, though no element uses it (nor did the web).
    #[allow(dead_code)]
    pub shadow: Option<(f32, f32, Hsla)>,
    pub host_red: Hsla,
    pub host_orange: Hsla,
    pub host_yellow: Hsla,
    pub host_green: Hsla,
    pub host_blue: Hsla,
    pub host_purple: Hsla,
}

fn t(v: [&str; 17], shadow: Option<(f32, f32, &str)>) -> Tokens {
    Tokens {
        bg_base: css(v[0]),
        bg_panel: css(v[1]),
        bg_card: css(v[2]),
        bg_card_hover: css(v[3]),
        bg_input: css(v[4]),
        border: css(v[5]),
        border_subtle: css(v[6]),
        text: css(v[7]),
        text_secondary: css(v[8]),
        text_muted: css(v[9]),
        accent: css(v[10]),
        accent_hover: css(v[11]),
        accent_muted: css(v[12]),
        danger: css(v[13]),
        accent_fg: css(v[14]),
        nav_active: css(v[15]),
        terminal_bg: css(v[16]),
        shadow: shadow.map(|(y, blur, c)| (y, blur, css(c))),
        host_red: css("#e5484d"),
        host_orange: css("#f76b15"),
        host_yellow: css("#d6a01d"),
        host_green: css("#30a46c"),
        host_blue: css("#3e8ef7"),
        host_purple: css("#8e4ec6"),
    }
}

pub fn tokens_for(id: ThemeId) -> Tokens {
    match id {
        ThemeId::Noir => t(
            [
                "#000000",
                "#0a0a0a",
                "#111111",
                "#1a1a1a",
                "#141414",
                "#262626",
                "#1a1a1a",
                "#ffffff",
                "rgba(255, 255, 255, 0.72)",
                "rgba(255, 255, 255, 0.49)",
                "#ffffff",
                "#e5e5e5",
                "rgba(255, 255, 255, 0.08)",
                "#f87171",
                "#000000",
                "#141414",
                "#000000",
            ],
            None,
        ),
        ThemeId::Dark => t(
            [
                "#121214",
                "#1c1c1e",
                "#242426",
                "#2e2e32",
                "#1c1c1e",
                "#3a3a3e",
                "#2a2a2e",
                "#f5f5f7",
                "#c7c7cc",
                "#97979c",
                "#0a84ff",
                "#409cff",
                "rgba(10, 132, 255, 0.14)",
                "#f87171",
                "#ffffff",
                "#242426",
                "#0e0e10",
            ],
            None,
        ),
        ThemeId::Midnight => t(
            [
                "#171a21",
                "#1e222a",
                "#262a33",
                "#2e333d",
                "#1e222a",
                "#333842",
                "#2a2e38",
                "#f0f2f5",
                "#b4bcc8",
                "#959da8",
                "#5b9bf5",
                "#7ab0ff",
                "rgba(91, 155, 245, 0.12)",
                "#f87171",
                "#ffffff",
                "#262a33",
                "#14171d",
            ],
            None,
        ),
        ThemeId::Lilac => t(
            [
                "#0f0a14",
                "#16101f",
                "#1e1629",
                "#2a2038",
                "#16101f",
                "#3b2f4f",
                "#2a2038",
                "#f5f3ff",
                "#c4b5fd",
                "#9287b2",
                "#9333ea",
                "#a855f7",
                "rgba(147, 51, 234, 0.12)",
                "#f87171",
                "#ffffff",
                "#1e1629",
                "#0f0a14",
            ],
            None,
        ),
        ThemeId::Graphite => t(
            [
                "#18181b",
                "#1f1f23",
                "#27272a",
                "#323238",
                "#1f1f23",
                "#3f3f46",
                "#2e2e33",
                "#fafafa",
                "#a1a1aa",
                "#9c9ca2",
                "#a1a1aa",
                "#d4d4d8",
                "rgba(161, 161, 170, 0.1)",
                "#f87171",
                "#18181b",
                "#27272a",
                "#141416",
            ],
            None,
        ),
        ThemeId::Ocean => t(
            [
                "#0c1220",
                "#111827",
                "#1a2332",
                "#243044",
                "#111827",
                "#2d3a4f",
                "#1f2937",
                "#e2e8f0",
                "#94a3b8",
                "#8e9aaa",
                "#0891b2",
                "#06b6d4",
                "rgba(8, 145, 178, 0.12)",
                "#f87171",
                "#ffffff",
                "#1a2332",
                "#0a0f18",
            ],
            None,
        ),
        ThemeId::Ember => t(
            [
                "#140e0c",
                "#1c1411",
                "#261c17",
                "#32251e",
                "#1c1411",
                "#3d2c24",
                "#2a1e18",
                "#faf3eb",
                "#d4b8a0",
                "#a68b78",
                "#e8913a",
                "#f0a85a",
                "rgba(232, 145, 58, 0.14)",
                "#f87171",
                "#140e0c",
                "#261c17",
                "#100b09",
            ],
            None,
        ),
        ThemeId::Forest => t(
            [
                "#0b120e",
                "#121a15",
                "#1a2420",
                "#24302a",
                "#121a15",
                "#2d3d34",
                "#1e2a24",
                "#ecfdf3",
                "#a7f3c0",
                "#72a083",
                "#22c55e",
                "#4ade80",
                "rgba(34, 197, 94, 0.14)",
                "#f87171",
                "#052e16",
                "#1a2420",
                "#080e0b",
            ],
            None,
        ),
        ThemeId::Rose => t(
            [
                "#140a0e",
                "#1c1014",
                "#27161c",
                "#342028",
                "#1c1014",
                "#4a2834",
                "#2e1a22",
                "#fff1f5",
                "#fda4af",
                "#ae838c",
                "#fb7185",
                "#fda4af",
                "rgba(251, 113, 133, 0.14)",
                "#f87171",
                "#4c0519",
                "#27161c",
                "#10080b",
            ],
            None,
        ),
        ThemeId::White => t(
            [
                "#ffffff",
                "#ffffff",
                "#f4f4f4",
                "#ebebeb",
                "#ffffff",
                "#111111",
                "#d6d6d6",
                "#000000",
                "#2a2a2a",
                "#696969",
                "#000000",
                "#333333",
                "rgba(0, 0, 0, 0.06)",
                "#dc2626",
                "#ffffff",
                "#f0f0f0",
                "#ffffff",
            ],
            Some((0.0, 1.0, "rgba(0, 0, 0, 0.08)")),
        ),
        ThemeId::Snow => t(
            [
                "#dce7f7",
                "#f2f7ff",
                "#e8f0fc",
                "#d9e6f8",
                "#f7faff",
                "#9db6d9",
                "#c5d6ee",
                "#0b1f3a",
                "#35527a",
                "#516680",
                "#1d4ed8",
                "#1e40af",
                "rgba(29, 78, 216, 0.12)",
                "#dc2626",
                "#ffffff",
                "#d7e5f8",
                "#eaf2ff",
            ],
            Some((1.0, 3.0, "rgba(29, 78, 216, 0.1)")),
        ),
        ThemeId::Pearl => t(
            [
                "#f4ece4",
                "#fffaf5",
                "#f7efe6",
                "#efe3d6",
                "#fffaf5",
                "#d2bdb0",
                "#e8d8cc",
                "#2a1f18",
                "#6a5346",
                "#746156",
                "#0f766e",
                "#0d9488",
                "rgba(15, 118, 110, 0.12)",
                "#dc2626",
                "#ffffff",
                "#efe4da",
                "#faf4ee",
            ],
            Some((1.0, 2.0, "rgba(42, 31, 24, 0.06)")),
        ),
    }
}

impl Tokens {
    /// Text at 7:1 (WCAG AAA) and lines at 3:1, on every surface of the theme.
    fn strengthen(&mut self) {
        let surfaces = [
            self.bg_base,
            self.bg_panel,
            self.bg_card,
            self.bg_card_hover,
            self.bg_input,
            self.nav_active,
        ];
        let end = if luminance(self.bg_base) > 0.18 {
            black()
        } else {
            white()
        };
        let card = self.bg_card;
        let reach = |color: &mut Hsla, ratio: f32| {
            let from = card.blend(*color);
            let steps = (0..=20).map(|step| mix(end, from, step as f32 / 20.));
            let enough = |c: &Hsla| surfaces.iter().all(|s| contrast(*c, *s) >= ratio);
            *color = steps.into_iter().find(enough).unwrap_or(end);
        };
        for text in [
            &mut self.text,
            &mut self.text_secondary,
            &mut self.text_muted,
        ] {
            reach(text, 7.);
        }
        for line in [&mut self.border, &mut self.border_subtle] {
            reach(line, 3.);
        }
        for signal in [
            &mut self.danger,
            &mut self.host_red,
            &mut self.host_orange,
            &mut self.host_yellow,
            &mut self.host_green,
            &mut self.host_blue,
            &mut self.host_purple,
        ] {
            reach(signal, 4.5);
        }
    }

    fn set_var(&mut self, name: &str, value: Hsla) {
        let slot = match name {
            "bg-base" => &mut self.bg_base,
            "bg-panel" => &mut self.bg_panel,
            "bg-card" => &mut self.bg_card,
            "bg-card-hover" => &mut self.bg_card_hover,
            "bg-input" => &mut self.bg_input,
            "border" => &mut self.border,
            "border-subtle" => &mut self.border_subtle,
            "text" => &mut self.text,
            "text-secondary" => &mut self.text_secondary,
            "text-muted" => &mut self.text_muted,
            "accent" => &mut self.accent,
            "accent-hover" => &mut self.accent_hover,
            "accent-muted" => &mut self.accent_muted,
            "danger" => &mut self.danger,
            "accent-fg" => &mut self.accent_fg,
            "nav-active" => &mut self.nav_active,
            "terminal-bg" => &mut self.terminal_bg,
            "host-red" => &mut self.host_red,
            "host-orange" => &mut self.host_orange,
            "host-yellow" => &mut self.host_yellow,
            "host-green" => &mut self.host_green,
            "host-blue" => &mut self.host_blue,
            "host-purple" => &mut self.host_purple,
            _ => return,
        };
        *slot = value;
    }
}

/// The global theme state: which theme is active, and its tokens with any
/// custom CSS variable overrides applied.
pub struct AzTheme {
    pub id: ThemeId,
    pub tokens: Tokens,
}

impl Global for AzTheme {}

pub trait ActiveAz {
    fn az(&self) -> &Tokens;
    fn az_theme(&self) -> ThemeId;
}

impl ActiveAz for App {
    fn az(&self) -> &Tokens {
        &self.global::<AzTheme>().tokens
    }
    fn az_theme(&self) -> ThemeId {
        self.global::<AzTheme>().id
    }
}

pub fn init(cx: &mut App) {
    crate::ui::style::set_scale(crate::prefs::interface_size());
    let id = stored_theme();
    let tokens = build_tokens(id);
    cx.set_global(AzTheme { id, tokens });
    sync_component_theme(cx);
}

fn build_tokens(id: ThemeId) -> Tokens {
    let mut tokens = tokens_for(id);
    let custom = crate::custom_css::stored();
    if custom.enabled {
        for (selector_theme, name, value) in crate::custom_css::variables(&custom.css) {
            if selector_theme.as_deref().is_none_or(|s| s == id.as_str()) {
                if let Some(color) = parse_css_color(&value) {
                    tokens.set_var(&name, color);
                }
            }
        }
    }
    if crate::prefs::high_contrast() {
        tokens.strengthen();
    }
    tokens
}

/// How bright a color looks, 0 to 1 (WCAG's relative luminance).
fn luminance(c: Hsla) -> f32 {
    let c = c.to_rgb();
    let part = |v: f32| match v {
        v if v <= 0.04045 => v / 12.92,
        v => ((v + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
}

/// WCAG's contrast ratio, 1 to 21, of two opaque colors.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `setStoredTheme`: save, apply, and repaint every window.
pub fn set_theme(id: ThemeId, cx: &mut App) {
    kv::set(THEME_KEY, id.as_str());
    apply(id, cx);
}

/// `applyTheme`: apply without saving (used by the theme preview).
pub fn apply(id: ThemeId, cx: &mut App) {
    crate::ui::style::set_scale(crate::prefs::interface_size());
    let tokens = build_tokens(id);
    cx.set_global(AzTheme { id, tokens });
    sync_component_theme(cx);
    cx.refresh_windows();
}

/// Re-reads custom CSS and rebuilds the tokens for the active theme.
pub fn reload(cx: &mut App) {
    let id = cx.az_theme();
    apply(id, cx);
}

/// gpui-component widgets (inputs, menus, popovers, scrollbars) read their own
/// theme. Point it at our tokens so they look like the rest of the app.
pub fn sync_component_theme(cx: &mut App) {
    use gpui_component::theme::{Theme, ThemeMode};
    let tk = cx.az().clone();
    let light = cx.az_theme().is_light();
    Theme::change(
        if light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        },
        None,
        cx,
    );
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = tk.bg_base;
        c.foreground = tk.text;
        c.border = tk.border;
        c.input = tk.border;
        c.ring = mix(tk.accent, gpui::transparent_black(), 0.45);
        c.caret = tk.text;
        c.selection = mix(tk.accent, gpui::transparent_black(), 0.3);
        c.popover = tk.bg_panel;
        c.popover_foreground = tk.text;
        c.accent = tk.bg_card_hover;
        c.accent_foreground = tk.text;
        c.muted = tk.bg_card;
        c.muted_foreground = tk.text_muted;
        c.primary = tk.accent;
        c.primary_foreground = tk.accent_fg;
        c.primary_hover = tk.accent_hover;
        c.primary_active = tk.accent_hover;
        c.secondary = tk.bg_card;
        c.secondary_hover = tk.bg_card_hover;
        c.secondary_active = tk.bg_card_hover;
        c.secondary_foreground = tk.text;
        c.danger = tk.danger;
        c.list = tk.bg_panel;
        c.list_hover = tk.bg_card_hover;
        c.list_active = tk.nav_active;
        c.list_active_border = tk.border;
        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = tk.border;
        c.scrollbar_thumb_hover = tk.border;
        c.title_bar = tk.bg_panel;
        c.title_bar_border = tk.border_subtle;
        c.overlay = gpui::hsla(0., 0., 0., 0.6);
        c.window_border = tk.border_subtle;
        c.switch = tk.border;
        c.slider_bar = tk.accent;
        c.slider_thumb = tk.accent;
        c.link = tk.accent;
        c.link_hover = tk.accent_hover;
        c.tab_bar = tk.bg_panel;
        c.tab = gpui::transparent_black();
        c.tab_active = tk.bg_card;
        c.tab_foreground = tk.text_muted;
        c.tab_active_foreground = tk.text;
        theme.font_family = "Inter".into();
        theme.mono_font_family = "JetBrains Mono".into();
        theme.font_size = gpui::px(crate::ui::style::rem());
        theme.radius = gpui::px(7.875);
        theme.radius_lg = gpui::px(10.125);
        theme.window_radius = gpui::px(0.);
        theme.shadow = false;
    });
}

// ---------- colors ----------

pub fn css(value: &str) -> Hsla {
    parse_css_color(value).unwrap_or_else(|| panic!("bad color {value}"))
}

pub fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a,
    }
    .into()
}

/// Parses `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()` and a few names.
pub fn parse_css_color(value: &str) -> Option<Hsla> {
    let v = value
        .trim()
        .trim_end_matches("!important")
        .trim()
        .to_ascii_lowercase();
    if let Some(hex) = v.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<Vec<_>>>()?;
        let (r, g, b, a) = match digits.len() {
            3 => (digits[0] * 17, digits[1] * 17, digits[2] * 17, 255),
            4 => (
                digits[0] * 17,
                digits[1] * 17,
                digits[2] * 17,
                digits[3] * 17,
            ),
            6 => (
                digits[0] * 16 + digits[1],
                digits[2] * 16 + digits[3],
                digits[4] * 16 + digits[5],
                255,
            ),
            8 => (
                digits[0] * 16 + digits[1],
                digits[2] * 16 + digits[3],
                digits[4] * 16 + digits[5],
                digits[6] * 16 + digits[7],
            ),
            _ => return None,
        };
        return Some(rgba8(r, g, b, a as f32 / 255.));
    }
    if let Some(inner) = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb(")) {
        let inner = inner.strip_suffix(')')?;
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let ch = |s: &str| -> Option<u8> {
            if let Some(p) = s.strip_suffix('%') {
                Some((p.parse::<f32>().ok()? * 2.55).round().clamp(0., 255.) as u8)
            } else {
                Some(s.parse::<f32>().ok()?.round().clamp(0., 255.) as u8)
            }
        };
        let a = match parts.get(3) {
            Some(s) => {
                if let Some(p) = s.strip_suffix('%') {
                    p.parse::<f32>().ok()? / 100.
                } else {
                    s.parse::<f32>().ok()?
                }
            }
            None => 1.0,
        };
        return Some(rgba8(
            ch(parts[0])?,
            ch(parts[1])?,
            ch(parts[2])?,
            a.clamp(0., 1.),
        ));
    }
    match v.as_str() {
        "white" => Some(rgba8(255, 255, 255, 1.)),
        "black" => Some(rgba8(0, 0, 0, 1.)),
        "transparent" => Some(gpui::transparent_black()),
        _ => None,
    }
}

/// CSS `color-mix(in srgb, a pct%, b)`, including alpha.
pub fn mix(a: Hsla, b: Hsla, pct_a: f32) -> Hsla {
    let a: Rgba = a.into();
    let b: Rgba = b.into();
    let p = pct_a.clamp(0., 1.);
    let q = 1. - p;
    let alpha = a.a * p + b.a * q;
    if alpha <= 0. {
        return gpui::transparent_black();
    }
    // color-mix premultiplies by alpha.
    let ch = |x: f32, xa: f32, y: f32, ya: f32| (x * xa * p + y * ya * q) / alpha;
    Rgba {
        r: ch(a.r, a.a, b.r, b.a),
        g: ch(a.g, a.a, b.g, b.a),
        b: ch(a.b, a.a, b.b, b.a),
        a: alpha,
    }
    .into()
}

pub fn with_alpha(c: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..c }
}

pub fn white() -> Hsla {
    rgba8(255, 255, 255, 1.)
}

pub fn black() -> Hsla {
    rgba8(0, 0, 0, 1.)
}

/// `.home-action-primary`: background, hover background and text color.
pub fn home_action_primary(cx: &App) -> (Hsla, Hsla, Hsla) {
    let t = cx.az();
    match cx.az_theme() {
        ThemeId::Noir => (css("#f4f4f5"), css("#e4e4e7"), css("#000000")),
        ThemeId::White => (css("#000000"), css("#333333"), css("#ffffff")),
        ThemeId::Pearl => (css("#0f766e"), css("#0d9488"), css("#ffffff")),
        _ => (
            mix(t.accent, black(), 0.78),
            mix(t.accent, black(), 0.90),
            t.accent_fg,
        ),
    }
}

/// `document.documentElement.dataset.theme`.
pub fn current_theme_id(cx: &App) -> ThemeId {
    cx.global::<AzTheme>().id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_contrast_reaches_its_ratios_in_every_theme() {
        for theme in THEMES {
            let mut t = tokens_for(theme.id);
            t.strengthen();
            for surface in [
                t.bg_base,
                t.bg_panel,
                t.bg_card,
                t.bg_card_hover,
                t.bg_input,
            ] {
                let on = |c: Hsla| contrast(c, surface);
                for text in [t.text, t.text_secondary, t.text_muted] {
                    assert!(on(text) >= 7., "{}: {}", theme.name, on(text));
                }
                for line in [t.border, t.border_subtle] {
                    assert!(on(line) >= 3., "{}: {}", theme.name, on(line));
                }
                assert!(on(t.danger) >= 4.5, "{}: {}", theme.name, on(t.danger));
            }
        }
    }
}
