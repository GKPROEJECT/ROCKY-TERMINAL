//! Procedural rendering of box-drawing, block, Braille and Powerline glyphs.
//!
//! Fonts rarely make these characters fill the cell exactly once line height
//! or spacing is customised, which leaves gaps in TUI borders. Rocky draws
//! them itself so they always join seamlessly.

/// Coverage bitmap for one cell, row-major, `width * height` bytes.
pub struct CellBitmap {
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
}

pub fn is_procedural(character: char) -> bool {
    matches!(character as u32,
        0x2500..=0x259F | 0x2800..=0x28FF | 0xE0B0..=0xE0B3)
}

/// Arms of each box-drawing character U+2500..=U+257F as Up, Right, Down,
/// Left weights: 0 none, 1 light, 2 heavy, 3 double.
const BOX_ARMS: [&str; 128] = [
    "0101", "0202", "1010", "2020", "0101", "0202", "1010", "2020", // 2500
    "0101", "0202", "1010", "2020", "0110", "0210", "0120", "0220", // 2508
    "0011", "0012", "0021", "0022", "1100", "1200", "2100", "2200", // 2510
    "1001", "1002", "2001", "2002", "1110", "1210", "2110", "1120", // 2518
    "2120", "2210", "1220", "2220", "1011", "1012", "2011", "1021", // 2520
    "2021", "2012", "1022", "2022", "0111", "0112", "0211", "0212", // 2528
    "0121", "0122", "0221", "0222", "1101", "1102", "1201", "1202", // 2530
    "2101", "2102", "2201", "2202", "1111", "1112", "1211", "1212", // 2538
    "2111", "1121", "2121", "2112", "2211", "1122", "1221", "2212", // 2540
    "1222", "2122", "2221", "2222", "0101", "0202", "1010", "2020", // 2548
    "0303", "3030", "0310", "0130", "0330", "0013", "0031", "0033", // 2550
    "1300", "3100", "3300", "1003", "3001", "3003", "1310", "3130", // 2558
    "3330", "1013", "3031", "3033", "0313", "0131", "0333", "1303", // 2560
    "3101", "3303", "1313", "3131", "3333", "0110", "0011", "1001", // 2568
    "1100", "0000", "0000", "0000", "0001", "1000", "0100", "0010", // 2570
    "0002", "2000", "0200", "0020", "0201", "1020", "0102", "2010", // 2578
];

struct Canvas {
    width: usize,
    height: usize,
    coverage: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            coverage: vec![0; width * height],
        }
    }

    fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, value: u8) {
        let left = x0.round().max(0.0) as usize;
        let top = y0.round().max(0.0) as usize;
        let right = (x1.round().max(0.0) as usize).min(self.width);
        let bottom = (y1.round().max(0.0) as usize).min(self.height);
        for y in top..bottom {
            for x in left..right {
                let pixel = &mut self.coverage[y * self.width + x];
                *pixel = (*pixel).max(value);
            }
        }
    }

    /// Plots an anti-aliased shape given a signed distance function.
    fn plot(&mut self, distance: impl Fn(f32, f32) -> f32) {
        for y in 0..self.height {
            for x in 0..self.width {
                let d = distance(x as f32 + 0.5, y as f32 + 0.5);
                let coverage = (0.5 - d).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let pixel = &mut self.coverage[y * self.width + x];
                    *pixel = (*pixel).max((coverage * 255.0).round() as u8);
                }
            }
        }
    }

    fn finish(self) -> CellBitmap {
        CellBitmap {
            width: self.width,
            height: self.height,
            coverage: self.coverage,
        }
    }
}

/// Renders `character` for a cell of `width` x `height` pixels.
pub fn render(character: char, width: u32, height: u32) -> Option<CellBitmap> {
    let (width, height) = (width.max(1) as usize, height.max(1) as usize);
    let code = character as u32;
    let mut canvas = Canvas::new(width, height);
    match code {
        0x2500..=0x257F => draw_box(&mut canvas, code),
        0x2580..=0x259F => draw_block(&mut canvas, code),
        0x2800..=0x28FF => draw_braille(&mut canvas, code - 0x2800),
        0xE0B0..=0xE0B3 => draw_powerline(&mut canvas, code),
        _ => return None,
    }
    Some(canvas.finish())
}

