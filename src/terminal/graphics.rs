const MAX_APC_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Escape,
    Apc,
    ApcEscape,
    /// Inside a CSI sequence; only `CSI > q` / `CSI > 0 q` matter.
    Csi,
    /// Inside a DCS string; only XTGETTCAP (`DCS + q ... ST`) matters.
    Dcs,
    DcsEscape,
    /// Inside an OSC string; only shell integration (133) and desktop
    /// notifications (9, 777) matter.
    Osc,
    OscEscape,
}

/// A sequence Rocky handles itself, outside the VT engine.
#[derive(Debug, PartialEq, Eq)]
pub enum Intercepted {
    /// A Kitty graphics command (APC payload starting with `G`).
    Graphics(Vec<u8>),
    /// XTVERSION (`CSI > q` or `CSI > 0 q`): report the terminal's name and
    /// version.
    XtVersion,
    /// XTGETTCAP (`DCS + q Pt ST`) with its hex-encoded names `Pt`.
    XtGetTcap(Vec<u8>),
    /// XTWINOPS 16 (`CSI 16 t`): report the cell size in pixels. The VT
    /// engine answers 14 and 18 but not this one, and image programs
    /// (yazi, chafa, timg) use it to size their tiles.
    CellSizeReport,
    /// Shell integration mark (`OSC 133 ; payload ST`), with the payload
    /// after `133;` (`A`, `B`, `C`, `D;exit`...).
    ShellMark(Vec<u8>),
    /// Desktop notification requested by a program: `OSC 9 ; body ST`
    /// (iTerm2 form) or `OSC 777 ; notify ; title ; body ST`.
    Notify { title: String, body: String },
}

const MAX_CSI_BYTES: usize = 32;
const MAX_DCS_BYTES: usize = 4096;
/// OSC strings longer than this (OSC 52 clipboard data) are not buffered.
const MAX_OSC_BYTES: usize = 4096;

#[derive(Default)]
pub struct ApcScanner {
    state: State,
    data: Vec<u8>,
    overflowed: bool,
}

impl ApcScanner {
    /// Scans `bytes` and returns every completed Kitty graphics command
    /// together with the offset just past its string terminator, so the
    /// caller can execute it at the exact position in the byte stream.
    pub fn advance(&mut self, bytes: &[u8]) -> Vec<(usize, Intercepted)> {
        let mut commands = Vec::new();
        // Fast path: nothing to do for plain output outside an escape.
        if self.state == State::Ground && !bytes.contains(&0x1b) {
            return commands;
        }
        for (index, &byte) in bytes.iter().enumerate() {
            if let Some(command) = self.advance_byte(byte) {
                commands.push((index + 1, command));
            }
        }
        commands
    }

