use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use image::{ImageReader, Limits, Rgba, RgbaImage, imageops::FilterType};

use crate::config::BackgroundConfig;

const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

pub struct BackgroundRenderer {
    image: Option<RgbaImage>,
    /// The file `image` was decoded from and its modification time, so a
    /// configuration change that keeps the same file does not decode again.
    source: Option<(PathBuf, Option<std::time::SystemTime>)>,
    cached: Option<CachedBackground>,
    warned_size_limit: bool,
    /// When the window size last changed, to recognise a resize in progress.
    last_resize: Option<Instant>,
    /// The cached image was scaled quickly during a resize: compose it
    /// properly at this time.
    refine_at: Option<Instant>,
}

/// Size changes closer together than this are one interactive resize.
const RESIZING: Duration = Duration::from_millis(250);
/// How long after the last size change the image is composed properly.
const REFINE_AFTER: Duration = Duration::from_millis(180);

struct CachedBackground {
    width: u32,
    height: u32,
    fit: String,
    base_color: u32,
    foreground: u32,
    readable_text: bool,
    opacity: u32,
    intensity: u32,
    pixels: Vec<u32>,
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// Decodes a background image within Rocky's limits (64 MiB file, 8192 px
/// per side, 16 megapixels). PNG, JPEG and WebP.
pub fn decode(path: &Path) -> Result<RgbaImage> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("could not open background image {}", path.display()))?;
    if !metadata.is_file() {
        bail!("{} is not a file", path.display());
    }
    if metadata.len() > MAX_FILE_BYTES {
        bail!("background image exceeds the 64 MiB input limit");
    }
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("could not open background image {}", path.display()))?
        .with_guessed_format()
        .context("could not detect background image format")?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 4);
    reader.limits(limits);
    let decoded = reader.decode().with_context(|| {
        format!(
            "could not decode background image {} (PNG, JPEG and WebP are supported)",
            path.display()
        )
    })?;
    let (width, height) = (decoded.width(), decoded.height());
    if u64::from(width).saturating_mul(u64::from(height)) > MAX_IMAGE_PIXELS {
        bail!("background image exceeds the 16-megapixel decoded image limit");
    }
    Ok(decoded.to_rgba8())
}

impl BackgroundRenderer {
    pub fn new(config: &BackgroundConfig) -> Result<Self> {
        let mut renderer = Self::empty();
        renderer.update(config)?;
        Ok(renderer)
    }

    /// A renderer without an image (the theme's colour only).
    pub fn empty() -> Self {
        Self {
            image: None,
            source: None,
            cached: None,
            warned_size_limit: false,
            last_resize: None,
            refine_at: None,
        }
    }

    /// Follows a configuration change. The image is decoded again only when
    /// the file (or its modification time) changed; on error the renderer
    /// is left as it was.
    pub fn update(&mut self, config: &BackgroundConfig) -> Result<()> {
        let Some(path) = config.active_image() else {
            self.image = None;
            self.source = None;
            self.cached = None;
            return Ok(());
        };
        let stamp = modified(&path);
        if self
            .source
            .as_ref()
            .is_some_and(|(current, time)| *current == path && *time == stamp)
            && self.image.is_some()
        {
            return Ok(());
        }
        let image = decode(&path)?;
        self.image = Some(image);
        self.source = Some((path, stamp));
        self.cached = None;
        Ok(())
    }

    pub fn has_image(&self) -> bool {
        self.image.is_some()
    }

