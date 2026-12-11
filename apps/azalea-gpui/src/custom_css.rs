//! Custom CSS (Settings > Appearance). The web front end injected the CSS as a
//! `<style>` element. GPUI has no style sheets, so the GPUI port reads the CSS
//! custom properties it sets (`--accent: #ff6b6b;`) on `html`, `:root` or a
//! `[data-theme="..."]` selector and applies them to the theme tokens. That
//! covers the use the placeholder in Settings shows.

use crate::kv;

const STORAGE_KEY: &str = "azalea-custom-css";
const MAX_CSS_CHARS: usize = 64_000;

pub const PLACEHOLDER: &str = "/* Overrides the active theme. Examples:

html {
  --accent: #ff6b6b;
  --bg-base: #0a0a0c;
}

[data-theme=\"noir\"] {
  --accent: #a3e635;
}
*/";

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct CustomCssSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub css: String,
}

pub fn stored() -> CustomCssSettings {
    let mut s: CustomCssSettings = kv::get_json(STORAGE_KEY).unwrap_or_default();
    s.css = sanitize(&s.css);
    s
}

pub fn set_stored(settings: CustomCssSettings, cx: &mut gpui::App) {
    let next = CustomCssSettings {
        enabled: settings.enabled,
        css: sanitize(&settings.css),
    };
    kv::set_json(STORAGE_KEY, &next);
    crate::theme::reload(cx);
}

pub fn set_enabled_flag(enabled: bool, cx: &mut gpui::App) {
    let stored = stored();
    set_stored(
        CustomCssSettings {
            enabled,
            css: stored.css,
        },
        cx,
    );
}

pub fn sanitize(css: &str) -> String {
    css.replace('\u{0}', "")
        .chars()
        .take(MAX_CSS_CHARS)
        .collect()
}

/// Returns `(theme, name, value)` for every custom property declared in the
/// CSS. `theme` is `None` for selectors that apply to every theme.
pub fn variables(css: &str) -> Vec<(Option<String>, String, String)> {
    let mut out = Vec::new();
    let text = strip_comments(css);
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        let selector = rest[..open].trim();
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let body = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        for sel in selector.split(',') {
            let sel = sel.trim();
            let theme = sel.find("data-theme").and_then(|i| {
                let after = &sel[i..];
                let q = after.find(['"', '\''])?;
                let quote = after[q..].chars().next()?;
                let end = after[q + 1..].find(quote)?;
                Some(after[q + 1..q + 1 + end].to_string())
            });
            let applies_all = theme.is_none()
                && (sel == "html"
                    || sel == ":root"
                    || sel == "*"
                    || sel.starts_with("html")
                    || sel.starts_with(":root"));
            if theme.is_none() && !applies_all {
                continue;
            }
            for decl in body.split(';') {
                let Some((name, value)) = decl.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                if let Some(var) = name.strip_prefix("--") {
                    out.push((theme.clone(), var.to_string(), value.trim().to_string()));
                }
            }
        }
    }
    out
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_variables() {
        let vars = variables(
            "html { --accent: #ff6b6b; --bg-base: #0a0a0c; }\n[data-theme=\"noir\"] { --accent: #a3e635; }\n.x { --text: red; }",
        );
        assert_eq!(vars.len(), 3);
        assert_eq!(
            vars[2],
            (Some("noir".into()), "accent".into(), "#a3e635".into())
        );
    }
}