    fn advance_byte(&mut self, byte: u8) -> Option<Intercepted> {
        match self.state {
            State::Ground if byte == 0x1b => self.state = State::Escape,
            State::Ground if byte == 0x9b => {
                self.data.clear();
                self.state = State::Csi;
            }
            State::Escape if byte == b'[' => {
                self.data.clear();
                self.state = State::Csi;
            }
            State::Escape if byte == b']' => {
                self.data.clear();
                self.overflowed = false;
                self.state = State::Osc;
            }
            State::Osc if byte == 0x07 => {
                self.state = State::Ground;
                return self.finish_osc();
            }
            State::Osc if byte == 0x1b => self.state = State::OscEscape,
            State::Osc if byte == 0x18 || byte == 0x1a => {
                // CAN and SUB abort the string.
                self.data.clear();
                self.state = State::Ground;
            }
            State::Osc => {
                if self.data.len() < MAX_OSC_BYTES {
                    self.data.push(byte);
                } else {
                    self.overflowed = true;
                }
            }
            State::OscEscape if byte == b'\\' => {
                self.state = State::Ground;
                return self.finish_osc();
            }
            State::OscEscape => {
                self.data.clear();
                self.overflowed = false;
                self.state = State::Escape;
                return self.advance_byte(byte);
            }
            State::Escape if byte == b'P' => {
                self.data.clear();
                self.overflowed = false;
                self.state = State::Dcs;
            }
            State::Dcs if byte == 0x1b => self.state = State::DcsEscape,
            State::Dcs => {
                // Only the start matters to decide; long DCS strings (sixel,
                // tmux passthrough) are skipped without buffering.
                if self.data.len() < MAX_DCS_BYTES {
                    self.data.push(byte);
                } else {
                    self.overflowed = true;
                }
            }
            State::DcsEscape if byte == b'\\' => {
                self.state = State::Ground;
                let data = std::mem::take(&mut self.data);
                let overflowed = std::mem::replace(&mut self.overflowed, false);
                return match data.strip_prefix(b"+q") {
                    Some(request) if !overflowed => Some(Intercepted::XtGetTcap(request.to_vec())),
                    _ => None,
                };
            }
            State::DcsEscape => {
                // An ESC inside a DCS that is not ST ends it (as in the VT
                // parser) and starts a new sequence.
                self.data.clear();
                self.overflowed = false;
                self.state = State::Escape;
                return self.advance_byte(byte);
            }
            State::Csi if byte == 0x1b => self.state = State::Escape,
            State::Csi if (0x40..=0x7e).contains(&byte) => {
                self.state = State::Ground;
                let intercepted = match (byte, self.data.as_slice()) {
                    (b'q', b">" | b">0") => Some(Intercepted::XtVersion),
                    (b't', b"16") => Some(Intercepted::CellSizeReport),
                    _ => None,
                };
                self.data.clear();
                return intercepted;
            }
            State::Csi if (0x20..=0x3f).contains(&byte) => {
                if self.data.len() < MAX_CSI_BYTES {
                    self.data.push(byte);
                }
            }
            // C0 controls execute inside a CSI without ending it.
            State::Csi if byte < 0x20 => {}
            State::Csi => {
                self.data.clear();
                self.state = State::Ground;
            }
            State::Escape if byte == b'_' => {
                self.data.clear();
                self.overflowed = false;
                self.state = State::Apc;
            }
            State::Escape if byte == 0x1b => {}
            State::Escape => self.state = State::Ground,
            State::Apc if byte == 0x1b => self.state = State::ApcEscape,
            State::Apc => self.push(byte),
            State::ApcEscape if byte == b'\\' => {
                self.state = State::Ground;
                if self.overflowed || !self.data.starts_with(b"G") {
                    self.data.clear();
                    self.overflowed = false;
                    return None;
                }
                return Some(Intercepted::Graphics(std::mem::take(&mut self.data)));
            }
            State::ApcEscape => {
                self.data.clear();
                self.overflowed = false;
                self.state = State::Escape;
                return self.advance_byte(byte);
            }
            State::Ground => {}
        }
        None
    }

    fn finish_osc(&mut self) -> Option<Intercepted> {
        let data = std::mem::take(&mut self.data);
        if std::mem::replace(&mut self.overflowed, false) {
            return None;
        }
        parse_osc(&data)
    }

    fn push(&mut self, byte: u8) {
        if self.data.len() < MAX_APC_BYTES {
            self.data.push(byte);
        } else {
            self.overflowed = true;
        }
    }
}

