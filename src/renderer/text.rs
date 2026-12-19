//! Glyph rasterisation with styled faces, font fallback and procedural
//! box-drawing characters.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
};

use anyhow::{Context, Result};
use fontdue::Font;

use super::{
    boxdraw,
    fonts::{self, FaceStyle},
};
use crate::config::TypographyConfig;

const MAX_FALLBACK_FONTS: usize = 24;
const GLYPH_CACHE_LIMIT: usize = 8192;
const MAX_COLOR_FONTS: usize = 2;

/// A rasterised glyph positioned relative to the top-left corner of its cell.
pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
    /// Straight-alpha RGBA pixels of a colour glyph (emoji); when present the
    /// text colour and `coverage` are ignored.
    pub color: Option<Vec<[u8; 4]>>,
}

impl Glyph {
    fn empty() -> Self {
        Self {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            coverage: Vec::new(),
            color: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct GlyphStyle {
    pub bold: bool,
    pub italic: bool,
}

/// Fonts loaded in the background, shared with the fallback worker.
#[derive(Default)]
struct FallbackShared {
    fonts: Vec<(PathBuf, Arc<Font>)>,
    /// Bitmap colour fonts (CBDT/sbix, e.g. Noto Color Emoji) as raw data.
    color_fonts: Vec<(PathBuf, Arc<Vec<u8>>)>,
    /// Characters no installed font covers.
    missing: HashSet<char>,
    /// Bumped whenever a font is added, so caches can be invalidated.
    generation: u64,
}

pub type Notify = Arc<dyn Fn() + Send + Sync>;

pub struct TextRenderer {
    regular: Font,
    bold: Option<Font>,
    italic: Option<Font>,
    bold_italic: Option<Font>,
    configured_fallbacks: Vec<Font>,
    /// Files of the four faces (regular, bold, italic, bold italic) and of
    /// `configured_fallbacks`, to read their data for shaping.
    face_paths: [Option<PathBuf>; 4],
    fallback_paths: Vec<PathBuf>,
    /// Shaping of complex scripts (always on; see `shape_complex`).
    complex: RefCell<ComplexShaping>,
    shared: Arc<Mutex<FallbackShared>>,
    requests: Option<Sender<FallbackRequest>>,
    /// Ligature shaping, when enabled.
    shaping: Option<Shaping>,
    /// A colour font was requested for emoji sequences.
    color_requested: std::cell::Cell<bool>,
    /// Glyphs of multi-character emoji sequences (`None`: no colour font
    /// has one), keyed by the sequence and its width in cells.
    cluster_cache: RefCell<HashMap<(String, u32), CachedGlyph>>,
    requested: RefCell<HashSet<char>>,
    seen_generation: RefCell<u64>,
    font_size: f32,
    cell_width: u32,
    cell_height: u32,
    baseline: i32,
    underline_position: i32,
    stroke: u32,
    antialiasing: bool,
    builtin_box_drawing: bool,
    glyph_cache: RefCell<HashMap<(char, GlyphStyle), Rc<Glyph>>>,
    regular_path: PathBuf,
}

impl TextRenderer {
    pub fn new(
        font_path: &str,
        font_size: f32,
        typography: &TypographyConfig,
        scale_factor: f64,
        notify: Option<Notify>,
    ) -> Result<Self> {
        let regular_path = fonts::resolve(font_path, FaceStyle::Regular)
            .with_context(|| format!("font {font_path:?} was not found"))?;
        let regular = fonts::load_font(&regular_path)?;
        if regular.lookup_glyph_index('M') == 0 {
            anyhow::bail!("{} has no Latin glyphs", regular_path.display());
        }
        let metrics = regular.metrics('M', font_size);
        let line_metrics = regular.horizontal_line_metrics(font_size);
        let spacing_scale = scale_factor as f32;
        let cell_width = (metrics.advance_width + typography.horizontal_spacing * spacing_scale)
            .ceil()
            .max(1.0) as u32;
        let natural_height = line_metrics
            .map(|metrics| metrics.new_line_size)
            .unwrap_or(font_size * 1.3);
        let cell_height = (typography
            .line_height
            .map(|height| height * spacing_scale)
            .unwrap_or(natural_height)
            + typography.vertical_spacing * spacing_scale)
            .ceil()
            .max(1.0) as u32;
        let (ascent, descent) = line_metrics
            .map(|metrics| (metrics.ascent, metrics.descent))
            .unwrap_or((font_size * 0.8, -font_size * 0.2));
        let glyph_height = (ascent - descent).ceil() as i32;
        let baseline = match typography.alignment.as_str() {
            "top" => ascent.ceil() as i32,
            "bottom" => cell_height as i32 + descent.floor() as i32,
            _ => (cell_height as i32 - glyph_height).div_euclid(2) + ascent.ceil() as i32,
        };
        let stroke = ((font_size / 14.0).round() as u32).max(1);
        let underline_position =
            (baseline + (-descent / 2.0).round() as i32).min(cell_height as i32 - stroke as i32);

        let mut face_paths: [Option<PathBuf>; 4] = [Some(regular_path.clone()), None, None, None];
        let mut load_face = |configured: Option<&String>, style: FaceStyle| -> Option<Font> {
            let path = match configured {
                Some(spec) => {
                    fonts::resolve(spec, FaceStyle::Regular).or_else(|| fonts::resolve(spec, style))
                }
                None if fonts::is_path(font_path) => fonts::styled_sibling(&regular_path, style),
                None => fonts::resolve(font_path, style).filter(|path| *path != regular_path),
            }?;
            match fonts::load_font(&path) {
                Ok(font) => {
                    let slot = match style {
                        FaceStyle::Bold => 1,
                        FaceStyle::Italic => 2,
                        _ => 3,
                    };
                    face_paths[slot] = Some(path);
                    Some(font)
                }
                Err(error) => {
                    eprintln!("Could not load {style:?} font face: {error:#}");
                    None
                }
            }
        };
        let bold = load_face(typography.bold_font.as_ref(), FaceStyle::Bold);
        let italic = load_face(typography.italic_font.as_ref(), FaceStyle::Italic);
        let bold_italic = load_face(typography.bold_italic_font.as_ref(), FaceStyle::BoldItalic);
        let (configured_fallbacks, fallback_paths): (Vec<Font>, Vec<PathBuf>) = typography
            .fallback_fonts
            .iter()
            .filter_map(|spec| {
                let path = fonts::resolve(spec, FaceStyle::Regular)?;
                fonts::load_font(&path)
                    .map_err(|error| eprintln!("Could not load fallback font {spec:?}: {error:#}"))
                    .ok()
                    .map(|font| (font, path))
            })
            .unzip();

        // Font data for shaping, read only when ligatures are enabled.
        let shaping = typography.ligatures.then(|| Shaping {
            faces: face_paths.clone().map(|path| {
                path.and_then(|path| std::fs::read(path).ok())
                    .filter(|data| rustybuzz::Face::from_slice(data, 0).is_some())
                    .map(Arc::new)
            }),
            runs: RefCell::new(HashMap::new()),
            glyphs: RefCell::new(HashMap::new()),
        });

        let shared = Arc::new(Mutex::new(FallbackShared::default()));
        let requests = typography
            .automatic_fallback
            .then(|| spawn_fallback_worker(shared.clone(), notify))
            .flatten();

        Ok(Self {
            regular,
            bold,
            italic,
            bold_italic,
            configured_fallbacks,
            face_paths,
            fallback_paths,
            complex: RefCell::new(ComplexShaping::default()),
            shared,
            requests,
            color_requested: std::cell::Cell::new(false),
            shaping,
            cluster_cache: RefCell::new(HashMap::new()),
            requested: RefCell::new(HashSet::new()),
            seen_generation: RefCell::new(0),
            font_size,
            cell_width,
            cell_height,
            baseline,
            underline_position,
            stroke,
            antialiasing: typography.antialiasing,
            builtin_box_drawing: typography.builtin_box_drawing,
            glyph_cache: RefCell::new(HashMap::new()),
            regular_path,
        })
    }

    pub fn font_path(&self) -> &Path {
        &self.regular_path
    }

    /// Whether runs of text should go through `shape_run`.
    pub fn ligatures(&self) -> bool {
        self.shaping.is_some()
    }

    /// Whether `character` is drawn from the face used for `style` (and can
    /// therefore take part in that face's ligatures).
    pub fn face_covers(&self, character: char, style: GlyphStyle) -> bool {
        !(self.builtin_box_drawing && boxdraw::is_procedural(character))
            && self.face(style).0.lookup_glyph_index(character) != 0
    }

    /// Shapes a run of single-width characters drawn with one face. Returns,
    /// for each glyph, the index of the character (cell) it is drawn at,
    /// how many cells its cluster spans, and the glyph; `None` when shaping
    /// changes nothing (draw the characters one by one as usual).
    pub fn shape_run(&self, text: &str, style: GlyphStyle) -> Option<Rc<ShapedRun>> {
        let shaping = self.shaping.as_ref()?;
        let key = (text.to_owned(), style);
        if let Some(run) = shaping.runs.borrow().get(&key) {
            return run.clone();
        }
        let run = self.shape_uncached(shaping, text, style).map(Rc::new);
        let mut runs = shaping.runs.borrow_mut();
        if runs.len() >= GLYPH_CACHE_LIMIT {
            runs.clear();
        }
        runs.insert(key, run.clone());
        run
    }

    fn shape_uncached(
        &self,
        shaping: &Shaping,
        text: &str,
        style: GlyphStyle,
    ) -> Option<ShapedRun> {
        let (font, bold, italic, slot) = self.face_slot(style);
        let data = shaping.faces[slot].as_ref()?;
        let face = rustybuzz::Face::from_slice(data, 0)?;
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        let shaped = rustybuzz::shape(&face, &[], buffer);
        let infos = shaped.glyph_infos();
        let positions = shaped.glyph_positions();
        // Byte offset -> character (cell) index.
        let starts = text
            .char_indices()
            .map(|(offset, _)| offset)
            .collect::<Vec<_>>();
        let cell_of = |cluster: u32| starts.binary_search(&(cluster as usize)).ok();
        let characters = starts.len();
        let nominal = infos.len() == characters
            && infos
                .iter()
                .zip(text.chars())
                .enumerate()
                .all(|(index, (info, character))| {
                    cell_of(info.cluster) == Some(index)
                        && u32::from(font.lookup_glyph_index(character)) == info.glyph_id
                });
        if nominal {
            return None;
        }
        let scale = self.font_size / f32::from(face.units_per_em().max(1) as u16);
        let mut clusters = infos
            .iter()
            .filter_map(|info| cell_of(info.cluster))
            .collect::<Vec<_>>();
        clusters.sort_unstable();
        clusters.dedup();
        let mut glyphs = Vec::with_capacity(infos.len());
        for (info, position) in infos.iter().zip(positions) {
            let cell = cell_of(info.cluster)?;
            let next = clusters
                .iter()
                .find(|start| **start > cell)
                .copied()
                .unwrap_or(characters);
            let id = u16::try_from(info.glyph_id).ok()?;
            let glyph = self.indexed_glyph(shaping, font, id, slot, bold, italic);
            glyphs.push(ShapedGlyph {
                cell,
                cells: (next - cell) as u32,
                x_offset: (position.x_offset as f32 * scale).round() as i32,
                glyph,
            });
        }
        Some(ShapedRun { glyphs })
    }

    /// Shapes a run of complex-script cells (Indic scripts and others whose
    /// characters combine into clusters: conjuncts, reordered vowel signs,
    /// positioned marks). `cells` holds each cell's text: its character and
    /// the zero-width characters attached to it. Every resulting cluster is
    /// drawn from the first cell it comes from and spans the cells of its
    /// characters; cell widths do not change. `None` when no single font
    /// covers the run or shaping changes nothing.
    pub fn shape_complex(
        &self,
        cells: &[String],
        style: GlyphStyle,
    ) -> Option<Rc<Vec<ComplexCluster>>> {
        self.refresh_generation();
        let key = (cells.join("\u{1}"), style);
        if let Some(clusters) = self.complex.borrow().runs.get(&key) {
            return clusters.clone();
        }
        let clusters = self.shape_complex_uncached(cells, style).map(Rc::new);
        let mut complex = self.complex.borrow_mut();
        if complex.runs.len() >= GLYPH_CACHE_LIMIT {
            complex.runs.clear();
        }
        complex.runs.insert(key, clusters.clone());
        clusters
    }

    /// Shapes a right-to-left run (Arabic) into its contextual forms.
    /// `cells` are the run's cell texts in logical order. Each cluster names
    /// its first logical cell and how many it covers (a lam-alef ligature
    /// covers two); glyph positions are from the left edge of the cluster's
    /// cells. `None` when nothing changes (Hebrew, isolated letters) or no
    /// font covers the run.
    pub fn shape_rtl(
        &self,
        cells: &[String],
        style: GlyphStyle,
    ) -> Option<Rc<Vec<ComplexCluster>>> {
        self.refresh_generation();
        let key = (format!("\u{2}{}", cells.join("\u{1}")), style);
        if let Some(clusters) = self.complex.borrow().runs.get(&key) {
            return clusters.clone();
        }
        let clusters = self.shape_rtl_uncached(cells, style).map(Rc::new);
        let mut complex = self.complex.borrow_mut();
        if complex.runs.len() >= GLYPH_CACHE_LIMIT {
            complex.runs.clear();
        }
        complex.runs.insert(key, clusters.clone());
        clusters
    }

    fn shape_rtl_uncached(
        &self,
        cells: &[String],
        style: GlyphStyle,
    ) -> Option<Vec<ComplexCluster>> {
        let first = cells.first()?.chars().next()?;
        let (font, path, bold, italic) = self.font_for(first, style)?;
        let covered = cells.iter().flat_map(|text| text.chars()).all(|character| {
            super::clusters::is_invisible_format(character)
                || font.lookup_glyph_index(character) != 0
        });
        if !covered {
            return None;
        }
        let data = self.font_data(&path)?;
        let face = rustybuzz::Face::from_slice(&data, 0)?;
        let mut text = String::new();
        let mut starts = Vec::with_capacity(cells.len());
        for cell in cells {
            starts.push(text.len());
            text.push_str(cell);
        }
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(&text);
        buffer.set_direction(rustybuzz::Direction::RightToLeft);
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(&face, &[], buffer);
        let scale = self.font_size / f32::from(face.units_per_em().max(1) as u16);
        let cell_of = |cluster: u32| starts.partition_point(|start| *start <= cluster as usize) - 1;
        // Glyphs come in visual order (left to right); the glyphs of one
        // cluster are contiguous.
        let mut clusters: Vec<ComplexCluster> = Vec::new();
        let mut widths: Vec<i32> = Vec::new();
        let mut pen = 0i32;
        let mut nominal = true;
        for (info, position) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let cell = cell_of(info.cluster);
            if clusters.last().is_none_or(|cluster| cluster.cell != cell) {
                if clusters.iter().any(|cluster| cluster.cell == cell) {
                    return None;
                }
                pen = 0;
                widths.push(0);
                clusters.push(ComplexCluster {
                    cell,
                    cells: 1,
                    glyphs: Vec::new(),
                });
            }
            let id = u16::try_from(info.glyph_id).ok()?;
            let cluster = clusters.last_mut()?;
            let x = ((pen + position.x_offset) as f32 * scale).round() as i32;
            let y = (-position.y_offset as f32 * scale).round() as i32;
            let mut base = cells[cell].chars();
            nominal &= cluster.glyphs.is_empty()
                && x == 0
                && y == 0
                && base.next().is_some_and(|character| {
                    u32::from(font.lookup_glyph_index(character)) == info.glyph_id
                })
                && base.next().is_none();
            cluster.glyphs.push(PlacedGlyph {
                glyph: self.complex_glyph(&font, &path, id, bold, italic),
                x,
                y,
            });
            pen += position.x_advance;
            if let Some(width) = widths.last_mut() {
                *width = (pen as f32 * scale).round() as i32;
            }
        }
        if nominal && clusters.len() == cells.len() {
            return None;
        }
        // A cluster covers the logical cells up to the next cluster's first
        // one, and is centred in them when narrower.
        let mut firsts = clusters
            .iter()
            .map(|cluster| cluster.cell)
            .collect::<Vec<_>>();
        firsts.sort_unstable();
        for (cluster, width) in clusters.iter_mut().zip(&widths) {
            let next = firsts
                .iter()
                .find(|first| **first > cluster.cell)
                .copied()
                .unwrap_or(cells.len());
            cluster.cells = (next - cluster.cell).max(1) as u32;
            let slack = (cluster.cells * self.cell_width) as i32 - width;
            if slack > 1 {
                for placed in &mut cluster.glyphs {
                    placed.x += slack / 2;
                }
            }
        }
        Some(clusters)
    }

    fn shape_complex_uncached(
        &self,
        cells: &[String],
        style: GlyphStyle,
    ) -> Option<Vec<ComplexCluster>> {
        let first = cells.first()?.chars().next()?;
        let (font, path, bold, italic) = self.font_for(first, style)?;
        let covered = cells.iter().flat_map(|text| text.chars()).all(|character| {
            super::clusters::is_invisible_format(character)
                || font.lookup_glyph_index(character) != 0
        });
        if !covered {
            return None;
        }
        let data = self.font_data(&path)?;
        let face = rustybuzz::Face::from_slice(&data, 0)?;
        let mut text = String::new();
        let mut starts = Vec::with_capacity(cells.len());
        for cell in cells {
            starts.push(text.len());
            text.push_str(cell);
        }
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(&text);
        buffer.guess_segment_properties();
        if buffer.direction() != rustybuzz::Direction::LeftToRight {
            return None;
        }
        let shaped = rustybuzz::shape(&face, &[], buffer);
        let scale = self.font_size / f32::from(face.units_per_em().max(1) as u16);
        let cell_of = |cluster: u32| starts.partition_point(|start| *start <= cluster as usize) - 1;
        let mut clusters: Vec<ComplexCluster> = Vec::new();
        // Pixel width of each cluster, to centre it in its cells.
        let mut widths: Vec<i32> = Vec::new();
        let mut pen = 0i32;
        let mut nominal = true;
        for (info, position) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let cell = cell_of(info.cluster);
            if clusters.last().is_none_or(|cluster| cluster.cell != cell) {
                pen = 0;
                widths.push(0);
                clusters.push(ComplexCluster {
                    cell,
                    cells: 1,
                    glyphs: Vec::new(),
                });
            }
            let id = u16::try_from(info.glyph_id).ok()?;
            let cluster = clusters.last_mut()?;
            let x = ((pen + position.x_offset) as f32 * scale).round() as i32;
            let y = (-position.y_offset as f32 * scale).round() as i32;
            let mut base = cells[cell].chars();
            nominal &= cluster.glyphs.is_empty()
                && x == 0
                && y == 0
                && base.next().is_some_and(|character| {
                    u32::from(font.lookup_glyph_index(character)) == info.glyph_id
                })
                && base.next().is_none();
            cluster.glyphs.push(PlacedGlyph {
                glyph: self.complex_glyph(&font, &path, id, bold, italic),
                x,
                y,
            });
            pen += position.x_advance;
            if let Some(width) = widths.last_mut() {
                *width = (pen as f32 * scale).round() as i32;
            }
        }
        if nominal && clusters.len() == cells.len() {
            return None;
        }
        // A cluster spans the cells up to the next cluster's first cell.
        // A cluster narrower than its cells is centred in them, as a
        // monospaced font centres a character in its cell.
        for index in 0..clusters.len() {
            let end = clusters
                .get(index + 1)
                .map_or(cells.len(), |next| next.cell);
            let span = end.saturating_sub(clusters[index].cell).max(1) as u32;
            clusters[index].cells = span;
            let slack = (span * self.cell_width) as i32 - widths[index];
            if slack > 1 {
                for placed in &mut clusters[index].glyphs {
                    placed.x += slack / 2;
                }
            }
        }
        Some(clusters)
    }

    /// The font that draws `character` in `style`, in the same order as
    /// `build_glyph`, with its file and the bold/italic to synthesise.
    fn font_for(
        &self,
        character: char,
        style: GlyphStyle,
    ) -> Option<(FontHandle<'_>, PathBuf, bool, bool)> {
        let (face, bold, italic, slot) = self.face_slot(style);
        if face.lookup_glyph_index(character) != 0 {
            return Some((
                FontHandle::Local(face),
                self.face_paths[slot].clone()?,
                bold,
                italic,
            ));
        }
        if self.regular.lookup_glyph_index(character) != 0 {
            return Some((
                FontHandle::Local(&self.regular),
                self.face_paths[0].clone()?,
                style.bold,
                style.italic,
            ));
        }
        if let Some((font, path)) = self
            .configured_fallbacks
            .iter()
            .zip(&self.fallback_paths)
            .find(|(font, _)| font.lookup_glyph_index(character) != 0)
        {
            return Some((
                FontHandle::Local(font),
                path.clone(),
                style.bold,
                style.italic,
            ));
        }
        let shared = self.shared.lock().ok()?;
        shared
            .fonts
            .iter()
            .find(|(_, font)| font.lookup_glyph_index(character) != 0)
            .map(|(path, font)| {
                (
                    FontHandle::Shared(Arc::clone(font)),
                    path.clone(),
                    style.bold,
                    style.italic,
                )
            })
    }

    /// A font file's data for shaping, read once.
    fn font_data(&self, path: &Path) -> Option<Arc<Vec<u8>>> {
        if let Some(data) = self.complex.borrow().data.get(path) {
            return data.clone();
        }
        let data = std::fs::read(path)
            .ok()
            .filter(|data| rustybuzz::Face::from_slice(data, 0).is_some())
            .map(Arc::new);
        self.complex
            .borrow_mut()
            .data
            .insert(path.to_owned(), data.clone());
        data
    }

    fn complex_glyph(
        &self,
        font: &Font,
        path: &Path,
        id: u16,
        bold: bool,
        italic: bool,
    ) -> Rc<Glyph> {
        let key = (path.to_owned(), id, bold, italic);
        if let Some(glyph) = self.complex.borrow().glyphs.get(&key) {
            return Rc::clone(glyph);
        }
        let (metrics, bitmap) = font.rasterize_indexed(id, self.font_size);
        let glyph = Rc::new(self.finish_glyph(metrics, bitmap, bold, italic));
        let mut complex = self.complex.borrow_mut();
        if complex.glyphs.len() >= GLYPH_CACHE_LIMIT {
            complex.glyphs.clear();
        }
        complex.glyphs.insert(key, Rc::clone(&glyph));
        glyph
    }

    fn indexed_glyph(
        &self,
        shaping: &Shaping,
        font: &Font,
        id: u16,
        slot: usize,
        bold: bool,
        italic: bool,
    ) -> Rc<Glyph> {
        let key = (slot, id, bold, italic);
        if let Some(glyph) = shaping.glyphs.borrow().get(&key) {
            return Rc::clone(glyph);
        }
        let (metrics, bitmap) = font.rasterize_indexed(id, self.font_size);
        let glyph = Rc::new(self.finish_glyph(metrics, bitmap, bold, italic));
        let mut glyphs = shaping.glyphs.borrow_mut();
        if glyphs.len() >= GLYPH_CACHE_LIMIT {
            glyphs.clear();
        }
        glyphs.insert(key, Rc::clone(&glyph));
        glyph
    }

    /// The face for `style`, whether bold / italic must be synthesised, and
    /// its slot (0 regular, 1 bold, 2 italic, 3 bold italic).
    fn face_slot(&self, style: GlyphStyle) -> (&Font, bool, bool, usize) {
        match (style.bold, style.italic) {
            (true, true) => match (&self.bold_italic, &self.bold, &self.italic) {
                (Some(font), _, _) => (font, false, false, 3),
                (None, Some(font), _) => (font, false, true, 1),
                (None, None, Some(font)) => (font, true, false, 2),
                _ => (&self.regular, true, true, 0),
            },
            (true, false) => self
                .bold
                .as_ref()
                .map_or((&self.regular, true, false, 0), |font| {
                    (font, false, false, 1)
                }),
            (false, true) => self
                .italic
                .as_ref()
                .map_or((&self.regular, false, true, 0), |font| {
                    (font, false, false, 2)
                }),
            (false, false) => (&self.regular, false, false, 0),
        }
    }

    fn face(&self, style: GlyphStyle) -> (&Font, bool, bool) {
        let (font, bold, italic, _) = self.face_slot(style);
        (font, bold, italic)
    }

    fn refresh_generation(&self) {
        let generation = self
            .shared
            .lock()
            .map(|shared| shared.generation)
            .unwrap_or(0);
        if *self.seen_generation.borrow() != generation {
            // New fallback fonts arrived: glyphs drawn as missing may now resolve.
            self.glyph_cache.borrow_mut().clear();
            self.cluster_cache.borrow_mut().clear();
            let mut complex = self.complex.borrow_mut();
            complex.runs.clear();
            complex.glyphs.clear();
            drop(complex);
            *self.seen_generation.borrow_mut() = generation;
        }
    }

    /// One colour glyph for a multi-character emoji sequence (ZWJ sequence,
    /// skin tone, flag, keycap, VS16), shaped with a colour font's
    /// substitution tables and fitted into `columns` cells (at most two).
    /// `None` when no loaded colour font has a single glyph for it.
    pub fn cluster_glyph(&self, text: &str, columns: u32) -> Option<Rc<Glyph>> {
        self.refresh_generation();
        let key = (text.to_owned(), columns);
        if let Some(glyph) = self.cluster_cache.borrow().get(&key) {
            return glyph.clone();
        }
        let fonts = self
            .shared
            .lock()
            .ok()?
            .color_fonts
            .iter()
            .map(|(_, data)| Arc::clone(data))
            .collect::<Vec<_>>();
        if fonts.is_empty() {
            // Load a colour font in the background; draw the parts meanwhile.
            if !self.color_requested.replace(true)
                && let Some(requests) = &self.requests
            {
                let _ = requests.send(FallbackRequest::ColorFont);
            }
            return None;
        }
        let width = columns.clamp(1, 2) * self.cell_width;
        let glyph = fonts
            .iter()
            .find_map(|data| shaped_color_glyph(data, text, width, self.cell_height))
            .map(Rc::new);
        let mut cache = self.cluster_cache.borrow_mut();
        if cache.len() >= GLYPH_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, glyph.clone());
        glyph
    }