fn line_thickness(width: usize, height: usize) -> (f32, f32) {
    let light = ((width.min(height * 2 / 3) as f32) / 8.0).round().max(1.0);
    (light, (light * 2.0).max(light + 1.0))
}

fn draw_box(canvas: &mut Canvas, code: u32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let (light, heavy) = line_thickness(canvas.width, canvas.height);
    // Centre the light line on a whole pixel so it stays crisp.
    let cx = ((w - light) / 2.0).floor() + light / 2.0;
    let cy = ((h - light) / 2.0).floor() + light / 2.0;
    match code {
        0x2571..=0x2573 => {
            let thickness = light;
            if code != 0x2572 {
                canvas.plot(|x, y| segment_distance(x, y, (w, 0.0), (0.0, h)) - thickness / 2.0);
            }
            if code != 0x2571 {
                canvas.plot(|x, y| segment_distance(x, y, (0.0, 0.0), (w, h)) - thickness / 2.0);
            }
            return;
        }
        0x256D..=0x2570 => {
            draw_arc(canvas, code, (cx, cy), light);
            return;
        }
        _ => {}
    }
    let arms = BOX_ARMS[(code - 0x2500) as usize].as_bytes();
    let dashes = match code {
        0x2504..=0x2507 => 3,
        0x2508..=0x250B => 4,
        0x254C..=0x254F => 2,
        _ => 0,
    };
    let gap = (light + 1.0).max((w.min(h) / 5.0).round());
    let thickness_of = |weight: u8| match weight {
        b'1' => light,
        b'2' => heavy,
        _ => light,
    };
    // Extent of the horizontal/vertical joint so corners close cleanly.
    let vertical_extent = arms[0].max(arms[2]);
    let horizontal_extent = arms[1].max(arms[3]);
    let half_join = |weight: u8| match weight {
        b'3' => gap + light / 2.0,
        b'0' => 0.0,
        other => thickness_of(other) / 2.0,
    };
    let join_x = half_join(vertical_extent);
    let join_y = half_join(horizontal_extent);

    for (index, &weight) in arms.iter().enumerate() {
        if weight == b'0' {
            continue;
        }
        let offsets: &[f32] = if weight == b'3' { &[-1.0, 1.0] } else { &[0.0] };
        let thickness = thickness_of(weight);
        for offset in offsets {
            let shift = offset * gap;
            match index {
                // Up
                0 => draw_dashed(
                    canvas,
                    true,
                    cx + shift,
                    0.0,
                    cy + join_y,
                    thickness,
                    dashes,
                ),
                // Right
                1 => draw_dashed(canvas, false, cy + shift, cx - join_x, w, thickness, dashes),
                // Down
                2 => draw_dashed(canvas, true, cx + shift, cy - join_y, h, thickness, dashes),
                // Left
                _ => draw_dashed(
                    canvas,
                    false,
                    cy + shift,
                    0.0,
                    cx + join_x,
                    thickness,
                    dashes,
                ),
            }
        }
    }
}

fn draw_dashed(
    canvas: &mut Canvas,
    vertical: bool,
    center: f32,
    start: f32,
    end: f32,
    thickness: f32,
    dashes: usize,
) {
    let mut segment = |a: f32, b: f32| {
        if vertical {
            canvas.fill(
                center - thickness / 2.0,
                a,
                center + thickness / 2.0,
                b,
                255,
            );
        } else {
            canvas.fill(
                a,
                center - thickness / 2.0,
                b,
                center + thickness / 2.0,
                255,
            );
        }
    };
    if dashes == 0 {
        segment(start, end);
        return;
    }
    let length = end - start;
    let period = length / dashes as f32;
    for dash in 0..dashes {
        let a = start + dash as f32 * period;
        segment(a, a + period * 0.6);
    }
}

