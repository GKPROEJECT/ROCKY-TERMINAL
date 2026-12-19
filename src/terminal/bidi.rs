//! Bidirectional text (Hebrew, Arabic) on the primary screen.
//!
//! The grid stays in logical order: programs write, move the cursor and
//! erase in logical columns, and selections, copies and mouse reports use
//! them too. Only the drawing changes. A row that contains right-to-left
//! text is laid out with the Unicode Bidirectional Algorithm (UAX #9,
//! implicit levels, left-to-right paragraph), as VTE does in its implicit
//! mode: its cells are drawn in visual order, the cursor is drawn on the
//! visual position of its cell and the mouse maps a visual column back to
//! the logical one.
//!
//! Full-screen programs (the alternate screen) lay out their own text and
//! are left alone, as are rows with Kitty image placeholders, whose cells
//! encode their own positions.

use std::ops::Range;

use alacritty_terminal::term::cell::Flags;
use unicode_bidi::{BidiInfo, Level};

use super::screen::{CellSnapshot, ScreenSnapshot};

/// Characters that can make a row need reordering: strong right-to-left
/// letters (Hebrew, Arabic, Syriac, Thaana, NKo, Samaritan, Mandaic, their
/// presentation forms and the historic RTL scripts) and the explicit
/// right-to-left marks, embeddings, overrides and isolates.
pub fn is_rtl_trigger(character: char) -> bool {
    // Everything below U+0590 (all Latin, Greek, Cyrillic, box drawing...)
    // is answered by the first comparison.
    character >= '\u{0590}'
        && matches!(character,
        '\u{0590}'..='\u{08FF}'
        | '\u{FB1D}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}'
        | '\u{10800}'..='\u{10FFF}'
        | '\u{1E800}'..='\u{1EFFF}'
        | '\u{200F}'
        | '\u{202B}'
        | '\u{202E}'
        | '\u{2067}')
}

/// One drawn unit of a row: a cell, or a wide cell with its spacer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// Index of the unit's first cell in the row.
    pub first: usize,
    /// Number of cells (2 for a wide character).
    pub cells: usize,
    /// Whether the unit is inside a right-to-left run.
    pub rtl: bool,
}

/// The visual order of a row, or `None` when the row needs no reordering.
/// `cells` gives each cell's character, its zero-width characters and its
/// flags, in logical order.
pub fn visual_order<'a>(
    cells: impl ExactSizeIterator<Item = (char, &'a [char], Flags)> + Clone,
) -> Option<Vec<Unit>> {
    if !cells.clone().any(|(character, marks, _)| {
        is_rtl_trigger(character) || marks.iter().any(|mark| is_rtl_trigger(*mark))
    }) {
        return None;
    }
    // The row's text, one unit at a time: blank cells are spaces, spacers
    // belong to the wide character before them.
    let mut text = String::new();
    let mut units: Vec<(Range<usize>, usize, usize)> = Vec::new();
    for (index, (character, marks, flags)) in cells.enumerate() {
        if flags.contains(Flags::WIDE_CHAR_SPACER)
            && let Some(last) = units.last_mut()
            && last.1 + last.2 == index
        {
            last.2 += 1;
            continue;
        }
        let start = text.len();
        let character = if flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            || character == '\0'
        {
            ' '
        } else {
            character
        };
        text.push(character);
        text.extend(marks);
        units.push((start..text.len(), index, 1));
    }
    let info = BidiInfo::new(&text, Some(Level::ltr()));
    if !info.has_rtl() {
        return None;
    }
    let mut order = Vec::with_capacity(units.len());
    for paragraph in &info.paragraphs {
        let (levels, runs) = info.visual_runs(paragraph, paragraph.range.clone());
        for run in runs {
            let rtl = levels[run.start].is_rtl();
            let mut members: Vec<Unit> = units
                .iter()
                .filter(|(bytes, _, _)| run.contains(&bytes.start))
                .map(|(_, first, cells)| Unit {
                    first: *first,
                    cells: *cells,
                    rtl,
                })
                .collect();
            if rtl {
                members.reverse();
            }
            order.extend(members);
        }
    }
    // Every unit exactly once, or the row is left as it is.
    (order.len() == units.len()).then_some(order)
}