    pub fn rasterize(&self, character: char, style: GlyphStyle) -> Rc<Glyph> {
        self.refresh_generation();
        let key = (character, style);
        if let Some(glyph) = self.glyph_cache.borrow().get(&key) {
            return Rc::clone(glyph);
        }
        let glyph = Rc::new(self.build_glyph(character, style));
        let mut cache = self.glyph_cache.borrow_mut();
        if cache.len() >= GLYPH_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, Rc::clone(&glyph));
        glyph
    }

    fn build_glyph(&self, character: char, style: GlyphStyle) -> Glyph {
        if self.builtin_box_drawing
            && boxdraw::is_procedural(character)
            && let Some(bitmap) = boxdraw::render(character, self.cell_width, self.cell_height)
        {
            return Glyph {
                left: 0,
                top: 0,
                width: bitmap.width,
                height: bitmap.height,
                coverage: bitmap.coverage,
                color: None,
            };
        }
        let (face, synthetic_bold, synthetic_italic) = self.face(style);
        let font = if face.lookup_glyph_index(character) != 0 {
            Some((face, synthetic_bold, synthetic_italic))
        } else if self.regular.lookup_glyph_index(character) != 0 {
            Some((&self.regular, style.bold, style.italic))
        } else {
            self.configured_fallbacks
                .iter()
                .find(|font| font.lookup_glyph_index(character) != 0)
                .map(|font| (font, style.bold, style.italic))
        };
        if let Some((font, bold, italic)) = font {
            return self.rasterize_with(font, character, bold, italic);
        }
        if prefers_color(character)
            && let Some(glyph) = self.color_glyph(character)
        {
            return glyph;
        }
        if let Some(font) = self.automatic_fallback(character) {
            return self.rasterize_with(&font, character, style.bold, style.italic);
        }
        if let Some(glyph) = self.color_glyph(character) {
            return glyph;
        }
        if character.is_whitespace() || character.is_control() {
            return Glyph::empty();
        }
        // Draw the regular font's "missing glyph" box meanwhile.
        self.rasterize_with(&self.regular, character, false, false)
    }

    fn automatic_fallback(&self, character: char) -> Option<Arc<Font>> {
        let requests = self.requests.as_ref()?;
        {
            let shared = self.shared.lock().ok()?;
            if let Some((_, font)) = shared
                .fonts
                .iter()
                .find(|(_, font)| font.lookup_glyph_index(character) != 0)
            {
                return Some(font.clone());
            }
            if shared.missing.contains(&character) {
                return None;
            }
        }
        if self.requested.borrow_mut().insert(character) {
            let _ = requests.send(FallbackRequest::Character(character));
        }
        None
    }

    /// A colour bitmap glyph from a loaded colour font, scaled to fit the
    /// character's cells (two for wide characters) and centred.
    fn color_glyph(&self, character: char) -> Option<Glyph> {
        let fonts = self
            .shared
            .lock()
            .ok()?
            .color_fonts
            .iter()
            .map(|(_, data)| Arc::clone(data))
            .collect::<Vec<_>>();
        let columns = unicode_width::UnicodeWidthChar::width(character)
            .unwrap_or(1)
            .clamp(1, 2) as u32;
        fonts.iter().find_map(|data| {
            color_bitmap(data, character, columns * self.cell_width, self.cell_height)
        })
    }

    fn rasterize_with(&self, font: &Font, character: char, bold: bool, italic: bool) -> Glyph {
        let (metrics, bitmap) = font.rasterize(character, self.font_size);
        self.finish_glyph(metrics, bitmap, bold, italic)
    }

    fn finish_glyph(
        &self,
        metrics: fontdue::Metrics,
        bitmap: Vec<u8>,
        bold: bool,
        italic: bool,
    ) -> Glyph {
        let mut glyph = Glyph {
            left: metrics.xmin,
            top: self.baseline - metrics.ymin - metrics.height as i32,
            width: metrics.width,
            height: metrics.height,
            coverage: bitmap,
            color: None,
        };
        if !self.antialiasing {
            for value in &mut glyph.coverage {
                *value = if *value >= 128 { 255 } else { 0 };
            }
        }
        if bold {
            embolden(&mut glyph, self.stroke as usize);
        }
        if italic {
            slant(&mut glyph, self.baseline);
        }
        glyph
    }

    /// Changes whenever a fallback font is loaded: glyphs drawn before may
    /// look different now, so the whole window must be redrawn.
    pub fn font_generation(&self) -> u64 {
        self.shared
            .lock()
            .map(|shared| shared.generation)
            .unwrap_or(0)
    }

    pub fn cell_size(&self) -> (u32, u32) {
        (self.cell_width, self.cell_height)
    }

    pub fn baseline(&self) -> i32 {
        self.baseline
    }

    /// Offset of the underline from the cell top, and the line thickness.
    pub fn underline(&self) -> (i32, u32) {
        (self.underline_position, self.stroke)
    }
}

