//! Damage tracking for partial redraws.
//!
//! Every visible pane remembers a hash per screen row (cell contents, colors,
//! attributes, selection and, on the cursor's row, the cursor's appearance)
//! plus a key for everything that affects the whole pane. Comparing them
//! with the previous frame tells which rows must be drawn again. The pane
//! renderer clips everything a cell draws to its own row, so redrawing only
//! those rows produces exactly the pixels of a full redraw.

use std::hash::{Hash, Hasher};

use alacritty_terminal::vte::ansi::Color;

use crate::terminal::{panes::PaneRect, screen::ScreenSnapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneCache {
    pub rect: PaneRect,
    pub key: u64,
    pub rows: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Clear and redraw the whole pane.
    Full,
    /// Redraw the marked rows only.
    Rows(Vec<bool>),
    /// Nothing changed.
    Nothing,
}

/// A fast, non-cryptographic hasher (the "Fx" multiply-rotate scheme used by
/// rustc). Collisions would only cost a missed redraw of one row until the
/// next change, and the inputs are not attacker-chosen in a meaningful way:
/// a program can at worst make its own row not refresh once.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.add(u64::from_le_bytes(*chunk));
        }
        for byte in rest {
            self.add(u64::from(*byte));
        }
    }
    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }
    #[inline]
    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }
    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }
    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }
    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

pub type DefaultHasher = FastHasher;

pub fn hasher() -> DefaultHasher {
    FastHasher::default()
}

pub fn hash_color(color: Color, state: &mut DefaultHasher) {
    match color {
        Color::Named(name) => (0u8, name as u16).hash(state),
        Color::Spec(rgb) => (1u8, rgb.r, rgb.g, rgb.b).hash(state),
        Color::Indexed(index) => (2u8, index).hash(state),
    }
}

/// One hash per row of `snapshot`; `cursor_key` is mixed into the cursor's row.
pub fn row_hashes(snapshot: &ScreenSnapshot, cursor_key: Option<u64>) -> Vec<u64> {
    let mut hashers = (0..snapshot.lines).map(|_| hasher()).collect::<Vec<_>>();
    for cell in &snapshot.cells {
        let Some(state) = hashers.get_mut(cell.row) else {
            continue;
        };
        cell.column.hash(state);
        cell.character.hash(state);
        cell.zero_width.hash(state);
        hash_color(cell.foreground, state);
        hash_color(cell.background, state);
        match cell.underline_color {
            Some(color) => hash_color(color, state),
            None => 3u8.hash(state),
        }
        cell.flags.bits().hash(state);
        cell.selected.hash(state);
        cell.hyperlink.hash(state);
        cell.placeholder.hash(state);
    }
    if let Some(key) = cursor_key
        && snapshot.cursor.visible
        && let Some(state) = hashers.get_mut(snapshot.cursor.row)
    {
        key.hash(state);
    }
    hashers.into_iter().map(|state| state.finish()).collect()
}

/// Hash of the terminal's dynamic palette (OSC 4/10/11/12 changes).
pub fn palette_hash(snapshot: &ScreenSnapshot, state: &mut DefaultHasher) {
    for index in 0..alacritty_terminal::term::color::COUNT {
        snapshot.colors[index]
            .map(|rgb| (rgb.r, rgb.g, rgb.b))
            .hash(state);
    }
}

/// Decides what to redraw. `whole_pane_if_dirty` is for panes whose extra
/// content (images, overlays) spans rows: any change redraws all of it.
pub fn plan(
    previous: Option<&PaneCache>,
    current: &PaneCache,
    force_full: bool,
    whole_pane_if_dirty: bool,
) -> Plan {
    let Some(previous) = previous.filter(|previous| {
        !force_full
            && previous.rect == current.rect
            && previous.key == current.key
            && previous.rows.len() == current.rows.len()
    }) else {
        return Plan::Full;
    };
    let dirty = previous
        .rows
        .iter()
        .zip(&current.rows)
        .map(|(before, now)| before != now)
        .collect::<Vec<_>>();
    let count = dirty.iter().filter(|dirty| **dirty).count();
    if count == 0 {
        Plan::Nothing
    } else if whole_pane_if_dirty || count * 4 >= dirty.len() * 3 {
        // Mostly-changed panes (scrolling output) are cheaper to redraw whole.
        Plan::Full
    } else {
        Plan::Rows(dirty)
    }
}