/// The visual column of each logical column of a row with `order`.
pub fn visual_columns(order: &[Unit], columns: usize) -> Vec<usize> {
    let mut visual = (0..columns).collect::<Vec<_>>();
    let mut column = 0;
    for unit in order {
        for offset in 0..unit.cells {
            if let Some(slot) = visual.get_mut(unit.first + offset) {
                *slot = column + offset;
            }
        }
        column += unit.cells;
    }
    visual
}

/// The logical column drawn at `visual` in a row with `order`, and whether
/// it is right-to-left (so the halves of the cell are swapped).
pub fn logical_column(order: &[Unit], visual: usize) -> Option<(usize, bool)> {
    let mut column = 0;
    for unit in order {
        if (column..column + unit.cells).contains(&visual) {
            return Some((unit.first + (visual - column), unit.rtl));
        }
        column += unit.cells;
    }
    None
}

/// Lays out the rows of `snapshot` that contain right-to-left text in
/// visual order: their cells are reordered in the snapshot and get their
/// visual column, characters with a mirrored form (brackets) are mirrored
/// inside right-to-left runs, and the cursor moves to its visual column.
pub fn reorder(snapshot: &mut ScreenSnapshot) {
    let rows = snapshot.lines;
    if rows == 0 || snapshot.cells.is_empty() {
        return;
    }
    let columns = snapshot.cells.len() / rows;
    if columns == 0 || columns * rows != snapshot.cells.len() {
        return;
    }
    // One cheap pass over the screen: most frames have no right-to-left
    // text at all.
    let triggered = |cell: &CellSnapshot| {
        is_rtl_trigger(cell.character)
            || (!cell.zero_width.is_empty()
                && cell.zero_width.iter().any(|mark| is_rtl_trigger(*mark)))
    };
    if !snapshot.cells.iter().any(triggered) {
        return;
    }
    for row in 0..rows {
        let range = row * columns..(row + 1) * columns;
        let cells = &snapshot.cells[range.clone()];
        if !cells.iter().any(triggered) || cells.iter().any(|cell| cell.placeholder.is_some()) {
            continue;
        }
        let Some(order) = visual_order(
            cells
                .iter()
                .map(|cell| (cell.character, cell.zero_width.as_slice(), cell.flags)),
        ) else {
            continue;
        };
        if snapshot.cursor.row == row {
            let visual = visual_columns(&order, columns);
            if let Some(column) = visual.get(snapshot.cursor.column) {
                snapshot.cursor.column = *column;
            }
        }
        // Move the row's cells out and back in visual order.
        let mut original: Vec<Option<CellSnapshot>> =
            snapshot.cells.drain(range.clone()).map(Some).collect();
        let mut reordered = Vec::with_capacity(columns);
        for unit in &order {
            for offset in 0..unit.cells {
                let Some(mut cell) = original.get_mut(unit.first + offset).and_then(Option::take)
                else {
                    continue;
                };
                cell.column = reordered.len();
                cell.rtl = unit.rtl;
                if unit.rtl
                    && let Some(mirrored) = unicode_bidi_mirroring::get_mirrored(cell.character)
                {
                    cell.character = mirrored;
                }
                reordered.push(cell);
            }
        }
        // Defensive: a cell the order missed keeps its place at the end.
        for cell in original.into_iter().flatten() {
            let mut cell = cell;
            cell.column = reordered.len();
            reordered.push(cell);
        }
        snapshot.cells.splice(range.start..range.start, reordered);
        snapshot.reordered = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order_of(text: &str) -> Option<Vec<Unit>> {
        let cells: Vec<(char, Vec<char>, Flags)> = text
            .chars()
            .map(|c| (c, Vec::new(), Flags::empty()))
            .collect();
        visual_order(
            cells
                .iter()
                .map(|(character, marks, flags)| (*character, marks.as_slice(), *flags)),
        )
    }

    fn visual_text(text: &str) -> String {
        let characters: Vec<char> = text.chars().collect();
        match order_of(text) {
            None => text.to_owned(),
            Some(order) => order.iter().map(|unit| characters[unit.first]).collect(),
        }
    }

    #[test]
    fn left_to_right_rows_are_not_touched() {
        assert_eq!(order_of("plain text 123 (ok)"), None);
        assert_eq!(order_of("नमस्ते 中文"), None);
    }

    #[test]
    fn right_to_left_runs_are_reversed_inside_a_left_to_right_row() {
        // Hebrew "shalom" after Latin text: the Hebrew run reads right to
        // left, the rest stays.
        assert_eq!(visual_text("ab שלום cd"), "ab םולש cd");
        // Numbers inside right-to-left text keep their own order.
        assert_eq!(visual_text("x אב 123 גד"), "x דג 123 בא");
        // Arabic too.
        assert_eq!(visual_text("$ في العربية"), "$ ةيبرعلا يف");
    }

    #[test]
    fn columns_map_both_ways() {
        let order = order_of("ab אבג").unwrap();
        let visual = visual_columns(&order, 6);
        assert_eq!(visual, vec![0, 1, 2, 5, 4, 3]);
        for (logical, column) in visual.iter().enumerate() {
            let (back, rtl) = logical_column(&order, *column).unwrap();
            assert_eq!(back, logical);
            assert_eq!(rtl, logical >= 3);
        }
    }

    #[test]
    fn wide_characters_and_marks_stay_with_their_cell() {
        // A wide character (with its spacer) inside a right-to-left run
        // moves as one unit and keeps cell then spacer.
        let cells = [
            ('א', vec![], Flags::empty()),
            ('！', vec![], Flags::WIDE_CHAR),
            (' ', vec![], Flags::WIDE_CHAR_SPACER),
            ('ב', vec!['\u{5B8}'], Flags::empty()),
        ];
        let order = visual_order(
            cells
                .iter()
                .map(|(character, marks, flags)| (*character, marks.as_slice(), *flags)),
        )
        .unwrap();
        let firsts: Vec<(usize, usize)> =
            order.iter().map(|unit| (unit.first, unit.cells)).collect();
        // Visual: ב (with its vowel point), then the wide neutral ！ (it
        // takes the direction of the letters around it), then א.
        assert_eq!(firsts, vec![(3, 1), (1, 2), (0, 1)]);
    }

    #[test]
    fn snapshots_are_reordered_with_the_cursor_and_mirrored_brackets() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term, test::TermSize},
            vte::ansi::{Processor, StdSyncHandler},
        };
        let mut term = Term::new(Config::default(), &TermSize::new(8, 2), VoidListener);
        Processor::<StdSyncHandler>::new()
            .advance(&mut term, "a (אב)\r\nא(ב) x\x1b[1;5H".as_bytes());
        let mut snapshot = crate::terminal::screen::snapshot(&term);
        assert_eq!(snapshot.cursor.column, 4);
        reorder(&mut snapshot);
        let row = |range: std::ops::Range<usize>| -> String {
            snapshot.cells[range]
                .iter()
                .map(|cell| cell.character)
                .collect()
        };
        // Logical "a (אב)": the brackets follow the Latin text before them
        // (rule N0), only the Hebrew run is reversed.
        assert_eq!(row(0..8), "a (בא)  ");
        // Each row is now in visual order: columns 0..8 left to right.
        assert!(
            snapshot
                .cells
                .iter()
                .enumerate()
                .all(|(index, cell)| cell.column == index % 8)
        );
        // The cursor is on ב (logical column 4), drawn at column 3.
        assert_eq!(snapshot.cursor.column, 3);
        assert!(snapshot.cells[3].rtl && snapshot.cells[4].rtl && !snapshot.cells[0].rtl);
        // Logical "א(ב) x": the brackets are inside the right-to-left run,
        // so they are reversed and mirrored and still enclose ב.
        assert_eq!(row(8..16), "(ב)א x  ");
    }
}
