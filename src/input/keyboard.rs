//! Translation of key presses into the bytes a terminal application expects.
//!
//! Supports the xterm/VT encodings (cursor and keypad application modes,
//! `CSI 1;<mods>X` modifier reports, Ctrl and Alt combinations) and the
//! progressive enhancements of the Kitty keyboard protocol, whose state is
//! tracked by Alacritty's terminal modes.

use alacritty_terminal::term::TermMode;
use winit::{
    event::ElementState,
    keyboard::{Key, KeyLocation, NamedKey},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub logo: bool,
}

impl Mods {
    pub fn from_winit(state: winit::keyboard::ModifiersState) -> Self {
        Self {
            shift: state.shift_key(),
            alt: state.alt_key(),
            ctrl: state.control_key(),
            logo: state.super_key(),
        }
    }

    fn any(self) -> bool {
        self.shift || self.alt || self.ctrl || self.logo
    }

    /// xterm / Kitty modifier parameter: 1 + bit mask.
    fn parameter(self) -> u8 {
        1 + u8::from(self.shift)
            + 2 * u8::from(self.alt)
            + 4 * u8::from(self.ctrl)
            + 8 * u8::from(self.logo)
    }
}

/// A key event, independent of winit's non-constructible `KeyEvent`.
#[derive(Clone, Debug)]
pub struct KeyStroke<'a> {
    /// Logical key with modifiers applied (e.g. `A` for Shift+a).
    pub key: &'a Key,
    /// Logical key ignoring modifiers (e.g. `a`).
    pub unmodified: &'a Key,
    /// Text produced by the key, if any.
    pub text: Option<&'a str>,
    pub location: KeyLocation,
    pub state: ElementState,
    pub repeat: bool,
}

const KITTY_FLAGS: TermMode = TermMode::KITTY_KEYBOARD_PROTOCOL;

/// Encodes a key event. Returns `None` when nothing should be sent.
pub fn encode(stroke: &KeyStroke<'_>, mods: Mods, mode: TermMode) -> Option<Vec<u8>> {
    if mode.intersects(KITTY_FLAGS) {
        return encode_kitty(stroke, mods, mode);
    }
    if stroke.state == ElementState::Released {
        return None;
    }
    encode_legacy(stroke, mods, mode)
}

fn csi_modified(number: &str, mods: Mods, terminator: char) -> Vec<u8> {
    format!("\x1b[{number};{}{terminator}", mods.parameter()).into_bytes()
}

fn encode_legacy(stroke: &KeyStroke<'_>, mods: Mods, mode: TermMode) -> Option<Vec<u8>> {
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    if let Key::Named(named) = stroke.key {
        if stroke.location == KeyLocation::Numpad
            && mode.contains(TermMode::APP_KEYPAD)
            && let Some(sequence) = keypad_application(*named, stroke.text)
        {
            return Some(sequence);
        }
        if let Some(sequence) = legacy_named(*named, mods, app_cursor) {
            return Some(sequence);
        }
    }
    if stroke.location == KeyLocation::Numpad
        && mode.contains(TermMode::APP_KEYPAD)
        && !mods.any()
        && let Some(sequence) = stroke.text.and_then(keypad_application_text)
    {
        return Some(sequence);
    }

    // Character keys.
    if mods.ctrl {
        let base = match stroke.unmodified {
            Key::Character(text) => text.chars().next(),
            Key::Named(NamedKey::Space) => Some(' '),
            _ => None,
        }
        .or_else(|| match stroke.key {
            Key::Character(text) => text.chars().next(),
            _ => None,
        });
        if let Some(control) = base.and_then(|character| control_byte(character, mods.shift)) {
            let mut bytes = Vec::with_capacity(2);
            if mods.alt {
                bytes.push(0x1b);
            }
            bytes.push(control);
            return Some(bytes);
        }
    }

    let text = match stroke.key {
        Key::Named(NamedKey::Space) => Some(" "),
        _ => stroke.text,
    }?;
    if text.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() + 1);
    if mods.alt {
        bytes.push(0x1b);
    }
    bytes.extend_from_slice(text.as_bytes());
    Some(bytes)
}

