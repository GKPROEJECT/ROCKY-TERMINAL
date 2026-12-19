use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    term::{
        Term, TermMode,
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};

use crate::config::RockyConfig;

/// A visible cell, copied out of the terminal so rendering can happen
/// without holding the terminal lock.
pub struct CellSnapshot {
    pub row: usize,
    pub column: usize,
    pub character: char,
    pub zero_width: Vec<char>,
    pub foreground: Color,
    pub background: Color,
    pub underline_color: Option<Color>,
    pub flags: Flags,
    pub selected: bool,
    /// OSC 8 hyperlink target (Rocky's private image anchors excluded).
    pub hyperlink: Option<String>,
    /// Decoded Kitty Unicode placeholder (U+10EEEE) cell.
    pub placeholder: Option<super::placeholder::Placeholder>,
    /// Inside a right-to-left run of a reordered row (see `bidi`).
    pub rtl: bool,
}

pub struct CursorSnapshot {
    pub row: usize,
    pub column: usize,
    pub shape: CursorShape,
    /// Whether the cursor is inside the viewport (not scrolled away).
    pub visible: bool,
    /// The cursor sits on a double-width character.
    pub wide: bool,
}

pub struct ScreenSnapshot {
    pub lines: usize,
    pub cells: Vec<CellSnapshot>,
    pub cursor: CursorSnapshot,
    pub colors: Colors,
    pub mode: TermMode,
    pub display_offset: usize,
    pub history_size: usize,
    /// Some row was laid out in visual order (see `bidi::reorder`).
    pub reordered: bool,
}

/// Copies the visible part of the terminal grid.
pub fn snapshot<T: EventListener>(term: &Term<T>) -> ScreenSnapshot {
    let content = term.renderable_content();
    let display_offset = content.display_offset;
    let lines = term.screen_lines();
    let columns = term.columns();
    let selection = content.selection;
    let mut cells = Vec::with_capacity(lines * columns);
    let mut cursor_wide = false;
    let cursor_point = content.cursor.point;
    let mut left_placeholder: Option<(usize, super::placeholder::Left)> = None;

    for indexed in content.display_iter {
        let row = (indexed.point.line.0 + display_offset as i32).max(0) as usize;
        let column = indexed.point.column.0;
        let cell: &Cell = indexed.cell;
        if indexed.point == cursor_point && cell.flags.contains(Flags::WIDE_CHAR) {
            cursor_wide = true;
        }
        let hyperlink = if cell.extra.is_some() {
            cell.hyperlink()
                .map(|link| link.uri().to_owned())
                .filter(|uri| !crate::renderer::kitty::is_anchor_uri(uri))
        } else {
            None
        };
        let placeholder = if cell.c == super::placeholder::PLACEHOLDER {
            let left = left_placeholder
                .filter(|(left_row, _)| *left_row == row)
                .map(|(_, left)| left);
            let decoded = super::placeholder::decode(
                column,
                cell.fg,
                cell.underline_color(),
                cell.zerowidth().unwrap_or(&[]),
                left,
            );
            left_placeholder = decoded.map(|(_, left)| (row, left));
            decoded.map(|(placeholder, _)| placeholder)
        } else {
            None
        };
        cells.push(CellSnapshot {
            row,
            column,
            character: cell.c,
            zero_width: cell.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
            foreground: cell.fg,
            background: cell.bg,
            underline_color: cell.underline_color(),
            flags: cell.flags,
            selected: selection.is_some_and(|range| range.contains(indexed.point)),
            hyperlink,
            placeholder,
            rtl: false,
        });
    }

    let cursor_line = cursor_point.line.0 + display_offset as i32;
    let cursor_visible = cursor_line >= 0 && (cursor_line as usize) < lines;
    ScreenSnapshot {
        lines,
        cells,
        cursor: CursorSnapshot {
            row: cursor_line.max(0) as usize,
            column: cursor_point.column.0,
            shape: content.cursor.shape,
            visible: cursor_visible,
            wide: cursor_wide,
        },
        colors: *content.colors,
        mode: content.mode,
        display_offset,
        history_size: term.grid().history_size(),
        reordered: false,
    }
}

pub fn resolve_color(color: Color, colors: &Colors, config: &RockyConfig) -> u32 {
    let rgb = match color {
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => colors[index as usize]
            .unwrap_or_else(|| u32_to_rgb(config.palette_color(index as usize))),
        Color::Named(name) => colors[name].unwrap_or_else(|| match name {
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => {
                u32_to_rgb(config.foreground())
            }
            NamedColor::Background => u32_to_rgb(config.background()),
            NamedColor::Cursor => u32_to_rgb(config.cursor_color()),
            _ if (name as usize) < 16 => u32_to_rgb(config.palette_color(name as usize)),
            _ => u32_to_rgb(config.foreground()),
        }),
    };

    (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b)
}

