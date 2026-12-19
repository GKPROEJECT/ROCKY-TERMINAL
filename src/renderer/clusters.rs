//! Multi-cell emoji sequences drawn as one glyph.
//!
//! The VT engine gives every character its own width (as `wcwidth` does), so
//! a ZWJ sequence such as 👩‍💻 occupies four cells, a skin-toned 👍🏽 four, a
//! flag two and `❤️` one. Programs place the following text after those
//! cells, so the widths must stay. What changes is the drawing: when a
//! colour font has a glyph for the whole sequence, it is drawn once at the
//! start of the sequence's cells instead of as separate pieces.

use std::{collections::HashMap, rc::Rc};

use alacritty_terminal::term::cell::Flags;

use super::text::{Glyph, GlyphStyle, TextRenderer};
use crate::terminal::screen::CellSnapshot;

const ZWJ: char = '\u{200D}';
const MAX_SEQUENCE_CELLS: usize = 16;
/// Longest complex-script run shaped at once (runs are split there).
const MAX_COMPLEX_CELLS: usize = 64;

/// How a cell's glyph is drawn when it is part of a sequence.
pub enum CellGlyph {
    /// The sequence's glyph, drawn at this cell; it spans `columns` cells.
    Sequence { glyph: Rc<Glyph>, columns: u32 },
    /// Glyphs a shaped run (ligatures, complex scripts) draws at this cell.
    Shaped(Vec<ShapedItem>),
    /// Covered by a sequence drawn at an earlier cell.
    Skip,
}

/// A shaped glyph drawn from a cell.
pub struct ShapedItem {
    pub glyph: Rc<Glyph>,
    /// Pixel offset from the cell's origin (y grows downwards).
    pub x: i32,
    pub y: i32,
    /// Cells covered by the glyph's cluster; drawing is clipped to them
    /// (plus half a cell).
    pub cells: u32,
}

/// Scripts whose characters must be shaped together to look right:
/// Indic scripts (conjuncts, vowel signs drawn before their consonant,
/// positioned marks), Sinhala, Tibetan, Myanmar and Khmer. All are written
/// left to right, so their clusters can stay on the cells of their
/// characters. Arabic and Hebrew are not included: without bidirectional
/// reordering, which the VT engine does not do, joined right-to-left forms
/// would be drawn in the wrong order.
pub fn is_complex_script(character: char) -> bool {
    matches!(
        character as u32,
        0x0900..=0x0DFF // Devanagari .. Sinhala
            | 0x0F00..=0x0FFF // Tibetan
            | 0x1000..=0x109F // Myanmar
            | 0x1780..=0x17FF // Khmer
            | 0x19E0..=0x19FF // Khmer symbols
            | 0x1CD0..=0x1CFF // Vedic extensions
            | 0xA8E0..=0xA8FF // Devanagari extended
            | 0xA9E0..=0xA9FF // Myanmar extended-B
            | 0xAA60..=0xAA7F // Myanmar extended-A
    )
}

