//! Frame composition: background, tab bar, panes, dividers and overlays.

use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    num::NonZeroU32,
    time::Instant,
};

use super::{App, Overlay, TAB_ADD_WIDTH};
use crate::{
    renderer::{
        damage,
        draw::{Canvas, Clip, luminance, mix},
        kitty::GraphicsView,
        pane::{PaneStyle, render_pane},
        text::{GlyphStyle, TextRenderer},
    },
    terminal::{screen, session::SessionId, tabs::TabId},
};

/// What a composed frame changed: `None` for the whole window, otherwise
/// the damaged rectangles `(x, y, width, height)`.
type Damage = Option<Vec<(u32, u32, u32, u32)>>;

/// The persistent back buffer and what was drawn into it.
#[derive(Default)]
pub struct RenderState {
    frame: Vec<u32>,
    size: (u32, u32),
    panes: HashMap<SessionId, damage::PaneCache>,
    chrome_key: u64,
    overlay_drawn: bool,
    force_full: bool,
    frames: u64,
    ime_area: Option<(u32, u32)>,
}

impl RenderState {
    /// Forces the next frame to be redrawn completely.
    pub fn invalidate(&mut self) {
        self.force_full = true;
    }

    /// Makes the next frame send the IME cursor area again.
    pub fn resend_ime_area(&mut self) {
        self.ime_area = None;
    }
}

/// `ROCKY_DEBUG_DAMAGE=1` logs how much of each frame was redrawn.
fn debug_damage() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("ROCKY_DEBUG_DAMAGE").is_some_and(|value| value != "0"))
}

pub struct TabHit {
    pub id: TabId,
    pub left: u32,
    pub right: u32,
    close_left: u32,
}

impl TabHit {
    pub fn close_hit(&self, x: f64) -> bool {
        x >= f64::from(self.close_left) && x < f64::from(self.right)
    }
}

pub fn add_button_width(app: &App) -> u32 {
    (f64::from(TAB_ADD_WIDTH) * app.scale_factor()).round() as u32
}

/// Horizontal extent of every tab in the tab bar.
pub fn tab_layout(app: &App, width: u32) -> Vec<TabHit> {
    let count = app.tabs.len() as u32;
    if count == 0 || !app.tab_bar_visible() {
        return Vec::new();
    }
    let available = width.saturating_sub(add_button_width(app));
    let maximum = (260.0 * app.scale_factor()) as u32;
    let tab_width = (available / count).min(maximum).max(1);
    let close = (f64::from(app.tab_bar_height()) * 0.8) as u32;
    app.tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| {
            let left = index as u32 * tab_width;
            let right = left + tab_width;
            TabHit {
                id: tab.id,
                left,
                right,
                close_left: right.saturating_sub(close),
            }
        })
        .collect()
}

/// Draws a line of UI text; returns the x position after the text.
#[allow(clippy::too_many_arguments)] // a drawing primitive: target, font, clip, text, position, style
pub fn draw_text(
    canvas: &mut Canvas<'_>,
    renderer: &TextRenderer,
    clip: Clip,
    text: &str,
    x: i32,
    y: i32,
    color: u32,
    bold: bool,
) -> i32 {
    let (cell_width, _) = renderer.cell_size();
    let mut cursor = x;
    for character in text.chars() {
        if cursor >= clip.right {
            break;
        }
        let glyph = renderer.rasterize(
            character,
            GlyphStyle {
                bold,
                italic: false,
            },
        );
        canvas.glyph(clip, &glyph, cursor, y, color);
        let advance = if unicode_wide(character) { 2 } else { 1 };
        cursor += cell_width as i32 * advance;
    }
    cursor
}