/// Widens strokes horizontally to approximate a bold face.
fn embolden(glyph: &mut Glyph, amount: usize) {
    if glyph.width == 0 || glyph.height == 0 {
        return;
    }
    let width = glyph.width + amount;
    let mut coverage = vec![0u8; width * glyph.height];
    for y in 0..glyph.height {
        for x in 0..glyph.width {
            let value = glyph.coverage[y * glyph.width + x];
            if value == 0 {
                continue;
            }
            for offset in 0..=amount {
                let pixel = &mut coverage[y * width + x + offset];
                *pixel = (*pixel).max(value);
            }
        }
    }
    glyph.width = width;
    glyph.coverage = coverage;
}

/// Shears a glyph to approximate an italic face.
fn slant(glyph: &mut Glyph, baseline: i32) {
    if glyph.width == 0 || glyph.height == 0 {
        return;
    }
    const SLOPE: f32 = 0.2;
    let shift_for = |y: usize| ((baseline - (glyph.top + y as i32)) as f32 * SLOPE).round() as i32;
    let shifts = (0..glyph.height).map(shift_for).collect::<Vec<_>>();
    let minimum = *shifts.iter().min().unwrap_or(&0);
    let maximum = *shifts.iter().max().unwrap_or(&0);
    let width = glyph.width + (maximum - minimum) as usize;
    let mut coverage = vec![0u8; width * glyph.height];
    for (y, shift) in shifts.iter().enumerate() {
        let offset = (shift - minimum) as usize;
        let source = &glyph.coverage[y * glyph.width..(y + 1) * glyph.width];
        coverage[y * width + offset..y * width + offset + glyph.width].copy_from_slice(source);
    }
    glyph.left += minimum;
    glyph.width = width;
    glyph.coverage = coverage;
}

