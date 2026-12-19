//! Pixel primitives shared by every renderer component. Buffers are 0RGB
//! `u32` pixels in row-major order, as softbuffer expects.

use super::text::Glyph;

/// A clipping rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clip {
    pub x: i32,
    pub y: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Clip {
    pub fn new(x: u32, y: u32, width: u32, height: u32, screen: (u32, u32)) -> Self {
        Self {
            x: x.min(screen.0) as i32,
            y: y.min(screen.1) as i32,
            right: x.saturating_add(width).min(screen.0) as i32,
            bottom: y.saturating_add(height).min(screen.1) as i32,
        }
    }

    pub fn screen(screen: (u32, u32)) -> Self {
        Self::new(0, 0, screen.0, screen.1, screen)
    }
}

pub struct Canvas<'a> {
    pub buffer: &'a mut [u32],
    pub width: u32,
    pub height: u32,
}

impl<'a> Canvas<'a> {
    pub fn new(buffer: &'a mut [u32], width: u32, height: u32) -> Self {
        debug_assert!(buffer.len() >= width as usize * height as usize);
        Self {
            buffer,
            width,
            height,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn fill(&mut self, clip: Clip, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let left = x.max(clip.x);
        let top = y.max(clip.y);
        let right = x.saturating_add(width).min(clip.right);
        let bottom = y.saturating_add(height).min(clip.bottom);
        if left >= right || top >= bottom {
            return;
        }
        let stride = self.width as usize;
        for row in top..bottom {
            let start = row as usize * stride;
            self.buffer[start + left as usize..start + right as usize].fill(color);
        }
    }

    /// Blends `color` over the area with `alpha` (0-255).
    #[allow(clippy::too_many_arguments)] // clip, rectangle, colour and opacity
    pub fn blend_fill(
        &mut self,
        clip: Clip,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        color: u32,
        alpha: u8,
    ) {
        if alpha == 255 {
            self.fill(clip, x, y, width, height, color);
            return;
        }
        let left = x.max(clip.x);
        let top = y.max(clip.y);
        let right = x.saturating_add(width).min(clip.right);
        let bottom = y.saturating_add(height).min(clip.bottom);
        if left >= right || top >= bottom || alpha == 0 {
            return;
        }
        let stride = self.width as usize;
        for row in top..bottom {
            let start = row as usize * stride;
            for pixel in &mut self.buffer[start + left as usize..start + right as usize] {
                *pixel = blend(*pixel, color, u32::from(alpha));
            }
        }
    }

    /// Draws a glyph whose cell's top-left corner is at (`x`, `y`).
    pub fn glyph(&mut self, clip: Clip, glyph: &Glyph, x: i32, y: i32, color: u32) {
        if glyph.width == 0 || glyph.height == 0 {
            return;
        }
        let origin_x = x + glyph.left;
        let origin_y = y + glyph.top;
        let left = origin_x.max(clip.x);
        let top = origin_y.max(clip.y);
        let right = (origin_x + glyph.width as i32).min(clip.right);
        let bottom = (origin_y + glyph.height as i32).min(clip.bottom);
        if left >= right || top >= bottom {
            return;
        }
        let stride = self.width as usize;
        if let Some(pixels) = &glyph.color {
            for row in top..bottom {
                let source_row = (row - origin_y) as usize * glyph.width;
                let destination_row = row as usize * stride;
                for column in left..right {
                    let [r, g, b, a] = pixels[source_row + (column - origin_x) as usize];
                    if a == 0 {
                        continue;
                    }
                    let source = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
                    let pixel = &mut self.buffer[destination_row + column as usize];
                    *pixel = if a == 255 {
                        source
                    } else {
                        blend(*pixel, source, u32::from(a))
                    };
                }
            }
            return;
        }
        for row in top..bottom {
            let source_row = (row - origin_y) as usize * glyph.width;
            let destination_row = row as usize * stride;
            for column in left..right {
                let alpha = u32::from(glyph.coverage[source_row + (column - origin_x) as usize]);
                if alpha == 0 {
                    continue;
                }
                let pixel = &mut self.buffer[destination_row + column as usize];
                *pixel = if alpha == 255 {
                    color
                } else {
                    blend(*pixel, color, alpha)
                };
            }
        }
    }

    /// Outline of a rectangle with the given line thickness.
    #[allow(clippy::too_many_arguments)] // clip, rectangle, stroke and colour
    pub fn outline(
        &mut self,
        clip: Clip,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        thickness: i32,
        color: u32,
    ) {
        self.fill(clip, x, y, width, thickness, color);
        self.fill(clip, x, y + height - thickness, width, thickness, color);
        self.fill(clip, x, y, thickness, height, color);
        self.fill(clip, x + width - thickness, y, thickness, height, color);
    }
}

/// Blends `color` over `base` with `alpha` (0-255).
pub fn blend(base: u32, color: u32, alpha: u32) -> u32 {
    let inverse = 255 - alpha;
    let mut result = 0;
    for shift in [16, 8, 0] {
        let top = (color >> shift) & 0xff;
        let bottom = (base >> shift) & 0xff;
        result |= ((top * alpha + bottom * inverse + 127) / 255) << shift;
    }
    result
}

/// Mixes two colors; `amount` 0.0 keeps `a`, 1.0 gives `b`.
pub fn mix(a: u32, b: u32, amount: f32) -> u32 {
    blend(a, b, (amount.clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// Relative luminance in 0..=255, for choosing readable text colors.
pub fn luminance(color: u32) -> u32 {
    let r = (color >> 16) & 0xff;
    let g = (color >> 8) & 0xff;
    let b = color & 0xff;
    (r * 299 + g * 587 + b * 114) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_are_clipped_to_the_clip_rectangle() {
        let mut pixels = vec![0u32; 16];
        let mut canvas = Canvas::new(&mut pixels, 4, 4);
        let clip = Clip::new(1, 1, 2, 2, (4, 4));
        canvas.fill(clip, 0, 0, 4, 4, 0xffffff);
        assert_eq!(pixels.iter().filter(|pixel| **pixel != 0).count(), 4);
        assert_eq!(pixels[5], 0xffffff);
        assert_eq!(pixels[0], 0);
    }

    #[test]
    fn blending_mixes_channels() {
        assert_eq!(blend(0x000000, 0xffffff, 255), 0xffffff);
        assert_eq!(blend(0x000000, 0xffffff, 0), 0x000000);
        assert_eq!(mix(0x000000, 0x0000ff, 0.5), 0x000080);
    }

    #[test]
    fn glyphs_blend_coverage_and_respect_clipping() {
        let glyph = Glyph {
            left: 0,
            top: 0,
            width: 2,
            height: 1,
            coverage: vec![255, 128],
            color: None,
        };
        let mut pixels = vec![0u32; 4];
        let mut canvas = Canvas::new(&mut pixels, 4, 1);
        canvas.glyph(Clip::new(0, 0, 4, 1, (4, 1)), &glyph, 1, 0, 0x00ff00);
        assert_eq!(pixels[1], 0x00ff00);
        assert_eq!(pixels[2], 0x008000);
        assert_eq!(pixels[0], 0);
    }
}