fn control_byte(character: char, shift: bool) -> Option<u8> {
    let character = character.to_ascii_lowercase();
    Some(match character {
        'a'..='z' => character as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '7' => 0x1f,
        '-' if shift => 0x1f,
        '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

fn legacy_named(named: NamedKey, mods: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let alt_prefixed = |bytes: &[u8]| {
        let mut sequence = Vec::with_capacity(bytes.len() + 1);
        if mods.alt {
            sequence.push(0x1b);
        }
        sequence.extend_from_slice(bytes);
        Some(sequence)
    };
    let cursor = |letter: char| {
        if mods.any() {
            Some(csi_modified("1", mods, letter))
        } else if app_cursor {
            Some(format!("\x1bO{letter}").into_bytes())
        } else {
            Some(format!("\x1b[{letter}").into_bytes())
        }
    };
    let tilde = |number: &str| {
        if mods.any() {
            Some(csi_modified(number, mods, '~'))
        } else {
            Some(format!("\x1b[{number}~").into_bytes())
        }
    };
    let ss3 = |letter: char| {
        if mods.any() {
            Some(csi_modified("1", mods, letter))
        } else {
            Some(format!("\x1bO{letter}").into_bytes())
        }
    };
    match named {
        NamedKey::Enter => alt_prefixed(b"\r"),
        NamedKey::Tab if mods.shift => Some(b"\x1b[Z".to_vec()),
        NamedKey::Tab => alt_prefixed(b"\t"),
        NamedKey::Backspace if mods.ctrl => alt_prefixed(b"\x08"),
        NamedKey::Backspace => alt_prefixed(b"\x7f"),
        NamedKey::Escape => alt_prefixed(b"\x1b"),
        NamedKey::ArrowUp => cursor('A'),
        NamedKey::ArrowDown => cursor('B'),
        NamedKey::ArrowRight => cursor('C'),
        NamedKey::ArrowLeft => cursor('D'),
        NamedKey::Home => cursor('H'),
        NamedKey::End => cursor('F'),
        NamedKey::Insert => tilde("2"),
        NamedKey::Delete => tilde("3"),
        NamedKey::PageUp => tilde("5"),
        NamedKey::PageDown => tilde("6"),
        NamedKey::F1 => ss3('P'),
        NamedKey::F2 => ss3('Q'),
        NamedKey::F3 => ss3('R'),
        NamedKey::F4 => ss3('S'),
        NamedKey::F5 => tilde("15"),
        NamedKey::F6 => tilde("17"),
        NamedKey::F7 => tilde("18"),
        NamedKey::F8 => tilde("19"),
        NamedKey::F9 => tilde("20"),
        NamedKey::F10 => tilde("21"),
        NamedKey::F11 => tilde("23"),
        NamedKey::F12 => tilde("24"),
        NamedKey::F13 => tilde("25"),
        NamedKey::F14 => tilde("26"),
        NamedKey::F15 => tilde("28"),
        NamedKey::F16 => tilde("29"),
        NamedKey::F17 => tilde("31"),
        NamedKey::F18 => tilde("32"),
        NamedKey::F19 => tilde("33"),
        NamedKey::F20 => tilde("34"),
        _ => None,
    }
}

fn keypad_application(named: NamedKey, _text: Option<&str>) -> Option<Vec<u8>> {
    match named {
        NamedKey::Enter => Some(b"\x1bOM".to_vec()),
        _ => None,
    }
}

fn keypad_application_text(text: &str) -> Option<Vec<u8>> {
    let letter = match text {
        "0" => 'p',
        "1" => 'q',
        "2" => 'r',
        "3" => 's',
        "4" => 't',
        "5" => 'u',
        "6" => 'v',
        "7" => 'w',
        "8" => 'x',
        "9" => 'y',
        "." | "," => 'n',
        "+" => 'k',
        "-" => 'm',
        "*" => 'j',
        "/" => 'o',
        "=" => 'X',
        _ => return None,
    };
    Some(format!("\x1bO{letter}").into_bytes())
}

/// Functional keys of the Kitty protocol: (number, terminator).
fn kitty_functional(named: NamedKey) -> Option<(u32, char)> {
    Some(match named {
        NamedKey::Escape => (27, 'u'),
        NamedKey::Enter => (13, 'u'),
        NamedKey::Tab => (9, 'u'),
        NamedKey::Backspace => (127, 'u'),
        NamedKey::Insert => (2, '~'),
        NamedKey::Delete => (3, '~'),
        NamedKey::ArrowLeft => (1, 'D'),
        NamedKey::ArrowRight => (1, 'C'),
        NamedKey::ArrowUp => (1, 'A'),
        NamedKey::ArrowDown => (1, 'B'),
        NamedKey::PageUp => (5, '~'),
        NamedKey::PageDown => (6, '~'),
        NamedKey::Home => (1, 'H'),
        NamedKey::End => (1, 'F'),
        NamedKey::CapsLock => (57358, 'u'),
        NamedKey::ScrollLock => (57359, 'u'),
        NamedKey::NumLock => (57360, 'u'),
        NamedKey::PrintScreen => (57361, 'u'),
        NamedKey::Pause => (57362, 'u'),
        NamedKey::ContextMenu => (57363, 'u'),
        NamedKey::F1 => (1, 'P'),
        NamedKey::F2 => (1, 'Q'),
        NamedKey::F3 => (13, '~'),
        NamedKey::F4 => (1, 'S'),
        NamedKey::F5 => (15, '~'),
        NamedKey::F6 => (17, '~'),
        NamedKey::F7 => (18, '~'),
        NamedKey::F8 => (19, '~'),
        NamedKey::F9 => (20, '~'),
        NamedKey::F10 => (21, '~'),
        NamedKey::F11 => (23, '~'),
        NamedKey::F12 => (24, '~'),
        NamedKey::F13 => (57376, 'u'),
        NamedKey::F14 => (57377, 'u'),
        NamedKey::F15 => (57378, 'u'),
        NamedKey::F16 => (57379, 'u'),
        NamedKey::F17 => (57380, 'u'),
        NamedKey::F18 => (57381, 'u'),
        NamedKey::F19 => (57382, 'u'),
        NamedKey::F20 => (57383, 'u'),
        _ => return None,
    })
}

fn kitty_modifier_key(named: NamedKey, location: KeyLocation) -> Option<u32> {
    let right = location == KeyLocation::Right;
    Some(match named {
        NamedKey::Shift => 57441 + 6 * u32::from(right),
        NamedKey::Control => 57442 + 6 * u32::from(right),
        NamedKey::Alt => 57443 + 6 * u32::from(right),
        NamedKey::Super | NamedKey::Meta => 57444 + 6 * u32::from(right),
        NamedKey::Hyper => 57445 + 6 * u32::from(right),
        NamedKey::AltGraph => 57453,
        _ => return None,
    })
}

fn encode_kitty(stroke: &KeyStroke<'_>, mods: Mods, mode: TermMode) -> Option<Vec<u8>> {
    let report_all = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    let report_events = mode.contains(TermMode::REPORT_EVENT_TYPES);
    let report_alternates = mode.contains(TermMode::REPORT_ALTERNATE_KEYS);
    let report_text = mode.contains(TermMode::REPORT_ASSOCIATED_TEXT) && report_all;
    let released = stroke.state == ElementState::Released;
    if released && !report_events {
        return None;
    }
    let event_type = match (released, stroke.repeat) {
        (true, _) => 3,
        (false, true) => 2,
        (false, false) => 1,
    };

    // Determine the key number and terminator.
    let (number, terminator, functional) = match stroke.unmodified {
        Key::Named(named) => {
            if let Some(code) = kitty_modifier_key(*named, stroke.location) {
                if !report_all {
                    return None;
                }
                (code, 'u', true)
            } else if *named == NamedKey::Space {
                (32, 'u', false)
            } else if let Some((number, terminator)) = kitty_functional(*named) {
                (number, terminator, true)
            } else {
                return None;
            }
        }
        Key::Character(text) => {
            let character = text.chars().next()?;
            (
                character.to_lowercase().next().unwrap_or(character) as u32,
                'u',
                false,
            )
        }
        _ => return None,
    };

    let is_legacy_text_key = matches!(number, 13 | 9 | 127) && functional;
    // Without "report all keys", plain text input stays plain text, and so do
    // Enter, Tab and Backspace without modifiers.
    if !report_all {
        let only_shift = !mods.ctrl && !mods.alt && !mods.logo;
        if !functional && only_shift {
            if released {
                return None;
            }
            let text = match stroke.key {
                Key::Named(NamedKey::Space) => Some(" "),
                _ => stroke.text,
            };
            return text.map(|text| text.as_bytes().to_vec());
        }
        if is_legacy_text_key && !mods.any() {
            if released {
                return None;
            }
            return encode_legacy(stroke, mods, mode & !KITTY_FLAGS);
        }
    }
    if released && is_legacy_text_key && !report_all {
        return None;
    }

    let mut key_field = number.to_string();
    if report_alternates && !functional {
        let shifted = match stroke.key {
            Key::Character(text) if mods.shift => {
                text.chars().next().filter(|c| *c as u32 != number)
            }
            _ => None,
        };
        if let Some(shifted) = shifted {
            key_field.push_str(&format!(":{}", shifted as u32));
        }
    }

    let modifier = mods.parameter();
    let mut modifier_field = String::new();
    if modifier != 1 || (report_events && event_type != 1) {
        modifier_field = modifier.to_string();
        if report_events && event_type != 1 {
            modifier_field.push_str(&format!(":{event_type}"));
        }
    }

    let mut text_field = String::new();
    if report_text
        && !released
        && let Some(text) = stroke.text
        && !text.chars().any(char::is_control)
        && !text.is_empty()
    {
        text_field = text
            .chars()
            .map(|character| (character as u32).to_string())
            .collect::<Vec<_>>()
            .join(":");
    }

    let mut sequence = String::from("\x1b[");
    // Letter terminators (arrows, Home, End, F1-F4) omit the key number "1"
    // unless parameters follow.
    let letter = terminator != 'u' && terminator != '~';
    if !letter || !modifier_field.is_empty() || !text_field.is_empty() {
        sequence.push_str(&key_field);
    }
    if !modifier_field.is_empty() || !text_field.is_empty() {
        sequence.push(';');
        sequence.push_str(&modifier_field);
    }
    if !text_field.is_empty() {
        sequence.push(';');
        sequence.push_str(&text_field);
    }
    sequence.push(terminator);
    Some(sequence.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::SmolStr;

    fn character(text: &str) -> Key {
        Key::Character(SmolStr::new(text))
    }

    fn press(
        key: &Key,
        unmodified: &Key,
        text: Option<&str>,
        mods: Mods,
        mode: TermMode,
    ) -> Vec<u8> {
        let stroke = KeyStroke {
            key,
            unmodified,
            text,
            location: KeyLocation::Standard,
            state: ElementState::Pressed,
            repeat: false,
        };
        encode(&stroke, mods, mode).unwrap_or_default()
    }

    fn named(named: NamedKey, mods: Mods, mode: TermMode) -> Vec<u8> {
        let key = Key::Named(named);
        press(&key, &key, None, mods, mode)
    }

    const CTRL: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: true,
        logo: false,
    };
    const SHIFT: Mods = Mods {
        shift: true,
        alt: false,
        ctrl: false,
        logo: false,
    };
    const ALT: Mods = Mods {
        shift: false,
        alt: true,
        ctrl: false,
        logo: false,
    };
    const NONE: Mods = Mods {
        shift: false,
        alt: false,
        ctrl: false,
        logo: false,
    };

    #[test]
    fn cursor_keys_follow_application_mode_and_modifiers() {
        assert_eq!(named(NamedKey::ArrowUp, NONE, TermMode::empty()), b"\x1b[A");
        assert_eq!(
            named(NamedKey::ArrowUp, NONE, TermMode::APP_CURSOR),
            b"\x1bOA"
        );
        assert_eq!(
            named(NamedKey::ArrowLeft, CTRL, TermMode::APP_CURSOR),
            b"\x1b[1;5D"
        );
        assert_eq!(
            named(NamedKey::Home, SHIFT, TermMode::empty()),
            b"\x1b[1;2H"
        );
        assert_eq!(named(NamedKey::End, NONE, TermMode::APP_CURSOR), b"\x1bOF");
    }

    #[test]
    fn editing_and_function_keys_encode_modifiers() {
        assert_eq!(named(NamedKey::Delete, NONE, TermMode::empty()), b"\x1b[3~");
        assert_eq!(
            named(NamedKey::PageUp, CTRL, TermMode::empty()),
            b"\x1b[5;5~"
        );
        assert_eq!(named(NamedKey::F1, NONE, TermMode::empty()), b"\x1bOP");
        assert_eq!(named(NamedKey::F2, SHIFT, TermMode::empty()), b"\x1b[1;2Q");
        assert_eq!(named(NamedKey::F12, ALT, TermMode::empty()), b"\x1b[24;3~");
    }

    #[test]
    fn special_keys_produce_their_conventional_bytes() {
        assert_eq!(named(NamedKey::Tab, SHIFT, TermMode::empty()), b"\x1b[Z");
        assert_eq!(named(NamedKey::Backspace, NONE, TermMode::empty()), b"\x7f");
        assert_eq!(named(NamedKey::Backspace, CTRL, TermMode::empty()), b"\x08");
        assert_eq!(
            named(NamedKey::Backspace, ALT, TermMode::empty()),
            b"\x1b\x7f"
        );
        assert_eq!(named(NamedKey::Enter, ALT, TermMode::empty()), b"\x1b\r");
        let space = Key::Named(NamedKey::Space);
        assert_eq!(
            press(&space, &space, Some(" "), CTRL, TermMode::empty()),
            b"\0"
        );
    }

    #[test]
    fn control_and_alt_character_combinations() {
        let c = character("c");
        assert_eq!(
            press(&c, &c, Some("\u{3}"), CTRL, TermMode::empty()),
            b"\x03"
        );
        let bracket = character("[");
        assert_eq!(
            press(&bracket, &bracket, None, CTRL, TermMode::empty()),
            b"\x1b"
        );
        let x = character("x");
        assert_eq!(press(&x, &x, Some("x"), ALT, TermMode::empty()), b"\x1bx");
        let upper = character("A");
        let lower = character("a");
        assert_eq!(
            press(&upper, &lower, Some("A"), SHIFT, TermMode::empty()),
            b"A"
        );
        let accented = character("ñ");
        assert_eq!(
            press(&accented, &accented, Some("ñ"), NONE, TermMode::empty()),
            "ñ".as_bytes()
        );
    }

    #[test]
    fn keypad_application_mode_uses_ss3_sequences() {
        let key = character("5");
        let stroke = KeyStroke {
            key: &key,
            unmodified: &key,
            text: Some("5"),
            location: KeyLocation::Numpad,
            state: ElementState::Pressed,
            repeat: false,
        };
        assert_eq!(
            encode(&stroke, NONE, TermMode::APP_KEYPAD).unwrap(),
            b"\x1bOu"
        );
        assert_eq!(encode(&stroke, NONE, TermMode::empty()).unwrap(), b"5");
    }

    #[test]
    fn kitty_disambiguate_mode_reports_modified_keys_and_escape() {
        let mode = TermMode::DISAMBIGUATE_ESC_CODES;
        assert_eq!(named(NamedKey::Escape, NONE, mode), b"\x1b[27u");
        let c = character("c");
        assert_eq!(press(&c, &c, Some("\u{3}"), CTRL, mode), b"\x1b[99;5u");
        assert_eq!(press(&c, &c, Some("c"), NONE, mode), b"c");
        assert_eq!(named(NamedKey::Enter, NONE, mode), b"\r");
        assert_eq!(named(NamedKey::Enter, SHIFT, mode), b"\x1b[13;2u");
        assert_eq!(named(NamedKey::ArrowUp, NONE, mode), b"\x1b[A");
        assert_eq!(named(NamedKey::ArrowUp, CTRL, mode), b"\x1b[1;5A");
        assert_eq!(named(NamedKey::F5, NONE, mode), b"\x1b[15~");
    }

    #[test]
    fn kitty_report_all_keys_events_and_text() {
        let mode = TermMode::DISAMBIGUATE_ESC_CODES
            | TermMode::REPORT_ALL_KEYS_AS_ESC
            | TermMode::REPORT_EVENT_TYPES
            | TermMode::REPORT_ALTERNATE_KEYS
            | TermMode::REPORT_ASSOCIATED_TEXT;
        let upper = character("A");
        let lower = character("a");
        assert_eq!(
            press(&upper, &lower, Some("A"), SHIFT, mode),
            b"\x1b[97:65;2;65u"
        );
        assert_eq!(named(NamedKey::Enter, NONE, mode), b"\x1b[13u");
        let release = KeyStroke {
            key: &lower,
            unmodified: &lower,
            text: None,
            location: KeyLocation::Standard,
            state: ElementState::Released,
            repeat: false,
        };
        assert_eq!(encode(&release, NONE, mode).unwrap(), b"\x1b[97;1:3u");
        let shift = Key::Named(NamedKey::Shift);
        assert_eq!(press(&shift, &shift, None, SHIFT, mode), b"\x1b[57441;2u");
    }

    #[test]
    fn releases_are_ignored_without_event_reporting() {
        let a = character("a");
        let release = KeyStroke {
            key: &a,
            unmodified: &a,
            text: None,
            location: KeyLocation::Standard,
            state: ElementState::Released,
            repeat: false,
        };
        assert!(encode(&release, NONE, TermMode::empty()).is_none());
        assert!(encode(&release, NONE, TermMode::DISAMBIGUATE_ESC_CODES).is_none());
    }
}