    /// Draws the background: the theme colour, and the image over it.
    /// `foreground` is the theme's text colour, for `readable_text`.
    #[allow(clippy::too_many_arguments)] // target buffer, size, two colours, settings
    pub fn render(
        &mut self,
        buffer: &mut [u32],
        width: u32,
        height: u32,
        base_color: u32,
        foreground: u32,
        config: &BackgroundConfig,
    ) {
        buffer.fill(base_color);
        let Some(image) = &self.image else {
            return;
        };
        if u64::from(width).saturating_mul(u64::from(height)) > MAX_IMAGE_PIXELS {
            if !self.warned_size_limit {
                eprintln!(
                    "Rocky background image disabled for this window size (16-megapixel render limit)."
                );
                self.warned_size_limit = true;
            }
            return;
        }
        self.warned_size_limit = false;
        let opacity = config.opacity.to_bits();
        let intensity = config.intensity.to_bits();
        let cache_is_current = self.cached.as_ref().is_some_and(|cached| {
            cached.width == width
                && cached.height == height
                && cached.fit == config.fit
                && cached.base_color == base_color
                && cached.foreground == foreground
                && cached.readable_text == config.readable_text
                && cached.opacity == opacity
                && cached.intensity == intensity
        });
        let now = Instant::now();
        let resized = self
            .cached
            .as_ref()
            .is_some_and(|cached| cached.width != width || cached.height != height);
        let resizing = resized && self.last_resize.is_some_and(|at| now - at < RESIZING);
        if resized {
            self.last_resize = Some(now);
        }
        let refine_due = self.refine_at.is_some_and(|at| now >= at);
        if !cache_is_current || refine_due {
            // While the window is being resized, compose quickly (nearest
            // pixel, half resolution) and properly once it stops.
            self.refine_at = resizing.then(|| now + REFINE_AFTER);
            let pixels = compose_with(
                image,
                (width, height),
                (base_color, foreground),
                config,
                resizing,
            );
            self.cached = Some(CachedBackground {
                width,
                height,
                fit: config.fit.clone(),
                base_color,
                foreground,
                readable_text: config.readable_text,
                opacity,
                intensity,
                pixels,
            });
        }
        let Some(cached) = &self.cached else {
            return;
        };
        buffer.copy_from_slice(&cached.pixels);
    }

    /// When the next full redraw should happen to replace a quickly
    /// scaled image (see `render`).
    pub fn refine_deadline(&self) -> Option<Instant> {
        self.refine_at
    }

    /// Restores the background of one rectangle of a full-window buffer,
    /// using what the last `render` call produced (a full render always
    /// follows configuration changes, so the cache matches).
    pub fn render_region(
        &self,
        buffer: &mut [u32],
        width: u32,
        height: u32,
        base_color: u32,
        region: (u32, u32, u32, u32),
    ) {
        let (x, y, region_width, region_height) = region;
        let right = (x + region_width).min(width) as usize;
        let bottom = (y + region_height).min(height);
        if x as usize >= right || y >= bottom {
            return;
        }
        let cached = self.cached.as_ref().filter(|cached| {
            self.image.is_some()
                && cached.width == width
                && cached.height == height
                && cached.base_color == base_color
        });
        let stride = width as usize;
        for row in y..bottom {
            let start = row as usize * stride;
            let line = &mut buffer[start + x as usize..start + right];
            match cached {
                Some(cached) => {
                    line.copy_from_slice(&cached.pixels[start + x as usize..start + right])
                }
                None => line.fill(base_color),
            }
        }
    }
}

/// The image fitted to `width` x `height` and composed over the theme
/// colour, as the terminal shows it (also used by the preferences preview).
pub fn compose(
    image: &RgbaImage,
    width: u32,
    height: u32,
    base_color: u32,
    foreground: u32,
    config: &BackgroundConfig,
) -> Vec<u32> {
    compose_with(
        image,
        (width, height),
        (base_color, foreground),
        config,
        false,
    )
}

fn compose_with(
    image: &RgbaImage,
    (width, height): (u32, u32),
    (base_color, foreground): (u32, u32),
    config: &BackgroundConfig,
    quick: bool,
) -> Vec<u32> {
    if !quick {
        let sampled = fit_image_with(image, width, height, &config.fit, FilterType::Triangle);
        return compose_pixels(&sampled, base_color, foreground, config);
    }
    if !matches!(config.fit.as_str(), "cover" | "contain" | "stretch") || width < 2 || height < 2 {
        let sampled = fit_image_with(image, width, height, &config.fit, FilterType::Nearest);
        return compose_pixels(&sampled, base_color, foreground, config);
    }
    // During a resize: compose a quarter of the pixels and double them.
    let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
    let sampled = fit_nearest(image, half_width, half_height, &config.fit);
    let half = compose_pixels(&sampled, base_color, foreground, config);
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let row = (y / 2 * half_width) as usize;
        pixels.extend((0..width).map(|x| half[row + (x / 2) as usize]));
    }
    pixels
}

