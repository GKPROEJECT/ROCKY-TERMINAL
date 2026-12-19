//! Grapheme cluster mode (DEC private mode 2027).
//!
//! The VT engine gives every code point its own width, as `wcwidth` does:
//! the Devanagari conjunct स्ते takes two cells (स and त), a skin-toned 👍🏽
//! four and the family 👨‍👩‍👧 six. Shells and readline count the same way, so
//! that stays the default.
//!
//! Programs that segment text into grapheme clusters (UAX #29) instead,
//! such as Neovim 0.11+, ask for mode 2027 (`CSI ? 2027 $ p`) and enable it
//! (`CSI ? 2027 h`). While it is set, every code point that continues the
//! current cluster is attached to the cluster's first cell rather than
//! taking cells of its own, and the cluster is as wide as its first code
//! point, widened to two cells by a spacing mark (Mc vowel signs such as
//! ि) or by VS16 after an emoji, the rules Neovim uses. This is the
//! behaviour of the mode as other terminals implement it (Contour, foot,
//! Ghostty, WezTerm).
//!
//! The engine itself is not changed: [`Graphemes`] wraps the terminal as the
//! parser's handler, handles `input` and mode 2027, and passes every other
//! call through unchanged.

use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line},
    term::{Term, TermMode, cell::Flags},
    vte::ansi::{
        Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
        KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, PrivateMode, Rgb,
        ScpCharPath, ScpUpdateMode, StandardCharset, TabulationClearMode, cursor_icon::CursorIcon,
    },
};
use unicode_segmentation::GraphemeCursor;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// DEC private mode number of grapheme cluster mode.
pub const MODE: u16 = 2027;
/// Longest cluster kept in one cell; the rest starts a new cluster.
const MAX_CLUSTER_CHARS: usize = 32;
const VS16: char = '\u{FE0F}';

/// Mode 2027 state of one terminal, kept between parser calls.
#[derive(Debug, Default)]
pub struct GraphemeState {
    enabled: bool,
    cluster: Option<Cluster>,
    replies: Vec<Vec<u8>>,
    /// Shell integration marks (OSC 133), attached to printed characters.
    pub marks: super::shell_integration::MarkState,
}

impl GraphemeState {
    /// Answers to mode queries, to be written to the program in order.
    pub fn take_replies(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.replies)
    }
}

/// The cluster being written: where its first cell is and its text.
#[derive(Debug)]
struct Cluster {
    line: Line,
    column: Column,
    /// The character the engine stored in that cell, to notice if it changed.
    stored: char,
    text: String,
    chars: usize,
    wide: bool,
}

/// The parser's handler while Rocky processes output: the terminal plus
/// mode 2027.
pub struct Graphemes<'a, T: EventListener> {
    pub term: &'a mut Term<T>,
    pub state: &'a mut GraphemeState,
}