pub fn resolve_color_index(index: usize, colors: &Colors, config: &RockyConfig) -> u32 {
    let color = match index {
        0..=255 => Color::Indexed(index as u8),
        256 => Color::Named(NamedColor::Foreground),
        257 => Color::Named(NamedColor::Background),
        258 => Color::Named(NamedColor::Cursor),
        259 => Color::Named(NamedColor::DimBlack),
        260 => Color::Named(NamedColor::DimRed),
        261 => Color::Named(NamedColor::DimGreen),
        262 => Color::Named(NamedColor::DimYellow),
        263 => Color::Named(NamedColor::DimBlue),
        264 => Color::Named(NamedColor::DimMagenta),
        265 => Color::Named(NamedColor::DimCyan),
        266 => Color::Named(NamedColor::DimWhite),
        267 => Color::Named(NamedColor::BrightForeground),
        268 => Color::Named(NamedColor::DimForeground),
        _ => Color::Named(NamedColor::Foreground),
    };
    resolve_color(color, colors, config)
}

#[cfg(test)]
fn indexed_color(index: u8) -> Rgb {
    if index < 232 {
        let index = index - 16;
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        Rgb {
            r: LEVELS[(index / 36) as usize],
            g: LEVELS[((index / 6) % 6) as usize],
            b: LEVELS[(index % 6) as usize],
        }
    } else {
        let shade = 8 + (index - 232) * 10;
        Rgb {
            r: shade,
            g: shade,
            b: shade,
        }
    }
}

fn u32_to_rgb(color: u32) -> Rgb {
    Rgb {
        r: (color >> 16) as u8,
        g: (color >> 8) as u8,
        b: color as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn resolves_256_color_cube_and_grayscale() {
        assert_eq!(indexed_color(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(indexed_color(196), Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(
            indexed_color(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
    }

    #[test]
    fn resolves_true_color_without_quantization() {
        let config = RockyConfig::default();
        let colors = Colors::default();
        assert_eq!(
            resolve_color(
                Color::Spec(Rgb {
                    r: 1,
                    g: 128,
                    b: 255
                }),
                &colors,
                &config,
            ),
            0x000180ff
        );
    }

    #[test]
    fn resolves_user_supplied_256_color_palette_entries() {
        let mut config = RockyConfig::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.theme = "custom-palette".to_owned();
        let mut theme = crate::config::Theme::default();
        let mut palette = vec!["#000000".to_owned(); 256];
        palette[196] = "#12abef".to_owned();
        theme.palette_256 = Some(palette);
        config.themes.insert("custom-palette".to_owned(), theme);
        config.apply_profile("default").unwrap();
        assert_eq!(
            resolve_color(Color::Indexed(196), &Colors::default(), &config),
            0x0012abef
        );
    }

    #[test]
    fn resolves_default_color_requests_from_user_configuration() {
        let config = RockyConfig::default();
        let colors = Colors::default();
        assert_eq!(
            resolve_color_index(NamedColor::Foreground as usize, &colors, &config),
            config.foreground()
        );
        assert_eq!(
            resolve_color_index(NamedColor::Background as usize, &colors, &config),
            config.background()
        );
    }

    #[test]
    fn alacritty_parser_preserves_true_color_and_utf8_in_snapshot() {
        let mut term = alacritty_terminal::term::test::mock_term("  ");
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
        parser.advance(&mut term, "\x1b[38;2;12;34;56mλ".as_bytes());

        let snapshot = snapshot(&term);
        let cell = snapshot
            .cells
            .iter()
            .find(|cell| cell.character == 'λ')
            .expect("parsed UTF-8 character should appear in the cell grid");

        assert_eq!(
            cell.foreground,
            Color::Spec(Rgb {
                r: 12,
                g: 34,
                b: 56
            })
        );
    }

    #[test]
    fn cursor_style_escape_sequences_preserve_shape_and_blink_mode() {
        let mut term = alacritty_terminal::term::test::mock_term("  ");
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();

        parser.advance(&mut term, b"\x1b[5 q");
        let blinking = snapshot(&term);
        assert_eq!(blinking.cursor.shape, CursorShape::Beam);
        assert!(term.cursor_style().blinking);

        parser.advance(&mut term, b"\x1b[6 q");
        let steady = snapshot(&term);
        assert_eq!(steady.cursor.shape, CursorShape::Beam);
        assert!(!term.cursor_style().blinking);
    }

    #[test]
    fn cursor_advance_sequences_move_right_then_down() {
        let mut term = alacritty_terminal::term::test::mock_term("    \n    ");
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();

        parser.advance(&mut term, b"\x1b[2C\x1b[1B");

        let cursor = snapshot(&term).cursor;
        assert_eq!((cursor.row, cursor.column), (1, 2));
    }
}