/// The opacity, brightness and readability passes over fitted pixels.
fn compose_pixels(
    sampled: &[[u8; 4]],
    base_color: u32,
    foreground: u32,
    config: &BackgroundConfig,
) -> Vec<u32> {
    let guard = config
        .readable_text
        .then(|| ContrastGuard::new(base_color, foreground));
    sampled
        .iter()
        .map(|pixel| {
            let color = composite(pixel, base_color, config.opacity, config.intensity);
            match &guard {
                Some(guard) => guard.apply(color),
                None => color,
            }
        })
        .collect()
}

/// Contrast ratio Rocky keeps between the theme's text colour and the
/// background behind it (WCAG 2 level AA for normal text).
pub const MIN_CONTRAST: f32 = 4.5;

/// Keeps text readable over an image: a pixel that leaves less than
/// `MIN_CONTRAST` against the text colour (or the contrast of the theme
/// itself, if that is lower) is moved towards the theme's background
/// colour just enough to reach it. The move is made in linear light, where
/// luminance is linear, so the amount is solved exactly instead of searched
/// for. Works the same for light and dark themes, because it only depends
/// on the two theme colours.
pub struct ContrastGuard {
    base: [f32; 3],
    base_luminance: f32,
    #[cfg(test)]
    foreground_luminance: f32,
    /// Pixels must stay at or below (dark theme) or at or above (light
    /// theme) this luminance.
    limit: f32,
    dark_theme: bool,
    linear: [f32; 256],
    /// Linear value (in 1/4096 steps) back to sRGB.
    to_srgb: Vec<u8>,
}

const LINEAR_STEPS: usize = 4096;