/// Draws input-method composition text over the cursor: highlighted,
/// underlined, with a bar at the composition cursor. It is shifted left when
/// it would overflow the pane.
fn draw_preedit(
    canvas: &mut Canvas<'_>,
    renderer: &TextRenderer,
    config: &crate::config::RockyConfig,
    rect: crate::terminal::panes::PaneRect,
    snapshot: &screen::ScreenSnapshot,
    preedit: &super::Preedit,
) {
    let (cell_width, cell_height) = renderer.cell_size();
    let cells = |text: &str| {
        text.chars()
            .map(|character| if unicode_wide(character) { 2 } else { 1 })
            .sum::<u32>()
    };
    let width = cells(&preedit.text) * cell_width;
    let right = rect.x + rect.width;
    let mut x = rect.x + snapshot.cursor.column as u32 * cell_width;
    if x + width > right {
        x = right.saturating_sub(width).max(rect.x);
    }
    let y = rect.y + snapshot.cursor.row as u32 * cell_height;
    let clip = Clip::new(rect.x, rect.y, rect.width, rect.height, canvas.size());
    let (x, y) = (x as i32, y as i32);
    canvas.fill(
        clip,
        x,
        y,
        width as i32,
        cell_height as i32,
        config.selection_color(),
    );
    draw_text(
        canvas,
        renderer,
        clip,
        &preedit.text,
        x,
        y,
        config.selection_text_color(),
        false,
    );
    let (underline_y, stroke) = renderer.underline();
    canvas.fill(
        clip,
        x,
        y + underline_y,
        width as i32,
        stroke.max(1) as i32,
        config.selection_text_color(),
    );
    if let Some((start, _)) = preedit.cursor
        && let Some(before) = preedit.text.get(..start)
    {
        let bar_x = x + (cells(before) * cell_width) as i32;
        canvas.fill(clip, bar_x, y, 2, cell_height as i32, config.cursor_color());
    }
}

/// Truncates `text` to `columns` cells, adding an ellipsis when shortened.
pub fn fit_text(text: &str, columns: usize) -> String {
    let count = text.chars().count();
    if count <= columns {
        return text.to_owned();
    }
    if columns == 0 {
        return String::new();
    }
    let mut fitted: String = text.chars().take(columns.saturating_sub(1)).collect();
    fitted.push('…');
    fitted
}

/// Double-width characters, measured as the VT engine measures them.
fn unicode_wide(character: char) -> bool {
    unicode_width::UnicodeWidthChar::width(character) == Some(2)
}

impl App {
    pub(super) fn render(&mut self) {
        let Some(mut surface) = self.surface.take() else {
            return;
        };
        self.render_into(&mut surface);
        self.surface = Some(surface);
    }

    fn render_into(
        &mut self,
        surface: &mut softbuffer::Surface<
            std::sync::Arc<winit::window::Window>,
            std::sync::Arc<winit::window::Window>,
        >,
    ) {
        let (width, height) = self.window_size();
        let (Some(nonzero_width), Some(nonzero_height)) =
            (NonZeroU32::new(width), NonZeroU32::new(height))
        else {
            return;
        };
        if self.renderer.is_none() {
            return;
        }
        let mut frame = std::mem::take(&mut self.render_state.frame);
        let resized = self.render_state.size != (width, height)
            || frame.len() != (width as usize * height as usize);
        if resized {
            frame = vec![0; width as usize * height as usize];
        }
        let damage = self.compose(&mut frame, (width, height), resized);
        self.render_state.frame = frame;
        self.render_state.size = (width, height);
        let Some(damage) = damage else {
            return;
        };
        self.render_state.frames += 1;
        if let Err(error) = surface.resize(nonzero_width, nonzero_height) {
            eprintln!("Surface resize error: {error}");
            self.render_state.invalidate();
            return;
        }
        let mut buffer = match surface.buffer_mut() {
            Ok(buffer) => buffer,
            Err(error) => {
                eprintln!("Buffer error: {error}");
                self.render_state.invalidate();
                return;
            }
        };
        let frame = &self.render_state.frame;
        // A buffer that already shows the previous frame only needs the
        // damaged rectangles; any other buffer gets the whole frame.
        let partial = damage.is_some() && buffer.age() == 1;
        match (&damage, partial) {
            (Some(rects), true) => {
                for &(x, y, w, h) in rects {
                    for row in y..y + h {
                        let start = row as usize * width as usize + x as usize;
                        buffer[start..start + w as usize]
                            .copy_from_slice(&frame[start..start + w as usize]);
                    }
                }
            }
            _ => buffer.copy_from_slice(frame),
        }
        if let Some(window) = &self.window {
            window.pre_present_notify();
        }
        let result = match &damage {
            Some(rects) => {
                let rects = rects
                    .iter()
                    .filter_map(|&(x, y, w, h)| {
                        Some(softbuffer::Rect {
                            x,
                            y,
                            width: NonZeroU32::new(w)?,
                            height: NonZeroU32::new(h)?,
                        })
                    })
                    .collect::<Vec<_>>();
                if debug_damage() {
                    let area: u64 = rects
                        .iter()
                        .map(|rect| u64::from(rect.width.get()) * u64::from(rect.height.get()))
                        .sum();
                    eprintln!(
                        "[damage] frame {}: {} rect(s), {:.1}% of the window, buffer age {}",
                        self.render_state.frames,
                        rects.len(),
                        area as f64 * 100.0 / (f64::from(width) * f64::from(height)),
                        buffer.age()
                    );
                }
                buffer.present_with_damage(&rects)
            }
            None => {
                if debug_damage() {
                    eprintln!("[damage] frame {}: full redraw", self.render_state.frames);
                }
                buffer.present()
            }
        };
        if let Err(error) = result {
            eprintln!("Presentation error: {error}");
            self.render_state.invalidate();
        }
    }