fn spawn_fallback_worker(
    shared: Arc<Mutex<FallbackShared>>,
    notify: Option<Notify>,
) -> Option<Sender<FallbackRequest>> {
    if !fonts::fontconfig_available() {
        eprintln!("fontconfig tools are unavailable; automatic font fallback is disabled.");
        return None;
    }
    let (sender, receiver) = mpsc::channel::<FallbackRequest>();
    std::thread::Builder::new()
        .name("rocky-font-fallback".to_owned())
        .spawn(move || {
            let mut attempted: HashSet<PathBuf> = HashSet::new();
            while let Ok(request) = receiver.recv() {
                let character = match request {
                    FallbackRequest::Character(character) => character,
                    FallbackRequest::ColorFont => {
                        let loaded = shared
                            .lock()
                            .is_ok_and(|shared| !shared.color_fonts.is_empty());
                        if loaded {
                            continue;
                        }
                        let found = fonts::color_font_candidates().into_iter().find_map(|path| {
                            if !attempted.insert(path.clone()) {
                                return None;
                            }
                            let data = std::fs::read(&path).ok()?;
                            has_color_bitmap(&data, '\u{1F600}').then(|| (path, Arc::new(data)))
                        });
                        if let Some(entry) = found
                            && let Ok(mut state) = shared.lock()
                        {
                            state.color_fonts.push(entry);
                            state.generation += 1;
                            drop(state);
                            notify_redraw(&notify);
                        }
                        continue;
                    }
                };
                let already = shared.lock().is_ok_and(|shared| {
                    shared
                        .fonts
                        .iter()
                        .any(|(_, font)| font.lookup_glyph_index(character) != 0)
                        || shared
                            .color_fonts
                            .iter()
                            .any(|(_, data)| has_color_bitmap(data, character))
                });
                if already {
                    notify_redraw(&notify);
                    continue;
                }
                let mut found = None;
                let mut found_color = None;
                let candidates = fonts::fallback_candidates(character);
                if prefers_color(character) {
                    // Emoji-presentation characters: a colour font wins over
                    // outline fonts that fontconfig ranks earlier.
                    found_color = candidates.iter().find_map(|path| {
                        let data = std::fs::read(path).ok()?;
                        has_color_bitmap(&data, character).then(|| (path.clone(), Arc::new(data)))
                    });
                }
                for path in candidates.into_iter().filter(|_| found_color.is_none()) {
                    if attempted.contains(&path) {
                        continue;
                    }
                    let Ok(font) = fonts::load_font(&path) else {
                        attempted.insert(path);
                        continue;
                    };
                    if font.lookup_glyph_index(character) == 0 {
                        continue;
                    }
                    // Colour bitmap fonts (e.g. emoji) have no outlines for
                    // fontdue; their PNG bitmaps are read with ttf-parser.
                    let (metrics, _) = font.rasterize(character, 16.0);
                    if metrics.width == 0 || metrics.height == 0 {
                        attempted.insert(path.clone());
                        if let Ok(data) = std::fs::read(&path)
                            && has_color_bitmap(&data, character)
                        {
                            found_color = Some((path, Arc::new(data)));
                            break;
                        }
                        continue;
                    }
                    attempted.insert(path.clone());
                    found = Some((path, Arc::new(font)));
                    break;
                }
                let Ok(mut state) = shared.lock() else {
                    return;
                };
                if let Some(entry) = found_color {
                    if state.color_fonts.len() < MAX_COLOR_FONTS {
                        state.color_fonts.push(entry);
                        state.generation += 1;
                        drop(state);
                        notify_redraw(&notify);
                    } else {
                        state.missing.insert(character);
                    }
                    continue;
                }
                match found {
                    Some(entry) if state.fonts.len() < MAX_FALLBACK_FONTS => {
                        state.fonts.push(entry);
                        state.generation += 1;
                        drop(state);
                        notify_redraw(&notify);
                    }
                    _ => {
                        state.missing.insert(character);
                    }
                }
            }
        })
        .ok()?;
    Some(sender)
}