fn draw_arc(canvas: &mut Canvas, code: u32, center: (f32, f32), thickness: f32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let (cx, cy) = center;
    let radius = (w / 2.0).min(h / 2.0).max(1.0);
    // Direction of the two arms: (horizontal sign, vertical sign).
    let (sx, sy) = match code {
        0x256D => (1.0, 1.0),   // ╭ down and right
        0x256E => (-1.0, 1.0),  // ╮ down and left
        0x256F => (-1.0, -1.0), // ╯ up and left
        _ => (1.0, -1.0),       // ╰ up and right
    };
    let arc_center = (cx + sx * radius, cy + sy * radius);
    let half = thickness / 2.0;
    canvas.plot(|x, y| {
        let dx = x - arc_center.0;
        let dy = y - arc_center.1;
        // Only the quarter facing the cell centre.
        if dx * sx > 0.0 || dy * sy > 0.0 {
            return f32::MAX;
        }
        ((dx * dx + dy * dy).sqrt() - radius).abs() - half
    });
    // Straight continuations from the arc to the cell edges.
    if sx > 0.0 {
        canvas.fill(cx + radius, cy - half, w, cy + half, 255);
    } else {
        canvas.fill(0.0, cy - half, cx - radius, cy + half, 255);
    }
    if sy > 0.0 {
        canvas.fill(cx - half, cy + radius, cx + half, h, 255);
    } else {
        canvas.fill(cx - half, 0.0, cx + half, cy - radius, 255);
    }
}

fn segment_distance(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let (apx, apy) = (x - a.0, y - a.1);
    let t = ((apx * abx + apy * aby) / (abx * abx + aby * aby)).clamp(0.0, 1.0);
    let (px, py) = (a.0 + abx * t - x, a.1 + aby * t - y);
    (px * px + py * py).sqrt()
}

fn draw_block(canvas: &mut Canvas, code: u32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let eighth_h = |n: f32| h * n / 8.0;
    let eighth_w = |n: f32| w * n / 8.0;
    match code {
        0x2580 => canvas.fill(0.0, 0.0, w, h / 2.0, 255),
        0x2581..=0x2588 => {
            let n = (code - 0x2580) as f32;
            canvas.fill(0.0, h - eighth_h(n), w, h, 255);
        }
        0x2589..=0x258F => {
            let n = (0x2590 - code) as f32;
            canvas.fill(0.0, 0.0, eighth_w(n), h, 255);
        }
        0x2590 => canvas.fill(w / 2.0, 0.0, w, h, 255),
        0x2591..=0x2593 => {
            let value = [64u8, 128, 191][(code - 0x2591) as usize];
            canvas.fill(0.0, 0.0, w, h, value);
        }
        0x2594 => canvas.fill(0.0, 0.0, w, eighth_h(1.0), 255),
        0x2595 => canvas.fill(w - eighth_w(1.0), 0.0, w, h, 255),
        _ => {
            // Quadrants: bit 0 upper-left, 1 upper-right, 2 lower-left, 3 lower-right.
            let mask = match code {
                0x2596 => 0b0100,
                0x2597 => 0b1000,
                0x2598 => 0b0001,
                0x2599 => 0b1101,
                0x259A => 0b1001,
                0x259B => 0b0111,
                0x259C => 0b1011,
                0x259D => 0b0010,
                0x259E => 0b0110,
                _ => 0b1110,
            };
            let (mx, my) = (w / 2.0, h / 2.0);
            if mask & 1 != 0 {
                canvas.fill(0.0, 0.0, mx, my, 255);
            }
            if mask & 2 != 0 {
                canvas.fill(mx, 0.0, w, my, 255);
            }
            if mask & 4 != 0 {
                canvas.fill(0.0, my, mx, h, 255);
            }
            if mask & 8 != 0 {
                canvas.fill(mx, my, w, h, 255);
            }
        }
    }
}

fn draw_braille(canvas: &mut Canvas, bits: u32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let dot = (w / 4.0).min(h / 8.0).max(1.0);
    let columns = [w / 4.0, w * 3.0 / 4.0];
    let rows = [h / 8.0, h * 3.0 / 8.0, h * 5.0 / 8.0, h * 7.0 / 8.0];
    let dots = [
        (0x01, 0, 0),
        (0x02, 0, 1),
        (0x04, 0, 2),
        (0x08, 1, 0),
        (0x10, 1, 1),
        (0x20, 1, 2),
        (0x40, 0, 3),
        (0x80, 1, 3),
    ];
    for (bit, column, row) in dots {
        if bits & bit != 0 {
            let (x, y) = (columns[column], rows[row]);
            canvas.plot(|px, py| ((px - x).powi(2) + (py - y).powi(2)).sqrt() - dot / 2.0);
        }
    }
}