impl ContrastGuard {
    pub fn new(base: u32, foreground: u32) -> Self {
        let linear: [f32; 256] = std::array::from_fn(|value| {
            let channel = value as f32 / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        let to_srgb = (0..=LINEAR_STEPS)
            .map(|step| {
                let value = step as f32 / LINEAR_STEPS as f32;
                let encoded = if value <= 0.003_130_8 {
                    value * 12.92
                } else {
                    1.055 * value.powf(1.0 / 2.4) - 0.055
                };
                (encoded * 255.0).round().clamp(0.0, 255.0) as u8
            })
            .collect();
        let channels =
            |color: u32| [16, 8, 0].map(|shift: u32| linear[((color >> shift) & 0xff) as usize]);
        let luminance = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let base_channels = channels(base);
        let base_luminance = luminance(base_channels);
        let foreground_luminance = luminance(channels(foreground));
        let dark_theme = base_luminance <= foreground_luminance;
        let theme_contrast = (base_luminance.max(foreground_luminance) + 0.05)
            / (base_luminance.min(foreground_luminance) + 0.05);
        // A little above the target, so rounding back to 8-bit colours
        // never lands just below it.
        let target = MIN_CONTRAST.min(theme_contrast) * 1.01;
        let limit = if dark_theme {
            ((foreground_luminance + 0.05) / target - 0.05).max(base_luminance)
        } else {
            (target * (foreground_luminance + 0.05) - 0.05).min(base_luminance)
        };
        Self {
            base: base_channels,
            base_luminance,
            #[cfg(test)]
            foreground_luminance,
            limit,
            dark_theme,
            linear,
            to_srgb,
        }
    }

    fn channels(&self, color: u32) -> [f32; 3] {
        [16, 8, 0].map(|shift: u32| self.linear[((color >> shift) & 0xff) as usize])
    }

    fn luminance(channels: [f32; 3]) -> f32 {
        0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2]
    }

    /// WCAG contrast ratio between `color` and the text colour.
    #[cfg(test)]
    pub fn contrast(&self, color: u32) -> f32 {
        let luminance = Self::luminance(self.channels(color));
        (luminance.max(self.foreground_luminance) + 0.05)
            / (luminance.min(self.foreground_luminance) + 0.05)
    }

    pub fn apply(&self, color: u32) -> u32 {
        let channels = self.channels(color);
        let luminance = Self::luminance(channels);
        let excess = if self.dark_theme {
            luminance - self.limit
        } else {
            self.limit - luminance
        };
        if excess <= 0.0 {
            return color;
        }
        // Fraction of the way to the theme background that brings the
        // luminance exactly to the limit.
        let amount = (excess / (luminance - self.base_luminance).abs().max(f32::EPSILON)).min(1.0);
        let mut mixed = 0u32;
        for (index, shift) in [16u32, 8, 0].into_iter().enumerate() {
            let value = channels[index] + (self.base[index] - channels[index]) * amount;
            let step = (value.clamp(0.0, 1.0) * LINEAR_STEPS as f32).round() as usize;
            mixed |= u32::from(self.to_srgb[step]) << shift;
        }
        mixed
    }
}

fn composite(source: &[u8; 4], base: u32, opacity: f32, intensity: f32) -> u32 {
    let alpha = f32::from(source[3]) / 255.0 * opacity;
    let mut color = 0u32;
    for (shift, channel) in [(16, source[0]), (8, source[1]), (0, source[2])] {
        let source_channel = f32::from(channel) * intensity;
        let base_channel = ((base >> shift) & 0xff) as f32;
        let output = (source_channel * alpha + base_channel * (1.0 - alpha))
            .round()
            .clamp(0.0, 255.0) as u32;
        color |= output << shift;
    }
    color
}

/// Cover, contain or stretch by picking the nearest source pixel: used
/// while the window is being resized, many times faster than filtering.
fn fit_nearest(image: &RgbaImage, width: u32, height: u32, fit: &str) -> Vec<[u8; 4]> {
    let (source_width, source_height) = (image.width(), image.height());
    if source_width == 0 || source_height == 0 || width == 0 || height == 0 {
        return Vec::new();
    }
    let horizontal = width as f32 / source_width as f32;
    let vertical = height as f32 / source_height as f32;
    // Source pixels per target pixel, and where the image starts.
    let (scale_x, scale_y) = match fit {
        "stretch" => (1.0 / horizontal, 1.0 / vertical),
        "cover" => {
            let scale = 1.0 / horizontal.max(vertical);
            (scale, scale)
        }
        _ => {
            let scale = 1.0 / horizontal.min(vertical);
            (scale, scale)
        }
    };
    let offset_x = (source_width as f32 - width as f32 * scale_x) / 2.0;
    let offset_y = (source_height as f32 - height as f32 * scale_y) / 2.0;
    let columns: Vec<Option<u32>> = (0..width)
        .map(|x| {
            let source = offset_x + (x as f32 + 0.5) * scale_x;
            (source >= 0.0 && source < source_width as f32).then_some(source as u32)
        })
        .collect();
    let raw = image.as_raw();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let source = offset_y + (y as f32 + 0.5) * scale_y;
        if source < 0.0 || source >= source_height as f32 {
            pixels.extend(std::iter::repeat_n([0, 0, 0, 0], width as usize));
            continue;
        }
        let row = source as usize * source_width as usize * 4;
        pixels.extend(columns.iter().map(|column| match column {
            Some(column) => {
                let start = row + *column as usize * 4;
                [raw[start], raw[start + 1], raw[start + 2], raw[start + 3]]
            }
            None => [0, 0, 0, 0],
        }));
    }
    pixels
}

#[cfg(test)]
fn fit_image(image: &RgbaImage, width: u32, height: u32, fit: &str) -> Vec<[u8; 4]> {
    fit_image_with(image, width, height, fit, FilterType::Triangle)
}