/// A cached glyph lookup; `None` records that nothing was found.
type CachedGlyph = Option<Rc<Glyph>>;

/// A cached shaping result; `None` means shaping changes nothing.
type ShapedCache = Option<Rc<ShapedRun>>;

/// Face slot, glyph id, synthetic bold, synthetic italic.
type IndexedGlyphKey = (usize, u16, bool, bool);

/// Font data and caches for ligature shaping.
struct Shaping {
    /// Regular, bold, italic and bold-italic face data (as loaded).
    faces: [Option<Arc<Vec<u8>>>; 4],
    runs: RefCell<HashMap<(String, GlyphStyle), ShapedCache>>,
    glyphs: RefCell<HashMap<IndexedGlyphKey, Rc<Glyph>>>,
}

/// Data and caches for `TextRenderer::shape_complex`.
#[derive(Default)]
struct ComplexShaping {
    /// Font file -> data (`None`: unreadable or not shapeable).
    data: HashMap<PathBuf, Option<Arc<Vec<u8>>>>,
    runs: HashMap<(String, GlyphStyle), Option<Rc<Vec<ComplexCluster>>>>,
    glyphs: HashMap<(PathBuf, u16, bool, bool), Rc<Glyph>>,
}

/// A font owned by the renderer or shared with the fallback worker.
enum FontHandle<'a> {
    Local(&'a Font),
    Shared(Arc<Font>),
}