    /// Draws what changed into `frame`. Returns `None` when nothing needs
    /// presenting, `Some(None)` for a full-window update and `Some(Some(rects))`
    /// for partial damage.
    fn compose(
        &mut self,
        frame: &mut [u32],
        (width, height): (u32, u32),
        resized: bool,
    ) -> Option<Damage> {
        let chrome_key = self.chrome_key((width, height));
        let overlay_active = !matches!(self.overlay, Overlay::None) || self.toast.is_some();
        let full = resized
            || self.render_state.force_full
            || chrome_key != self.render_state.chrome_key
            || overlay_active
            || self.render_state.overlay_drawn;
        self.render_state.force_full = false;
        self.render_state.chrome_key = chrome_key;
        self.render_state.overlay_drawn = overlay_active;

        let renderer = self.renderer.as_ref()?;
        let config = &self.config;
        let background = config.background();
        if full {
            self.background_renderer.render(
                frame,
                width,
                height,
                background,
                config.foreground(),
                &config.background,
            );
        }
        let background_renderer = &self.background_renderer;
        let mut canvas = Canvas::new(frame, width, height);
        let screen_clip = Clip::screen((width, height));
        let mut damage = Vec::new();
        let mut ime_area = None;
        let mut caches = std::mem::take(&mut self.render_state.panes);
        let mut next_caches = std::collections::HashMap::new();

        // Panes.
        let now = Instant::now();
        let active = self.sessions.active_id();
        let cursor_phase = self.cursor_blink.visible();
        let has_image = background_renderer.has_image();
        let visible = self.visible_panes();
        let multiple = visible.len() > 1;
        let (cell_width, cell_height) = renderer.cell_size();
        for pane in &visible {
            let Some(session) = self.sessions.get(pane.session_id) else {
                continue;
            };
            let terminal = &session.payload.terminal;
            let cell = renderer.cell_size();
            let (snapshot, view, uses_graphics, graphics_generation) = {
                let term = terminal.terminal.lock();
                let snapshot = screen::snapshot(&term);
                let graphics = terminal
                    .graphics
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let view = graphics
                    .has_placements()
                    .then(|| GraphicsView::capture(&graphics, &term, cell, &snapshot.cells));
                let placeholders = graphics.has_virtual_placements()
                    && snapshot.cells.iter().any(|cell| cell.placeholder.is_some());
                let uses_graphics = view.is_some() || placeholders;
                // After the graphics view, which needs logical columns.
                let mut snapshot = snapshot;
                if self.config.typography.bidi
                    && !snapshot
                        .mode
                        .contains(alacritty_terminal::term::TermMode::ALT_SCREEN)
                {
                    crate::terminal::bidi::reorder(&mut snapshot);
                }
                (snapshot, view, uses_graphics, graphics.generation())
            };
            let focused = active == Some(pane.session_id);
            let hovered = self
                .mouse
                .hovered_link
                .as_ref()
                .filter(|link| link.session == pane.session_id);
            let bell = session.payload.bell_until.map_or(0.0, |until| {
                (until.saturating_duration_since(now).as_secs_f32() / 0.15).min(1.0)
            });
            let style = PaneStyle {
                focused,
                window_focused: self.focused,
                cursor_phase_visible: cursor_phase,
                background_has_image: has_image,
                hovered_link: hovered
                    .filter(|link| link.span.is_none())
                    .map(|link| link.uri.as_str()),
                dim: if multiple && !focused {
                    config.behavior.unfocused_dim
                } else {
                    0.0
                },
                bell,
            };

            // What this pane looks like, for damage tracking.
            let cursor_key = {
                let mut state = damage::hasher();
                (
                    focused,
                    self.focused,
                    cursor_phase,
                    snapshot.cursor.column,
                    snapshot.cursor.shape,
                    snapshot.cursor.wide,
                    snapshot
                        .mode
                        .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR),
                )
                    .hash(&mut state);
                state.finish()
            };
            let scrolled = snapshot.display_offset > 0;
            let pane_key = {
                let mut state = damage::hasher();
                (
                    style.dim.to_bits(),
                    style.bell.to_bits(),
                    style.hovered_link,
                    hovered.and_then(|link| link.span),
                    snapshot.display_offset,
                    if scrolled { snapshot.history_size } else { 0 },
                    &session.payload.exited,
                    view.is_some(),
                    if uses_graphics {
                        graphics_generation
                    } else {
                        0
                    },
                )
                    .hash(&mut state);
                damage::palette_hash(&snapshot, &mut state);
                if focused {
                    self.ime_preedit.hash(&mut state);
                }
                state.finish()
            };
            let preedit = self
                .ime_preedit
                .as_ref()
                .filter(|_| focused && snapshot.cursor.visible);
            if focused && snapshot.cursor.visible {
                ime_area = Some((
                    pane.rect.x + snapshot.cursor.column as u32 * cell_width,
                    pane.rect.y + snapshot.cursor.row as u32 * cell_height,
                ));
            }
            let current = damage::PaneCache {
                rect: pane.rect,
                key: pane_key,
                rows: damage::row_hashes(&snapshot, Some(cursor_key)),
            };
            let whole_pane_if_dirty = view.is_some()
                || hovered.is_some_and(|link| link.span.is_some())
                || scrolled
                || session.payload.exited.is_some()
                || preedit.is_some();
            let plan = damage::plan(
                caches.remove(&pane.session_id).as_ref(),
                &current,
                full,
                whole_pane_if_dirty,
            );
            next_caches.insert(pane.session_id, current);
            let rows = match plan {
                damage::Plan::Nothing => continue,
                damage::Plan::Full => {
                    let region = (pane.rect.x, pane.rect.y, pane.rect.width, pane.rect.height);
                    if !full {
                        background_renderer.render_region(
                            canvas.buffer,
                            width,
                            height,
                            background,
                            region,
                        );
                    }
                    damage.push(region);
                    None
                }
                damage::Plan::Rows(rows) => {
                    for band in damage::row_bands(pane.rect, cell_height, &rows) {
                        background_renderer.render_region(
                            canvas.buffer,
                            width,
                            height,
                            background,
                            band,
                        );
                        damage.push(band);
                    }
                    Some(rows)
                }
            };

            let mut graphics_guard = uses_graphics.then(|| {
                terminal
                    .graphics
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            });
            let graphics = graphics_guard
                .as_deref_mut()
                .map(|graphics| (graphics, view.as_ref()));
            render_pane(
                &mut canvas,
                pane.rect,
                &snapshot,
                graphics,
                renderer,
                config,
                &style,
                rows.as_deref(),
            );
            drop(graphics_guard);
            if let Some(preedit) = preedit {
                draw_preedit(&mut canvas, renderer, config, pane.rect, &snapshot, preedit);
            }
            if rows.is_some() {
                // Pane decorations below only exist when the pane is drawn
                // whole (see `whole_pane_if_dirty`).
                continue;
            }

            // Underline a detected URL under the pointer.
            if let Some(link) = hovered
                && let Some((row, start, end)) = link.span
            {
                let (underline_y, stroke) = renderer.underline();
                canvas.fill(
                    Clip::new(
                        pane.rect.x,
                        pane.rect.y,
                        pane.rect.width,
                        pane.rect.height,
                        (width, height),
                    ),
                    pane.rect.x as i32 + start as i32 * cell_width as i32,
                    pane.rect.y as i32 + row as i32 * cell_height as i32 + underline_y,
                    (end - start) as i32 * cell_width as i32,
                    stroke as i32,
                    config.foreground(),
                );
            }
            // Scrollback position indicator.
            if scrolled && snapshot.history_size > 0 {
                let total = (snapshot.history_size + snapshot.lines) as f64;
                let track = f64::from(pane.rect.height);
                let thumb = (track * snapshot.lines as f64 / total).max(12.0);
                let top = (track - thumb)
                    * (1.0 - snapshot.display_offset as f64 / snapshot.history_size as f64);
                let bar_width = (4.0 * self.scale_factor()) as i32;
                let thumb_color = config
                    .colors
                    .scrollbar_thumb
                    .as_deref()
                    .and_then(crate::config::parse_hex_color)
                    .unwrap_or_else(|| mix(background, config.foreground(), 0.45));
                canvas.fill(
                    Clip::new(
                        pane.rect.x,
                        pane.rect.y,
                        pane.rect.width,
                        pane.rect.height,
                        (width, height),
                    ),
                    (pane.rect.x + pane.rect.width) as i32 - bar_width - 1,
                    pane.rect.y as i32 + top as i32,
                    bar_width,
                    thumb as i32,
                    thumb_color,
                );
            }
            // Message for panes whose process has exited.
            if let Some(status) = &session.payload.exited {
                let message = format!(" Process {status} — press Enter to close ");
                let y = (pane.rect.y + pane.rect.height).saturating_sub(cell_height) as i32;
                let clip = Clip::new(
                    pane.rect.x,
                    pane.rect.y,
                    pane.rect.width,
                    pane.rect.height,
                    (width, height),
                );
                canvas.fill(
                    clip,
                    pane.rect.x as i32,
                    y,
                    pane.rect.width as i32,
                    cell_height as i32,
                    config.selection_color(),
                );
                draw_text(
                    &mut canvas,
                    renderer,
                    clip,
                    &message,
                    pane.rect.x as i32,
                    y,
                    config.selection_text_color(),
                    false,
                );
            }
        }
        self.render_state.panes = next_caches;
        drop(caches);
        // Tell the input method where the cursor is, so its candidate window
        // opens next to the text being composed.
        if ime_area != self.render_state.ime_area {
            self.render_state.ime_area = ime_area;
            if let (Some((x, y)), Some(window)) = (ime_area, &self.window) {
                window.set_ime_cursor_area(
                    winit::dpi::PhysicalPosition::new(x, y),
                    winit::dpi::PhysicalSize::new(cell_width, cell_height),
                );
            }
        }