/// Shapes runs of complex-script cells (see `is_complex_script`) and adds
/// the clusters to `glyphs`. Each cluster is drawn from its first cell over
/// the cells of its characters; widths and cursor positions do not change.
pub fn complex_runs(
    cells: &[CellSnapshot],
    renderer: &TextRenderer,
    draw_row: &dyn Fn(usize) -> bool,
    style_of: &dyn Fn(&CellSnapshot) -> GlyphStyle,
    glyphs: &mut HashMap<usize, CellGlyph>,
) {
    // Wide cells take part too: in grapheme cluster mode (2027) a cluster
    // with a spacing mark (कि) is one two-cell character.
    let eligible = |glyphs: &HashMap<usize, CellGlyph>, index: usize, cell: &CellSnapshot| {
        is_complex_script(cell.character)
            && !glyphs.contains_key(&index)
            && cell.placeholder.is_none()
            && !cell.flags.intersects(
                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
            )
    };
    // The spacer after a wide cell of the run belongs to it (as an empty
    // text, so the wide cell's cluster spans both columns).
    let spacer_of = |previous: &CellSnapshot, cell: &CellSnapshot| {
        previous.flags.contains(Flags::WIDE_CHAR) && cell.flags.contains(Flags::WIDE_CHAR_SPACER)
    };
    let mut index = 0;
    while index < cells.len() {
        if !draw_row(cells[index].row) || !eligible(glyphs, index, &cells[index]) {
            index += 1;
            continue;
        }
        let first = index;
        index += 1;
        while index < cells.len() && index - first < MAX_COMPLEX_CELLS {
            let (previous, cell) = (&cells[index - 1], &cells[index]);
            if previous.row != cell.row
                || previous.column + 1 != cell.column
                || (!spacer_of(previous, cell)
                    && (style_of(&cells[first]) != style_of(cell)
                        || !eligible(glyphs, index, cell)))
            {
                break;
            }
            index += 1;
        }
        if index - first == 1 && cells[first].zero_width.is_empty() {
            continue;
        }
        let texts = cells[first..index]
            .iter()
            .map(|cell| {
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    return String::new();
                }
                std::iter::once(cell.character)
                    .chain(cell.zero_width.iter().copied())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        let Some(clusters) = renderer.shape_complex(&texts, style_of(&cells[first])) else {
            continue;
        };
        for covered in first..index {
            glyphs.insert(covered, CellGlyph::Skip);
        }
        for cluster in clusters.iter() {
            let items = cluster
                .glyphs
                .iter()
                .map(|placed| ShapedItem {
                    glyph: Rc::clone(&placed.glyph),
                    x: placed.x,
                    y: placed.y,
                    cells: cluster.cells,
                })
                .collect();
            glyphs.insert(first + cluster.cell, CellGlyph::Shaped(items));
        }
    }
}

/// Arabic script letters, marks and presentation forms: the cells whose
/// right-to-left runs are shaped into joined forms.
pub fn is_arabic(character: char) -> bool {
    matches!(character,
        '\u{0600}'..='\u{06FF}'
        | '\u{0750}'..='\u{077F}'
        | '\u{0870}'..='\u{08FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}')
}

/// Shapes right-to-left Arabic runs of reordered rows (see
/// `terminal::bidi`) so that letters join. The snapshot holds those rows in
/// visual order, so a run's cells are reversed to give the shaper its
/// logical text, and each cluster is put back on its leftmost visual cell.
pub fn rtl_runs(
    cells: &[CellSnapshot],
    renderer: &TextRenderer,
    draw_row: &dyn Fn(usize) -> bool,
    style_of: &dyn Fn(&CellSnapshot) -> GlyphStyle,
    glyphs: &mut HashMap<usize, CellGlyph>,
) {
    let eligible = |glyphs: &HashMap<usize, CellGlyph>, index: usize, cell: &CellSnapshot| {
        cell.rtl
            && is_arabic(cell.character)
            && !glyphs.contains_key(&index)
            && cell.placeholder.is_none()
            && !cell.flags.intersects(
                Flags::WIDE_CHAR
                    | Flags::WIDE_CHAR_SPACER
                    | Flags::LEADING_WIDE_CHAR_SPACER
                    | Flags::HIDDEN,
            )
    };
    let mut index = 0;
    while index < cells.len() {
        if !draw_row(cells[index].row) || !eligible(glyphs, index, &cells[index]) {
            index += 1;
            continue;
        }
        let first = index;
        index += 1;
        while index < cells.len() && index - first < MAX_COMPLEX_CELLS {
            let (previous, cell) = (&cells[index - 1], &cells[index]);
            if previous.row != cell.row
                || previous.column + 1 != cell.column
                || style_of(&cells[first]) != style_of(cell)
                || !eligible(glyphs, index, cell)
            {
                break;
            }
            index += 1;
        }
        let count = index - first;
        if count == 1 && cells[first].zero_width.is_empty() {
            continue;
        }
        let texts = cells[first..index]
            .iter()
            .rev()
            .map(|cell| {
                std::iter::once(cell.character)
                    .chain(cell.zero_width.iter().copied())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();
        let Some(clusters) = renderer.shape_rtl(&texts, style_of(&cells[first])) else {
            continue;
        };
        for covered in first..index {
            glyphs.insert(covered, CellGlyph::Skip);
        }
        for cluster in clusters.iter() {
            // Logical cells cell..cell+cells are, in visual order, the
            // `cells` cells ending at count - 1 - cell.
            let left = count - cluster.cell - cluster.cells as usize;
            let items = cluster
                .glyphs
                .iter()
                .map(|placed| ShapedItem {
                    glyph: Rc::clone(&placed.glyph),
                    x: placed.x,
                    y: placed.y,
                    cells: cluster.cells,
                })
                .collect();
            glyphs.insert(first + left, CellGlyph::Shaped(items));
        }
    }
}

/// Shapes runs of plain cells for font ligatures (when enabled) and adds the
/// result to `glyphs`. A run is a stretch of the same row with one style
/// and only narrow, unmarked characters from the main face; spaces, wide
/// characters, procedural glyphs, emoji sequences and the cursor cell end a
/// run, so the cursor never sits inside a ligature.
pub fn ligature_runs(
    cells: &[CellSnapshot],
    renderer: &TextRenderer,
    draw_row: &dyn Fn(usize) -> bool,
    cursor: Option<(usize, usize)>,
    style_of: &dyn Fn(&CellSnapshot) -> GlyphStyle,
    glyphs: &mut HashMap<usize, CellGlyph>,
) {
    if !renderer.ligatures() {
        return;
    }
    let eligible = |index: usize, cell: &CellSnapshot| {
        !glyphs.contains_key(&index)
            && !cell.rtl
            && cell.zero_width.is_empty()
            && cell.placeholder.is_none()
            && cell.character != ' '
            && !cell.character.is_control()
            && !cell.flags.intersects(
                Flags::WIDE_CHAR
                    | Flags::WIDE_CHAR_SPACER
                    | Flags::LEADING_WIDE_CHAR_SPACER
                    | Flags::HIDDEN,
            )
            && cursor != Some((cell.row, cell.column))
            && renderer.face_covers(cell.character, style_of(cell))
    };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (index, cell) in cells.iter().enumerate() {
        let continues = start.is_some_and(|first| {
            let previous = &cells[index - 1];
            previous.row == cell.row
                && previous.column + 1 == cell.column
                && style_of(&cells[first]) == style_of(cell)
        });
        let ok = draw_row(cell.row) && eligible(index, cell);
        match (start, ok && (start.is_none() || continues)) {
            (_, true) => {
                start.get_or_insert(index);
            }
            (Some(first), false) => {
                runs.push((first, index));
                start = ok.then_some(index);
            }
            (None, false) => {}
        }
    }
    if let Some(first) = start {
        runs.push((first, cells.len()));
    }
    for (first, end) in runs.into_iter().filter(|(first, end)| end - first >= 2) {
        let text = cells[first..end]
            .iter()
            .map(|cell| cell.character)
            .collect::<String>();
        let Some(run) = renderer.shape_run(&text, style_of(&cells[first])) else {
            continue;
        };
        for index in first..end {
            glyphs.insert(index, CellGlyph::Skip);
        }
        for shaped in &run.glyphs {
            let entry = glyphs.entry(first + shaped.cell).or_insert(CellGlyph::Skip);
            let item = ShapedItem {
                glyph: Rc::clone(&shaped.glyph),
                x: shaped.x_offset,
                y: 0,
                cells: shaped.cells,
            };
            match entry {
                CellGlyph::Shaped(list) => list.push(item),
                other => *other = CellGlyph::Shaped(vec![item]),
            }
        }
    }
}

fn is_regional_indicator(character: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&character)
}

fn is_emoji_modifier(character: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&character)
}

/// Characters that select or join but are never drawn themselves:
/// variation selectors, ZWJ/ZWNJ, word joiners and tags.
pub fn is_invisible_format(character: char) -> bool {
    matches!(character,
        '\u{200B}'..='\u{200F}'
        | '\u{2060}'..='\u{2064}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{E0000}'..='\u{E007F}'
        | '\u{E0100}'..='\u{E01EF}')
}

/// Marks that only make sense as part of an emoji sequence: VS16, the
/// combining keycap, tags (subdivision flags) and ZWJ.
fn is_emoji_mark(character: char) -> bool {
    matches!(
        character,
        '\u{FE0F}' | '\u{20E3}' | ZWJ | '\u{E0020}'..='\u{E007F}'
    )
}

/// Finds emoji sequences in the rows selected by `draw_row` and resolves
/// their glyphs. Cells not in the map are drawn as usual.
pub fn emoji_sequences(
    cells: &[CellSnapshot],
    renderer: &TextRenderer,
    draw_row: &dyn Fn(usize) -> bool,
) -> HashMap<usize, CellGlyph> {
    let mut sequences = HashMap::new();
    // The snapshot holds every cell of every visible row, row by row.
    let columns = cells
        .last()
        .map_or(1, |last| cells.len() / (last.row + 1))
        .max(1);
    let mut index = 0;
    while index < cells.len() {
        let cell = &cells[index];
        if !draw_row(cell.row) {
            // Jump over a row that is not being redrawn.
            index = ((cell.row + 1) * columns).max(index + 1);
            continue;
        }
        let step = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        if !starts_sequence(cell, cells.get(index + step)) {
            index += 1;
            continue;
        }
        let (text, last) = collect(cells, index);
        let end = last
            + if cells[last].flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
        let columns = (cells[end - 1].column + 1 - cell.column) as u32;
        if let Some(glyph) = renderer.cluster_glyph(&text, columns) {
            sequences.insert(index, CellGlyph::Sequence { glyph, columns });
            for covered in index + 1..end {
                sequences.insert(covered, CellGlyph::Skip);
            }
        }
        index = end;
    }
    sequences
}

fn starts_sequence(cell: &CellSnapshot, next: Option<&CellSnapshot>) -> bool {
    // In grapheme cluster mode (2027) the whole sequence can sit in one
    // cell: a skin tone or the second flag letter is then a zero-width
    // character of the first.
    if cell.zero_width.iter().any(|mark| {
        is_emoji_mark(*mark)
            || is_emoji_modifier(*mark)
            || (is_regional_indicator(cell.character) && is_regional_indicator(*mark))
    }) {
        return true;
    }
    let Some(next) = next.filter(|next| next.row == cell.row) else {
        return false;
    };
    (is_regional_indicator(cell.character) && is_regional_indicator(next.character))
        || is_emoji_modifier(next.character)
}

/// The sequence's text and the index of its last character cell.
fn collect(cells: &[CellSnapshot], start: usize) -> (String, usize) {
    let first = &cells[start];
    let mut text = String::new();
    text.push(first.character);
    text.extend(&first.zero_width);
    let mut last = start;
    // A flag whose second letter is already in the cell (mode 2027) is
    // complete.
    let mut regional_pair = is_regional_indicator(first.character)
        && !first
            .zero_width
            .iter()
            .any(|mark| is_regional_indicator(*mark));
    while last - start < MAX_SEQUENCE_CELLS {
        let current = &cells[last];
        let step = if current.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let Some(next) = cells.get(last + step).filter(|next| next.row == first.row) else {
            break;
        };
        let joins = current.zero_width.last() == Some(&ZWJ)
            || is_emoji_modifier(next.character)
            || (regional_pair && is_regional_indicator(next.character));
        if !joins {
            break;
        }
        regional_pair = false;
        text.push(next.character);
        text.extend(&next.zero_width);
        last += step;
    }
    (text, last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::screen;
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, Term, test::TermSize},
        vte::ansi::{Processor, StdSyncHandler},
    };

    fn cells(text: &str) -> Vec<CellSnapshot> {
        let mut term = Term::new(Config::default(), &TermSize::new(24, 1), VoidListener);
        Processor::<StdSyncHandler>::new().advance(&mut term, text.as_bytes());
        screen::snapshot(&term).cells
    }

    #[test]
    fn sequences_are_collected_with_the_cells_they_cover() {
        let row = cells(
            "👩\u{200D}💻|👍\u{1F3FD}|\u{1F1EA}\u{1F1F8}\u{1F1EB}\u{1F1F7}|❤\u{FE0F}|e\u{301}",
        );
        let found = |start: usize| {
            starts_sequence(
                &row[start],
                row.get(start + 1 + usize::from(row[start].flags.contains(Flags::WIDE_CHAR))),
            )
            .then(|| collect(&row, start))
        };
        assert_eq!(found(0), Some(("👩\u{200D}💻".to_owned(), 2)));
        assert_eq!(found(5), Some(("👍\u{1F3FD}".to_owned(), 7)));
        // Regional indicators pair up two by two: two flags.
        assert_eq!(found(10), Some(("\u{1F1EA}\u{1F1F8}".to_owned(), 11)));
        assert_eq!(found(12), Some(("\u{1F1EB}\u{1F1F7}".to_owned(), 13)));
        assert_eq!(found(15), Some(("❤\u{FE0F}".to_owned(), 15)));
        assert!(is_invisible_format('\u{FE0E}') && is_invisible_format('\u{200D}'));
        assert!(!is_invisible_format('\u{301}') && !is_invisible_format('\u{20E3}'));
        // Ordinary combining marks are not emoji sequences.
        assert_eq!(found(17), None);
        assert_eq!(found(4), None);
    }

    #[test]
    fn one_cell_sequences_of_grapheme_cluster_mode_are_found() {
        use crate::terminal::graphemes::{GraphemeState, Graphemes};
        let mut term = Term::new(Config::default(), &TermSize::new(24, 1), VoidListener);
        let mut state = GraphemeState::default();
        Processor::<StdSyncHandler>::new().advance(
            &mut Graphemes {
                term: &mut term,
                state: &mut state,
            },
            "\x1b[?2027h👍\u{1F3FD}\u{1F1EA}\u{1F1F8}\u{1F1EB}\u{1F1F7}|".as_bytes(),
        );
        let row = screen::snapshot(&term).cells;
        let found = |start: usize| {
            starts_sequence(&row[start], row.get(start + 2)).then(|| collect(&row, start))
        };
        // Each sequence is one two-cell cluster.
        assert_eq!(found(0), Some(("👍\u{1F3FD}".to_owned(), 0)));
        assert_eq!(found(2), Some(("\u{1F1EA}\u{1F1F8}".to_owned(), 2)));
        assert_eq!(found(4), Some(("\u{1F1EB}\u{1F1F7}".to_owned(), 4)));
        assert_eq!(row[6].character, '|');
    }
}