impl std::ops::Deref for FontHandle<'_> {
    type Target = Font;

    fn deref(&self) -> &Font {
        match self {
            FontHandle::Local(font) => font,
            FontHandle::Shared(font) => font,
        }
    }
}

/// One shaped cluster of a complex-script run.
pub struct ComplexCluster {
    /// Index (in the run) of the first cell the cluster's characters are in.
    pub cell: usize,
    /// Cells covered by the cluster.
    pub cells: u32,
    /// Glyphs with their pixel offsets from the cluster's first cell.
    pub glyphs: Vec<PlacedGlyph>,
}

pub struct PlacedGlyph {
    pub glyph: Rc<Glyph>,
    pub x: i32,
    pub y: i32,
}

/// A shaped run: glyphs positioned on the cells of their characters.
pub struct ShapedRun {
    pub glyphs: Vec<ShapedGlyph>,
}

pub struct ShapedGlyph {
    /// Index of the character (cell) in the run where the glyph is drawn.
    pub cell: usize,
    /// Cells covered by the glyph's cluster (a ligature spans several).
    pub cells: u32,
    /// Horizontal offset from the shaper, in pixels.
    pub x_offset: i32,
    pub glyph: Rc<Glyph>,
}

/// What the fallback worker is asked to find.
enum FallbackRequest {
    /// A font for one character.
    Character(char),
    /// A colour emoji font, for emoji sequences.
    ColorFont,
}

/// Shapes `text` with a colour font; when it becomes a single glyph (the
/// font's ligature for the sequence), returns its bitmap fitted in the box.
fn shaped_color_glyph(data: &[u8], text: &str, width: u32, height: u32) -> Option<Glyph> {
    let face = rustybuzz::Face::from_slice(data, 0)?;
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    let shaped = rustybuzz::shape(&face, &[], buffer);
    let [info] = shaped.glyph_infos() else {
        return None;
    };
    let glyph = u16::try_from(info.glyph_id).ok().filter(|id| *id != 0)?;
    color_bitmap_for(&face, ttf_parser::GlyphId(glyph), width, height)
}

/// Characters shown as emoji by default (Unicode `Emoji_Presentation`, which
/// is what makes them double width) in the emoji and symbol blocks.
fn prefers_color(character: char) -> bool {
    matches!(character as u32, 0x2300..=0x2BFF | 0x1F000..=0x1FAFF)
        && unicode_width::UnicodeWidthChar::width(character) == Some(2)
}

fn has_color_bitmap(data: &[u8], character: char) -> bool {
    ttf_parser::Face::parse(data, 0).is_ok_and(|face| {
        face.glyph_index(character)
            .and_then(|glyph| face.glyph_raster_image(glyph, u16::MAX))
            .is_some_and(|image| image.format == ttf_parser::RasterImageFormat::PNG)
    })
}

/// Decodes a font's PNG bitmap for `character` and fits it, keeping its
/// aspect ratio, into a `width` x `height` box.
fn color_bitmap(data: &[u8], character: char, width: u32, height: u32) -> Option<Glyph> {
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    let glyph = face.glyph_index(character)?;
    color_bitmap_for(&face, glyph, width, height)
}