        if !full {
            return (!damage.is_empty()).then_some(Some(damage));
        }

        // Window chrome: dividers, focus accent, tab bar and overlays.
        if let Some(tab) = self.tabs.active()
            && tab.zoomed.is_none()
        {
            let line =
                (self.config.behavior.divider_width as f64 * self.scale_factor()).max(1.0) as i32;
            let divider_color = mix(background, config.foreground(), 0.25);
            for divider in tab.panes.dividers(self.content_rect()) {
                let (x, y, w, h) = if divider.width > divider.height {
                    let y = divider.y as i32 + (divider.height as i32 - line) / 2;
                    (divider.x as i32, y, divider.width as i32, line)
                } else {
                    let x = divider.x as i32 + (divider.width as i32 - line) / 2;
                    (x, divider.y as i32, line, divider.height as i32)
                };
                canvas.fill(screen_clip, x, y, w, h, divider_color);
            }
            if multiple
                && let Some(pane) = visible.iter().find(|pane| Some(pane.session_id) == active)
            {
                canvas.fill(
                    screen_clip,
                    pane.rect.x as i32,
                    pane.rect.y as i32 - 1,
                    pane.rect.width as i32,
                    1,
                    config.cursor_color(),
                );
            }
        }
        self.draw_tab_bar(&mut canvas, renderer);
        self.draw_overlay(&mut canvas, renderer);
        self.draw_toast(&mut canvas, renderer);
        Some(None)
    }

    /// Everything outside the panes' contents that the frame depends on;
    /// a change redraws the whole window.
    fn chrome_key(&self, size: (u32, u32)) -> u64 {
        let mut state = damage::hasher();
        size.hash(&mut state);
        self.scale_factor().to_bits().hash(&mut state);
        self.renderer
            .as_ref()
            .map(|renderer| (renderer.cell_size(), renderer.font_generation()))
            .hash(&mut state);
        self.tabs.active_id().hash(&mut state);
        for tab in self.tabs.iter() {
            (tab.id, &tab.title, tab.zoomed, tab.attention).hash(&mut state);
        }
        for pane in self.visible_panes() {
            (pane.session_id, pane.rect).hash(&mut state);
        }
        self.sessions.active_id().hash(&mut state);
        self.tab_bar_height().hash(&mut state);
        state.finish()
    }
    fn draw_tab_bar(&self, canvas: &mut Canvas<'_>, renderer: &TextRenderer) {
        let bar_height = self.tab_bar_height();
        if bar_height == 0 {
            return;
        }
        let (width, height) = canvas.size();
        let clip = Clip::screen((width, height));
        let config = &self.config;
        let background = config.background();
        let foreground = config.foreground();
        let bar = mix(background, foreground, 0.06);
        let inactive_text = mix(background, foreground, 0.6);
        canvas.fill(clip, 0, 0, width as i32, bar_height as i32, bar);
        let (cell_width, cell_height) = renderer.cell_size();
        let text_y = (bar_height as i32 - cell_height as i32) / 2;
        let active = self.tabs.active_id();
        for hit in tab_layout(self, width) {
            let Some(tab) = self.tabs.get(hit.id) else {
                continue;
            };
            let selected = active == Some(hit.id);
            let tab_clip = Clip::new(
                hit.left,
                0,
                hit.right - hit.left,
                bar_height,
                (width, height),
            );
            if selected {
                canvas.fill(
                    tab_clip,
                    hit.left as i32,
                    0,
                    (hit.right - hit.left) as i32,
                    bar_height as i32,
                    background,
                );
                canvas.fill(
                    tab_clip,
                    hit.left as i32,
                    bar_height as i32 - 2,
                    (hit.right - hit.left) as i32,
                    2,
                    config.cursor_color(),
                );
            }
            canvas.fill(
                tab_clip,
                hit.right as i32 - 1,
                4,
                1,
                bar_height as i32 - 8,
                mix(bar, foreground, 0.15),
            );
            let padding = (cell_width as i32).max(6);
            let available =
                (hit.close_left as i32 - hit.left as i32 - padding * 2).max(0) / cell_width as i32;
            let index = self.tabs.position(hit.id).unwrap_or(0) + 1;
            let zoom = if tab.zoomed.is_some() { " [zoom]" } else { "" };
            let dot = if tab.attention && !selected {
                "● "
            } else {
                ""
            };
            let label = fit_text(
                &format!("{dot}{index}: {}{zoom}", tab.title),
                available as usize,
            );
            let text_clip = Clip::new(
                hit.left,
                0,
                hit.close_left.saturating_sub(hit.left),
                bar_height,
                (width, height),
            );
            draw_text(
                canvas,
                renderer,
                text_clip,
                &label,
                hit.left as i32 + padding,
                text_y,
                if selected { foreground } else { inactive_text },
                selected,
            );
            // Close button.
            let close_center = (hit.close_left + hit.right) as i32 / 2 - cell_width as i32 / 2;
            draw_text(
                canvas,
                renderer,
                tab_clip,
                "×",
                close_center,
                text_y,
                inactive_text,
                false,
            );
        }
        let add_left = width.saturating_sub(add_button_width(self));
        let plus_x = add_left as i32 + (add_button_width(self) as i32 - cell_width as i32) / 2;
        draw_text(
            canvas, renderer, clip, "+", plus_x, text_y, foreground, true,
        );
        canvas.fill(
            clip,
            0,
            bar_height as i32 - 1,
            width as i32,
            1,
            mix(bar, foreground, 0.12),
        );
    }

    /// The status message, centred above the bottom edge.
    fn draw_toast(&self, canvas: &mut Canvas<'_>, renderer: &TextRenderer) {
        let Some(toast) = &self.toast else {
            return;
        };
        let (width, height) = canvas.size();
        let clip = Clip::screen((width, height));
        let config = &self.config;
        let (cell_width, cell_height) = renderer.cell_size();
        let columns = (width / cell_width.max(1)).saturating_sub(6) as usize;
        let text = fit_text(&toast.text, columns);
        let box_width = (text.chars().count() as u32 + 2) * cell_width;
        let box_height = cell_height + cell_height / 2;
        let x = (width.saturating_sub(box_width) / 2) as i32;
        let y = height.saturating_sub(box_height + cell_height) as i32;
        let panel = mix(config.background(), config.foreground(), 0.85);
        canvas.fill(clip, x, y, box_width as i32, box_height as i32, panel);
        draw_text(
            canvas,
            renderer,
            clip,
            &text,
            x + cell_width as i32,
            y + (cell_height / 4) as i32,
            config.background(),
            false,
        );
    }

    fn draw_overlay(&self, canvas: &mut Canvas<'_>, renderer: &TextRenderer) {
        let (width, height) = canvas.size();
        let clip = Clip::screen((width, height));
        let config = &self.config;
        let background = config.background();
        let foreground = config.foreground();
        let (cell_width, cell_height) = renderer.cell_size();
        let panel = mix(background, foreground, 0.12);
        match &self.overlay {
            Overlay::None => {}
            Overlay::Search(state) => {
                let Some(rect) = self.sessions.get(state.session).map(|s| s.payload.rect) else {
                    return;
                };
                let bar_height = cell_height as i32 + 8;
                let y = (rect.y + rect.height) as i32 - bar_height;
                let pane_clip = Clip::new(rect.x, rect.y, rect.width, rect.height, (width, height));
                canvas.fill(
                    pane_clip,
                    rect.x as i32,
                    y,
                    rect.width as i32,
                    bar_height,
                    panel,
                );
                canvas.fill(
                    pane_clip,
                    rect.x as i32,
                    y,
                    rect.width as i32,
                    1,
                    config.cursor_color(),
                );
                let x = draw_text(
                    canvas,
                    renderer,
                    pane_clip,
                    "Search: ",
                    rect.x as i32 + 6,
                    y + 4,
                    inactive(config),
                    true,
                );
                let x = draw_text(
                    canvas,
                    renderer,
                    pane_clip,
                    &state.query,
                    x,
                    y + 4,
                    foreground,
                    false,
                );
                canvas.fill(
                    pane_clip,
                    x,
                    y + 4,
                    2,
                    cell_height as i32,
                    config.cursor_color(),
                );
                let status_columns =
                    (rect.width as i32 - (x - rect.x as i32) - 40) / cell_width as i32;
                let status = fit_text(&state.status, status_columns.max(0) as usize);
                let status_x = (rect.x + rect.width) as i32
                    - 8
                    - status.chars().count() as i32 * cell_width as i32;
                draw_text(
                    canvas,
                    renderer,
                    pane_clip,
                    &status,
                    status_x.max(x + 16),
                    y + 4,
                    inactive(config),
                    false,
                );
            }
            Overlay::Confirm { message, .. } => {
                let columns = (width / cell_width.max(1)).saturating_sub(6) as usize;
                let text = fit_text(message, columns);
                let box_width = (text.chars().count() as u32 + 4) * cell_width;
                let box_height = cell_height * 3;
                let x = (width.saturating_sub(box_width) / 2) as i32;
                let y = (height.saturating_sub(box_height) / 2) as i32;
                canvas.blend_fill(clip, 0, 0, width as i32, height as i32, 0, 96);
                canvas.fill(clip, x, y, box_width as i32, box_height as i32, panel);
                canvas.outline(
                    clip,
                    x,
                    y,
                    box_width as i32,
                    box_height as i32,
                    1,
                    config.cursor_color(),
                );
                draw_text(
                    canvas,
                    renderer,
                    clip,
                    &text,
                    x + 2 * cell_width as i32,
                    y + cell_height as i32,
                    foreground,
                    false,
                );
            }
            Overlay::Preferences(preferences) => {
                preferences.render(canvas, renderer, config);
            }
            Overlay::Menu(menu) => self.draw_menu(canvas, renderer, menu),
            Overlay::Rename { text, fresh, .. } => self.draw_rename(canvas, renderer, text, *fresh),
        }
    }
}