impl<T: EventListener> Graphemes<'_, T> {
    fn continue_cluster(&mut self, character: char) -> bool {
        let Some(cluster) = self.state.cluster.as_mut() else {
            return false;
        };
        if cluster.chars >= MAX_CLUSTER_CHARS || !continues(&cluster.text, character) {
            return false;
        }
        let grid = self.term.grid_mut();
        if cluster.line.0 >= grid.screen_lines() as i32
            || cluster.column.0 >= grid.columns()
            || grid[cluster.line][cluster.column].c != cluster.stored
        {
            return false;
        }
        let first_follower = cluster.chars == 1;
        let base = cluster.text.chars().next().unwrap_or(' ');
        cluster.text.push(character);
        cluster.chars += 1;
        grid[cluster.line][cluster.column].push_zerowidth(character);

        let widen = !cluster.wide
            && !base.is_ascii()
            && (is_spacing_mark(character)
                || (character == VS16 && first_follower && emoji_presentation(base)));
        if widen {
            self.widen();
        }
        true
    }

    /// Turns the one-cell cluster into a two-cell one, as the engine does
    /// with a wide character: a spacer cell follows it and the cursor moves
    /// past it. Not done at the right margin or in insert mode, where it
    /// would wrap or push text.
    fn widen(&mut self) {
        let Some(cluster) = self.state.cluster.as_mut() else {
            return;
        };
        let grid = self.term.grid_mut();
        let cursor = &grid.cursor;
        let after = Column(cluster.column.0 + 1);
        if cursor.input_needs_wrap
            || cursor.point.line != cluster.line
            || cursor.point.column != after
            || self.term.mode().contains(TermMode::INSERT)
        {
            return;
        }
        let grid = self.term.grid_mut();
        grid.cursor.template.flags.insert(Flags::WIDE_CHAR_SPACER);
        <Term<T> as Handler>::input(self.term, ' ');
        let grid = self.term.grid_mut();
        grid.cursor.template.flags.remove(Flags::WIDE_CHAR_SPACER);
        grid[cluster.line][cluster.column]
            .flags
            .insert(Flags::WIDE_CHAR);
        cluster.wide = true;
    }

    /// Writes the first code point of a cluster through the engine and
    /// remembers its cell.
    fn start_cluster(&mut self, character: char) {
        <Term<T> as Handler>::input(self.term, character);
        self.state.cluster = None;
        let width = match character.width() {
            Some(width @ 1..) => width,
            _ => return,
        };
        let grid = self.term.grid_mut();
        let cursor = &grid.cursor;
        let end = cursor.point.column.0 + usize::from(cursor.input_needs_wrap);
        let Some(column) = end.checked_sub(width) else {
            return;
        };
        let (line, column) = (cursor.point.line, Column(column));
        let cell = &grid[line][column];
        if cell.flags.contains(Flags::WIDE_CHAR) != (width == 2) {
            return;
        }
        self.state.cluster = Some(Cluster {
            line,
            column,
            stored: cell.c,
            text: character.to_string(),
            chars: 1,
            wide: width == 2,
        });
        // Emoji from U+1F000 on take two cells even when the width tables
        // give them one (regional indicators, text-presentation pictographs),
        // as in Neovim.
        if width == 1 && is_wide_emoji(character) {
            self.widen();
        }
    }
}

/// Whether `character` continues the cluster `text` (no grapheme boundary
/// between them, extended clusters, including GB9c Indic conjuncts).
fn continues(text: &str, character: char) -> bool {
    let mut joined = String::with_capacity(text.len() + character.len_utf8());
    joined.push_str(text);
    joined.push(character);
    let mut cursor = GraphemeCursor::new(text.len(), joined.len(), true);
    matches!(cursor.is_boundary(&joined, 0), Ok(false))
}

/// Grapheme_Cluster_Break=SpacingMark (Mc vowel signs and a few others),
/// told apart from Extend by GB11: an emoji, Extend, ZWJ and an emoji form
/// one cluster, but a spacing mark breaks it. The half-width katakana
/// voiced marks count too, as in Neovim.
fn is_spacing_mark(character: char) -> bool {
    if matches!(character, '\u{FF9E}' | '\u{FF9F}') {
        return true;
    }
    if character.width() != Some(1) || !continues("a", character) {
        return false;
    }
    let probe = format!("\u{1F600}{character}\u{200D}");
    !continues(&probe, '\u{1F600}')
}

/// Regional indicators and pictographs (Extended_Pictographic, told by
/// GB11: only those join an emoji through ZWJ) from U+1F000 on.
fn is_wide_emoji(character: char) -> bool {
    character >= '\u{1F000}'
        && (('\u{1F1E6}'..='\u{1F1FF}').contains(&character)
            || continues(&format!("{character}\u{200D}"), '\u{1F600}'))
}

/// Whether VS16 turns `base` into a two-cell emoji.
fn emoji_presentation(base: char) -> bool {
    let mut text = String::new();
    text.push(base);
    text.push(VS16);
    base.width() == Some(1) && text.width() == 2
}

