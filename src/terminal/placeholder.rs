//! Kitty graphics Unicode placeholders (`U=1`).
//!
//! A placeholder cell holds U+10EEEE followed by up to three combining
//! diacritics from [`DIACRITICS`] encoding the image row, the image column
//! and the most significant byte of the image id. The rest of the image id
//! is the cell's foreground color (8-bit index or 24-bit RGB) and the
//! placement id is its underline color. Missing diacritics are inferred from
//! the placeholder cell immediately to the left, as the protocol specifies.

use alacritty_terminal::vte::ansi::{Color, NamedColor};

pub use crate::renderer::kitty::Placeholder;

pub const PLACEHOLDER: char = '\u{10EEEE}';

/// kitty's `gen/rowcolumn-diacritics.txt`: index n encodes the number n.
pub const DIACRITICS: [char; 297] = [
    '\u{0305}',
    '\u{030D}',
    '\u{030E}',
    '\u{0310}',
    '\u{0312}',
    '\u{033D}',
    '\u{033E}',
    '\u{033F}',
    '\u{0346}',
    '\u{034A}',
    '\u{034B}',
    '\u{034C}',
    '\u{0350}',
    '\u{0351}',
    '\u{0352}',
    '\u{0357}',
    '\u{035B}',
    '\u{0363}',
    '\u{0364}',
    '\u{0365}',
    '\u{0366}',
    '\u{0367}',
    '\u{0368}',
    '\u{0369}',
    '\u{036A}',
    '\u{036B}',
    '\u{036C}',
    '\u{036D}',
    '\u{036E}',
    '\u{036F}',
    '\u{0483}',
    '\u{0484}',
    '\u{0485}',
    '\u{0486}',
    '\u{0487}',
    '\u{0592}',
    '\u{0593}',
    '\u{0594}',
    '\u{0595}',
    '\u{0597}',
    '\u{0598}',
    '\u{0599}',
    '\u{059C}',
    '\u{059D}',
    '\u{059E}',
    '\u{059F}',
    '\u{05A0}',
    '\u{05A1}',
    '\u{05A8}',
    '\u{05A9}',
    '\u{05AB}',
    '\u{05AC}',
    '\u{05AF}',
    '\u{05C4}',
    '\u{0610}',
    '\u{0611}',
    '\u{0612}',
    '\u{0613}',
    '\u{0614}',
    '\u{0615}',
    '\u{0616}',
    '\u{0617}',
    '\u{0657}',
    '\u{0658}',
    '\u{0659}',
    '\u{065A}',
    '\u{065B}',
    '\u{065D}',
    '\u{065E}',
    '\u{06D6}',
    '\u{06D7}',
    '\u{06D8}',
    '\u{06D9}',
    '\u{06DA}',
    '\u{06DB}',
    '\u{06DC}',
    '\u{06DF}',
    '\u{06E0}',
    '\u{06E1}',
    '\u{06E2}',
    '\u{06E4}',
    '\u{06E7}',
    '\u{06E8}',
    '\u{06EB}',
    '\u{06EC}',
    '\u{0730}',
    '\u{0732}',
    '\u{0733}',
    '\u{0735}',
    '\u{0736}',
    '\u{073A}',
    '\u{073D}',
    '\u{073F}',
    '\u{0740}',
    '\u{0741}',
    '\u{0743}',
    '\u{0745}',
    '\u{0747}',
    '\u{0749}',
    '\u{074A}',
    '\u{07EB}',
    '\u{07EC}',
    '\u{07ED}',
    '\u{07EE}',
    '\u{07EF}',
    '\u{07F0}',
    '\u{07F1}',
    '\u{07F3}',
    '\u{0816}',
    '\u{0817}',
    '\u{0818}',
    '\u{0819}',
    '\u{081B}',
    '\u{081C}',
    '\u{081D}',
    '\u{081E}',
    '\u{081F}',
    '\u{0820}',
    '\u{0821}',
    '\u{0822}',
    '\u{0823}',
    '\u{0825}',
    '\u{0826}',
    '\u{0827}',
    '\u{0829}',
    '\u{082A}',
    '\u{082B}',
    '\u{082C}',
    '\u{082D}',
    '\u{0951}',
    '\u{0953}',
    '\u{0954}',
    '\u{0F82}',
    '\u{0F83}',
    '\u{0F86}',
    '\u{0F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

fn diacritic_value(mark: char) -> Option<u32> {
    DIACRITICS
        .binary_search(&mark)
        .ok()
        .map(|index| index as u32)
}

/// The number a color encodes: an 8-bit palette index or a 24-bit RGB value.
/// The default color encodes nothing.
pub fn color_number(color: Color) -> Option<u32> {
    match color {
        Color::Spec(rgb) => {
            Some((u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b))
        }
        Color::Indexed(index) => Some(u32::from(index)),
        Color::Named(name) if (name as usize) < 16 => Some(name as u32),
        Color::Named(NamedColor::Foreground | NamedColor::Background) | Color::Named(_) => None,
    }
}

/// What the cell to the left resolved to, for inference.
#[derive(Clone, Copy)]
pub struct Left {
    pub column: usize,
    /// Raw colour numbers the left cell carried (image id low bits, placement id).
    pub colors: (u32, u32),
    pub row: u32,
    pub image_column: u32,
    pub msb: u32,
}

/// Decodes one placeholder cell at grid `column`. `left` is the decoded
/// placeholder directly before it on the same line, if any. Returns the
/// placeholder and the state to pass to the next cell.
pub fn decode(
    column: usize,
    foreground: Color,
    underline: Option<Color>,
    marks: &[char],
    left: Option<Left>,
) -> Option<(Placeholder, Left)> {
    let low = color_number(foreground)?;
    let placement_id = underline.and_then(color_number).unwrap_or(0);
    let colors = (low, placement_id);
    let left = left.filter(|left| left.column + 1 == column && left.colors == colors);
    let values = marks
        .iter()
        .map(|mark| diacritic_value(*mark))
        .collect::<Vec<_>>();
    let row = values.first().copied().flatten();
    let image_column = values.get(1).copied().flatten();
    let msb = values.get(2).copied().flatten();
    let (row, image_column, msb) = match (row, image_column, msb) {
        (Some(row), Some(image_column), Some(msb)) => (row, image_column, msb),
        (Some(row), Some(image_column), None) => {
            let msb = left
                .filter(|left| left.row == row && left.image_column + 1 == image_column)
                .map_or(0, |left| left.msb);
            (row, image_column, msb)
        }
        (Some(row), None, _) => match left.filter(|left| left.row == row) {
            Some(left) => (row, left.image_column + 1, left.msb),
            None => (row, 0, 0),
        },
        (None, _, _) => match left {
            Some(left) => (left.row, left.image_column + 1, left.msb),
            None => (0, 0, 0),
        },
    };
    let image_id = (msb << 24) | (low & 0x00ff_ffff);
    if image_id == 0 {
        return None;
    }
    Some((
        Placeholder {
            image_id,
            placement_id,
            row,
            column: image_column,
        },
        Left {
            column,
            colors,
            row,
            image_column,
            msb,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Rgb;

    #[test]
    fn table_matches_the_protocol_file() {
        assert_eq!(DIACRITICS.len(), 297);
        assert_eq!(DIACRITICS[0], '\u{0305}');
        assert_eq!(DIACRITICS[1], '\u{030D}');
        assert_eq!(DIACRITICS[2], '\u{030E}');
        assert_eq!(DIACRITICS[296], '\u{1D244}');
        assert!(DIACRITICS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn explicit_diacritics_and_the_third_byte_build_the_id() {
        let (placeholder, _) = decode(
            0,
            Color::Indexed(42),
            None,
            &['\u{030D}', '\u{030E}', '\u{030E}'],
            None,
        )
        .unwrap();
        assert_eq!(placeholder.image_id, 42 + (2 << 24));
        assert_eq!((placeholder.row, placeholder.column), (1, 2));
        let rgb = Color::Spec(Rgb { r: 1, g: 2, b: 3 });
        let underline = Some(Color::Indexed(7));
        let (placeholder, _) = decode(0, rgb, underline, &[], None).unwrap();
        assert_eq!(placeholder.image_id, 0x010203);
        assert_eq!(placeholder.placement_id, 7);
    }

    #[test]
    fn missing_diacritics_are_inferred_from_the_left_cell() {
        let fg = Color::Indexed(42);
        let (first, left) =
            decode(3, fg, None, &['\u{030D}', '\u{0305}', '\u{030E}'], None).unwrap();
        assert_eq!((first.row, first.column), (1, 0));
        // Row only: column follows, MSB inherited.
        let (second, left) = decode(4, fg, None, &['\u{030D}'], Some(left)).unwrap();
        assert_eq!(
            (second.row, second.column, second.image_id),
            (1, 1, 42 + (2 << 24))
        );
        // Nothing: row, column+1 and MSB inherited.
        let (third, left) = decode(5, fg, None, &[], Some(left)).unwrap();
        assert_eq!(
            (third.row, third.column, third.image_id),
            (1, 2, 42 + (2 << 24))
        );
        // Row and column consistent with the left cell: MSB inherited.
        let (fourth, _) = decode(6, fg, None, &['\u{030D}', '\u{0310}'], Some(left)).unwrap();
        assert_eq!(fourth.image_id, 42 + (2 << 24));
        // A gap, another colour or another row breaks inference.
        let (gap, _) = decode(9, fg, None, &[], Some(left)).unwrap();
        assert_eq!((gap.row, gap.column, gap.image_id), (0, 0, 42));
        let (other, _) = decode(6, Color::Indexed(43), None, &[], Some(left)).unwrap();
        assert_eq!((other.row, other.column), (0, 0));
        let (row_change, _) = decode(6, fg, None, &['\u{0305}'], Some(left)).unwrap();
        assert_eq!(
            (row_change.row, row_change.column, row_change.image_id),
            (0, 0, 42)
        );
    }

    #[test]
    fn default_colours_and_id_zero_are_not_placeholders() {
        assert!(decode(0, Color::Named(NamedColor::Foreground), None, &[], None).is_none());
        assert!(decode(0, Color::Indexed(0), None, &[], None).is_none());
    }
}