fn inactive(config: &crate::config::RockyConfig) -> u32 {
    let background = config.background();
    let foreground = config.foreground();
    if luminance(background) > 128 {
        mix(foreground, background, 0.35)
    } else {
        mix(foreground, background, 0.3)
    }
}

#[cfg(test)]
mod tests {
    use super::fit_text;

    #[test]
    fn long_titles_are_truncated_with_an_ellipsis() {
        assert_eq!(fit_text("abc", 5), "abc");
        assert_eq!(fit_text("abcdef", 4), "abc…");
        assert_eq!(fit_text("abc", 0), "");
    }

    #[test]
    fn preedit_is_drawn_at_the_cursor_and_kept_inside_the_pane() {
        use super::{Canvas, draw_preedit};
        use crate::{
            config::RockyConfig,
            terminal::{panes::PaneRect, screen},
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
        let (cw, ch) = renderer.cell_size();
        let (columns, lines) = (20usize, 4usize);
        let (width, height) = (columns as u32 * cw, lines as u32 * ch);
        let rect = PaneRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let mut term = Term::new(
            Config::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        let background = config.background();
        let selection = config.selection_color();
        let highlighted = |buffer: &[u32], column: u32, row: u32| {
            // Sample the top-left pixel of a cell: glyphs and the underline
            // do not reach it, so it shows the preedit background.
            buffer[(row * ch * width + column * cw) as usize] == selection
        };

        // At the cursor (row 1, column 3): "かな" covers four cells.
        parser.advance(&mut term, b"\r\nabc");
        let snapshot = screen::snapshot(&term);
        let mut buffer = vec![background; (width * height) as usize];
        let preedit = super::super::Preedit {
            text: "かな".into(),
            cursor: Some((3, 3)),
        };
        draw_preedit(
            &mut Canvas::new(&mut buffer, width, height),
            &renderer,
            &config,
            rect,
            &snapshot,
            &preedit,
        );
        assert!(!highlighted(&buffer, 2, 1));
        // (column 5 starts with the composition cursor bar, checked below).
        assert!(
            [3, 4, 6]
                .into_iter()
                .all(|column| highlighted(&buffer, column, 1))
        );
        assert!(!highlighted(&buffer, 7, 1));
        assert!(!highlighted(&buffer, 3, 0));
        // The composition cursor bar sits after the first character.
        let bar = buffer[(ch * width + 5 * cw + ch / 2 * width) as usize];
        assert_eq!(bar, config.cursor_color());

        // Near the right edge the text is shifted left to stay visible.
        parser.advance(&mut term, b"\x1b[2;19H");
        let snapshot = screen::snapshot(&term);
        let mut buffer = vec![background; (width * height) as usize];
        let preedit = super::super::Preedit {
            text: "abcd".into(),
            cursor: None,
        };
        draw_preedit(
            &mut Canvas::new(&mut buffer, width, height),
            &renderer,
            &config,
            rect,
            &snapshot,
            &preedit,
        );
        assert!((16..20).all(|column| highlighted(&buffer, column, 1)));
        assert!(!highlighted(&buffer, 15, 1));
    }
}
