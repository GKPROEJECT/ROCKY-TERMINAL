//! Renders one terminal pane: cell backgrounds, text, decorations, images
//! and the cursor.

use alacritty_terminal::{
    term::{TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, NamedColor},
};

use crate::{
    config::RockyConfig,
    renderer::{
        draw::{Canvas, Clip, mix},
        kitty::{GraphicsView, KittyGraphics},
        text::{GlyphStyle, TextRenderer},
    },
    terminal::{panes::PaneRect, screen, screen::ScreenSnapshot},
};

pub struct PaneStyle<'a> {
    /// This pane has keyboard focus within its tab.
    pub focused: bool,
    /// The window has keyboard focus.
    pub window_focused: bool,
    /// The cursor is in the visible phase of its blink cycle.
    pub cursor_phase_visible: bool,
    pub background_has_image: bool,
    /// Hyperlink under the mouse while the link modifier is held.
    pub hovered_link: Option<&'a str>,
    /// 0.0 = no dimming.
    pub dim: f32,
    /// Remaining visual-bell intensity, 0.0-1.0.
    pub bell: f32,
}

#[allow(clippy::too_many_arguments)]
pub fn render_pane(
    canvas: &mut Canvas<'_>,
    rect: PaneRect,
    snapshot: &ScreenSnapshot,
    graphics: Option<(&mut KittyGraphics, Option<&GraphicsView>)>,
    renderer: &TextRenderer,
    config: &RockyConfig,
    style: &PaneStyle<'_>,
    rows: Option<&[bool]>,
) {
    // `rows` limits drawing to the marked rows (partial redraw). Images are
    // only drawn in full redraws; callers redraw whole panes that have them.
    let draw_row = |row: usize| rows.is_none_or(|rows| rows.get(row).copied().unwrap_or(false));
    let (cell_width, cell_height) = renderer.cell_size();
    if rect.width == 0 || rect.height == 0 || cell_width == 0 || cell_height == 0 {
        return;
    }
    let screen = canvas.size();
    let clip = Clip::new(rect.x, rect.y, rect.width, rect.height, screen);
    let background = config.background();
    let cw = cell_width as i32;
    let ch = cell_height as i32;
    let origin_x = rect.x as i32;
    let origin_y = rect.y as i32;
    let mut graphics = graphics;
    // Everything a cell draws stays inside its own row, so redrawing a row
    // gives exactly the pixels a full redraw would.
    let row_clip = |row: usize| {
        let top = origin_y + row as i32 * ch;
        Clip {
            y: clip.y.max(top),
            bottom: clip.bottom.min(top + ch),
            ..clip
        }
    };
    let transparent_default =
        style.background_has_image || graphics.as_ref().is_some_and(|(g, _)| g.has_placements());

    if let Some((graphics, Some(view))) = graphics.as_mut().filter(|_| rows.is_none()) {
        graphics.render_with_clip(
            canvas.buffer,
            screen,
            (cell_width, cell_height),
            false,
            (rect.x, rect.y),
            (rect.x, rect.y, rect.width, rect.height),
            view,
        );
    }

    let cursor_enabled = style.focused
        && snapshot.cursor.visible
        && snapshot.mode.contains(TermMode::SHOW_CURSOR)
        && snapshot.cursor.shape != CursorShape::Hidden;
    let mut cursor_shape = config.display_cursor_shape(snapshot.cursor.shape);
    if !style.window_focused {
        cursor_shape = CursorShape::HollowBlock;
    }
    let show_cursor = cursor_enabled
        && (style.window_focused || !config.cursor.hide_when_unfocused)
        && (style.cursor_phase_visible || !style.window_focused);
    let cursor_cell = (snapshot.cursor.row, snapshot.cursor.column);
    let block_cursor = show_cursor && cursor_shape == CursorShape::Block;
    let cursor_color = config.cursor_color();
    let selection_background = config.selection_color();
    let selection_text = config.selection_text_color();

    // Resolve colors once; backgrounds are drawn in a first pass so that
    // wide glyphs and overhanging italics are not cut by the next cell.
    let mut colors = Vec::with_capacity(snapshot.cells.len());
    for cell in &snapshot.cells {
        let mut foreground_color = cell.foreground;
        if config.behavior.bold_is_bright
            && cell.flags.contains(Flags::BOLD)
            && let Color::Named(name) = foreground_color
            && (name as usize) < 8
        {
            foreground_color = Color::Indexed(name as u8 + 8);
        }
        let mut foreground = screen::resolve_color(foreground_color, &snapshot.colors, config);
        let mut cell_background = screen::resolve_color(cell.background, &snapshot.colors, config);
        let mut default_background = cell.background == Color::Named(NamedColor::Background);
        if cell.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut foreground, &mut cell_background);
            default_background = false;
        }
        if cell.flags.contains(Flags::DIM) {
            foreground = mix(foreground, cell_background, 0.34);
        }
        if cell.selected {
            cell_background = selection_background;
            foreground = selection_text;
            default_background = false;
        }
        let covers_cursor = cursor_cell.0 == cell.row
            && (cursor_cell.1 == cell.column
                || (snapshot.cursor.wide && cursor_cell.1 + 1 == cell.column));
        if block_cursor && covers_cursor {
            cell_background = cursor_color;
            foreground = background;
            default_background = false;
        }
        colors.push((foreground, cell_background, default_background));
        if !draw_row(cell.row)
            || (default_background && transparent_default)
            || cell_background == background
        {
            continue;
        }
        let x = origin_x + cell.column as i32 * cw;
        let y = origin_y + cell.row as i32 * ch;
        canvas.fill(clip, x, y, cw, ch, cell_background);
    }

    let (underline_y, stroke) = renderer.underline();
    let stroke = stroke as i32;
    let mut sequences = super::clusters::emoji_sequences(&snapshot.cells, renderer, &draw_row);
    let style_of = |cell: &crate::terminal::screen::CellSnapshot| GlyphStyle {
        bold: cell.flags.contains(Flags::BOLD) || config.typography.font_weight == "bold",
        italic: cell.flags.contains(Flags::ITALIC),
    };
    if snapshot.reordered {
        super::clusters::rtl_runs(
            &snapshot.cells,
            renderer,
            &draw_row,
            &style_of,
            &mut sequences,
        );
    }
    super::clusters::complex_runs(
        &snapshot.cells,
        renderer,
        &draw_row,
        &style_of,
        &mut sequences,
    );
    super::clusters::ligature_runs(
        &snapshot.cells,
        renderer,
        &draw_row,
        // Independent of the blink phase, so ligatures do not flicker.
        cursor_enabled.then_some(cursor_cell),
        &style_of,
        &mut sequences,
    );
    for (index, (cell, &(foreground, _, _))) in snapshot.cells.iter().zip(&colors).enumerate() {
        if !draw_row(cell.row) {
            continue;
        }
        let clip = row_clip(cell.row);
        let x = origin_x + cell.column as i32 * cw;
        let y = origin_y + cell.row as i32 * ch;
        let visible_glyph = !cell.flags.contains(Flags::HIDDEN)
            && !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            && cell.character != ' '
            && cell.character != crate::terminal::placeholder::PLACEHOLDER
            && !cell.character.is_control();
        if let Some(placeholder) = &cell.placeholder
            && let Some((graphics, _)) = graphics.as_mut()
        {
            graphics.draw_placeholder(
                canvas.buffer,
                screen,
                (clip.x, clip.y, clip.right, clip.bottom),
                (x, y),
                (cell_width, cell_height),
                placeholder,
            );
        }
        let sequence = sequences.get(&index);
        if let Some(super::clusters::CellGlyph::Sequence { glyph, columns }) = sequence {
            let sequence_clip = Clip {
                right: clip.right.min(x + *columns as i32 * cw),
                ..clip
            };
            canvas.glyph(sequence_clip, glyph, x, y, foreground);
        } else if let Some(super::clusters::CellGlyph::Shaped(glyphs)) = sequence {
            // A cluster spanning several cells is drawn piece by piece, each
            // piece clipped to one cell and in that cell's colour, so the
            // cursor, the selection and colour changes inside it show.
            for item in glyphs {
                let span = item.cells.max(1) as i32;
                for part in 0..span {
                    let Some(&(color, _, _)) = colors.get(index + part as usize) else {
                        break;
                    };
                    let left = if part == 0 {
                        clip.x
                    } else {
                        clip.x.max(x + part * cw)
                    };
                    let right = if part == span - 1 {
                        clip.right.min(x + span * cw + cw / 2)
                    } else {
                        clip.right.min(x + (part + 1) * cw)
                    };
                    let piece = Clip {
                        x: left,
                        right,
                        ..clip
                    };
                    canvas.glyph(piece, &item.glyph, x + item.x, y + item.y, color);
                }
            }
        } else if visible_glyph && sequence.is_none() {
            let glyph_style = GlyphStyle {
                bold: cell.flags.contains(Flags::BOLD) || config.typography.font_weight == "bold",
                italic: cell.flags.contains(Flags::ITALIC),
            };
            let glyph = renderer.rasterize(cell.character, glyph_style);
            // Wide characters may overflow into their spacer cell only.
            let glyph_clip = if cell.flags.contains(Flags::WIDE_CHAR) {
                clip
            } else {
                Clip {
                    right: clip.right.min(x + cw + cw / 2),
                    ..clip
                }
            };
            canvas.glyph(glyph_clip, &glyph, x, y, foreground);
            for mark in cell
                .zero_width
                .iter()
                .filter(|mark| !super::clusters::is_invisible_format(**mark))
            {
                let glyph = renderer.rasterize(*mark, glyph_style);
                canvas.glyph(glyph_clip, &glyph, x, y, foreground);
            }
        }

        let width = if cell.flags.contains(Flags::WIDE_CHAR) {
            cw * 2
        } else {
            cw
        };
        let underline_color = cell
            .underline_color
            .map(|color| screen::resolve_color(color, &snapshot.colors, config))
            .unwrap_or(foreground);
        let line_y = y + underline_y;
        if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
            canvas.fill(clip, x, line_y - stroke, width, stroke, underline_color);
            canvas.fill(clip, x, line_y + stroke, width, stroke, underline_color);
        } else if cell.flags.contains(Flags::UNDERCURL) {
            draw_undercurl(canvas, clip, x, line_y, width, stroke, underline_color);
        } else if cell.flags.contains(Flags::DOTTED_UNDERLINE) {
            let step = (stroke * 2).max(2);
            let mut offset = 0;
            while offset < width {
                canvas.fill(clip, x + offset, line_y, stroke, stroke, underline_color);
                offset += step;
            }
        } else if cell.flags.contains(Flags::DASHED_UNDERLINE) {
            let dash = (width / 3).max(1);
            canvas.fill(clip, x, line_y, dash, stroke, underline_color);
            canvas.fill(
                clip,
                x + dash * 2,
                line_y,
                width - dash * 2,
                stroke,
                underline_color,
            );
        } else if cell.flags.contains(Flags::UNDERLINE)
            || (cell.hyperlink.is_some() && cell.hyperlink.as_deref() == style.hovered_link)
        {
            canvas.fill(clip, x, line_y, width, stroke, underline_color);
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            let strike_y = y + renderer.baseline() * 2 / 3;
            canvas.fill(clip, x, strike_y, width, stroke, foreground);
        }
    }

    if let Some((graphics, Some(view))) = graphics.as_mut().filter(|_| rows.is_none()) {
        graphics.render_with_clip(
            canvas.buffer,
            screen,
            (cell_width, cell_height),
            true,
            (rect.x, rect.y),
            (rect.x, rect.y, rect.width, rect.height),
            view,
        );
    }

    if show_cursor && draw_row(cursor_cell.0) {
        let clip = row_clip(cursor_cell.0);
        let x = origin_x + cursor_cell.1 as i32 * cw;
        let y = origin_y + cursor_cell.0 as i32 * ch;
        let width = if snapshot.cursor.wide { cw * 2 } else { cw };
        let thickness = stroke.max(2);
        match cursor_shape {
            CursorShape::Underline => {
                canvas.fill(clip, x, y + ch - thickness, width, thickness, cursor_color)
            }
            CursorShape::Beam => canvas.fill(clip, x, y, thickness, ch, cursor_color),
            CursorShape::HollowBlock => {
                canvas.outline(clip, x, y, width, ch, stroke.max(1), cursor_color)
            }
            CursorShape::Block | CursorShape::Hidden => {}
        }
    }

    let overlays = [
        (style.dim, background, (style.dim * 255.0) as u8),
        (style.bell, config.foreground(), (style.bell * 60.0) as u8),
    ];
    for (amount, color, alpha) in overlays {
        if amount <= 0.0 {
            continue;
        }
        match rows {
            None => canvas.blend_fill(
                clip,
                origin_x,
                origin_y,
                rect.width as i32,
                rect.height as i32,
                color,
                alpha,
            ),
            Some(rows) => {
                for (row, _) in rows.iter().enumerate().filter(|(_, dirty)| **dirty) {
                    canvas.blend_fill(
                        row_clip(row),
                        origin_x,
                        origin_y + row as i32 * ch,
                        rect.width as i32,
                        ch,
                        color,
                        alpha,
                    );
                }
            }
        }
    }
}

fn draw_undercurl(
    canvas: &mut Canvas<'_>,
    clip: Clip,
    x: i32,
    y: i32,
    width: i32,
    stroke: i32,
    color: u32,
) {
    let amplitude = (stroke + 1).max(2) as f32;
    let period = (width as f32).max(4.0);
    for offset in 0..width {
        let phase = offset as f32 / period * std::f32::consts::TAU;
        let wave_y = y + (phase.sin() * amplitude / 2.0).round() as i32;
        canvas.fill(clip, x + offset, wave_y, 1, stroke, color);
    }
}