fn fit_image_with(
    image: &RgbaImage,
    width: u32,
    height: u32,
    fit: &str,
    filter: FilterType,
) -> Vec<[u8; 4]> {
    let mut canvas = RgbaImage::from_pixel(width, height, Rgba([0, 0, 0, 0]));
    let source_width = image.width();
    let source_height = image.height();
    if source_width == 0 || source_height == 0 || width == 0 || height == 0 {
        return Vec::new();
    }
    match fit {
        "stretch" => {
            canvas = image::imageops::resize(image, width, height, filter);
        }
        "contain" | "cover" => {
            let horizontal = width as f32 / source_width as f32;
            let vertical = height as f32 / source_height as f32;
            if fit == "cover" {
                let target_ratio = width as f32 / height as f32;
                let source_ratio = source_width as f32 / source_height as f32;
                let cropped = if source_ratio > target_ratio {
                    let cropped_width = (source_height as f32 * target_ratio)
                        .round()
                        .clamp(1.0, source_width as f32)
                        as u32;
                    image::imageops::crop_imm(
                        image,
                        source_width.saturating_sub(cropped_width) / 2,
                        0,
                        cropped_width,
                        source_height,
                    )
                    .to_image()
                } else {
                    let cropped_height = (source_width as f32 / target_ratio)
                        .round()
                        .clamp(1.0, source_height as f32)
                        as u32;
                    image::imageops::crop_imm(
                        image,
                        0,
                        source_height.saturating_sub(cropped_height) / 2,
                        source_width,
                        cropped_height,
                    )
                    .to_image()
                };
                canvas = image::imageops::resize(&cropped, width, height, filter);
            } else {
                let scale = horizontal.min(vertical);
                let scaled_width = (source_width as f32 * scale).ceil().max(1.0) as u32;
                let scaled_height = (source_height as f32 * scale).ceil().max(1.0) as u32;
                let scaled = image::imageops::resize(image, scaled_width, scaled_height, filter);
                let copy_width = width.min(scaled_width);
                let copy_height = height.min(scaled_height);
                let target_x = width.saturating_sub(scaled_width) / 2;
                let target_y = height.saturating_sub(scaled_height) / 2;
                for y in 0..copy_height {
                    for x in 0..copy_width {
                        canvas.put_pixel(target_x + x, target_y + y, *scaled.get_pixel(x, y));
                    }
                }
            }
        }
        "center" => {
            let source_x = source_width.saturating_sub(width) / 2;
            let source_y = source_height.saturating_sub(height) / 2;
            let target_x = width.saturating_sub(source_width) / 2;
            let target_y = height.saturating_sub(source_height) / 2;
            let copy_width = width.min(source_width);
            let copy_height = height.min(source_height);
            for y in 0..copy_height {
                for x in 0..copy_width {
                    canvas.put_pixel(
                        target_x + x,
                        target_y + y,
                        *image.get_pixel(source_x + x, source_y + y),
                    );
                }
            }
        }
        "tile" => {
            for y in (0..height).step_by(source_height as usize) {
                for x in (0..width).step_by(source_width as usize) {
                    for tile_y in 0..source_height.min(height - y) {
                        for tile_x in 0..source_width.min(width - x) {
                            canvas.put_pixel(
                                x + tile_x,
                                y + tile_y,
                                *image.get_pixel(tile_x, tile_y),
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }
    canvas.pixels().map(|pixel| pixel.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    #[test]
    fn image_fit_modes_produce_a_window_sized_cached_image() {
        let source = RgbaImage::from_pixel(2, 1, Rgba([255, 0, 0, 255]));
        for fit in crate::config::background::FIT_MODES {
            assert_eq!(fit_image(&source, 4, 3, fit).len(), 12);
        }
        let contained = fit_image(&source, 2, 3, "contain");
        assert_eq!(contained[0][3], 0);
        assert_eq!(contained[2][3], 255);
        // Stretch fills the whole area, ignoring the aspect ratio.
        let stretched = fit_image(&source, 2, 3, "stretch");
        assert!(stretched.iter().all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn png_jpeg_and_webp_backgrounds_decode_once_and_render() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("rocky-background-{}-{unique}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        for (extension, format) in [
            ("png", image::ImageFormat::Png),
            ("jpg", image::ImageFormat::Jpeg),
            ("webp", image::ImageFormat::WebP),
        ] {
            let path = directory.join(format!("background.{extension}"));
            let source = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                2,
                2,
                Rgba([255, 0, 0, 255]),
            ));
            let mut encoded = std::io::Cursor::new(Vec::new());
            source.write_to(&mut encoded, format).unwrap();
            fs::write(&path, encoded.into_inner()).unwrap();

            let config = BackgroundConfig {
                image: Some(path.to_string_lossy().into_owned()),
                ..BackgroundConfig::default()
            };
            let mut renderer = BackgroundRenderer::new(&config).unwrap();
            assert!(renderer.has_image());
            let mut pixels = [0; 4];
            renderer.render(&mut pixels, 2, 2, 0x00000000, 0x00ffffff, &config);
            assert!(pixels.iter().any(|pixel| *pixel & 0x00ff0000 != 0));
            assert!(renderer.cached.is_some());
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn image_opacity_and_intensity_blend_against_the_theme_background() {
        let mut renderer = BackgroundRenderer {
            image: Some(RgbaImage::from_pixel(1, 1, Rgba([255, 0, 0, 255]))),
            ..BackgroundRenderer::empty()
        };
        let config = BackgroundConfig {
            opacity: 0.5,
            readable_text: false,
            ..BackgroundConfig::default()
        };
        let mut buffer = [0];
        renderer.render(&mut buffer, 1, 1, 0x000000ff, 0x00ffffff, &config);
        assert_eq!(buffer[0], 0x00800080);

        let dark_config = BackgroundConfig {
            opacity: 1.0,
            intensity: 0.0,
            readable_text: false,
            ..BackgroundConfig::default()
        };
        renderer.render(&mut buffer, 1, 1, 0x000000ff, 0x00ffffff, &dark_config);
        assert_eq!(buffer[0], 0x00000000);
    }

    #[test]
    fn cached_background_is_rebuilt_when_composition_settings_change() {
        let mut renderer = BackgroundRenderer {
            image: Some(RgbaImage::from_pixel(1, 1, Rgba([255, 0, 0, 255]))),
            ..BackgroundRenderer::empty()
        };
        let config = BackgroundConfig {
            opacity: 0.5,
            readable_text: false,
            ..BackgroundConfig::default()
        };
        let mut buffer = [0];
        renderer.render(&mut buffer, 1, 1, 0x00000000, 0x00ffffff, &config);
        assert_eq!(buffer[0], 0x00800000);

        renderer.render(&mut buffer, 1, 1, 0x000000ff, 0x00ffffff, &config);
        assert_eq!(buffer[0], 0x00800080);
        assert_eq!(renderer.cached.as_ref().unwrap().base_color, 0x000000ff);
    }

    #[test]
    fn invalid_image_is_reported_instead_of_silently_substituted() {
        let config = BackgroundConfig {
            image: Some("/path/that/does/not/exist/rocky.png".to_owned()),
            ..BackgroundConfig::default()
        };
        assert!(BackgroundRenderer::new(&config).is_err());
    }

    #[test]
    fn readable_text_keeps_aa_contrast_on_dark_and_light_themes() {
        // A busy image: every grey level and saturated colours.
        let mut source = RgbaImage::new(64, 4);
        for (x, y, pixel) in source.enumerate_pixels_mut() {
            let level = (x * 4) as u8;
            *pixel = match y {
                0 => Rgba([level, level, level, 255]),
                1 => Rgba([level, 255 - level, 0, 255]),
                2 => Rgba([255, level, 255, 255]),
                _ => Rgba([0, level, 255 - level, 255]),
            };
        }
        // (background, text) of a dark theme, a light theme and themes
        // whose own contrast is below AA.
        for (base, text) in [
            (0x00151a22, 0x00d8dee9),
            (0x00f5f6f8, 0x002e3440),
            (0x00fdf6e3, 0x00657b83),
            (0x00282a36, 0x00f8f8f2),
        ] {
            let mut renderer = BackgroundRenderer {
                image: Some(source.clone()),
                ..BackgroundRenderer::empty()
            };
            let config = BackgroundConfig::default();
            let mut buffer = vec![0; 64 * 4];
            renderer.render(&mut buffer, 64, 4, base, text, &config);
            let guard = ContrastGuard::new(base, text);
            let required = MIN_CONTRAST.min(guard.contrast(base)) - 0.05;
            for pixel in &buffer {
                assert!(
                    guard.contrast(*pixel) >= required,
                    "{pixel:06x} over theme {base:06x}/{text:06x}"
                );
            }
            // Pixels that already contrast enough, on the theme
            // background's side of the text colour, are untouched (pixels
            // on the other side are toned down too: they would invert the
            // text's polarity).
            let off = BackgroundConfig {
                readable_text: false,
                ..BackgroundConfig::default()
            };
            let luminance = |color: u32| ContrastGuard::luminance(guard.channels(color));
            let dark_theme = luminance(base) < luminance(text);
            let fine = |color: u32| {
                guard.contrast(color) >= MIN_CONTRAST * 1.02
                    && (luminance(color) < luminance(text)) == dark_theme
            };
            let mut raw = vec![0; 64 * 4];
            renderer.render(&mut raw, 64, 4, base, text, &off);
            let untouched = raw
                .iter()
                .zip(&buffer)
                .filter(|(raw, guarded)| fine(**raw) && raw == guarded)
                .count();
            let fine = raw.iter().filter(|raw| fine(**raw)).count();
            assert_eq!(untouched, fine);
        }
    }

    #[test]
    fn changing_settings_keeps_the_decoded_image_and_turning_it_off_clears_it() {
        let directory =
            std::env::temp_dir().join(format!("rocky-background-update-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("one.png");
        RgbaImage::from_pixel(3, 3, Rgba([0, 0, 255, 255]))
            .save(&path)
            .unwrap();
        let mut config = BackgroundConfig {
            image: Some(path.to_string_lossy().into_owned()),
            ..BackgroundConfig::default()
        };
        let mut renderer = BackgroundRenderer::new(&config).unwrap();
        let first = renderer.image.as_ref().unwrap().as_ptr();
        config.opacity = 0.3;
        config.fit = "stretch".to_owned();
        renderer.update(&config).unwrap();
        assert_eq!(
            renderer.image.as_ref().unwrap().as_ptr(),
            first,
            "not decoded again"
        );
        config.enabled = false;
        renderer.update(&config).unwrap();
        assert!(!renderer.has_image());
        config.enabled = true;
        renderer.update(&config).unwrap();
        assert!(renderer.has_image());
        // A broken file leaves the current image in place.
        config.image = Some(directory.join("missing.png").to_string_lossy().into_owned());
        assert!(renderer.update(&config).is_err());
        assert!(renderer.has_image());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn quick_resize_scaling_matches_the_filtered_layout() {
        let mut source = RgbaImage::from_pixel(40, 20, Rgba([200, 0, 0, 255]));
        for x in 20..40 {
            for y in 0..20 {
                source.put_pixel(x, y, Rgba([0, 0, 200, 255]));
            }
        }
        for fit in ["cover", "contain", "stretch"] {
            for (width, height) in [(30, 30), (80, 20), (17, 41)] {
                let quick = fit_nearest(&source, width, height, fit);
                let filtered = fit_image(&source, width, height, fit);
                assert_eq!(quick.len(), filtered.len());
                // Same pixels covered, and the same colour away from the
                // red/blue edge and the letterbox borders.
                let differing = quick
                    .iter()
                    .zip(&filtered)
                    .filter(|(a, b)| (a[3] > 127) != (b[3] > 127) || a[0].abs_diff(b[0]) > 128)
                    .count();
                assert!(
                    differing <= (width.max(height) * 2) as usize,
                    "{fit} {width}x{height}: {differing} pixels differ"
                );
            }
        }
    }
}