/// Pixel rectangles (x, y, width, height) covering the dirty rows, with
/// adjacent rows merged into bands.
pub fn row_bands(rect: PaneRect, cell_height: u32, rows: &[bool]) -> Vec<(u32, u32, u32, u32)> {
    let mut bands = Vec::new();
    let mut start: Option<usize> = None;
    for index in 0..=rows.len() {
        let dirty = rows.get(index).copied().unwrap_or(false);
        match (dirty, start) {
            (true, None) => start = Some(index),
            (false, Some(first)) => {
                let top = rect.y + first as u32 * cell_height;
                let bottom = (rect.y + index as u32 * cell_height).min(rect.y + rect.height);
                if bottom > top {
                    bands.push((rect.x, top, rect.width, bottom - top));
                }
                start = None;
            }
            _ => {}
        }
    }
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache(rows: Vec<u64>) -> PaneCache {
        PaneCache {
            rect: PaneRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            key: 1,
            rows,
        }
    }

    #[test]
    fn plans_follow_what_changed() {
        let before = cache(vec![1, 2, 3]);
        assert_eq!(plan(None, &before, false, false), Plan::Full);
        assert_eq!(plan(Some(&before), &before, false, false), Plan::Nothing);
        assert_eq!(plan(Some(&before), &before, true, false), Plan::Full);
        let mostly = cache(vec![9, 9, 9]);
        assert_eq!(plan(Some(&before), &mostly, false, false), Plan::Full);
        let changed = cache(vec![1, 9, 3]);
        assert_eq!(
            plan(Some(&before), &changed, false, false),
            Plan::Rows(vec![false, true, false])
        );
        assert_eq!(plan(Some(&before), &changed, false, true), Plan::Full);
        let mut moved = changed.clone();
        moved.rect.x = 5;
        assert_eq!(plan(Some(&before), &moved, false, false), Plan::Full);
        let mut rekeyed = before.clone();
        rekeyed.key = 2;
        assert_eq!(plan(Some(&before), &rekeyed, false, false), Plan::Full);
    }

    /// Draws `term` fully, applies `change`, then redraws partially and
    /// compares with a fresh full redraw: they must be pixel-identical.
    fn assert_partial_matches_full(change: &[u8], phase_after: bool) {
        use crate::{
            config::RockyConfig,
            renderer::{
                draw::Canvas,
                pane::{PaneStyle, render_pane},
            },
            terminal::screen,
        };
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term, test::TermSize},
            vte::ansi::{Processor, StdSyncHandler},
        };
        let config = RockyConfig::default();
        let Ok(renderer) = crate::app::load_text_renderer(&config, 14.0, 1.0, None) else {
            eprintln!("no usable font; skipping");
            return;
        };
        let (cell_width, cell_height) = renderer.cell_size();
        let (columns, lines) = (30usize, 6usize);
        let (width, height) = (
            columns as u32 * cell_width + 3,
            lines as u32 * cell_height + 5,
        );
        let rect = PaneRect {
            x: 1,
            y: 2,
            width: width - 2,
            height: height - 3,
        };
        let mut term = Term::new(
            Config::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(
            &mut term,
            "\x1b[3mitalic overhang W\x1b[0m\r\n漢字 wide ÿ̈ combining\r\n\x1b[4:3;58;5;196mundercurl\x1b[0m \x1b[1mbold\x1b[0m ┼─┼\r\n\x1b[7minverse\x1b[0m ⣿ end\r\nline five\r\n$ ".as_bytes(),
        );
        let background = config.background();
        let style = |phase| PaneStyle {
            focused: true,
            window_focused: true,
            cursor_phase_visible: phase,
            background_has_image: false,
            hovered_link: None,
            dim: 0.0,
            bell: 0.0,
        };
        let draw_full = |term: &Term<VoidListener>, phase: bool| {
            let mut buffer = vec![background; (width * height) as usize];
            let snapshot = screen::snapshot(term);
            let mut canvas = Canvas::new(&mut buffer, width, height);
            render_pane(
                &mut canvas,
                rect,
                &snapshot,
                None,
                &renderer,
                &config,
                &style(phase),
                None,
            );
            buffer
        };
        let cursor_key = |snapshot: &screen::ScreenSnapshot, phase: bool| {
            let mut state = hasher();
            (phase, snapshot.cursor.column).hash(&mut state);
            state.finish()
        };
        let mut buffer = draw_full(&term, true);
        let before = screen::snapshot(&term);
        let previous = PaneCache {
            rect,
            key: 0,
            rows: row_hashes(&before, Some(cursor_key(&before, true))),
        };

        parser.advance(&mut term, change);
        let after = screen::snapshot(&term);
        let current = PaneCache {
            rect,
            key: 0,
            rows: row_hashes(&after, Some(cursor_key(&after, phase_after))),
        };
        let Plan::Rows(rows) = plan(Some(&previous), &current, false, false) else {
            panic!("expected a partial redraw for {change:?}");
        };
        for (x, y, w, h) in row_bands(rect, cell_height, &rows) {
            for row in y..y + h {
                let start = (row * width + x) as usize;
                buffer[start..start + w as usize].fill(background);
            }
        }
        let mut canvas = Canvas::new(&mut buffer, width, height);
        render_pane(
            &mut canvas,
            rect,
            &after,
            None,
            &renderer,
            &config,
            &style(phase_after),
            Some(&rows),
        );
        let expected = draw_full(&term, phase_after);
        let differing = expected.iter().zip(&buffer).filter(|(a, b)| a != b).count();
        assert_eq!(differing, 0, "partial redraw differs after {change:?}");
    }

    #[test]
    fn partial_redraws_match_full_redraws() {
        // Typing at the prompt (cursor moves within its row).
        assert_partial_matches_full(b"ls -la", true);
        // Cursor blink phase only.
        assert_partial_matches_full(b"", false);
        // Editing a row next to italic/wide/combining content.
        assert_partial_matches_full("\x1b[2;1H\x1b[2K漢 replaced".as_bytes(), true);
        // Changing attributes in the middle row and moving the cursor up.
        assert_partial_matches_full(b"\x1b[3;5H\x1b[1;4:3mX\x1b[0m\x1b[1;1H", true);
    }

    #[test]
    fn dirty_rows_merge_into_bands() {
        let rect = PaneRect {
            x: 10,
            y: 20,
            width: 50,
            height: 45,
        };
        let bands = row_bands(rect, 10, &[true, true, false, true, true]);
        assert_eq!(bands, vec![(10, 20, 50, 20), (10, 50, 50, 15)]);
    }
}