impl<T: EventListener> Handler for Graphemes<'_, T> {
    #[inline(always)]
    fn input(&mut self, character: char) {
        let carried = super::shell_integration::carried_mark(self.term);
        if !self.state.enabled {
            <Term<T> as Handler>::input(self.term, character);
        } else if !self.continue_cluster(character) {
            self.start_cluster(character);
        }
        self.state.marks.after_input(self.term, carried);
    }

    #[inline]
    fn set_private_mode(&mut self, mode: PrivateMode) {
        self.state.cluster = None;
        if mode == PrivateMode::Unknown(MODE) {
            self.state.enabled = true;
        } else {
            <Term<T> as Handler>::set_private_mode(self.term, mode);
        }
    }

    #[inline]
    fn unset_private_mode(&mut self, mode: PrivateMode) {
        self.state.cluster = None;
        if mode == PrivateMode::Unknown(MODE) {
            self.state.enabled = false;
        } else {
            <Term<T> as Handler>::unset_private_mode(self.term, mode);
        }
    }

    #[inline]
    fn report_private_mode(&mut self, mode: PrivateMode) {
        self.state.cluster = None;
        if mode == PrivateMode::Unknown(MODE) {
            // DECRPM: 1 = set, 2 = reset.
            let state = if self.state.enabled { 1 } else { 2 };
            self.state
                .replies
                .push(format!("\x1b[?{MODE};{state}$y").into_bytes());
        } else {
            <Term<T> as Handler>::report_private_mode(self.term, mode);
        }
    }

    #[inline]
    fn reset_state(&mut self) {
        self.state.cluster = None;
        self.state.enabled = false;
        <Term<T> as Handler>::reset_state(self.term);
    }

    // Everything else goes to the terminal unchanged and ends the cluster.
    // Generated from the `Handler` trait of vte 0.15.0 (the version in
    // Cargo.lock): one method per trait method, so none falls back to the
    // trait's empty default.
    #[inline]
    fn set_title(&mut self, a0: Option<String>) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_title(self.term, a0);
    }
    #[inline]
    fn set_cursor_style(&mut self, a0: Option<CursorStyle>) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_cursor_style(self.term, a0);
    }
    #[inline]
    fn set_cursor_shape(&mut self, a0: CursorShape) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_cursor_shape(self.term, a0);
    }
    #[inline]
    fn goto(&mut self, a0: i32, a1: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::goto(self.term, a0, a1);
    }
    #[inline]
    fn goto_line(&mut self, a0: i32) {
        self.state.cluster = None;
        <Term<T> as Handler>::goto_line(self.term, a0);
    }
    #[inline]
    fn goto_col(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::goto_col(self.term, a0);
    }
    #[inline]
    fn insert_blank(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::insert_blank(self.term, a0);
    }
    #[inline]
    fn move_up(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_up(self.term, a0);
    }
    #[inline]
    fn move_down(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_down(self.term, a0);
    }
    #[inline]
    fn identify_terminal(&mut self, a0: Option<char>) {
        self.state.cluster = None;
        <Term<T> as Handler>::identify_terminal(self.term, a0);
    }
    #[inline]
    fn device_status(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::device_status(self.term, a0);
    }
    #[inline]
    fn move_forward(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_forward(self.term, a0);
    }
    #[inline]
    fn move_backward(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_backward(self.term, a0);
    }
    #[inline]
    fn move_down_and_cr(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_down_and_cr(self.term, a0);
    }
    #[inline]
    fn move_up_and_cr(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_up_and_cr(self.term, a0);
    }
    #[inline]
    fn put_tab(&mut self, a0: u16) {
        self.state.cluster = None;
        <Term<T> as Handler>::put_tab(self.term, a0);
    }
    #[inline]
    fn backspace(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::backspace(self.term);
    }
    #[inline]
    fn carriage_return(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::carriage_return(self.term);
    }
    #[inline]
    fn linefeed(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::linefeed(self.term);
    }
    #[inline]
    fn bell(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::bell(self.term);
    }
    #[inline]
    fn substitute(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::substitute(self.term);
    }
    #[inline]
    fn newline(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::newline(self.term);
    }
    #[inline]
    fn set_horizontal_tabstop(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_horizontal_tabstop(self.term);
    }
    #[inline]
    fn scroll_up(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::scroll_up(self.term, a0);
    }
    #[inline]
    fn scroll_down(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::scroll_down(self.term, a0);
    }
    #[inline]
    fn insert_blank_lines(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::insert_blank_lines(self.term, a0);
    }
    #[inline]
    fn delete_lines(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::delete_lines(self.term, a0);
    }
    #[inline]
    fn erase_chars(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::erase_chars(self.term, a0);
    }
    #[inline]
    fn delete_chars(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::delete_chars(self.term, a0);
    }
    #[inline]
    fn move_backward_tabs(&mut self, a0: u16) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_backward_tabs(self.term, a0);
    }
    #[inline]
    fn move_forward_tabs(&mut self, a0: u16) {
        self.state.cluster = None;
        <Term<T> as Handler>::move_forward_tabs(self.term, a0);
    }
    #[inline]
    fn save_cursor_position(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::save_cursor_position(self.term);
    }
    #[inline]
    fn restore_cursor_position(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::restore_cursor_position(self.term);
    }
    #[inline]
    fn clear_line(&mut self, a0: LineClearMode) {
        self.state.cluster = None;
        <Term<T> as Handler>::clear_line(self.term, a0);
    }
    #[inline]
    fn clear_screen(&mut self, a0: ClearMode) {
        self.state.cluster = None;
        <Term<T> as Handler>::clear_screen(self.term, a0);
    }
    #[inline]
    fn clear_tabs(&mut self, a0: TabulationClearMode) {
        self.state.cluster = None;
        <Term<T> as Handler>::clear_tabs(self.term, a0);
    }
    #[inline]
    fn set_tabs(&mut self, a0: u16) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_tabs(self.term, a0);
    }
    #[inline]
    fn reverse_index(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::reverse_index(self.term);
    }
    #[inline]
    fn terminal_attribute(&mut self, a0: Attr) {
        self.state.cluster = None;
        <Term<T> as Handler>::terminal_attribute(self.term, a0);
    }
    #[inline]
    fn set_mode(&mut self, a0: Mode) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_mode(self.term, a0);
    }
    #[inline]
    fn unset_mode(&mut self, a0: Mode) {
        self.state.cluster = None;
        <Term<T> as Handler>::unset_mode(self.term, a0);
    }
    #[inline]
    fn report_mode(&mut self, a0: Mode) {
        self.state.cluster = None;
        <Term<T> as Handler>::report_mode(self.term, a0);
    }
    #[inline]
    fn set_scrolling_region(&mut self, a0: usize, a1: Option<usize>) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_scrolling_region(self.term, a0, a1);
    }
    #[inline]
    fn set_keypad_application_mode(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_keypad_application_mode(self.term);
    }
    #[inline]
    fn unset_keypad_application_mode(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::unset_keypad_application_mode(self.term);
    }
    #[inline]
    fn set_active_charset(&mut self, a0: CharsetIndex) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_active_charset(self.term, a0);
    }
    #[inline]
    fn configure_charset(&mut self, a0: CharsetIndex, a1: StandardCharset) {
        self.state.cluster = None;
        <Term<T> as Handler>::configure_charset(self.term, a0, a1);
    }
    #[inline]
    fn set_color(&mut self, a0: usize, a1: Rgb) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_color(self.term, a0, a1);
    }
    #[inline]
    fn dynamic_color_sequence(&mut self, a0: String, a1: usize, a2: &str) {
        self.state.cluster = None;
        <Term<T> as Handler>::dynamic_color_sequence(self.term, a0, a1, a2);
    }
    #[inline]
    fn reset_color(&mut self, a0: usize) {
        self.state.cluster = None;
        <Term<T> as Handler>::reset_color(self.term, a0);
    }
    #[inline]
    fn clipboard_store(&mut self, a0: u8, a1: &[u8]) {
        self.state.cluster = None;
        <Term<T> as Handler>::clipboard_store(self.term, a0, a1);
    }
    #[inline]
    fn clipboard_load(&mut self, a0: u8, a1: &str) {
        self.state.cluster = None;
        <Term<T> as Handler>::clipboard_load(self.term, a0, a1);
    }
    #[inline]
    fn decaln(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::decaln(self.term);
    }
    #[inline]
    fn push_title(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::push_title(self.term);
    }
    #[inline]
    fn pop_title(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::pop_title(self.term);
    }
    #[inline]
    fn text_area_size_pixels(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::text_area_size_pixels(self.term);
    }
    #[inline]
    fn text_area_size_chars(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::text_area_size_chars(self.term);
    }
    #[inline]
    fn set_hyperlink(&mut self, a0: Option<Hyperlink>) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_hyperlink(self.term, a0);
    }
    #[inline]
    fn set_mouse_cursor_icon(&mut self, a0: CursorIcon) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_mouse_cursor_icon(self.term, a0);
    }
    #[inline]
    fn report_keyboard_mode(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::report_keyboard_mode(self.term);
    }
    #[inline]
    fn push_keyboard_mode(&mut self, a0: KeyboardModes) {
        self.state.cluster = None;
        <Term<T> as Handler>::push_keyboard_mode(self.term, a0);
    }
    #[inline]
    fn pop_keyboard_modes(&mut self, a0: u16) {
        self.state.cluster = None;
        <Term<T> as Handler>::pop_keyboard_modes(self.term, a0);
    }
    #[inline]
    fn set_keyboard_mode(&mut self, a0: KeyboardModes, a1: KeyboardModesApplyBehavior) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_keyboard_mode(self.term, a0, a1);
    }
    #[inline]
    fn set_modify_other_keys(&mut self, a0: ModifyOtherKeys) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_modify_other_keys(self.term, a0);
    }
    #[inline]
    fn report_modify_other_keys(&mut self) {
        self.state.cluster = None;
        <Term<T> as Handler>::report_modify_other_keys(self.term);
    }
    #[inline]
    fn set_scp(&mut self, a0: ScpCharPath, a1: ScpUpdateMode) {
        self.state.cluster = None;
        <Term<T> as Handler>::set_scp(self.term, a0, a1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::VoidListener,
        term::{Config, test::TermSize},
        vte::ansi::{Processor, StdSyncHandler},
    };

    struct Screen {
        term: Term<VoidListener>,
        state: GraphemeState,
        parser: Processor<StdSyncHandler>,
    }

    impl Screen {
        fn new(columns: usize, lines: usize) -> Self {
            Self {
                term: Term::new(
                    Config::default(),
                    &TermSize::new(columns, lines),
                    VoidListener,
                ),
                state: GraphemeState::default(),
                parser: Processor::new(),
            }
        }

        fn feed(&mut self, text: &str) -> &mut Self {
            self.parser.advance(
                &mut Graphemes {
                    term: &mut self.term,
                    state: &mut self.state,
                },
                text.as_bytes(),
            );
            self
        }

        /// Row `line` as (text of each cell, wide flag), spacers left out.
        fn row(&self, line: i32) -> Vec<(String, bool)> {
            let grid = self.term.grid();
            (0..grid.columns())
                .map(|column| &grid[Line(line)][Column(column)])
                .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|cell| {
                    let mut text = cell.c.to_string();
                    text.extend(cell.zerowidth().unwrap_or(&[]));
                    (text, cell.flags.contains(Flags::WIDE_CHAR))
                })
                .filter(|(text, _)| text != " ")
                .collect()
        }

        fn column_of(&self, line: i32, wanted: char) -> Option<usize> {
            let grid = self.term.grid();
            (0..grid.columns()).find(|column| grid[Line(line)][Column(*column)].c == wanted)
        }
    }

    #[test]
    fn boundaries_follow_extended_grapheme_clusters() {
        // GB9c: a Devanagari consonant after a virama joins the conjunct.
        assert!(continues("स\u{94D}", 'त'));
        assert!(continues("क", '\u{93F}'));
        assert!(continues("👨\u{200D}", '👩'));
        assert!(continues("\u{1F1EA}", '\u{1F1F8}'));
        assert!(!continues("\u{1F1EA}\u{1F1F8}", '\u{1F1EA}'));
        assert!(!continues("क", 'ख'));
        assert!(!continues("a", 'b'));
        for mark in [
            '\u{93F}', '\u{93E}', '\u{940}', '\u{903}', '\u{D46}', '\u{17B6}',
        ] {
            assert!(is_spacing_mark(mark), "{mark:?} is a spacing mark");
        }
        for other in [
            '\u{94D}', '\u{947}', '\u{902}', '\u{CBF}', '\u{301}', '\u{200D}', 'क', 'a',
        ] {
            assert!(!is_spacing_mark(other), "{other:?} is not a spacing mark");
        }
        assert!(emoji_presentation('\u{2764}'));
        assert!(is_wide_emoji('\u{1F1EA}') && is_wide_emoji('\u{1F321}'));
        assert!(!is_wide_emoji('\u{1F100}') && !is_wide_emoji('\u{2764}'));
        assert!(!emoji_presentation('a'));
    }

    #[test]
    fn without_the_mode_every_code_point_keeps_its_own_width() {
        let mut screen = Screen::new(20, 2);
        screen.feed("स्ते|👍🏽|");
        // स and त take a cell each, as wcwidth (and readline) count.
        assert_eq!(screen.column_of(0, '|'), Some(2));
        assert_eq!(screen.row(0)[0].0, "स\u{94D}");
    }

    #[test]
    fn clusters_take_the_cells_neovim_expects() {
        let mut screen = Screen::new(30, 4);
        screen.feed("\x1b[?2027h");
        // Widths measured with Neovim 0.13 (strdisplaywidth): स्ते 1, कि 2,
        // न्दी 2, 👍🏽 2, 👨‍👩‍👧 2, 🇪🇸 2, ❤️ 2, é 1.
        screen.feed("स्ते|कि|न्दी|\r\n");
        screen.feed("👍🏽|👨‍👩‍👧|🇪🇸|❤\u{FE0F}|e\u{301}|");
        assert_eq!(
            screen.row(0),
            vec![
                ("स\u{94D}त\u{947}".to_owned(), false),
                ("|".to_owned(), false),
                ("क\u{93F}".to_owned(), true),
                ("|".to_owned(), false),
                ("न\u{94D}द\u{940}".to_owned(), true),
                ("|".to_owned(), false),
            ]
        );
        let bars: Vec<usize> = (0..30)
            .filter(|column| screen.term.grid()[Line(1)][Column(*column)].c == '|')
            .collect();
        assert_eq!(bars, vec![2, 5, 8, 11, 13]);
        assert_eq!(screen.row(1)[2].0, "👨\u{200D}👩\u{200D}👧");
        // The cursor is right after the last cluster.
        assert_eq!(screen.term.grid().cursor.point.column, Column(14));
    }

    #[test]
    fn replaying_neovim_output_puts_text_where_neovim_expects_it() {
        // Neovim 0.13's own output for the line "स्ते|x" (captured from its
        // TUI): it counts the conjunct as one cell and writes "|x" next.
        let mut screen = Screen::new(20, 3);
        screen.feed("\x1b[?2027h\x1b[2;1Hस्ते|x\x1b[K");
        assert_eq!(screen.column_of(1, '|'), Some(1));
        assert_eq!(screen.column_of(1, 'x'), Some(2));
        // And for "नमस्ते हिन्दी|" it repositions after wide clusters.
        screen.feed("\x1b[1;1Hनमस्ते   \x08\x08हि\x1b[1;7H  \x08\x08न्दी\x1b[1;9H|\x1b[K");
        assert_eq!(screen.column_of(0, '|'), Some(8));
        assert_eq!(screen.row(0)[2].0, "स\u{94D}त\u{947}");
        assert_eq!(screen.row(0)[3], ("ह\u{93F}".to_owned(), true));
    }

    #[test]
    fn widening_stops_at_the_right_margin_and_text_still_wraps() {
        let mut screen = Screen::new(4, 3);
        screen.feed("\x1b[?2027habcकि");
        // कि starts in the last column: it stays one cell there.
        assert_eq!(screen.row(0)[3], ("क\u{93F}".to_owned(), false));
        screen.feed("z");
        assert_eq!(screen.column_of(1, 'z'), Some(0));
        // Two columns from the end it widens into the last one.
        screen.feed("\r\nabकि");
        assert_eq!(screen.row(2)[2], ("क\u{93F}".to_owned(), true));
        assert!(screen.term.grid().cursor.input_needs_wrap);
        // The next character wraps (scrolling the full screen up a line).
        screen.feed("|");
        assert_eq!(screen.row(1)[2], ("क\u{93F}".to_owned(), true));
        assert_eq!(screen.column_of(2, '|'), Some(0));
    }

    #[test]
    fn a_cursor_movement_ends_the_cluster() {
        let mut screen = Screen::new(10, 2);
        screen.feed("\x1b[?2027hक\x1b[5G\u{93F}");
        assert_eq!(screen.row(0)[0], ("क".to_owned(), false));
        assert_eq!(screen.term.grid()[Line(0)][Column(4)].c, '\u{93F}');
    }

    #[test]
    fn the_mode_is_reported_and_reset() {
        let mut screen = Screen::new(10, 2);
        screen.feed("\x1b[?2027$p");
        screen.feed("\x1b[?2027h\x1b[?2027$p");
        screen.feed("\x1b[?2027l\x1b[?2027$p");
        screen.feed("\x1b[?2027h\x1bc\x1b[?2027$p");
        let replies: Vec<String> = screen
            .state
            .take_replies()
            .into_iter()
            .map(|reply| String::from_utf8(reply).unwrap())
            .collect();
        assert_eq!(
            replies,
            [
                "\x1b[?2027;2$y",
                "\x1b[?2027;1$y",
                "\x1b[?2027;2$y",
                "\x1b[?2027;2$y"
            ]
        );
        // Other modes still reach the engine.
        screen.feed("\x1b[?25l");
        assert!(!screen.term.mode().contains(TermMode::SHOW_CURSOR));
    }

    #[test]
    fn synchronized_output_goes_through_the_same_rules() {
        let mut screen = Screen::new(10, 2);
        screen.feed("\x1b[?2027h\x1b[?2026hस्ते|\x1b[?2026l");
        assert_eq!(screen.column_of(0, '|'), Some(1));
    }
}