fn color_bitmap_for(
    face: &ttf_parser::Face<'_>,
    glyph: ttf_parser::GlyphId,
    width: u32,
    height: u32,
) -> Option<Glyph> {
    // The smallest strike at least as large as the cell, for quality.
    let wanted = u16::try_from(height.max(1)).unwrap_or(u16::MAX);
    let raster = face.glyph_raster_image(glyph, wanted)?;
    if raster.format != ttf_parser::RasterImageFormat::PNG {
        return None;
    }
    let image = image::load_from_memory_with_format(raster.data, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let (source_width, source_height) = image.dimensions();
    if source_width == 0 || source_height == 0 || width == 0 || height == 0 {
        return None;
    }
    let scale = (width as f32 / source_width as f32).min(height as f32 / source_height as f32);
    let target_width = ((source_width as f32 * scale).round() as u32).clamp(1, width);
    let target_height = ((source_height as f32 * scale).round() as u32).clamp(1, height);
    let scaled = image::imageops::resize(
        &image,
        target_width,
        target_height,
        image::imageops::FilterType::Triangle,
    );
    Some(Glyph {
        left: ((width - target_width) / 2) as i32,
        top: ((height - target_height) / 2) as i32,
        width: target_width as usize,
        height: target_height as usize,
        coverage: Vec::new(),
        color: Some(scaled.pixels().map(|pixel| pixel.0).collect()),
    })
}

fn notify_redraw(notify: &Option<Notify>) {
    if let Some(notify) = notify {
        notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(width: usize, height: usize, coverage: Vec<u8>) -> Glyph {
        Glyph {
            left: 0,
            top: 0,
            width,
            height,
            coverage,
            color: None,
        }
    }

    #[test]
    fn colour_emoji_bitmaps_are_decoded_and_fitted_to_the_cells() {
        let Some(path) = std::process::Command::new("fc-match")
            .args(["--format=%{file}", "emoji:color=true"])
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .filter(|path| !path.is_empty())
        else {
            eprintln!("fontconfig unavailable; skipping");
            return;
        };
        let Ok(data) = std::fs::read(&path) else {
            return;
        };
        if !has_color_bitmap(&data, '😀') {
            eprintln!("{path} has no colour bitmaps; skipping");
            return;
        }
        assert!(!has_color_bitmap(&data, '\u{E000}'));
        assert!(prefers_color('😀') && prefers_color('✅') && prefers_color('🚀'));
        // Sequences become one glyph through the font's substitutions.
        for sequence in [
            "👩\u{200D}💻",
            "👍\u{1F3FD}",
            "\u{1F1EA}\u{1F1F8}",
            "❤\u{FE0F}",
            "1\u{FE0F}\u{20E3}",
            "🏴\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
        ] {
            assert!(
                shaped_color_glyph(&data, sequence, 18, 17).is_some(),
                "{sequence:?}"
            );
        }
        let technologist = shaped_color_glyph(&data, "👩\u{200D}💻", 18, 17).unwrap();
        let woman = color_bitmap(&data, '👩', 18, 17).unwrap();
        assert_ne!(
            technologist.color, woman.color,
            "the ligature glyph is used"
        );
        // Not a sequence the font knows: no single glyph.
        assert!(shaped_color_glyph(&data, "A\u{200D}B", 18, 17).is_none());
        assert!(!prefers_color('漢') && !prefers_color('❤') && !prefers_color('A'));
        let glyph = color_bitmap(&data, '😀', 18, 17).expect("emoji bitmap");
        assert!(glyph.width <= 18 && glyph.height <= 17);
        assert!(glyph.width >= 15 && glyph.height >= 15, "fills the cells");
        assert!(glyph.left >= 0 && glyph.left as usize + glyph.width <= 18);
        let pixels = glyph.color.expect("colour pixels");
        assert_eq!(pixels.len(), glyph.width * glyph.height);
        // A grinning face is mostly yellow: red and green high, blue low.
        let yellow = pixels
            .iter()
            .filter(|[r, g, b, a]| *a > 200 && *r > 180 && *g > 140 && *b < 120)
            .count();
        assert!(yellow > pixels.len() / 4, "only {yellow} yellow pixels");

        // Drawing blends the colours and ignores the text colour.
        let mut buffer = vec![0u32; 18 * 17];
        let glyph = color_bitmap(&data, '😀', 18, 17).unwrap();
        let mut canvas = super::super::draw::Canvas::new(&mut buffer, 18, 17);
        canvas.glyph(
            super::super::draw::Clip::new(0, 0, 18, 17, (18, 17)),
            &glyph,
            0,
            0,
            0x0000ff,
        );
        assert!(
            buffer
                .iter()
                .any(|pixel| (pixel >> 16) & 0xff > 180 && pixel & 0xff < 120)
        );
    }

    #[test]
    fn ligatures_are_shaped_on_the_cell_grid_only_when_enabled() {
        let path = "/usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf";
        if !Path::new(path).exists() {
            eprintln!("{path} not installed; skipping");
            return;
        }
        let typography = TypographyConfig {
            ligatures: true,
            automatic_fallback: false,
            ..TypographyConfig::default()
        };
        let renderer = TextRenderer::new(path, 16.0, &typography, 1.0, None).unwrap();
        let style = GlyphStyle {
            bold: false,
            italic: false,
        };
        assert!(renderer.ligatures());
        // Plain text: shaping changes nothing, the normal path is used.
        assert!(renderer.shape_run("abc", style).is_none());
        for ligature in ["->", "!=", "===", "<=", "=>", "//"] {
            let run = renderer
                .shape_run(ligature, style)
                .unwrap_or_else(|| panic!("{ligature}"));
            // Every glyph sits on a cell of the run.
            assert!(run.glyphs.iter().all(|glyph| glyph.cell < ligature.len()));
            assert!(run.glyphs.iter().all(|glyph| glyph.x_offset.abs() < 16));
        }
        // Disabled (the default): nothing is shaped.
        let plain = TextRenderer::new(path, 16.0, &TypographyConfig::default(), 1.0, None).unwrap();
        assert!(!plain.ligatures() && plain.shape_run("->", style).is_none());
    }

    #[test]
    fn arabic_runs_are_joined_on_their_cells() {
        let mono = "/usr/share/fonts/TTF/DejaVuSansMono.ttf";
        if !Path::new(mono).exists() {
            eprintln!("{mono} not installed; skipping");
            return;
        }
        let typography = TypographyConfig {
            automatic_fallback: false,
            ..TypographyConfig::default()
        };
        let renderer = TextRenderer::new(mono, 16.0, &typography, 1.0, None).unwrap();
        let style = GlyphStyle {
            bold: false,
            italic: false,
        };
        let cells = |text: &str| text.chars().map(String::from).collect::<Vec<_>>();
        // "عربي": four letters, each in its own cell, in joined forms
        // (DejaVu Sans Mono has monospaced positional forms).
        let word = renderer.shape_rtl(&cells("عربي"), style).unwrap();
        let mut spans = word
            .iter()
            .map(|cluster| (cluster.cell, cluster.cells))
            .collect::<Vec<_>>();
        spans.sort_unstable();
        assert_eq!(spans, vec![(0, 1), (1, 1), (2, 1), (3, 1)]);
        let isolated = renderer.shape_rtl(&cells("ع"), style);
        assert!(isolated.is_none(), "a lone letter keeps its nominal form");
        let initial = word.iter().find(|cluster| cluster.cell == 0).unwrap();
        let alone = renderer.rasterize('ع', style);
        assert!(
            !Rc::ptr_eq(&initial.glyphs[0].glyph, &alone)
                && initial.glyphs[0].glyph.coverage != alone.coverage,
            "the first letter takes its initial form"
        );
        // Lam-alef is one ligature over its two cells.
        let lam_alef = renderer.shape_rtl(&cells("لا"), style).unwrap();
        assert_eq!(lam_alef.len(), 1);
        assert_eq!((lam_alef[0].cell, lam_alef[0].cells), (0, 2));
        // Hebrew needs no shaping.
        assert!(renderer.shape_rtl(&cells("שלום"), style).is_none());
    }

    #[test]
    fn complex_scripts_are_shaped_into_clusters_on_their_cells() {
        let mono = "/usr/share/fonts/TTF/DejaVuSansMono.ttf";
        let devanagari = "/usr/share/fonts/noto/NotoSansDevanagari-Regular.ttf";
        if !Path::new(mono).exists() || !Path::new(devanagari).exists() {
            eprintln!("{mono} or {devanagari} not installed; skipping");
            return;
        }
        let typography = TypographyConfig {
            automatic_fallback: false,
            fallback_fonts: vec![devanagari.to_owned()],
            ..TypographyConfig::default()
        };
        let renderer = TextRenderer::new(mono, 16.0, &typography, 1.0, None).unwrap();
        let style = GlyphStyle {
            bold: false,
            italic: false,
        };
        let cells = |texts: &[&str]| {
            texts
                .iter()
                .map(|text| (*text).to_owned())
                .collect::<Vec<_>>()
        };
        // कि: the vowel sign (second cell) is drawn before the consonant,
        // as one cluster over both cells.
        let ki = renderer.shape_complex(&cells(&["क", "ि"]), style).unwrap();
        assert_eq!(ki.len(), 1);
        assert_eq!((ki[0].cell, ki[0].cells), (0, 2));
        assert_eq!(ki[0].glyphs.len(), 2);
        assert!(ki[0].glyphs[0].x < ki[0].glyphs[1].x);
        // क्ष: consonant + virama (a zero-width mark in the first cell) +
        // consonant form one conjunct glyph.
        let kssa = renderer
            .shape_complex(&cells(&["क\u{94D}", "ष"]), style)
            .unwrap();
        assert_eq!(kssa.len(), 1);
        assert_eq!((kssa[0].cells, kssa[0].glyphs.len()), (2, 1));
        // हिन्दी: हि over two cells, the half form of न in its own cell and
        // दी over the last two.
        let hindi = renderer
            .shape_complex(&cells(&["ह", "ि", "न\u{94D}", "द", "ी"]), style)
            .unwrap();
        let spans = hindi
            .iter()
            .map(|cluster| (cluster.cell, cluster.cells))
            .collect::<Vec<_>>();
        assert_eq!(spans, vec![(0, 2), (2, 1), (3, 2)]);
        // The same word in grapheme cluster mode (2027): हि and न्दी are
        // wide cells, each followed by a spacer (an empty text).
        let clustered = renderer
            .shape_complex(&cells(&["ह\u{93F}", "", "न\u{94D}द\u{940}", ""]), style)
            .unwrap();
        let spans = clustered
            .iter()
            .map(|cluster| (cluster.cell, cluster.cells))
            .collect::<Vec<_>>();
        assert_eq!(spans, vec![(0, 2), (2, 2)]);
        // Clusters stay within their cells (plus the half cell the
        // drawing clip allows).
        for cluster in hindi.iter() {
            for placed in &cluster.glyphs {
                assert!(placed.x >= 0 && placed.x < (cluster.cells * renderer.cell_width) as i32);
            }
        }
        // Letters that need no shaping are left to the normal path.
        assert!(renderer.shape_complex(&cells(&["न", "म"]), style).is_none());
        // Without a font covering the script nothing is shaped.
        let plain = TextRenderer::new(
            mono,
            16.0,
            &TypographyConfig {
                automatic_fallback: false,
                ..TypographyConfig::default()
            },
            1.0,
            None,
        )
        .unwrap();
        assert!(plain.shape_complex(&cells(&["क", "ि"]), style).is_none());
        assert!(super::super::clusters::is_complex_script('क'));
        assert!(!super::super::clusters::is_complex_script('ب'));
        assert!(!super::super::clusters::is_complex_script('a'));
    }

    #[test]
    fn synthetic_bold_widens_strokes() {
        let mut bitmap = glyph(2, 1, vec![255, 0]);
        embolden(&mut bitmap, 1);
        assert_eq!(bitmap.width, 3);
        assert_eq!(bitmap.coverage, vec![255, 255, 0]);
    }

    #[test]
    fn synthetic_italic_shifts_upper_rows_right() {
        let mut bitmap = glyph(1, 10, vec![255; 10]);
        slant(&mut bitmap, 10);
        let first_row = bitmap.coverage[..bitmap.width]
            .iter()
            .position(|v| *v == 255);
        let last_row = bitmap.coverage[(bitmap.height - 1) * bitmap.width..]
            .iter()
            .position(|v| *v == 255);
        assert!(first_row > last_row);
    }

    #[test]
    fn renders_text_box_drawing_and_style_faces_with_a_system_font() {
        let path = "/usr/share/fonts/TTF/DejaVuSansMono.ttf";
        if !Path::new(path).exists() {
            return;
        }
        let typography = TypographyConfig {
            automatic_fallback: false,
            ..TypographyConfig::default()
        };
        let renderer = TextRenderer::new(path, 16.0, &typography, 1.0, None).unwrap();
        let (width, height) = renderer.cell_size();
        assert!(width > 4 && height > 8);
        let regular = renderer.rasterize(
            'A',
            GlyphStyle {
                bold: false,
                italic: false,
            },
        );
        assert!(regular.coverage.iter().any(|value| *value > 0));
        let line = renderer.rasterize(
            '─',
            GlyphStyle {
                bold: false,
                italic: false,
            },
        );
        assert_eq!((line.width, line.height), (width as usize, height as usize));
        let bold = renderer.rasterize(
            'A',
            GlyphStyle {
                bold: true,
                italic: false,
            },
        );
        let bold_pixels = bold
            .coverage
            .iter()
            .map(|value| u32::from(*value))
            .sum::<u32>();
        let regular_pixels = regular
            .coverage
            .iter()
            .map(|value| u32::from(*value))
            .sum::<u32>();
        assert!(bold_pixels > regular_pixels);
    }
}
