//! xtermPalette() from Terminal.tsx.
pub struct Palette {
    pub foreground: &'static str,
    pub cursor: &'static str,
    pub selection: &'static str,
    pub ansi: [&'static str; 16],
}

pub fn palette(theme: &str) -> Palette {
    match theme {
        "noir" => Palette {
            foreground: "#f5f5f5",
            cursor: "#ffffff",
            selection: "#ffffff33",
            ansi: [
                "#0a0a0a", "#f87171", "#4ade80", "#facc15", "#93c5fd", "#d8b4fe", "#67e8f9",
                "#f5f5f5", "#737373", "#fca5a5", "#86efac", "#fde047", "#bfdbfe", "#e9d5ff",
                "#a5f3fc", "#ffffff",
            ],
        },
        "dark" => Palette {
            foreground: "#f5f5f7",
            cursor: "#0a84ff",
            selection: "#0a84ff40",
            ansi: [
                "#1c1c1e", "#ff453a", "#30d158", "#ffd60a", "#0a84ff", "#bf5af2", "#64d2ff",
                "#f5f5f7", "#8e8e93", "#ff6961", "#63e67b", "#ffde3a", "#409cff", "#d48fff",
                "#8adfff", "#ffffff",
            ],
        },
        "ember" => Palette {
            foreground: "#faf3eb",
            cursor: "#e8913a",
            selection: "#e8913a40",
            ansi: [
                "#1c1411", "#f87171", "#86efac", "#fbbf24", "#93c5fd", "#f0abfc", "#67e8f9",
                "#faf3eb", "#9a7b66", "#fca5a5", "#bbf7d0", "#fde68a", "#bfdbfe", "#f5d0fe",
                "#a5f3fc", "#ffffff",
            ],
        },
        "forest" => Palette {
            foreground: "#ecfdf3",
            cursor: "#22c55e",
            selection: "#22c55e40",
            ansi: [
                "#121a15", "#f87171", "#4ade80", "#facc15", "#93c5fd", "#c084fc", "#2dd4bf",
                "#ecfdf3", "#6b9b7c", "#fca5a5", "#86efac", "#fde047", "#bfdbfe", "#d8b4fe",
                "#5eead4", "#ffffff",
            ],
        },
        "rose" => Palette {
            foreground: "#fff1f5",
            cursor: "#fb7185",
            selection: "#fb718540",
            ansi: [
                "#1c1014", "#fb7185", "#4ade80", "#fbbf24", "#93c5fd", "#f472b6", "#67e8f9",
                "#fff1f5", "#9f6b76", "#fda4af", "#86efac", "#fde68a", "#bfdbfe", "#f9a8d4",
                "#a5f3fc", "#ffffff",
            ],
        },
        "white" => Palette {
            foreground: "#000000",
            cursor: "#000000",
            selection: "#00000022",
            ansi: [
                "#000000", "#dc2626", "#16a34a", "#ca8a04", "#2563eb", "#9333ea", "#0891b2",
                "#404040", "#737373", "#ef4444", "#22c55e", "#eab308", "#3b82f6", "#a855f7",
                "#06b6d4", "#111111",
            ],
        },
        "snow" => Palette {
            foreground: "#0b1f3a",
            cursor: "#1d4ed8",
            selection: "#1d4ed833",
            ansi: [
                "#0b1f3a", "#dc2626", "#15803d", "#a16207", "#1d4ed8", "#7e22ce", "#0e7490",
                "#35527a", "#6b86a8", "#ef4444", "#22c55e", "#eab308", "#3b82f6", "#a855f7",
                "#06b6d4", "#0b1f3a",
            ],
        },
        "pearl" => Palette {
            foreground: "#2a1f18",
            cursor: "#0f766e",
            selection: "#0f766e33",
            ansi: [
                "#2a1f18", "#b91c1c", "#15803d", "#a16207", "#1d4ed8", "#9d174d", "#0f766e",
                "#6a5346", "#9a8172", "#ef4444", "#22c55e", "#eab308", "#3b82f6", "#db2777",
                "#14b8a6", "#2a1f18",
            ],
        },
        _ => Palette {
            foreground: "#eceef1",
            cursor: "#5b9bf5",
            selection: "#5b9bf540",
            ansi: [
                "#1e222a", "#f87171", "#4ade80", "#facc15", "#60a5fa", "#c084fc", "#22d3ee",
                "#eceef1", "#6b7280", "#fca5a5", "#86efac", "#fde047", "#93c5fd", "#d8b4fe",
                "#67e8f9", "#ffffff",
            ],
        },
    }
}