/// Recognizes the OSC strings Rocky handles itself.
fn parse_osc(data: &[u8]) -> Option<Intercepted> {
    if let Some(payload) = data.strip_prefix(b"133;") {
        return Some(Intercepted::ShellMark(payload.to_vec()));
    }
    let text = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .chars()
            .filter(|character| !character.is_control())
            .collect::<String>()
    };
    if let Some(body) = data.strip_prefix(b"9;") {
        // ConEmu uses `OSC 9 ; N ; ...` (N a number) for other purposes,
        // such as progress reports; those are not notifications.
        let numeric = body
            .iter()
            .position(|byte| *byte == b';')
            .is_some_and(|end| end > 0 && body[..end].iter().all(u8::is_ascii_digit));
        if numeric || body.is_empty() {
            return None;
        }
        return Some(Intercepted::Notify {
            title: String::new(),
            body: text(body),
        });
    }
    if let Some(rest) = data.strip_prefix(b"777;notify;") {
        let (title, body) = match rest.iter().position(|byte| *byte == b';') {
            Some(split) => (&rest[..split], &rest[split + 1..]),
            None => (rest, &[][..]),
        };
        return Some(Intercepted::Notify {
            title: text(title),
            body: text(body),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_kitty_apc_across_read_boundaries() {
        let mut scanner = ApcScanner::default();
        assert!(scanner.advance(b"prompt\x1b_Gi=42,a=q").is_empty());
        assert_eq!(
            scanner.advance(b",t=d;AAAA\x1b\\tail"),
            vec![(11, Intercepted::Graphics(b"Gi=42,a=q,t=d;AAAA".to_vec()))]
        );
    }

    #[test]
    fn ignores_non_graphics_apc_and_recovers_after_terminated_commands() {
        let mut scanner = ApcScanner::default();
        assert!(scanner.advance(b"\x1b_Xignored\x1b\\").is_empty());
        assert_eq!(
            scanner.advance(b"\x1b_Ga=d,d=A\x1b\\"),
            vec![(12, Intercepted::Graphics(b"Ga=d,d=A".to_vec()))]
        );
    }

    #[test]
    fn recognizes_xtgettcap_requests() {
        let mut scanner = ApcScanner::default();
        assert_eq!(
            scanner.advance(b"x\x1bP+q544e;436f\x1b\\y"),
            vec![(16, Intercepted::XtGetTcap(b"544e;436f".to_vec()))]
        );
        // Other DCS strings (DECRQSS, sixel, tmux passthrough) are ignored,
        // and graphics detection still works afterwards.
        assert!(
            scanner
                .advance(b"\x1bP$qm\x1b\\\x1bPtmux;\x1b\x1b_Ga=q\x1b\x1b\\\x1b\\")
                .is_empty()
        );
        assert_eq!(
            scanner.advance(b"\x1b_Ga=d\x1b\\"),
            vec![(8, Intercepted::Graphics(b"Ga=d".to_vec()))]
        );
    }

    #[test]
    fn recognizes_xtversion_queries_only() {
        let mut scanner = ApcScanner::default();
        assert_eq!(
            scanner.advance(b"a\x1b[>q b\x1b[>0qc"),
            vec![(5, Intercepted::XtVersion), (12, Intercepted::XtVersion)]
        );
        // Other CSI sequences ending in `q` (cursor style, DECLL) are not it.
        assert!(
            scanner
                .advance(b"\x1b[2 q\x1b[>1q\x1b[1q\x1b[?q")
                .is_empty()
        );
        // Split across reads.
        assert!(scanner.advance(b"\x1b[>").is_empty());
        assert_eq!(scanner.advance(b"q"), vec![(1, Intercepted::XtVersion)]);
        assert_eq!(
            scanner.advance(b"\x1b[16t\x1b[14t\x1b[116t"),
            vec![(5, Intercepted::CellSizeReport)]
        );
        // Plain CSI sequences do not disturb Kitty graphics detection.
        assert_eq!(
            scanner.advance(b"\x1b[31m\x1b_Ga=d\x1b\\"),
            vec![(13, Intercepted::Graphics(b"Ga=d".to_vec()))]
        );
    }

    #[test]
    fn recognizes_shell_marks_and_notifications() {
        let mut scanner = ApcScanner::default();
        assert_eq!(
            scanner.advance(b"\x1b]133;A\x07$ \x1b]133;D;1\x1b\\"),
            vec![
                (8, Intercepted::ShellMark(b"A".to_vec())),
                (21, Intercepted::ShellMark(b"D;1".to_vec())),
            ]
        );
        assert_eq!(
            scanner.advance(b"\x1b]9;build done\x07"),
            vec![(
                15,
                Intercepted::Notify {
                    title: String::new(),
                    body: "build done".to_owned()
                }
            )]
        );
        assert_eq!(
            scanner.advance(b"\x1b]777;notify;Make;all ok\x1b\\"),
            vec![(
                26,
                Intercepted::Notify {
                    title: "Make".to_owned(),
                    body: "all ok".to_owned()
                }
            )]
        );
        // ConEmu progress, titles, clipboard and hyperlinks are left alone,
        // split across reads too.
        assert!(
            scanner
                .advance(b"\x1b]9;4;1;50\x07\x1b]0;title\x07\x1b]8;;http://x\x1b\\")
                .is_empty()
        );
        assert!(scanner.advance(b"\x1b]13").is_empty());
        assert_eq!(
            scanner.advance(b"3;C\x07"),
            vec![(4, Intercepted::ShellMark(b"C".to_vec()))]
        );
        // A long OSC 52 payload is skipped without breaking what follows.
        let mut long = b"\x1b]52;c;".to_vec();
        long.extend(std::iter::repeat_n(b'A', 10_000));
        long.extend_from_slice(b"\x07\x1b_Ga=d\x1b\\");
        let found = scanner.advance(&long);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, Intercepted::Graphics(b"Ga=d".to_vec()));
    }
}
