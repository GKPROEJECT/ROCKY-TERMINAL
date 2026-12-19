//! Mouse reporting for applications that enable xterm mouse tracking.

use alacritty_terminal::term::TermMode;

use super::keyboard::Mods;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButtonCode {
    Left,
    Middle,
    Right,
    /// No button held (motion reports).
    None,
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    Back,
    Forward,
}

impl MouseButtonCode {
    fn base(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
            Self::None => 3,
            Self::WheelUp => 64,
            Self::WheelDown => 65,
            Self::WheelLeft => 66,
            Self::WheelRight => 67,
            Self::Back => 128,
            Self::Forward => 129,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// Encodes a mouse report for the given 0-based cell. Returns `None` when the
/// report cannot be represented in the active encoding.
pub fn encode_report(
    button: MouseButtonCode,
    action: MouseAction,
    mods: Mods,
    mode: TermMode,
    column: usize,
    row: usize,
) -> Option<Vec<u8>> {
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let mut code = button.base();
    // Legacy encodings cannot say which button was released.
    if action == MouseAction::Release && !sgr {
        code = 3;
    }
    code += 4 * u8::from(mods.shift) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.ctrl);
    if action == MouseAction::Motion {
        code += 32;
    }
    let x = column + 1;
    let y = row + 1;
    if sgr {
        let terminator = if action == MouseAction::Release {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{x};{y}{terminator}").into_bytes());
    }
    let mut bytes = vec![0x1b, b'[', b'M', code.checked_add(32)?];
    if mode.contains(TermMode::UTF8_MOUSE) {
        for value in [x, y] {
            let value = u32::try_from(value + 32)
                .ok()
                .filter(|value| *value < 2048)?;
            let mut encoded = [0u8; 4];
            bytes.extend_from_slice(char::from_u32(value)?.encode_utf8(&mut encoded).as_bytes());
        }
    } else {
        for value in [x, y] {
            bytes.push(u8::try_from(value.min(223) + 32).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_reports_use_raw_bytes_and_saturate_coordinates() {
        assert_eq!(
            encode_report(
                MouseButtonCode::Left,
                MouseAction::Press,
                Mods::default(),
                TermMode::empty(),
                223,
                511
            )
            .unwrap(),
            [0x1b, b'[', b'M', 32, 255, 255]
        );
    }

    #[test]
    fn sgr_reports_keep_extended_coordinates_and_release_state() {
        assert_eq!(
            encode_report(
                MouseButtonCode::Left,
                MouseAction::Release,
                Mods::default(),
                TermMode::SGR_MOUSE,
                299,
                1199
            )
            .unwrap(),
            b"\x1b[<0;300;1200m"
        );
    }

    #[test]
    fn modifiers_motion_and_wheel_are_encoded() {
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        assert_eq!(
            encode_report(
                MouseButtonCode::WheelUp,
                MouseAction::Press,
                ctrl,
                TermMode::SGR_MOUSE,
                0,
                0
            )
            .unwrap(),
            b"\x1b[<80;1;1M"
        );
        assert_eq!(
            encode_report(
                MouseButtonCode::None,
                MouseAction::Motion,
                Mods::default(),
                TermMode::SGR_MOUSE,
                4,
                2
            )
            .unwrap(),
            b"\x1b[<35;5;3M"
        );
    }

    #[test]
    fn utf8_mode_extends_legacy_coordinates() {
        let report = encode_report(
            MouseButtonCode::Left,
            MouseAction::Press,
            Mods::default(),
            TermMode::UTF8_MOUSE,
            299,
            0,
        )
        .unwrap();
        assert_eq!(&report[..4], [0x1b, b'[', b'M', 32]);
        assert_eq!(std::str::from_utf8(&report[4..]).unwrap(), "\u{14c}!");
    }
}
