//! Configurable keyboard shortcuts.
//!
//! A binding is written as modifiers and a key joined by `+`, for example
//! `Ctrl+Shift+T`, `Shift+PageUp`, `Ctrl+Alt+Left` or `F11`. Several
//! alternatives can be given separated by commas: `Ctrl+Tab, Ctrl+PageDown`.
//! An empty string or `None` disables the action.

use winit::keyboard::{Key, NamedKey};

use super::keyboard::Mods;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingKey {
    Named(NamedKey),
    Character(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyCombo {
    pub mods: Mods,
    pub key: BindingKey,
}

/// Parses a binding list. Returns `None` if any alternative is invalid.
pub fn parse_binding(binding: &str) -> Option<Vec<KeyCombo>> {
    let trimmed = binding.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    trimmed.split(',').map(parse_combo).collect()
}

pub fn valid_binding(binding: &str) -> bool {
    parse_binding(binding).is_some()
}

fn parse_combo(text: &str) -> Option<KeyCombo> {
    let text = text.trim();
    // Allow a literal "+" key at the end, e.g. "Ctrl++".
    let (modifiers, key) = if let Some(prefix) = text.strip_suffix("++") {
        (prefix, "+")
    } else {
        match text.rsplit_once('+') {
            Some((modifiers, key)) => (modifiers, key),
            None => ("", text),
        }
    };
    let mut mods = Mods::default();
    for part in modifiers
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" | "option" => mods.alt = true,
            "super" | "logo" | "meta" | "cmd" | "win" => mods.logo = true,
            _ => return None,
        }
    }
    Some(KeyCombo {
        mods,
        key: parse_key(key.trim())?,
    })
}

fn parse_key(name: &str) -> Option<BindingKey> {
    if name.chars().count() == 1 {
        return Some(BindingKey::Character(name.to_lowercase()));
    }
    let lower = name.to_ascii_lowercase();
    let character = |c: &str| Some(BindingKey::Character(c.to_owned()));
    let named = |key| Some(BindingKey::Named(key));
    match lower.as_str() {
        "plus" => character("+"),
        "minus" => character("-"),
        "equal" | "equals" => character("="),
        "comma" => character(","),
        "period" | "dot" => character("."),
        "slash" => character("/"),
        "backslash" => character("\\"),
        "semicolon" => character(";"),
        "quote" | "apostrophe" => character("'"),
        "grave" | "backquote" | "backtick" => character("`"),
        "bracketleft" | "leftbracket" => character("["),
        "bracketright" | "rightbracket" => character("]"),
        "space" => named(NamedKey::Space),
        "tab" => named(NamedKey::Tab),
        "enter" | "return" => named(NamedKey::Enter),
        "backspace" => named(NamedKey::Backspace),
        "delete" | "del" => named(NamedKey::Delete),
        "insert" | "ins" => named(NamedKey::Insert),
        "home" => named(NamedKey::Home),
        "end" => named(NamedKey::End),
        "pageup" | "pgup" => named(NamedKey::PageUp),
        "pagedown" | "pgdn" | "pgdown" => named(NamedKey::PageDown),
        "up" | "arrowup" => named(NamedKey::ArrowUp),
        "down" | "arrowdown" => named(NamedKey::ArrowDown),
        "left" | "arrowleft" => named(NamedKey::ArrowLeft),
        "right" | "arrowright" => named(NamedKey::ArrowRight),
        "escape" | "esc" => named(NamedKey::Escape),
        _ => {
            let number = lower.strip_prefix('f')?.parse::<u8>().ok()?;
            let key = match number {
                1 => NamedKey::F1,
                2 => NamedKey::F2,
                3 => NamedKey::F3,
                4 => NamedKey::F4,
                5 => NamedKey::F5,
                6 => NamedKey::F6,
                7 => NamedKey::F7,
                8 => NamedKey::F8,
                9 => NamedKey::F9,
                10 => NamedKey::F10,
                11 => NamedKey::F11,
                12 => NamedKey::F12,
                _ => return None,
            };
            named(key)
        }
    }
}

impl KeyCombo {
    /// Whether this combination matches a key press. Character keys are
    /// compared with both the unmodified and the produced key, so a binding
    /// works on layouts where the character needs Shift or AltGr.
    pub fn matches(&self, key: &Key, unmodified: &Key, mods: Mods) -> bool {
        if self.mods != mods {
            return false;
        }
        match &self.key {
            BindingKey::Named(named) => {
                matches!(key, Key::Named(pressed) if pressed == named)
                    || matches!(unmodified, Key::Named(pressed) if pressed == named)
            }
            BindingKey::Character(expected) => [key, unmodified].into_iter().any(|candidate| {
                matches!(candidate, Key::Character(text) if text.to_lowercase() == *expected)
            }),
        }
    }
}

/// Human-readable form used by the preferences window.
pub fn describe(binding: &str) -> String {
    let trimmed = binding.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        "(disabled)".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    fn mods(ctrl: bool, shift: bool, alt: bool) -> Mods {
        Mods {
            ctrl,
            shift,
            alt,
            logo: false,
        }
    }

    #[test]
    fn parses_modifiers_named_keys_and_alternatives() {
        let combos = parse_binding("Ctrl+Tab, Ctrl+PageDown").unwrap();
        assert_eq!(combos.len(), 2);
        assert_eq!(combos[0].key, BindingKey::Named(NamedKey::Tab));
        assert!(combos[1].mods.ctrl);
        assert_eq!(parse_binding("").unwrap(), Vec::new());
        assert_eq!(parse_binding("None").unwrap(), Vec::new());
        assert_eq!(
            parse_binding("Ctrl++").unwrap()[0].key,
            BindingKey::Character("+".into())
        );
        assert!(parse_binding("Hyperspace+X").is_none());
        assert!(parse_binding("Ctrl+F99").is_none());
    }

    #[test]
    fn character_bindings_match_unmodified_or_produced_keys() {
        let combo = &parse_binding("Ctrl+Shift+C").unwrap()[0];
        let produced = Key::Character(SmolStr::new("C"));
        let unmodified = Key::Character(SmolStr::new("c"));
        assert!(combo.matches(&produced, &unmodified, mods(true, true, false)));
        assert!(!combo.matches(&produced, &unmodified, mods(true, false, false)));

        let plus = &parse_binding("Ctrl+Shift+Plus").unwrap()[0];
        let produced = Key::Character(SmolStr::new("+"));
        let unmodified = Key::Character(SmolStr::new("="));
        assert!(plus.matches(&produced, &unmodified, mods(true, true, false)));
    }

    #[test]
    fn named_bindings_require_exact_modifiers() {
        let combo = &parse_binding("Shift+PageUp").unwrap()[0];
        let key = Key::Named(NamedKey::PageUp);
        assert!(combo.matches(&key, &key, mods(false, true, false)));
        assert!(!combo.matches(&key, &key, mods(true, true, false)));
    }
}