fn draw_powerline(canvas: &mut Canvas, code: u32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let (light, _) = line_thickness(canvas.width, canvas.height);
    match code {
        0xE0B0 => canvas.plot(|x, y| {
            // Solid triangle pointing right: x <= w * (1 - |2y/h - 1|)
            let edge = w * (1.0 - (2.0 * y / h - 1.0).abs());
            (x - edge) * h / (h * h / 4.0 + w * w).sqrt() * 2.0
        }),
        0xE0B2 => canvas.plot(|x, y| {
            let edge = w * (2.0 * y / h - 1.0).abs();
            (edge - x) * h / (h * h / 4.0 + w * w).sqrt() * 2.0
        }),
        0xE0B1 => canvas.plot(|x, y| {
            segment_distance(x, y, (0.0, 0.0), (w, h / 2.0)).min(segment_distance(
                x,
                y,
                (w, h / 2.0),
                (0.0, h),
            )) - light / 2.0
        }),
        _ => canvas.plot(|x, y| {
            segment_distance(x, y, (w, 0.0), (0.0, h / 2.0)).min(segment_distance(
                x,
                y,
                (0.0, h / 2.0),
                (w, h),
            )) - light / 2.0
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(bitmap: &CellBitmap, x: usize, y: usize) -> u8 {
        bitmap.coverage[y * bitmap.width + x]
    }

    #[test]
    fn horizontal_and_vertical_lines_span_the_whole_cell() {
        let horizontal = render('─', 10, 20).unwrap();
        let row = (0..20).find(|y| at(&horizontal, 0, *y) == 255).unwrap();
        assert!((0..10).all(|x| at(&horizontal, x, row) == 255));
        let vertical = render('│', 10, 20).unwrap();
        let column = (0..10).find(|x| at(&vertical, *x, 0) == 255).unwrap();
        assert!((0..20).all(|y| at(&vertical, column, y) == 255));
    }

    #[test]
    fn corners_join_two_arms_only() {
        let corner = render('┌', 10, 20).unwrap();
        let row = (0..20)
            .find(|y| at(&corner, 9, *y) == 255)
            .expect("right arm reaches the edge");
        let column = (0..10)
            .find(|x| at(&corner, *x, 19) == 255)
            .expect("down arm reaches the bottom");
        assert_eq!(at(&corner, 0, row), 0, "no left arm");
        assert_eq!(at(&corner, column, 0), 0, "no up arm");
    }

    #[test]
    fn blocks_shades_and_quadrants_fill_expected_regions() {
        let lower = render('▄', 8, 16).unwrap();
        assert_eq!(at(&lower, 4, 4), 0);
        assert_eq!(at(&lower, 4, 12), 255);
        let full = render('█', 8, 16).unwrap();
        assert!(full.coverage.iter().all(|value| *value == 255));
        let shade = render('▒', 8, 16).unwrap();
        assert!(shade.coverage.iter().all(|value| *value == 128));
        let quadrant = render('▚', 8, 16).unwrap();
        assert_eq!(at(&quadrant, 1, 1), 255);
        assert_eq!(at(&quadrant, 6, 1), 0);
        assert_eq!(at(&quadrant, 6, 14), 255);
    }

    #[test]
    fn braille_and_powerline_glyphs_are_drawn() {
        let empty = render('\u{2800}', 8, 16).unwrap();
        assert!(empty.coverage.iter().all(|value| *value == 0));
        let all = render('\u{28FF}', 8, 16).unwrap();
        assert!(all.coverage.iter().filter(|value| **value > 0).count() > 8);
        let arrow = render('\u{E0B0}', 8, 16).unwrap();
        assert!(at(&arrow, 0, 8) > 200);
        assert_eq!(at(&arrow, 7, 0), 0);
    }

    #[test]
    fn every_procedural_character_renders_without_panicking() {
        for code in (0x2500..=0x259F)
            .chain(0x2800..=0x28FF)
            .chain(0xE0B0..=0xE0B3)
        {
            let character = char::from_u32(code).unwrap();
            for (width, height) in [(1, 1), (7, 15), (12, 26)] {
                assert!(render(character, width, height).is_some());
            }
        }
    }
}
