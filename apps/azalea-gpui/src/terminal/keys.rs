//! Keystrokes to the bytes xterm.js sends for them (its Keyboard.ts).

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

/// xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
fn modifier_param(k: &Keystroke) -> u8 {
    let m = &k.modifiers;
    1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.control as u8) + 8 * (m.platform as u8)
}

fn csi_mod(k: &Keystroke, code: &str, mode: TermMode, app_cursor_letter: bool) -> String {
    let p = modifier_param(k);
    if p > 1 {
        format!("\x1b[1;{p}{code}")
    } else if app_cursor_letter && mode.contains(TermMode::APP_CURSOR) {
        format!("\x1bO{code}")
    } else {
        format!("\x1b[{code}")
    }
}

fn tilde(k: &Keystroke, n: u8) -> String {
    let p = modifier_param(k);
    if p > 1 {
        format!("\x1b[{n};{p}~")
    } else {
        format!("\x1b[{n}~")
    }
}

fn ss3_f(k: &Keystroke, code: &str) -> String {
    let p = modifier_param(k);
    if p > 1 {
        format!("\x1b[1;{p}{code}")
    } else {
        format!("\x1bO{code}")
    }
}

/// Ctrl plus a key, as a control character.
fn ctrl_char(key: &str) -> Option<u8> {
    let b = match key {
        "space" | "@" | "2" | "`" => 0x00,
        "[" | "3" => 0x1b,
        "\\" | "4" => 0x1c,
        "]" | "5" => 0x1d,
        "^" | "6" => 0x1e,
        "_" | "-" | "/" | "7" => 0x1f,
        "8" => 0x7f,
        k if k.len() == 1 => {
            let c = k.as_bytes()[0].to_ascii_lowercase();
            if c.is_ascii_lowercase() {
                c & 0x1f
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(b)
}

/// The bytes for a keystroke, or None when the terminal does not take it.
pub fn to_esc(k: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = &k.modifiers;
    let alt_prefix = |mut v: Vec<u8>| {
        if m.alt {
            v.insert(0, 0x1b);
        }
        v
    };
    let s: String = match k.key.as_str() {
        "enter" => return Some(alt_prefix(b"\r".to_vec())),
        "backspace" => {
            let b = if m.control { 0x08 } else { 0x7f };
            return Some(alt_prefix(vec![b]));
        }
        "tab" => {
            if m.shift {
                "\x1b[Z".into()
            } else {
                return Some(alt_prefix(b"\t".to_vec()));
            }
        }
        "escape" => return Some(alt_prefix(vec![0x1b])),
        "up" => csi_mod(k, "A", mode, true),
        "down" => csi_mod(k, "B", mode, true),
        "right" => csi_mod(k, "C", mode, true),
        "left" => csi_mod(k, "D", mode, true),
        "home" => csi_mod(k, "H", mode, true),
        "end" => csi_mod(k, "F", mode, true),
        "insert" => tilde(k, 2),
        "delete" => tilde(k, 3),
        "pageup" => tilde(k, 5),
        "pagedown" => tilde(k, 6),
        "f1" => ss3_f(k, "P"),
        "f2" => ss3_f(k, "Q"),
        "f3" => ss3_f(k, "R"),
        "f4" => ss3_f(k, "S"),
        "f5" => tilde(k, 15),
        "f6" => tilde(k, 17),
        "f7" => tilde(k, 18),
        "f8" => tilde(k, 19),
        "f9" => tilde(k, 20),
        "f10" => tilde(k, 21),
        "f11" => tilde(k, 23),
        "f12" => tilde(k, 24),
        key => {
            if m.control && !m.platform {
                if let Some(b) = ctrl_char(key) {
                    return Some(alt_prefix(vec![b]));
                }
                // Ctrl with an unmapped key sends nothing, like xterm.
                return None;
            }
            if m.platform {
                return None;
            }
            let text = match &k.key_char {
                Some(c) => c.clone(),
                None if key == "space" => " ".into(),
                None if key.chars().count() == 1 => {
                    if m.shift {
                        key.to_uppercase()
                    } else {
                        key.to_string()
                    }
                }
                None => return None,
            };
            return Some(alt_prefix(text.into_bytes()));
        }
    };
    Some(s.into_bytes())
}
