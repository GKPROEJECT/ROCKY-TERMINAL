//! Kitty Graphics Protocol state, command handling and rendering.
//!
//! Commands are executed on the PTY I/O thread while the terminal is locked
//! (see `terminal::pty`), so placements use the exact cursor position of the
//! byte stream. Placements made on the primary screen are anchored to a grid
//! cell through a private hyperlink marker: the anchor travels with the text
//! into the scrollback, follows reflow, and disappears when the cell is
//! erased (for example by `clear`), which removes the image as the
//! specification requires. Placements made on the alternate screen are
//! anchored to screen coordinates because full-screen programs manage their
//! own layout, and they are discarded when the alternate screen is left.

use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Term, TermMode, cell::Hyperlink},
};
#[cfg(test)]
use base64::engine::general_purpose::STANDARD;
use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};

/// Payload decoder: kitty accepts base64 with or without `=` padding
/// (kitten icat, for one, sends it unpadded).
const PAYLOAD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);
use image::{ImageReader, Limits, RgbaImage};

use crate::terminal::screen::CellSnapshot;

const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_TRANSFER_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 10_000;
const MAX_PLACEMENTS: usize = 512;
const MAX_PENDING_UPLOADS: usize = 16;
const MAX_SCALED_CACHE_PIXELS: usize = 32 * 1024 * 1024;
/// Gap of a frame whose gap was never set, as in kitty.
const DEFAULT_GAP_MS: u32 = 40;
const MAX_FRAMES: usize = 4096;
/// Longest chain of relative placements (child -> parent -> ...).
const MAX_RELATIVE_DEPTH: usize = 8;
const ANCHOR_SCHEME: &str = "rocky-kitty:";
/// Error text used for every file-based read failure, as the specification
/// recommends, so a client cannot probe the file system through responses.
const FILE_READ_ERROR: &str = "EBADF:Failed to read image file";

/// Terminal state a graphics command needs, captured while the terminal is locked.
#[derive(Clone, Copy, Debug)]
pub struct GraphicsContext {
    /// Cursor position in screen coordinates (row, column).
    pub cursor: (usize, usize),
    /// Cell size in pixels.
    pub cell: (u32, u32),
    pub alt_screen: bool,
    pub screen_lines: usize,
    pub columns: usize,
}

impl GraphicsContext {
    pub fn from_term<T: EventListener>(term: &Term<T>, cell: (u16, u16)) -> Self {
        let point = term.grid().cursor.point;
        Self {
            cursor: (point.line.0.max(0) as usize, point.column.0),
            cell: (u32::from(cell.0).max(1), u32::from(cell.1).max(1)),
            alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
            screen_lines: term.screen_lines(),
            columns: term.columns(),
        }
    }
}

/// Where placements are on the visible viewport, captured with the terminal locked.
#[derive(Default)]
pub struct GraphicsView {
    /// Placement uid -> (viewport row, column) of anchored placements.
    anchors: HashMap<u64, (i64, i64)>,
    /// (image id, virtual placement id) -> (viewport row, column) of the
    /// top-left corner of the placeholder images on the viewport: the
    /// minimum row and the minimum column over all of them, as the kitty
    /// specification defines the position of a virtual parent placement.
    virtual_origins: HashMap<(u32, u32), (i64, i64)>,
    alt_screen: bool,
    display_offset: usize,
}

impl GraphicsView {
    /// `cells` are the visible cells (used to find Unicode placeholders that
    /// relative placements may be attached to).
    pub fn capture<T: EventListener>(
        graphics: &KittyGraphics,
        term: &Term<T>,
        cell: (u32, u32),
        cells: &[CellSnapshot],
    ) -> Self {
        let alt_screen = term.mode().contains(TermMode::ALT_SCREEN);
        let display_offset = term.grid().display_offset();
        let mut view = Self {
            anchors: HashMap::new(),
            virtual_origins: HashMap::new(),
            alt_screen,
            display_offset,
        };
        if graphics.has_virtual_parents() {
            for snapshot in cells {
                let Some(placeholder) = &snapshot.placeholder else {
                    continue;
                };
                let Some(placement) = graphics.virtual_placement_for(placeholder) else {
                    continue;
                };
                let origin = (
                    snapshot.row as i64 - i64::from(placeholder.row),
                    snapshot.column as i64 - i64::from(placeholder.column),
                );
                view.virtual_origins
                    .entry((placement.image_id, placement.placement_id))
                    .and_modify(|current| {
                        current.0 = current.0.min(origin.0);
                        current.1 = current.1.min(origin.1);
                    })
                    .or_insert(origin);
            }
        }
        // A parent scrolled out above the viewport can still have children
        // in it: look for the parents not found on screen up to a screen
        // higher (only when there are such parents).
        if graphics.has_virtual_parents() {
            let missing = graphics.placements.iter().any(|placement| {
                matches!(
                    graphics.relative_offset(placement),
                    Some((_, Root::Virtual { image_id, placement_id }))
                        if !view.virtual_origins.contains_key(&(image_id, placement_id))
                )
            });
            if missing {
                let lines = term.screen_lines() as i32;
                let top = -(display_offset as i32) - lines;
                for (key, (line, column)) in
                    scan_virtual_origins(graphics, term, top, -(display_offset as i32) - 1)
                {
                    view.virtual_origins
                        .entry(key)
                        .or_insert((line + display_offset as i64, column));
                }
            }
        }
        if alt_screen || !graphics.has_anchored_placements() {
            return view;
        }
        let lookback = graphics.max_anchored_rows(cell) as i32;
        let top = -(display_offset as i32) - lookback;
        let bottom = term.screen_lines() as i32 - display_offset as i32 - 1;
        for (uid, (line, column)) in scan_anchors(term, top, bottom) {
            view.anchors
                .insert(uid, (line + display_offset as i64, column));
        }
        view
    }
}

#[derive(Debug, Default)]
pub struct KittyUpdate {
    pub response: Option<Vec<u8>>,
    pub changed: bool,
    pub cursor_advance: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    /// Anchored to a grid cell marked with a hyperlink carrying the placement uid.
    Cell,
    /// Anchored to screen coordinates on the alternate screen.
    Screen { row: usize, column: usize },
    /// Relative placement (`P`/`Q`): `h` columns and `v` rows from the
    /// top-left cell of the parent placement, wherever the parent is.
    Relative {
        parent_image: u32,
        parent_placement: u32,
        h: i32,
        v: i32,
    },
}

/// The non-relative placement at the start of a chain of relative ones.
#[derive(Clone, Copy, Debug)]
enum Root<'a> {
    Placement(&'a Placement),
    /// A `U=1` virtual placement, positioned by its placeholder cells.
    Virtual {
        image_id: u32,
        placement_id: u32,
    },
}

#[derive(Clone, Debug)]
struct Placement {
    uid: u64,
    image_id: u32,
    placement_id: u32,
    anchor: Anchor,
    columns: Option<u32>,
    rows: Option<u32>,
    crop: (u32, u32, u32, u32),
    x_offset: i32,
    y_offset: i32,
    z: i32,
}

/// A `U=1` placement: an invisible prototype that Unicode placeholder
/// cells (U+10EEEE) in the text refer to.
#[derive(Clone, Debug, PartialEq, Eq)]
struct VirtualPlacement {
    image_id: u32,
    placement_id: u32,
    /// Size of the placeholder area in cells; `None` derives it from the
    /// image size.
    columns: Option<u32>,
    rows: Option<u32>,
}

/// A decoded Unicode placeholder cell; see `crate::terminal::screen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placeholder {
    pub image_id: u32,
    /// 0 means "any virtual placement of the image".
    pub placement_id: u32,
    pub row: u32,
    pub column: u32,
}

/// One frame of an image. Frame 1 (index 0) is the root frame; all frames
/// have the root frame's size.
struct Frame {
    image: RgbaImage,
    /// Milliseconds the frame stays before the next one; 0 is gapless.
    gap: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AnimationState {
    #[default]
    Stopped,
    /// Runs, but waits on the last frame for more frames (`s=2`).
    Loading,
    /// Runs and loops (`s=3`).
    Running,
}

struct StoredImage {
    frames: Vec<Frame>,
    /// Index of the frame on display.
    current: usize,
    state: AnimationState,
    /// Wraps from the last frame to the first still allowed; `None` loops
    /// forever.
    loops_left: Option<u32>,
    /// When the current frame was shown.
    shown_at: Instant,
    number: Option<u32>,
    sequence: u64,
}

impl StoredImage {
    fn new(image: RgbaImage, number: Option<u32>, sequence: u64) -> Self {
        Self {
            frames: vec![Frame {
                image,
                gap: DEFAULT_GAP_MS,
            }],
            current: 0,
            state: AnimationState::Stopped,
            loops_left: None,
            shown_at: Instant::now(),
            number,
            sequence,
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        self.frames[0].image.dimensions()
    }

    fn displayed(&self) -> &RgbaImage {
        &self.frames[self.current.min(self.frames.len() - 1)].image
    }

    fn bytes(&self) -> usize {
        self.frames
            .iter()
            .map(|frame| frame.image.as_raw().len())
            .sum()
    }

    fn animates(&self) -> bool {
        self.state != AnimationState::Stopped
            && self.frames.len() > 1
            && self.frames.iter().any(|frame| frame.gap > 0)
    }

    /// Moves the animation forward to `now`; returns whether the frame on
    /// display changed.
    fn advance(&mut self, now: Instant) -> bool {
        if !self.animates() {
            return false;
        }
        let mut moved = false;
        for _ in 0..self.frames.len() * 2 {
            let gap = self.frames[self.current].gap;
            let due = self.shown_at + Duration::from_millis(gap.into());
            if gap > 0 && now < due {
                break;
            }
            if self.current + 1 == self.frames.len() {
                if self.state == AnimationState::Loading {
                    break;
                }
                match self.loops_left {
                    Some(0) => {
                        self.state = AnimationState::Stopped;
                        break;
                    }
                    Some(left) => self.loops_left = Some(left - 1),
                    None => {}
                }
                self.current = 0;
            } else {
                self.current += 1;
            }
            // Gapless frames take no time.
            if gap > 0 {
                self.shown_at = due;
            }
            moved = true;
        }
        // Far behind (the window was idle): continue from now instead of
        // racing through the missed frames.
        let gap = Duration::from_millis(self.frames[self.current].gap.into());
        if self.shown_at + gap <= now && self.animates() {
            self.shown_at = now;
        }
        moved
    }

    /// When the frame on display changes next, if the animation runs.
    fn next_change(&self) -> Option<Instant> {
        if !self.animates() {
            return None;
        }
        let last = self.current + 1 == self.frames.len();
        if last && self.state == AnimationState::Loading {
            return None;
        }
        Some(self.shown_at + Duration::from_millis(self.frames[self.current].gap.into()))
    }
}

struct PendingUpload {
    fields: Fields,
    data: Vec<u8>,
}

/// Scaled-image cache key: image id, image data sequence, frame index,
/// source crop `(x, y, width, height)` and target size.
type ScaledKey = (u32, u64, usize, (u32, u32, u32, u32), u32, u32);

#[derive(Default)]
pub struct KittyGraphics {
    images: HashMap<u32, StoredImage>,
    placements: Vec<Placement>,
    virtual_placements: Vec<VirtualPlacement>,
    pending: HashMap<u32, PendingUpload>,
    implicit_upload_id: Option<u32>,
    next_image_id: u32,
    next_placement_id: u32,
    next_uid: u64,
    sequence: u64,
    scaled: HashMap<ScaledKey, Arc<Vec<[u8; 4]>>>,
    scaled_pixels: usize,
    /// Bumped on every change that can alter what is drawn.
    generation: u64,
}

type Fields = HashMap<String, String>;

impl KittyGraphics {
    pub fn has_placements(&self) -> bool {
        !self.placements.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn has_virtual_placements(&self) -> bool {
        !self.virtual_placements.is_empty()
    }

    /// Creates or replaces the virtual placement described by `fields`.
    fn add_virtual_placement(&mut self, image_id: u32, fields: &Fields) -> Result<(), String> {
        if fields.contains_key("P") || fields.contains_key("Q") {
            return Err("EINVAL:virtual placements cannot be relative".to_owned());
        }
        let placement = VirtualPlacement {
            image_id,
            placement_id: field_u32(fields, "p").unwrap_or(0),
            columns: field_u32(fields, "c").filter(|value| *value > 0),
            rows: field_u32(fields, "r").filter(|value| *value > 0),
        };
        if placement.columns.is_some_and(|c| c > 10_000)
            || placement.rows.is_some_and(|r| r > 10_000)
        {
            return Err("EINVAL:placeholder area is too large".to_owned());
        }
        // Same image and (non-zero) placement id: the new one replaces it.
        if placement.placement_id != 0 {
            self.virtual_placements.retain(|existing| {
                !(existing.image_id == image_id && existing.placement_id == placement.placement_id)
            });
        }
        if self.virtual_placements.len() >= MAX_PLACEMENTS {
            self.virtual_placements.remove(0);
        }
        self.virtual_placements.push(placement);
        Ok(())
    }

    /// Draws the part of an image that the placeholder cell at `origin`
    /// shows. The image is fitted into the virtual placement's cell area,
    /// keeping its aspect ratio, centred, and alpha-blended over what is
    /// already in the buffer (the cell background). Returns `false` when no
    /// matching image/virtual placement exists.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_placeholder(
        &mut self,
        buffer: &mut [u32],
        screen: (u32, u32),
        clip: (i32, i32, i32, i32),
        origin: (i32, i32),
        cell: (u32, u32),
        placeholder: &Placeholder,
    ) -> bool {
        let Some(placement) = self.virtual_placement_for(placeholder).cloned() else {
            return false;
        };
        let Some((image_width, image_height)) = self
            .images
            .get(&placement.image_id)
            .map(StoredImage::dimensions)
        else {
            return false;
        };
        let (cell_width, cell_height) = (cell.0.max(1), cell.1.max(1));
        let (columns, rows) = placeholder_area(
            &placement,
            (image_width, image_height),
            (cell_width, cell_height),
        );
        if placeholder.row >= rows || placeholder.column >= columns {
            return true;
        }
        let box_width = u64::from(columns) * u64::from(cell_width);
        let box_height = u64::from(rows) * u64::from(cell_height);
        // Fit preserving the aspect ratio.
        let (draw_width, draw_height) =
            if u64::from(image_width) * box_height > u64::from(image_height) * box_width {
                (
                    box_width,
                    (u64::from(image_height) * box_width / u64::from(image_width)).max(1),
                )
            } else {
                (
                    (u64::from(image_width) * box_height / u64::from(image_height)).max(1),
                    box_height,
                )
            };
        if draw_width * draw_height > MAX_IMAGE_PIXELS {
            return false;
        }
        let (draw_width, draw_height) = (draw_width as u32, draw_height as u32);
        let offset_x = ((box_width - u64::from(draw_width)) / 2) as i64;
        let offset_y = ((box_height - u64::from(draw_height)) / 2) as i64;
        let Some(pixels) = self.scaled_image(
            placement.image_id,
            (0, 0, image_width, image_height),
            draw_width,
            draw_height,
        ) else {
            return false;
        };
        let cell_left = i64::from(placeholder.column) * i64::from(cell_width);
        let cell_top = i64::from(placeholder.row) * i64::from(cell_height);
        let (clip_left, clip_top, clip_right, clip_bottom) = clip;
        let clip_right = clip_right.min(screen.0 as i32);
        let clip_bottom = clip_bottom.min(screen.1 as i32);
        for py in 0..cell_height as i32 {
            let y = origin.1 + py;
            if y < clip_top.max(0) || y >= clip_bottom {
                continue;
            }
            let source_y = cell_top + i64::from(py) - offset_y;
            if source_y < 0 || source_y >= i64::from(draw_height) {
                continue;
            }
            for px in 0..cell_width as i32 {
                let x = origin.0 + px;
                if x < clip_left.max(0) || x >= clip_right {
                    continue;
                }
                let source_x = cell_left + i64::from(px) - offset_x;
                if source_x < 0 || source_x >= i64::from(draw_width) {
                    continue;
                }
                let source = pixels[source_y as usize * draw_width as usize + source_x as usize];
                blend(
                    &mut buffer[y as usize * screen.0 as usize + x as usize],
                    source,
                );
            }
        }
        true
    }

    /// The virtual placement a placeholder cell refers to: the given one, or
    /// the latest virtual placement of the image when the cell names none.
    fn virtual_placement_for(&self, placeholder: &Placeholder) -> Option<&VirtualPlacement> {
        self.virtual_placements.iter().rev().find(|candidate| {
            candidate.image_id == placeholder.image_id
                && (placeholder.placement_id == 0
                    || candidate.placement_id == placeholder.placement_id)
        })
    }

    fn find_virtual(&self, image_id: u32, placement_id: u32) -> Option<&VirtualPlacement> {
        if placement_id == 0 {
            return None;
        }
        self.virtual_placements.iter().rev().find(|candidate| {
            candidate.image_id == image_id && candidate.placement_id == placement_id
        })
    }

    /// Whether some relative placement hangs from a virtual placement.
    fn has_virtual_parents(&self) -> bool {
        !self.virtual_placements.is_empty()
            && self.placements.iter().any(|placement| {
                matches!(
                    self.relative_offset(placement),
                    Some((_, Root::Virtual { .. }))
                )
            })
    }

    fn has_anchored_placements(&self) -> bool {
        self.placements
            .iter()
            .any(|placement| placement.anchor == Anchor::Cell)
    }

    /// How many rows above the viewport an anchor can be while something it
    /// positions (the placement itself or a relative child) is still visible.
    fn max_anchored_rows(&self, cell: (u32, u32)) -> u32 {
        self.placements
            .iter()
            .filter_map(|placement| {
                let rows = placement_extent(placement, cell).1.div_ceil(cell.1.max(1));
                let (offset, Root::Placement(root)) = self.relative_offset(placement)? else {
                    return None;
                };
                (root.anchor == Anchor::Cell).then(|| (i64::from(rows) + offset.0).max(0) as u32)
            })
            .max()
            .unwrap_or(0)
            .min(10_000)
    }

    /// The latest placement with these ids (placement id 0 never matches).
    fn find_placement(&self, image_id: u32, placement_id: u32) -> Option<&Placement> {
        if placement_id == 0 {
            return None;
        }
        self.placements.iter().rev().find(|placement| {
            placement.image_id == image_id && placement.placement_id == placement_id
        })
    }

    /// Follows relative placements up to their root placement; returns the
    /// accumulated (rows, columns) offset and the root. `None` when a parent
    /// is missing or the chain is too deep.
    fn relative_offset<'a>(&'a self, placement: &'a Placement) -> Option<((i64, i64), Root<'a>)> {
        let mut current = placement;
        let mut offset = (0i64, 0i64);
        for _ in 0..=MAX_RELATIVE_DEPTH {
            match current.anchor {
                Anchor::Relative {
                    parent_image,
                    parent_placement,
                    h,
                    v,
                } => {
                    offset.0 += i64::from(v);
                    offset.1 += i64::from(h);
                    match self.find_placement(parent_image, parent_placement) {
                        Some(parent) => current = parent,
                        None => {
                            let parent = self.find_virtual(parent_image, parent_placement)?;
                            return Some((
                                offset,
                                Root::Virtual {
                                    image_id: parent.image_id,
                                    placement_id: parent.placement_id,
                                },
                            ));
                        }
                    }
                }
                _ => return Some((offset, Root::Placement(current))),
            }
        }
        None
    }

    /// Position of a placement given the positions of non-relative ones.
    fn resolve_position(
        &self,
        placement: &Placement,
        base: &dyn Fn(Root) -> Option<(i64, i64)>,
    ) -> Option<(i64, i64)> {
        let ((rows, columns), root) = self.relative_offset(placement)?;
        let (row, column) = base(root)?;
        Some((row + rows, column + columns))
    }

    /// Validates `P`/`Q` (and `H`/`V`) for a new placement of
    /// `image_id`/`placement_id` and returns its anchor.
    fn relative_anchor(
        &self,
        image_id: u32,
        placement_id: u32,
        fields: &Fields,
    ) -> Result<Anchor, String> {
        let parent_image = field_u32(fields, "P")
            .filter(|id| *id > 0)
            .ok_or("EINVAL:relative placements need a parent image id (P)")?;
        let parent_placement = field_u32(fields, "Q")
            .filter(|id| *id > 0)
            .ok_or("EINVAL:relative placements need a parent placement id (Q)")?;
        let offset = |name: &str| {
            fields
                .get(name)
                .map_or(Ok(0), |value| value.parse::<i32>())
                .map_err(|_| format!("EINVAL:invalid relative offset `{name}`"))
        };
        let (h, v) = (offset("H")?, offset("V")?);
        let is_self = |image: u32, placement: u32| {
            placement_id != 0 && image == image_id && placement == placement_id
        };
        if is_self(parent_image, parent_placement) {
            return Err("ECYCLE:a placement cannot be its own parent".to_owned());
        }
        let anchor = Anchor::Relative {
            parent_image,
            parent_placement,
            h,
            v,
        };
        let Some(mut current) = self.find_placement(parent_image, parent_placement) else {
            // A virtual (U=1) placement can be a parent; it is never relative
            // itself, so the chain ends there.
            return if self.find_virtual(parent_image, parent_placement).is_some() {
                Ok(anchor)
            } else {
                Err("ENOPARENT:the parent placement does not exist".to_owned())
            };
        };
        let mut depth = 1;
        loop {
            if is_self(current.image_id, current.placement_id) {
                return Err("ECYCLE:the placement would become its own ancestor".to_owned());
            }
            let Anchor::Relative {
                parent_image,
                parent_placement,
                ..
            } = current.anchor
            else {
                break;
            };
            depth += 1;
            if depth > MAX_RELATIVE_DEPTH {
                return Err("ETOODEEP:the chain of relative placements is too long".to_owned());
            }
            match self.find_placement(parent_image, parent_placement) {
                Some(parent) => current = parent,
                None if self.find_virtual(parent_image, parent_placement).is_some() => break,
                None => return Err("ENOPARENT:the parent placement does not exist".to_owned()),
            }
        }
        Ok(anchor)
    }

    /// Removes relative placements whose parent no longer exists (and their
    /// own children, transitively). As the specification requires, an image
    /// that loses its last placement this way is deleted as well.
    fn prune_relative_orphans(&mut self) {
        let mut orphaned_images = HashSet::new();
        loop {
            let parents = self
                .placements
                .iter()
                .filter(|placement| placement.placement_id != 0)
                .map(|placement| (placement.image_id, placement.placement_id))
                .chain(
                    self.virtual_placements
                        .iter()
                        .filter(|placement| placement.placement_id != 0)
                        .map(|placement| (placement.image_id, placement.placement_id)),
                )
                .collect::<HashSet<_>>();
            let before = self.placements.len();
            self.placements.retain(|placement| match placement.anchor {
                Anchor::Relative {
                    parent_image,
                    parent_placement,
                    ..
                } => {
                    let keep = parents.contains(&(parent_image, parent_placement));
                    if !keep {
                        orphaned_images.insert(placement.image_id);
                    }
                    keep
                }
                _ => true,
            });
            if self.placements.len() == before {
                break;
            }
        }
        let unplaced = orphaned_images
            .into_iter()
            .filter(|id| !self.is_referenced(*id))
            .collect::<Vec<_>>();
        if !unplaced.is_empty() {
            for id in unplaced {
                self.images.remove(&id);
            }
            self.drop_orphaned_cache();
        }
    }

    /// Advances running animations of images that are on display. Returns
    /// whether any displayed frame changed and when the next change is due.
    pub fn advance_animations(&mut self, now: Instant) -> (bool, Option<Instant>) {
        let referenced = self
            .placements
            .iter()
            .map(|placement| placement.image_id)
            .chain(
                self.virtual_placements
                    .iter()
                    .map(|placement| placement.image_id),
            )
            .collect::<HashSet<_>>();
        let mut changed = false;
        let mut deadline: Option<Instant> = None;
        for (id, stored) in &mut self.images {
            if !referenced.contains(id) {
                continue;
            }
            changed |= stored.advance(now);
            if let Some(due) = stored.next_change() {
                deadline = Some(deadline.map_or(due, |current| current.min(due)));
            }
        }
        if changed {
            self.generation += 1;
        }
        (changed, deadline)
    }

    /// Executes one Kitty graphics command (the APC payload starting with `G`).
    pub fn handle<T: EventListener>(
        &mut self,
        command: &[u8],
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) -> KittyUpdate {
        if !context.alt_screen {
            // Images of the alternate screen are discarded once it is left.
            let before = self.placements.len();
            self.placements
                .retain(|placement| !matches!(placement.anchor, Anchor::Screen { .. }));
            self.prune_relative_orphans();
            if before != self.placements.len() {
                self.drop_orphaned_cache();
                self.generation += 1;
            }
        }
        let (header, payload) = split_command(command);
        let fields = match parse_fields(header) {
            Ok(fields) => fields,
            Err(_) => return KittyUpdate::default(),
        };
        let quiet = field_u32(&fields, "q").unwrap_or(0);
        let result = self.handle_inner(fields.clone(), payload, context, term);
        if debug_enabled() {
            eprintln!(
                "[kitty] {} +{}B -> {}",
                String::from_utf8_lossy(header),
                payload.len(),
                match &result {
                    Ok(_) => "OK".to_owned(),
                    Err(error) => error.clone(),
                }
            );
        }
        if result.as_ref().is_ok_and(|update| update.changed) {
            self.generation += 1;
        }
        match result {
            Ok(mut update) => {
                if quiet >= 1 {
                    update.response = None;
                }
                update
            }
            Err(error) => {
                if !error.starts_with("EBADF") {
                    eprintln!("Rocky Kitty Graphics: {error}");
                }
                // kitty answers no delete command, no unknown action and,
                // for animation control, only a missing image; other
                // errors are only logged there. Answering more would put
                // unexpected text in front of programs (and, through tmux,
                // in the shell).
                let action = fields.get("a").map(String::as_str).unwrap_or("t");
                let answered = match action {
                    "t" | "T" | "p" | "q" | "f" | "c" => true,
                    "a" => error.starts_with("ENOENT:unknown image"),
                    _ => false,
                };
                let status = if error.contains(':') {
                    error
                } else {
                    format!("EINVAL:{error}")
                };
                // Errors abort the failed upload, including the chunked
                // upload in progress when a continuation chunk fails.
                if let Some(id) = field_u32(&fields, "i").or(self.implicit_upload_id) {
                    self.pending.remove(&id);
                    if self.implicit_upload_id == Some(id) {
                        self.implicit_upload_id = None;
                    }
                }
                KittyUpdate {
                    response: (quiet < 2 && answered)
                        .then(|| response_for(&fields, None, &status))
                        .flatten(),
                    changed: false,
                    cursor_advance: None,
                }
            }
        }
    }

    fn handle_inner<T: EventListener>(
        &mut self,
        mut fields: Fields,
        payload: &[u8],
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) -> Result<KittyUpdate, String> {
        if fields.contains_key("i")
            && fields.contains_key("I")
            && field_u32(&fields, "i") != Some(0)
        {
            return Err("EINVAL:image id and image number are mutually exclusive".to_owned());
        }
        let action = fields.get("a").cloned().unwrap_or_else(|| "t".to_owned());
        match action.as_str() {
            "q" => self.query(&fields, payload),
            "t" | "T" | "f" => self.transmit(&mut fields, payload, context, term),
            "p" => {
                let id = self.resolve_image_id(&fields)?;
                fields.insert("i".to_owned(), id.to_string());
                let image_size = self
                    .images
                    .get(&id)
                    .map(StoredImage::dimensions)
                    .ok_or_else(|| format!("ENOENT:unknown image id {id}"))?;
                if is_virtual(&fields) {
                    self.add_virtual_placement(id, &fields)?;
                    return Ok(KittyUpdate {
                        response: response_for(&fields, Some(id), "OK"),
                        changed: true,
                        cursor_advance: None,
                    });
                }
                let placement = self.prepare_placement(id, image_size, &fields, context)?;
                let advance = cursor_advance(&placement, context.cell, &fields);
                self.commit_placement(placement, context, term);
                Ok(KittyUpdate {
                    response: response_for(&fields, Some(id), "OK"),
                    changed: true,
                    cursor_advance: advance,
                })
            }
            "d" => {
                self.delete(&fields, context, term)?;
                Ok(KittyUpdate {
                    response: None,
                    changed: true,
                    cursor_advance: None,
                })
            }
            "a" => self.control_animation(&fields, Instant::now()),
            "c" => self.compose(&fields),
            other => Err(format!("unsupported graphics action {other:?}")),
        }
    }

    fn query(&mut self, fields: &Fields, payload: &[u8]) -> Result<KittyUpdate, String> {
        if let Some(feature) = fields.get("e") {
            if feature != "T" {
                return Err(format!("ENOTSUP:unsupported feature query {feature}"));
            }
            let id = field_u32(fields, "i").unwrap_or(0);
            let cursor_movement = if fields.get("C").is_some_and(|value| value == "1") {
                ",C=1"
            } else {
                ""
            };
            let placeholders = if is_virtual(fields) { ",U=1" } else { "" };
            return Ok(KittyUpdate {
                response: Some(
                    format!("\x1b_Gi={id},e=T{cursor_movement}{placeholders};OK\x1b\\")
                        .into_bytes(),
                ),
                changed: false,
                cursor_advance: None,
            });
        }
        // A query transmits and decodes the image without storing it.
        let data = read_transfer(fields, payload)?;
        let data = decompress(fields, data)?;
        decode_image(fields, &data)?;
        Ok(KittyUpdate {
            response: response_for(fields, None, "OK"),
            changed: false,
            cursor_advance: None,
        })
    }

    fn transmit<T: EventListener>(
        &mut self,
        fields: &mut Fields,
        payload: &[u8],
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) -> Result<KittyUpdate, String> {
        let more = field_u32(fields, "m").unwrap_or(0) == 1;
        let supplied_id = field_u32(fields, "i").filter(|id| *id != 0);
        let number = field_u32(fields, "I").filter(|number| *number != 0);

        // Continuation chunks carry only `m` (and `q`); they belong to the
        // upload in progress.
        let continuing = self.implicit_upload_id.filter(|id| {
            supplied_id.is_none_or(|supplied| supplied == *id) && self.pending.contains_key(id)
        });
        let editing_frame = fields.get("a").is_some_and(|action| action == "f");
        let id = match (continuing, supplied_id) {
            (Some(id), _) => id,
            // Frame edits target an existing image, also when it is named by
            // its image number.
            (None, _) if editing_frame && !self.pending.contains_key(&supplied_id.unwrap_or(0)) => {
                let id = self.resolve_image_id(fields)?;
                if !self.images.contains_key(&id) {
                    return Err(format!("ENOENT:unknown image id {id}"));
                }
                id
            }
            (None, Some(id)) if self.pending.contains_key(&id) => id,
            (None, Some(id)) => id,
            (None, None) => self.allocate_image_id(),
        };

        if let Some(pending) = self.pending.get_mut(&id) {
            let chunk = PAYLOAD
                .decode(payload)
                .map_err(|_| "invalid base64 image data".to_owned())?;
            append_limited(&mut pending.data, &chunk)?;
            if more {
                return Ok(KittyUpdate::default());
            }
            let pending = self.pending.remove(&id).expect("pending upload exists");
            self.implicit_upload_id = None;
            *fields = pending.fields;
            return self.finish_transmission(id, fields, pending.data, context, term);
        }

        fields.insert("i".to_owned(), id.to_string());
        if more {
            if fields.get("t").is_some_and(|medium| medium != "d") {
                return Err("chunked transfers are only valid for direct data".to_owned());
            }
            if self.pending.len() >= MAX_PENDING_UPLOADS {
                return Err("too many simultaneous chunked transfers".to_owned());
            }
            let chunk = PAYLOAD
                .decode(payload)
                .map_err(|_| "invalid base64 image data".to_owned())?;
            let mut data = Vec::new();
            append_limited(&mut data, &chunk)?;
            if supplied_id.is_none() {
                fields.remove("i");
                if let Some(number) = number {
                    fields.insert("I".to_owned(), number.to_string());
                }
            }
            fields.insert("__id".to_owned(), id.to_string());
            self.pending.insert(
                id,
                PendingUpload {
                    fields: fields.clone(),
                    data,
                },
            );
            self.implicit_upload_id = Some(id);
            return Ok(KittyUpdate::default());
        }
        if supplied_id.is_none() {
            fields.remove("i");
        }
        fields.insert("__id".to_owned(), id.to_string());
        let data = read_transfer(fields, payload)?;
        self.finish_transmission(id, fields, data, context, term)
    }

    fn finish_transmission<T: EventListener>(
        &mut self,
        id: u32,
        fields: &mut Fields,
        data: Vec<u8>,
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) -> Result<KittyUpdate, String> {
        let data = decompress(fields, data)?;
        let image = decode_image(fields, &data)?;
        let number = field_u32(fields, "I").filter(|number| *number != 0);
        let action = fields.get("a").cloned().unwrap_or_else(|| "t".to_owned());
        if action == "f" {
            self.load_frame(id, fields, &image)?;
            return Ok(KittyUpdate {
                response: response_for(fields, Some(id), "OK"),
                changed: true,
                cursor_advance: None,
            });
        }
        let virtual_placement = action == "T" && is_virtual(fields);
        let placement = if action == "T" && !virtual_placement {
            Some(self.prepare_placement(id, image.dimensions(), fields, context)?)
        } else {
            None
        };
        // Replacing an image's data removes all its existing placements,
        // virtual ones included (kitty frees every reference of the image),
        // and so the placements hanging from them.
        self.placements.retain(|placement| placement.image_id != id);
        self.virtual_placements
            .retain(|placement| placement.image_id != id);
        self.prune_relative_orphans();
        self.insert_image(id, image, number)?;
        if virtual_placement {
            self.add_virtual_placement(id, fields)?;
        }
        let advance = placement.map(|placement| {
            let advance = cursor_advance(&placement, context.cell, fields);
            self.commit_placement(placement, context, term);
            advance
        });
        Ok(KittyUpdate {
            response: response_for(fields, Some(id), "OK"),
            changed: true,
            cursor_advance: advance.flatten(),
        })
    }

    /// `a=f`: loads `patch` into an animation frame. With `r` it edits frame
    /// `r` (1 is the root frame); without it a new frame is appended, starting
    /// as a copy of frame `c` or filled with the RGBA colour `Y` (default
    /// transparent). `x`,`y` position the data, `X=1` replaces pixels
    /// instead of alpha blending, and `z` sets the frame's gap in
    /// milliseconds (negative: gapless; 0: unchanged).
    fn load_frame(&mut self, id: u32, fields: &Fields, patch: &RgbaImage) -> Result<(), String> {
        let (width, height, count) = self
            .images
            .get(&id)
            .map(|stored| {
                let (width, height) = stored.dimensions();
                (width, height, stored.frames.len())
            })
            .ok_or_else(|| format!("ENOENT:unknown image id {id}"))?;
        let x = field_u32(fields, "x").unwrap_or(0);
        let y = field_u32(fields, "y").unwrap_or(0);
        if x >= width || y >= height {
            return Err("EINVAL:frame data starts outside the image".to_owned());
        }
        let gap = parse_gap(fields)?;
        let index = match field_u32(fields, "r").filter(|frame| *frame > 0) {
            Some(frame) if frame as usize <= count => frame as usize - 1,
            Some(frame) => return Err(format!("ENOENT:frame {frame} does not exist")),
            None => {
                if count >= MAX_FRAMES {
                    return Err("ENOSPC:too many animation frames".to_owned());
                }
                let base = field_u32(fields, "c").filter(|frame| *frame > 0);
                if let Some(frame) = base
                    && frame as usize > count
                {
                    return Err(format!("ENOENT:base frame {frame} does not exist"));
                }
                self.make_room(width as usize * height as usize * 4, Some(id))?;
                let stored = self.images.get_mut(&id).expect("image exists");
                let image = match base {
                    Some(frame) => stored.frames[frame as usize - 1].image.clone(),
                    None => {
                        let color = field_u32(fields, "Y").unwrap_or(0);
                        RgbaImage::from_pixel(width, height, image::Rgba(color.to_be_bytes()))
                    }
                };
                stored.frames.push(Frame {
                    image,
                    gap: DEFAULT_GAP_MS,
                });
                stored.frames.len() - 1
            }
        };
        let replace = field_u32(fields, "X") == Some(1);
        self.sequence += 1;
        let sequence = self.sequence;
        let stored = self.images.get_mut(&id).expect("image exists");
        paint(&mut stored.frames[index].image, patch, (x, y), replace);
        if let Some(gap) = gap {
            stored.frames[index].gap = gap;
        }
        // A new sequence number invalidates scaled copies of the image.
        stored.sequence = sequence;
        self.drop_orphaned_cache();
        Ok(())
    }

    /// `a=c`: composes the `w`x`h` rectangle at `X,Y` of frame `r` onto
    /// frame `c` at `x,y`, blending unless `C=1`.
    fn compose(&mut self, fields: &Fields) -> Result<KittyUpdate, String> {
        let id = self.resolve_image_id(fields)?;
        let stored = self
            .images
            .get_mut(&id)
            .ok_or_else(|| format!("ENOENT:unknown image id {id}"))?;
        let count = stored.frames.len();
        let frame = |name: &str| -> Result<usize, String> {
            let number = field_u32(fields, name)
                .filter(|frame| *frame > 0)
                .ok_or_else(|| format!("EINVAL:frame number `{name}` is required"))?;
            if number as usize > count {
                return Err(format!("ENOENT:frame {number} does not exist"));
            }
            Ok(number as usize - 1)
        };
        let source = frame("r")?;
        let destination = frame("c")?;
        let (image_width, image_height) = stored.dimensions();
        // As specified: `X`,`Y` locate the source rectangle and `x`,`y` the
        // destination.
        let x = field_u32(fields, "X").unwrap_or(0);
        let y = field_u32(fields, "Y").unwrap_or(0);
        let target_x = field_u32(fields, "x").unwrap_or(0);
        let target_y = field_u32(fields, "y").unwrap_or(0);
        let width = field_u32(fields, "w")
            .filter(|width| *width > 0)
            .unwrap_or(image_width.saturating_sub(x));
        let height = field_u32(fields, "h")
            .filter(|height| *height > 0)
            .unwrap_or(image_height.saturating_sub(y));
        let fits = |left: u32, top: u32| {
            u64::from(left) + u64::from(width) <= u64::from(image_width)
                && u64::from(top) + u64::from(height) <= u64::from(image_height)
        };
        if width == 0 || height == 0 || !fits(x, y) || !fits(target_x, target_y) {
            return Err("EINVAL:the rectangle is out of bounds".to_owned());
        }
        let overlap = x < target_x + width
            && target_x < x + width
            && y < target_y + height
            && target_y < y + height;
        if source == destination && overlap {
            return Err("EINVAL:source and destination rectangles overlap".to_owned());
        }
        let patch =
            image::imageops::crop_imm(&stored.frames[source].image, x, y, width, height).to_image();
        let replace = field_u32(fields, "C") == Some(1);
        paint(
            &mut stored.frames[destination].image,
            &patch,
            (target_x, target_y),
            replace,
        );
        self.sequence += 1;
        stored.sequence = self.sequence;
        self.drop_orphaned_cache();
        Ok(KittyUpdate {
            response: response_for(fields, Some(id), "OK"),
            changed: true,
            cursor_advance: None,
        })
    }

    /// `a=a`: animation control. `s` = 1 stop, 2 run waiting for more frames
    /// at the end, 3 run looping; `r` with `z` sets frame `r`'s gap; `c`
    /// shows frame `c`; `v` = 1 loops forever, n > 1 loops n - 1 times.
    fn control_animation(&mut self, fields: &Fields, now: Instant) -> Result<KittyUpdate, String> {
        let id = self.resolve_image_id(fields)?;
        let gap = parse_gap(fields)?;
        let stored = self
            .images
            .get_mut(&id)
            .ok_or_else(|| format!("ENOENT:unknown image id {id}"))?;
        let count = stored.frames.len();
        let existing = |number: u32| -> Result<usize, String> {
            if number as usize > count {
                Err(format!("ENOENT:frame {number} does not exist"))
            } else {
                Ok(number as usize - 1)
            }
        };
        if let Some(state) = field_u32(fields, "s").filter(|state| *state > 0) {
            let state = match state {
                1 => AnimationState::Stopped,
                2 => AnimationState::Loading,
                3 => AnimationState::Running,
                other => return Err(format!("EINVAL:unknown animation state {other}")),
            };
            if stored.state == AnimationState::Stopped && state != AnimationState::Stopped {
                stored.shown_at = now;
            }
            stored.state = state;
        }
        if let Some(frame) = field_u32(fields, "r").filter(|frame| *frame > 0) {
            let index = existing(frame)?;
            if let Some(gap) = gap {
                stored.frames[index].gap = gap;
            }
        }
        if let Some(frame) = field_u32(fields, "c").filter(|frame| *frame > 0) {
            stored.current = existing(frame)?;
            stored.shown_at = now;
        }
        match field_u32(fields, "v") {
            None | Some(0) => {}
            Some(1) => stored.loops_left = None,
            Some(loops) => stored.loops_left = Some(loops - 1),
        }
        // Like kitty, animation control never answers OK: kitten sends it
        // without `q`, and inside tmux an answer reaches the shell as typed
        // text.
        Ok(KittyUpdate {
            response: None,
            changed: true,
            cursor_advance: None,
        })
    }

    fn resolve_image_id(&self, fields: &Fields) -> Result<u32, String> {
        if let Some(id) = field_u32(fields, "i").filter(|id| *id != 0) {
            return Ok(id);
        }
        if let Some(number) = field_u32(fields, "I").filter(|number| *number != 0) {
            return self
                .images
                .iter()
                .filter(|(_, stored)| stored.number == Some(number))
                .max_by_key(|(_, stored)| stored.sequence)
                .map(|(id, _)| *id)
                .ok_or_else(|| format!("ENOENT:no image with number {number}"));
        }
        Err("an image id or image number is required".to_owned())
    }

    fn delete<T: EventListener>(
        &mut self,
        fields: &Fields,
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) -> Result<(), String> {
        // Any delete aborts partial uploads.
        self.pending.clear();
        self.implicit_upload_id = None;
        let target = fields.get("d").map(String::as_str).unwrap_or("a");
        let free_data = target.chars().next().is_some_and(char::is_uppercase);
        let lower = target.to_ascii_lowercase();
        let coordinate = |name: &str| field_u32(fields, name).filter(|value| *value > 0);
        let z = fields
            .get("z")
            .map(|value| value.parse::<i32>())
            .transpose()
            .map_err(|_| "invalid z-index".to_owned())?;
        let positions = self.screen_positions(context, term);
        let cell = context.cell;
        let extent_hit = |placement: &Placement, column: Option<usize>, row: Option<usize>| {
            let Some(&(top, left)) = positions.get(&placement.uid) else {
                return false;
            };
            let (width, height) = placement_extent(placement, cell);
            let right = left + i64::from(width.div_ceil(cell.0).max(1));
            let bottom = top + i64::from(height.div_ceil(cell.1).max(1));
            column.is_none_or(|x| (x as i64) >= left && (x as i64) < right)
                && row.is_none_or(|y| (y as i64) >= top && (y as i64) < bottom)
        };
        let mut removed = Vec::new();
        let mut remove_where = |graphics: &mut Self, predicate: &dyn Fn(&Placement) -> bool| {
            graphics.placements.retain(|placement| {
                let hit = predicate(placement);
                if hit {
                    removed.push(placement.image_id);
                }
                !hit
            });
        };
        match lower.as_str() {
            "a" => remove_where(self, &|placement| positions.contains_key(&placement.uid)),
            "i" | "n" => {
                let id = if lower == "i" {
                    field_u32(fields, "i")
                        .filter(|id| *id > 0)
                        .ok_or_else(|| "image deletion requires an image id".to_owned())?
                } else {
                    match self.resolve_image_id(fields) {
                        Ok(id) => id,
                        Err(_) => return Ok(()),
                    }
                };
                let placement_id = field_u32(fields, "p").filter(|id| *id > 0);
                remove_where(self, &|placement| {
                    placement.image_id == id
                        && placement_id.is_none_or(|p| placement.placement_id == p)
                });
                self.virtual_placements.retain(|placement| {
                    !(placement.image_id == id
                        && placement_id.is_none_or(|p| placement.placement_id == p))
                });
                if free_data && placement_id.is_none() {
                    removed.push(id);
                }
            }
            "c" => remove_where(self, &|placement| {
                extent_hit(placement, Some(context.cursor.1), Some(context.cursor.0))
            }),
            "p" | "q" => {
                let column = coordinate("x")
                    .ok_or("this delete target requires a positive x coordinate")?
                    as usize
                    - 1;
                let row = coordinate("y")
                    .ok_or("this delete target requires a positive y coordinate")?
                    as usize
                    - 1;
                if lower == "q" && z.is_none() {
                    return Err("this delete target requires a z-index".to_owned());
                }
                remove_where(self, &|placement| {
                    extent_hit(placement, Some(column), Some(row))
                        && (lower == "p" || z == Some(placement.z))
                });
            }
            "x" => {
                let column = coordinate("x")
                    .ok_or("this delete target requires a positive x coordinate")?
                    as usize
                    - 1;
                remove_where(self, &|placement| extent_hit(placement, Some(column), None));
            }
            "y" => {
                let row = coordinate("y")
                    .ok_or("this delete target requires a positive y coordinate")?
                    as usize
                    - 1;
                remove_where(self, &|placement| extent_hit(placement, None, Some(row)));
            }
            "z" => {
                let z = z.ok_or_else(|| "z-index deletion requires a z coordinate".to_owned())?;
                remove_where(self, &|placement| {
                    placement.z == z && positions.contains_key(&placement.uid)
                });
            }
            "r" => {
                let first = field_u32(fields, "x").unwrap_or(0);
                let last = field_u32(fields, "y").unwrap_or(0);
                if first > last {
                    return Err("invalid image id range".to_owned());
                }
                remove_where(self, &|placement| {
                    (first..=last).contains(&placement.image_id)
                });
                self.virtual_placements
                    .retain(|placement| !(first..=last).contains(&placement.image_id));
                if free_data {
                    removed.extend(
                        self.images
                            .keys()
                            .copied()
                            .filter(|id| (first..=last).contains(id)),
                    );
                }
            }
            "f" => {
                // Frames of the image named by `i` or `I`: frame `r` (default
                // 1, clamped to the last). An image's only frame is never
                // deleted by `d=f`; `d=F` deletes the whole image then.
                let Ok(id) = self.resolve_image_id(fields) else {
                    return Ok(());
                };
                let single = self.images.get(&id).map(|stored| stored.frames.len() == 1);
                match single {
                    None => {}
                    Some(true) if free_data => {
                        remove_where(self, &|placement| placement.image_id == id);
                        self.virtual_placements
                            .retain(|placement| placement.image_id != id);
                        removed.push(id);
                    }
                    Some(true) => {}
                    Some(false) => {
                        self.sequence += 1;
                        let sequence = self.sequence;
                        let stored = self.images.get_mut(&id).expect("image exists");
                        let count = stored.frames.len();
                        let index =
                            field_u32(fields, "r").unwrap_or(1).clamp(1, count as u32) as usize - 1;
                        stored.frames.remove(index);
                        if stored.current > index {
                            stored.current -= 1;
                        }
                        stored.current = stored.current.min(stored.frames.len() - 1);
                        stored.sequence = sequence;
                    }
                }
            }
            other => return Err(format!("unsupported delete target {other:?}")),
        }
        self.prune_relative_orphans();
        if free_data {
            for id in removed {
                self.remove_unplaced_image(id);
            }
        }
        self.drop_orphaned_cache();
        Ok(())
    }

    /// Screen positions (row, column) of every placement visible on the screen.
    fn screen_positions<T: EventListener>(
        &self,
        context: &GraphicsContext,
        term: &Term<T>,
    ) -> HashMap<u64, (i64, i64)> {
        let mut positions = HashMap::new();
        let anchored = if self.has_anchored_placements() && !context.alt_screen {
            let lookback = self.max_anchored_rows(context.cell) as i32;
            scan_anchors(term, -lookback, context.screen_lines as i32 - 1)
        } else {
            HashMap::new()
        };
        for placement in &self.placements {
            match placement.anchor {
                Anchor::Cell => {
                    if let Some(position) = anchored.get(&placement.uid) {
                        positions.insert(placement.uid, *position);
                    }
                }
                Anchor::Screen { row, column } if context.alt_screen => {
                    positions.insert(placement.uid, (row as i64, column as i64));
                }
                Anchor::Screen { .. } | Anchor::Relative { .. } => {}
            }
        }
        let base = positions.clone();
        // Virtual parents are positioned by their placeholder cells: on the
        // screen, or up to a screen above it for children hanging below.
        let virtual_origins = if self.has_virtual_parents() {
            let lines = context.screen_lines as i32;
            scan_virtual_origins(self, term, -lines, lines - 1)
        } else {
            HashMap::new()
        };
        for placement in &self.placements {
            if matches!(placement.anchor, Anchor::Relative { .. })
                && let Some(position) = self.resolve_position(placement, &|root| match root {
                    Root::Placement(root) => base.get(&root.uid).copied(),
                    Root::Virtual {
                        image_id,
                        placement_id,
                    } => virtual_origins.get(&(image_id, placement_id)).copied(),
                })
            {
                positions.insert(placement.uid, position);
            }
        }
        positions
    }

    fn is_referenced(&self, id: u32) -> bool {
        self.placements
            .iter()
            .any(|placement| placement.image_id == id)
            || self
                .virtual_placements
                .iter()
                .any(|placement| placement.image_id == id)
    }

    fn remove_unplaced_image(&mut self, id: u32) {
        if !self.is_referenced(id) {
            self.images.remove(&id);
        }
    }

    fn insert_image(
        &mut self,
        id: u32,
        image: RgbaImage,
        number: Option<u32>,
    ) -> Result<(), String> {
        self.images.remove(&id);
        self.make_room(image.as_raw().len(), None)?;
        self.sequence += 1;
        self.images
            .insert(id, StoredImage::new(image, number, self.sequence));
        self.drop_orphaned_cache();
        Ok(())
    }

    /// Evicts the oldest images without placements (never `keep`) until
    /// `incoming` more bytes fit in the quota.
    fn make_room(&mut self, incoming: usize, keep: Option<u32>) -> Result<(), String> {
        loop {
            let resident = self.images.values().map(StoredImage::bytes).sum::<usize>();
            if resident.saturating_add(incoming) <= MAX_IMAGE_BYTES {
                return Ok(());
            }
            let victim = self
                .images
                .iter()
                .filter(|(candidate, _)| {
                    Some(**candidate) != keep && !self.is_referenced(**candidate)
                })
                .min_by_key(|(_, stored)| stored.sequence)
                .map(|(id, _)| *id);
            match victim {
                Some(victim) => {
                    self.images.remove(&victim);
                }
                None => {
                    return Err("ENOSPC:resident Kitty images exceed the memory limit".to_owned());
                }
            }
        }
    }

    fn allocate_image_id(&mut self) -> u32 {
        loop {
            // Rocky-allocated ids live in the upper half to avoid clashing
            // with ids chosen by clients.
            self.next_image_id = self.next_image_id.wrapping_add(1).max(1);
            let candidate = self.next_image_id | 0x8000_0000;
            if !self.images.contains_key(&candidate) && !self.pending.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    fn prepare_placement(
        &mut self,
        image_id: u32,
        image_size: (u32, u32),
        fields: &Fields,
        context: &GraphicsContext,
    ) -> Result<Placement, String> {
        let relative = fields.contains_key("P") || fields.contains_key("Q");
        let placement_id = field_u32(fields, "p").unwrap_or(0);
        let mut placement = make_placement(image_id, placement_id, fields, image_size)?;
        if placement.x_offset < 0
            || placement.y_offset < 0
            || placement.x_offset as u32 >= context.cell.0
            || placement.y_offset as u32 >= context.cell.1
        {
            return Err(
                "placement offsets X/Y must be smaller than the cell dimensions".to_owned(),
            );
        }
        placement.anchor = if relative {
            self.relative_anchor(image_id, placement_id, fields)?
        } else if context.alt_screen {
            Anchor::Screen {
                row: context.cursor.0,
                column: context.cursor.1,
            }
        } else {
            Anchor::Cell
        };
        Ok(placement)
    }

    fn commit_placement<T: EventListener>(
        &mut self,
        mut placement: Placement,
        context: &GraphicsContext,
        term: &mut Term<T>,
    ) {
        self.next_uid += 1;
        placement.uid = self.next_uid;
        if placement.placement_id != 0 {
            self.placements.retain(|existing| {
                existing.image_id != placement.image_id
                    || existing.placement_id != placement.placement_id
            });
        } else {
            self.next_placement_id = self.next_placement_id.wrapping_add(1).max(1);
        }
        if placement.anchor == Anchor::Cell {
            let point = Point::new(
                Line(context.cursor.0.min(context.screen_lines.saturating_sub(1)) as i32),
                Column(context.cursor.1.min(context.columns.saturating_sub(1))),
            );
            let uid = placement.uid.to_string();
            term.grid_mut()[point].set_hyperlink(Some(Hyperlink::new(
                Some(uid.clone()),
                format!("{ANCHOR_SCHEME}{uid}"),
            )));
        }
        self.placements.push(placement);
        let anchored = self
            .placements
            .iter()
            .filter(|placement| placement.anchor == Anchor::Cell)
            .count();
        if anchored > 32 && anchored.is_power_of_two() {
            self.collect_lost_anchors(term);
        }
        while self.placements.len() > MAX_PLACEMENTS {
            self.placements.remove(0);
        }
        self.prune_relative_orphans();
    }

    /// Removes anchored placements whose anchor cell no longer exists anywhere
    /// in the grid (erased or scrolled out of the history).
    fn collect_lost_anchors<T: EventListener>(&mut self, term: &Term<T>) {
        let history = term.grid().history_size() as i32;
        let anchors = scan_anchors(term, -history, term.screen_lines() as i32 - 1);
        self.placements.retain(|placement| {
            placement.anchor != Anchor::Cell || anchors.contains_key(&placement.uid)
        });
        self.prune_relative_orphans();
        self.drop_orphaned_cache();
    }

    fn drop_orphaned_cache(&mut self) {
        let images = &self.images;
        self.scaled.retain(|key, _| {
            images
                .get(&key.0)
                .is_some_and(|stored| stored.sequence == key.1)
        });
        self.scaled_pixels = self.scaled.values().map(|pixels| pixels.len()).sum();
    }

    fn scaled_pixels(
        &mut self,
        placement: &Placement,
        width: u32,
        height: u32,
    ) -> Option<Arc<Vec<[u8; 4]>>> {
        self.scaled_image(placement.image_id, placement.crop, width, height)
    }

    /// Nearest-neighbour copy of `crop` of an image at `width`x`height`,
    /// cached until the image changes.
    fn scaled_image(
        &mut self,
        image_id: u32,
        crop: (u32, u32, u32, u32),
        width: u32,
        height: u32,
    ) -> Option<Arc<Vec<[u8; 4]>>> {
        let stored = self.images.get(&image_id)?;
        let key = (
            image_id,
            stored.sequence,
            stored.current,
            crop,
            width,
            height,
        );
        if let Some(pixels) = self.scaled.get(&key) {
            return Some(pixels.clone());
        }
        let pixel_count = (width as usize).checked_mul(height as usize)?;
        if pixel_count > MAX_IMAGE_PIXELS as usize {
            return None;
        }
        let (crop_x, crop_y, crop_width, crop_height) = crop;
        let mut pixels = Vec::with_capacity(pixel_count);
        for y in 0..height {
            let source_y =
                crop_y + (u64::from(y) * u64::from(crop_height) / u64::from(height)) as u32;
            for x in 0..width {
                let source_x =
                    crop_x + (u64::from(x) * u64::from(crop_width) / u64::from(width)) as u32;
                pixels.push(stored.displayed().get_pixel(source_x, source_y).0);
            }
        }
        let pixels = Arc::new(pixels);
        if self.scaled_pixels + pixel_count > MAX_SCALED_CACHE_PIXELS {
            self.scaled.clear();
            self.scaled_pixels = 0;
        }
        self.scaled_pixels += pixel_count;
        self.scaled.insert(key, pixels.clone());
        Some(pixels)
    }

    #[cfg(test)]
    pub fn render(
        &mut self,
        buffer: &mut [u32],
        screen: (u32, u32),
        cell: (u32, u32),
        above_text: bool,
        view: &GraphicsView,
    ) {
        self.render_with_clip(
            buffer,
            screen,
            cell,
            above_text,
            (0, 0),
            (0, 0, screen.0, screen.1),
            view,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_with_clip(
        &mut self,
        buffer: &mut [u32],
        screen: (u32, u32),
        cell: (u32, u32),
        above_text: bool,
        origin: (u32, u32),
        clip: (u32, u32, u32, u32),
        view: &GraphicsView,
    ) {
        let (screen_width, screen_height) = screen;
        if screen_width == 0 || screen_height == 0 || cell.0 == 0 || cell.1 == 0 {
            return;
        }
        let clip_right = i64::from(clip.0.saturating_add(clip.2).min(screen_width));
        let clip_bottom = i64::from(clip.1.saturating_add(clip.3).min(screen_height));
        let clip_left = i64::from(clip.0);
        let clip_top = i64::from(clip.1);
        if clip_left >= clip_right || clip_top >= clip_bottom {
            return;
        }
        let mut placements = self
            .placements
            .iter()
            .filter(|placement| (placement.z >= 0) == above_text)
            .filter_map(|placement| {
                let base = |root: Root| match root {
                    Root::Placement(root) => match root.anchor {
                        Anchor::Cell if !view.alt_screen => view.anchors.get(&root.uid).copied(),
                        Anchor::Screen { row, column } if view.alt_screen => {
                            Some((row as i64 + view.display_offset as i64, column as i64))
                        }
                        _ => None,
                    },
                    Root::Virtual {
                        image_id,
                        placement_id,
                    } => view.virtual_origins.get(&(image_id, placement_id)).copied(),
                };
                let position = self.resolve_position(placement, &base)?;
                Some((placement.clone(), position))
            })
            .collect::<Vec<_>>();
        placements.sort_by_key(|(placement, _)| (placement.z, placement.image_id));
        for (placement, (row, column)) in placements {
            let (draw_width, draw_height, fit_x, fit_y) = fit_size(&placement, cell);
            if draw_width == 0 || draw_height == 0 {
                continue;
            }
            let start_x = i64::from(origin.0)
                + column * i64::from(cell.0)
                + i64::from(placement.x_offset)
                + i64::from(fit_x);
            let start_y = i64::from(origin.1)
                + row * i64::from(cell.1)
                + i64::from(placement.y_offset)
                + i64::from(fit_y);
            let left = clip_left.max(start_x);
            let top = clip_top.max(start_y);
            let right = clip_right.min(start_x + i64::from(draw_width));
            let bottom = clip_bottom.min(start_y + i64::from(draw_height));
            if right <= left || bottom <= top {
                continue;
            }
            let Some(pixels) = self.scaled_pixels(&placement, draw_width, draw_height) else {
                continue;
            };
            for y in top..bottom {
                let source_row = ((y - start_y) as usize) * draw_width as usize;
                let destination_row = y as usize * screen_width as usize;
                for x in left..right {
                    let color = pixels[source_row + (x - start_x) as usize];
                    if let Some(destination) = buffer.get_mut(destination_row + x as usize) {
                        blend(destination, color);
                    }
                }
            }
        }
    }
}

/// Finds anchor cells between grid lines `top` and `bottom` (inclusive) and
/// returns placement uid -> (grid line, column).
/// Origins of the virtual placements whose Unicode placeholders appear in
/// grid lines `top..=bottom` (negative lines are scrollback), in grid line
/// coordinates. Every placeholder cell gives the origin by itself (its line
/// minus the image row it encodes), so a parent is found as long as one of
/// its cells is in the range.
fn scan_virtual_origins<T: EventListener>(
    graphics: &KittyGraphics,
    term: &Term<T>,
    top: i32,
    bottom: i32,
) -> HashMap<(u32, u32), (i64, i64)> {
    use crate::terminal::placeholder;
    let grid = term.grid();
    let top = top.max(-(grid.history_size() as i32));
    let bottom = bottom.min(term.screen_lines() as i32 - 1);
    let mut origins: HashMap<(u32, u32), (i64, i64)> = HashMap::new();
    for line in top..=bottom {
        let row = &grid[Line(line)];
        let mut left = None;
        for column in 0..term.columns() {
            let cell = &row[Column(column)];
            if cell.c != placeholder::PLACEHOLDER {
                left = None;
                continue;
            }
            let decoded = placeholder::decode(
                column,
                cell.fg,
                cell.underline_color(),
                cell.zerowidth().unwrap_or(&[]),
                left,
            );
            left = decoded.as_ref().map(|(_, left)| *left);
            let Some((found, _)) = decoded else {
                continue;
            };
            let Some(placement) = graphics.virtual_placement_for(&found) else {
                continue;
            };
            let origin = (
                i64::from(line) - i64::from(found.row),
                column as i64 - i64::from(found.column),
            );
            origins
                .entry((placement.image_id, placement.placement_id))
                .and_modify(|current| {
                    current.0 = current.0.min(origin.0);
                    current.1 = current.1.min(origin.1);
                })
                .or_insert(origin);
        }
    }
    origins
}

fn scan_anchors<T: EventListener>(
    term: &Term<T>,
    top: i32,
    bottom: i32,
) -> HashMap<u64, (i64, i64)> {
    let grid = term.grid();
    let top = top.max(-(grid.history_size() as i32));
    let bottom = bottom.min(term.screen_lines() as i32 - 1);
    let mut anchors = HashMap::new();
    for line in top..=bottom {
        let row = &grid[Line(line)];
        for column in 0..term.columns() {
            let cell = &row[Column(column)];
            if cell.extra.is_none() {
                continue;
            }
            if let Some(link) = cell.hyperlink()
                && let Some(uid) = link.uri().strip_prefix(ANCHOR_SCHEME)
                && let Ok(uid) = uid.parse::<u64>()
            {
                anchors.insert(uid, (i64::from(line), column as i64));
            }
        }
    }
    anchors
}

/// Whether a hyperlink URI is one of Rocky's private image anchors.
/// `ROCKY_DEBUG_KITTY=1` logs every graphics command header to stderr.
fn debug_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("ROCKY_DEBUG_KITTY").is_some_and(|value| value != "0"))
}

/// Also true for shell integration marks: neither is a link to show.
pub fn is_anchor_uri(uri: &str) -> bool {
    uri.starts_with(ANCHOR_SCHEME) || crate::terminal::shell_integration::is_mark_uri(uri)
}

fn split_command(command: &[u8]) -> (&[u8], &[u8]) {
    command
        .iter()
        .position(|byte| *byte == b';')
        .map_or((command, &[][..]), |separator| {
            (&command[..separator], &command[separator + 1..])
        })
}

fn parse_fields(header: &[u8]) -> Result<Fields, String> {
    if header.first() != Some(&b'G') {
        return Err("APC is not a Kitty graphics command".to_owned());
    }
    let header = std::str::from_utf8(&header[1..])
        .map_err(|_| "graphics control data is not UTF-8".to_owned())?;
    let mut fields = HashMap::new();
    for pair in header.split(',') {
        if let Some((key, value)) = pair.split_once('=')
            && !key.is_empty()
            && !key.starts_with("__")
        {
            fields.insert(key.to_owned(), value.to_owned());
        }
    }
    Ok(fields)
}

fn field_u32(fields: &Fields, name: &str) -> Option<u32> {
    fields.get(name)?.parse().ok()
}

fn append_limited(destination: &mut Vec<u8>, source: &[u8]) -> Result<(), String> {
    if destination.len().saturating_add(source.len()) > MAX_TRANSFER_BYTES {
        return Err("EFBIG:image transfer exceeds the 64 MiB limit".to_owned());
    }
    destination.extend_from_slice(source);
    Ok(())
}

/// Reads the image data for a non-chunked transmission from its medium.
fn read_transfer(fields: &Fields, payload: &[u8]) -> Result<Vec<u8>, String> {
    let decoded = PAYLOAD
        .decode(payload)
        .map_err(|_| "invalid base64 image data".to_owned())?;
    let medium = fields.get("t").map(String::as_str).unwrap_or("d");
    if medium == "d" {
        if decoded.len() > MAX_TRANSFER_BYTES {
            return Err("EFBIG:image transfer exceeds the 64 MiB limit".to_owned());
        }
        return Ok(decoded);
    }
    let name = String::from_utf8(decoded).map_err(|_| FILE_READ_ERROR.to_owned())?;
    let offset = u64::from(field_u32(fields, "O").unwrap_or(0));
    let size = field_u32(fields, "S").map(|size| size as usize);
    match medium {
        "f" => read_file(Path::new(&name), offset, size, false),
        "t" => read_file(Path::new(&name), offset, size, true),
        "s" => read_shared_memory(&name, offset, size),
        other => Err(format!("unsupported transmission medium {other:?}")),
    }
}

fn read_file(
    path: &Path,
    offset: u64,
    size: Option<usize>,
    temporary: bool,
) -> Result<Vec<u8>, String> {
    let result = (|| {
        if !path.is_absolute() {
            return None;
        }
        let resolved = std::fs::canonicalize(path).ok()?;
        let allowed_dev_shm = temporary && resolved.starts_with("/dev/shm");
        if (resolved.starts_with("/proc")
            || resolved.starts_with("/sys")
            || resolved.starts_with("/dev"))
            && !allowed_dev_shm
        {
            return None;
        }
        let metadata = std::fs::metadata(&resolved).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let mut file = std::fs::File::open(&resolved).ok()?;
        read_limited(&mut file, offset, size).map(|data| (data, resolved))
    })();
    let Some((data, resolved)) = result else {
        return Err(FILE_READ_ERROR.to_owned());
    };
    if temporary && is_deletable_temporary_file(&resolved) {
        let _ = std::fs::remove_file(&resolved);
    }
    Ok(data)
}

fn read_limited<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    size: Option<usize>,
) -> Option<Vec<u8>> {
    if offset > 0 {
        reader.seek(SeekFrom::Start(offset)).ok()?;
    }
    let limit = size.unwrap_or(MAX_TRANSFER_BYTES).min(MAX_TRANSFER_BYTES);
    let mut data = Vec::new();
    reader
        .take(limit as u64 + u64::from(size.is_none()))
        .read_to_end(&mut data)
        .ok()?;
    if size.is_none() && data.len() > MAX_TRANSFER_BYTES {
        return None;
    }
    Some(data)
}

/// Temporary files are deleted only inside a known temporary directory and
/// when their path contains `tty-graphics-protocol`, as the protocol demands.
fn is_deletable_temporary_file(path: &Path) -> bool {
    if !path.to_string_lossy().contains("tty-graphics-protocol") {
        return false;
    }
    let mut directories = vec![PathBuf::from("/tmp"), PathBuf::from("/dev/shm")];
    if let Some(directory) = std::env::var_os("TMPDIR")
        && let Ok(directory) = std::fs::canonicalize(directory)
    {
        directories.push(directory);
    }
    directories
        .iter()
        .any(|directory| path.starts_with(directory))
}

fn read_shared_memory(name: &str, offset: u64, size: Option<usize>) -> Result<Vec<u8>, String> {
    use std::{ffi::CString, os::fd::FromRawFd};

    if name.is_empty() || name.len() > 255 || name[1..].contains('/') {
        return Err(FILE_READ_ERROR.to_owned());
    }
    let c_name = CString::new(name).map_err(|_| FILE_READ_ERROR.to_owned())?;
    // SAFETY: c_name is a valid NUL-terminated string; the returned descriptor
    // is owned by the File created below.
    let fd = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDONLY, 0) };
    if fd < 0 {
        return Err(FILE_READ_ERROR.to_owned());
    }
    // SAFETY: fd is a freshly opened descriptor that nothing else owns.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    let data = file
        .metadata()
        .ok()
        .filter(|metadata| metadata.is_file())
        .and_then(|_| read_limited(&mut file, offset, size));
    // The terminal must unlink the segment after reading it.
    // SAFETY: c_name is a valid NUL-terminated string.
    unsafe { libc::shm_unlink(c_name.as_ptr()) };
    data.ok_or_else(|| FILE_READ_ERROR.to_owned())
}

fn decompress(fields: &Fields, data: Vec<u8>) -> Result<Vec<u8>, String> {
    match fields.get("o").map(String::as_str) {
        None | Some("") => Ok(data),
        Some("z") => {
            let mut output = Vec::new();
            flate2::read::ZlibDecoder::new(data.as_slice())
                .take(MAX_TRANSFER_BYTES as u64 + 1)
                .read_to_end(&mut output)
                .map_err(|_| "could not decompress zlib image data".to_owned())?;
            if output.len() > MAX_TRANSFER_BYTES {
                return Err("EFBIG:decompressed image exceeds the 64 MiB limit".to_owned());
            }
            Ok(output)
        }
        Some(other) => Err(format!("unsupported compression {other:?}")),
    }
}

fn decode_image(fields: &Fields, data: &[u8]) -> Result<RgbaImage, String> {
    let format = fields.get("f").map_or(Ok(32), |format| {
        format
            .parse::<u32>()
            .map_err(|_| "invalid image format".to_owned())
    })?;
    let image = match format {
        100 => {
            let mut reader = ImageReader::new(std::io::Cursor::new(data))
                .with_guessed_format()
                .map_err(|error| format!("could not detect the image format: {error}"))?;
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_IMAGE_SIDE);
            limits.max_image_height = Some(MAX_IMAGE_SIDE);
            limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
            reader.limits(limits);
            reader
                .decode()
                .map_err(|error| format!("could not decode PNG image: {error}"))?
                .to_rgba8()
        }
        24 | 32 => {
            let width = field_u32(fields, "s")
                .filter(|width| *width > 0 && *width <= MAX_IMAGE_SIDE)
                .ok_or_else(|| "raw image requires a valid width".to_owned())?;
            let height = field_u32(fields, "v")
                .filter(|height| *height > 0 && *height <= MAX_IMAGE_SIDE)
                .ok_or_else(|| "raw image requires a valid height".to_owned())?;
            check_dimensions(width, height)?;
            let channels = if format == 24 { 3 } else { 4 };
            let expected = width as usize * height as usize * channels;
            if data.len() < expected {
                return Err(format!(
                    "ENODATA:raw image data has {} bytes; expected {expected}",
                    data.len()
                ));
            }
            let data = &data[..expected];
            if format == 32 {
                RgbaImage::from_raw(width, height, data.to_vec())
                    .ok_or_else(|| "invalid RGBA image dimensions".to_owned())?
            } else {
                let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
                for rgb in data.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
                RgbaImage::from_raw(width, height, rgba)
                    .ok_or_else(|| "invalid RGB image dimensions".to_owned())?
            }
        }
        _ => {
            return Err(format!(
                "unsupported image format {format}; use f=24, 32, or 100"
            ));
        }
    };
    check_dimensions(image.width(), image.height())?;
    Ok(image)
}

fn check_dimensions(width: u32, height: u32) -> Result<(), String> {
    if u64::from(width).saturating_mul(u64::from(height)) > MAX_IMAGE_PIXELS {
        return Err("image exceeds the 16-megapixel limit".to_owned());
    }
    Ok(())
}

fn make_placement(
    image_id: u32,
    placement_id: u32,
    fields: &Fields,
    image_size: (u32, u32),
) -> Result<Placement, String> {
    let positive_dimension = |name| -> Result<Option<u32>, String> {
        let Some(value) = field_u32(fields, name) else {
            return Ok(None);
        };
        if value == 0 {
            return Ok(None);
        }
        if value > 10_000 {
            return Err(format!("placement dimension `{name}` is too large"));
        }
        Ok(Some(value))
    };
    let parse_offset = |name| -> Result<i32, String> {
        fields
            .get(name)
            .map_or(Ok(0), |value| value.parse::<i32>())
            .map_err(|_| format!("invalid placement offset `{name}`"))
    };
    let crop_x = field_u32(fields, "x").unwrap_or(0).min(image_size.0);
    let crop_y = field_u32(fields, "y").unwrap_or(0).min(image_size.1);
    let available_width = image_size.0 - crop_x;
    let available_height = image_size.1 - crop_y;
    // The source rectangle is intersected with the image, per the protocol.
    let crop_width = field_u32(fields, "w")
        .filter(|width| *width > 0)
        .map_or(available_width, |width| width.min(available_width));
    let crop_height = field_u32(fields, "h")
        .filter(|height| *height > 0)
        .map_or(available_height, |height| height.min(available_height));
    if crop_width == 0 || crop_height == 0 {
        return Err("image crop is empty or outside the image bounds".to_owned());
    }
    Ok(Placement {
        uid: 0,
        image_id,
        placement_id,
        anchor: Anchor::Cell,
        columns: positive_dimension("c")?,
        rows: positive_dimension("r")?,
        crop: (crop_x, crop_y, crop_width, crop_height),
        x_offset: parse_offset("X")?,
        y_offset: parse_offset("Y")?,
        z: fields
            .get("z")
            .map_or(Ok(0), |value| value.parse::<i32>())
            .map_err(|_| "invalid z-index".to_owned())?,
    })
}

fn fit_size(placement: &Placement, cell: (u32, u32)) -> (u32, u32, u32, u32) {
    let source_width = placement.crop.2.max(1);
    let source_height = placement.crop.3.max(1);
    let width = placement
        .columns
        .map(|columns| columns.saturating_mul(cell.0));
    let height = placement.rows.map(|rows| rows.saturating_mul(cell.1));
    let (box_width, box_height) = match (width, height) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => (
            width,
            div_ceil(
                u64::from(source_height) * u64::from(width),
                u64::from(source_width),
            )
            .clamp(1, u64::from(MAX_IMAGE_SIDE) * 4) as u32,
        ),
        (None, Some(height)) => (
            div_ceil(
                u64::from(source_width) * u64::from(height),
                u64::from(source_height),
            )
            .clamp(1, u64::from(MAX_IMAGE_SIDE) * 4) as u32,
            height,
        ),
        (None, None) => (source_width, source_height),
    };
    // With both `c` and `r` a direct placement fills exactly that area,
    // as kitty draws it (its `update_dest_rect` derives a size from the
    // aspect ratio only when one of them is missing). Programs that tile
    // an image cell by cell, such as yazi, rely on it. Unicode
    // placeholders keep their own letterboxing (`placeholder_area`).
    let (draw_width, draw_height) = (box_width, box_height);
    (
        draw_width,
        draw_height,
        box_width.saturating_sub(draw_width) / 2,
        box_height.saturating_sub(draw_height) / 2,
    )
}

fn cursor_advance(placement: &Placement, cell: (u32, u32), fields: &Fields) -> Option<(u32, u32)> {
    // Relative placements never move the cursor.
    if field_u32(fields, "C") == Some(1)
        || cell.0 == 0
        || cell.1 == 0
        || matches!(placement.anchor, Anchor::Relative { .. })
    {
        return None;
    }
    let (width, height) = placement_extent(placement, cell);
    let columns = placement
        .columns
        .unwrap_or_else(|| (width + placement.x_offset.max(0) as u32).div_ceil(cell.0));
    let rows = placement
        .rows
        .unwrap_or_else(|| (height + placement.y_offset.max(0) as u32).div_ceil(cell.1));
    (columns != 0 || rows != 0).then_some((columns, rows))
}

/// `z` of `a=f` and `a=a`: a positive gap in milliseconds, negative for a
/// gapless frame (stored as 0); 0 or absent leaves the gap unchanged.
fn parse_gap(fields: &Fields) -> Result<Option<u32>, String> {
    let Some(value) = fields.get("z") else {
        return Ok(None);
    };
    let gap = value
        .parse::<i64>()
        .map_err(|_| "EINVAL:invalid frame gap".to_owned())?;
    Ok(match gap {
        0 => None,
        gap if gap < 0 => Some(0),
        gap => Some(gap.min(i64::from(u32::MAX)) as u32),
    })
}

/// Paints `patch` into `destination` at `origin`, clipped to the
/// destination; replaces pixels or blends them ("source over").
fn paint(destination: &mut RgbaImage, patch: &RgbaImage, origin: (u32, u32), replace: bool) {
    let (width, height) = destination.dimensions();
    let (x, y) = origin;
    if x >= width || y >= height {
        return;
    }
    let copy_width = patch.width().min(width - x) as usize;
    let copy_height = patch.height().min(height - y);
    let stride = width as usize * 4;
    let patch_stride = patch.width() as usize * 4;
    let target_pixels: &mut [u8] = destination.as_mut();
    let source = patch.as_raw();
    for row in 0..copy_height {
        let target = (y + row) as usize * stride + x as usize * 4;
        let origin = row as usize * patch_stride;
        let target = &mut target_pixels[target..target + copy_width * 4];
        let origin = &source[origin..origin + copy_width * 4];
        if replace {
            target.copy_from_slice(origin);
        } else {
            for (pixel, incoming) in target
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(origin.as_chunks::<4>().0)
            {
                *pixel = over(*incoming, *pixel);
            }
        }
    }
}

fn is_virtual(fields: &Fields) -> bool {
    fields.get("U").is_some_and(|value| value == "1")
}

/// Columns and rows covered by a virtual placement; unspecified ones follow
/// from the image size (and the other dimension's aspect ratio).
fn placeholder_area(
    placement: &VirtualPlacement,
    image: (u32, u32),
    cell: (u32, u32),
) -> (u32, u32) {
    let natural_columns = image.0.div_ceil(cell.0).max(1);
    let natural_rows = image.1.div_ceil(cell.1).max(1);
    match (placement.columns, placement.rows) {
        (Some(columns), Some(rows)) => (columns, rows),
        (Some(columns), None) => {
            let height = u64::from(columns) * u64::from(cell.0) * u64::from(image.1)
                / u64::from(image.0.max(1));
            (columns, (height.div_ceil(u64::from(cell.1)) as u32).max(1))
        }
        (None, Some(rows)) => {
            let width = u64::from(rows) * u64::from(cell.1) * u64::from(image.0)
                / u64::from(image.1.max(1));
            ((width.div_ceil(u64::from(cell.0)) as u32).max(1), rows)
        }
        (None, None) => (natural_columns, natural_rows),
    }
}

fn placement_extent(placement: &Placement, cell: (u32, u32)) -> (u32, u32) {
    let (draw_width, draw_height, fit_x, fit_y) = fit_size(placement, cell);
    let width = placement.columns.map_or_else(
        || draw_width.saturating_add(fit_x.saturating_mul(2)),
        |c| c.saturating_mul(cell.0),
    );
    let height = placement.rows.map_or_else(
        || draw_height.saturating_add(fit_y.saturating_mul(2)),
        |r| r.saturating_mul(cell.1),
    );
    (width, height)
}

fn div_ceil(numerator: u64, denominator: u64) -> u64 {
    numerator.saturating_add(denominator.saturating_sub(1)) / denominator.max(1)
}

/// Porter-Duff "source over" for straight (non-premultiplied) RGBA.
fn over(source: [u8; 4], destination: [u8; 4]) -> [u8; 4] {
    let source_alpha = u32::from(source[3]);
    if source_alpha == 255 {
        return source;
    }
    if source_alpha == 0 {
        return destination;
    }
    let destination_alpha = u32::from(destination[3]) * (255 - source_alpha) / 255;
    let alpha = source_alpha + destination_alpha;
    let mut result = [0, 0, 0, alpha as u8];
    for channel in 0..3 {
        result[channel] = ((u32::from(source[channel]) * source_alpha
            + u32::from(destination[channel]) * destination_alpha)
            / alpha.max(1)) as u8;
    }
    result
}

fn blend(destination: &mut u32, source: [u8; 4]) {
    let alpha = u32::from(source[3]);
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        *destination =
            (u32::from(source[0]) << 16) | (u32::from(source[1]) << 8) | u32::from(source[2]);
        return;
    }
    let inverse = 255 - alpha;
    let mut color = 0u32;
    for (shift, channel) in [(16, source[0]), (8, source[1]), (0, source[2])] {
        let foreground = u32::from(channel) * alpha;
        let background = ((*destination >> shift) & 0xff) * inverse;
        color |= ((foreground + background + 127) / 255) << shift;
    }
    *destination = color;
}

/// Builds a response if the client identified the image (by id or number).
fn response_for(fields: &Fields, resolved_id: Option<u32>, status: &str) -> Option<Vec<u8>> {
    let client_id = field_u32(fields, "i").filter(|id| *id != 0);
    let number = field_u32(fields, "I").filter(|number| *number != 0);
    if client_id.is_none() && number.is_none() {
        return None;
    }
    let id = client_id.or(resolved_id).unwrap_or(0);
    let mut keys = format!("i={id}");
    if let Some(number) = number {
        keys.push_str(&format!(",I={number}"));
    }
    if let Some(placement) = field_u32(fields, "p").filter(|id| *id != 0) {
        keys.push_str(&format!(",p={placement}"));
    }
    Some(format!("\x1b_G{keys};{status}\x1b\\").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::test::{TermSize, mock_term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    struct Harness {
        graphics: KittyGraphics,
        term: Term<alacritty_terminal::event::VoidListener>,
        cell: (u32, u32),
    }

    impl Harness {
        fn new(columns: usize, lines: usize, cell: (u32, u32)) -> Self {
            let mut term = mock_term(&" ".repeat(columns));
            term.resize(TermSize::new(columns, lines));
            Self {
                graphics: KittyGraphics::default(),
                term,
                cell,
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            Processor::<StdSyncHandler>::new().advance(&mut self.term, bytes);
        }

        fn command(&mut self, command: &[u8]) -> KittyUpdate {
            let context =
                GraphicsContext::from_term(&self.term, (self.cell.0 as u16, self.cell.1 as u16));
            let update = self.graphics.handle(command, &context, &mut self.term);
            if let Some((columns, rows)) = update.cursor_advance {
                self.feed(format!("\x1b[{columns}C\x1b[{rows}B").as_bytes());
            }
            update
        }

        fn at(&mut self, row: usize, column: usize, command: &[u8]) -> KittyUpdate {
            self.feed(format!("\x1b[{};{}H", row + 1, column + 1).as_bytes());
            self.command(command)
        }

        fn render(&mut self, screen: (u32, u32), above_text: bool) -> Vec<u32> {
            let mut pixels = vec![0; (screen.0 * screen.1) as usize];
            let view = GraphicsView::capture(
                &self.graphics,
                &self.term,
                self.cell,
                &crate::terminal::screen::snapshot(&self.term).cells,
            );
            self.graphics
                .render(&mut pixels, screen, self.cell, above_text, &view);
            pixels
        }
    }

    impl Harness {
        /// Draws every placeholder cell of the current screen the way the
        /// pane renderer does.
        fn render_placeholders(&mut self, screen: (u32, u32)) -> Vec<u32> {
            let mut pixels = vec![0; (screen.0 * screen.1) as usize];
            let snapshot = crate::terminal::screen::snapshot(&self.term);
            for cell in &snapshot.cells {
                if let Some(placeholder) = &cell.placeholder {
                    self.graphics.draw_placeholder(
                        &mut pixels,
                        screen,
                        (0, 0, screen.0 as i32, screen.1 as i32),
                        (
                            (cell.column as u32 * self.cell.0) as i32,
                            (cell.row as u32 * self.cell.1) as i32,
                        ),
                        self.cell,
                        placeholder,
                    );
                }
            }
            pixels
        }
    }

    /// A 2x2 RGBA image: red, green / blue, white.
    fn quadrant_image() -> String {
        let mut data = Vec::new();
        for pixel in [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 255, 255],
        ] {
            data.extend_from_slice(&pixel);
        }
        STANDARD.encode(data)
    }

    const RED: u32 = 0xff0000;
    const GREEN: u32 = 0x00ff00;
    const BLUE: u32 = 0x0000ff;
    const WHITE: u32 = 0xffffff;

    #[test]
    fn unicode_placeholders_draw_the_matching_part_of_the_image() {
        let mut harness = Harness::new(10, 4, (4, 4));
        let image = quadrant_image();
        let update =
            harness.command(format!("Ga=T,U=1,f=32,s=2,v=2,i=42,c=2,r=2;{image}").as_bytes());
        assert_eq!(
            update.response.as_deref(),
            Some(&b"\x1b_Gi=42;OK\x1b\\"[..])
        );
        assert!(
            update.cursor_advance.is_none(),
            "virtual placements do not move the cursor"
        );
        assert!(!harness.graphics.has_placements());
        // The protocol's own example: explicit row/column diacritics.
        harness.feed("\x1b[H\x1b[38;5;42m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\r\n\u{10EEEE}\u{030D}\u{0305}\u{10EEEE}\u{030D}\u{030D}\x1b[39m".as_bytes());
        let pixels = harness.render_placeholders((40, 16));
        let at = |x: usize, y: usize| pixels[y * 40 + x];
        assert_eq!(at(1, 1), RED);
        assert_eq!(at(5, 1), GREEN);
        assert_eq!(at(1, 5), BLUE);
        assert_eq!(at(5, 5), WHITE);
        assert_eq!(at(9, 1), 0, "nothing outside the placeholder cells");
    }

    #[test]
    fn placeholders_infer_columns_scroll_with_text_and_respect_ids() {
        let mut harness = Harness::new(10, 4, (4, 4));
        let image = quadrant_image();
        harness.command(format!("Ga=t,f=32,s=2,v=2,i=7,q=2;{image}").as_bytes());
        // Placement id 3 in the underline colour; only the row diacritic on
        // the first cell of each row (columns are inferred).
        let placed = harness.command(b"Ga=p,U=1,i=7,p=3,c=2,r=2,q=2");
        assert!(placed.changed);
        harness.feed("\x1b[2;3H\x1b[38;5;7;58:5:3m\u{10EEEE}\u{0305}\u{10EEEE}\x1b[3;3H\u{10EEEE}\u{030D}\u{10EEEE}\x1b[m".as_bytes());
        let pixels = harness.render_placeholders((40, 16));
        let at = |pixels: &[u32], x: usize, y: usize| pixels[y * 40 + x];
        assert_eq!(at(&pixels, 9, 5), RED);
        assert_eq!(at(&pixels, 13, 5), GREEN);
        assert_eq!(at(&pixels, 9, 9), BLUE);
        assert_eq!(at(&pixels, 13, 9), WHITE);

        // The placeholders are text: scrolling moves the image with them.
        harness.feed(b"\x1b[4;1H\n");
        let scrolled = harness.render_placeholders((40, 16));
        assert_eq!(at(&scrolled, 9, 1), RED);
        assert_eq!(at(&scrolled, 9, 5), BLUE);

        // A placement id with no virtual placement shows nothing.
        harness.feed("\x1b[4;1H\x1b[38;5;7;58:5:9m\u{10EEEE}\u{0305}\u{0305}\x1b[m".as_bytes());
        let pixels = harness.render_placeholders((40, 16));
        assert_eq!(at(&pixels, 1, 13), 0);
    }

    #[test]
    fn placeholder_images_keep_their_aspect_ratio_and_are_centred() {
        let mut harness = Harness::new(10, 4, (4, 4));
        // A 2x1 image in a 2x2-cell (8x8 px) area: 8x4 px, 2 px bars above and below.
        let data = STANDARD.encode([255u8, 0, 0, 255, 0, 255, 0, 255]);
        harness.command(format!("Ga=T,U=1,f=32,s=2,v=1,i=5,c=2,r=2,q=2;{data}").as_bytes());
        harness.feed(
            "\x1b[H\x1b[38;5;5m\u{10EEEE}\u{0305}\u{10EEEE}\r\n\u{10EEEE}\u{030D}\u{10EEEE}\x1b[m"
                .as_bytes(),
        );
        let pixels = harness.render_placeholders((40, 16));
        let at = |x: usize, y: usize| pixels[y * 40 + x];
        assert_eq!(at(1, 0), 0, "letterbox above");
        assert_eq!(at(1, 2), RED);
        assert_eq!(at(6, 5), GREEN);
        assert_eq!(at(6, 7), 0, "letterbox below");
    }

    #[test]
    fn virtual_placements_follow_the_delete_rules() {
        let mut harness = Harness::new(10, 4, (4, 4));
        let image = quadrant_image();
        harness.command(format!("Ga=T,U=1,f=32,s=2,v=2,i=42,c=2,r=2,q=2;{image}").as_bytes());
        harness.feed("\x1b[H\x1b[38;5;42m\u{10EEEE}\u{0305}\u{0305}\x1b[m".as_bytes());
        // Position-based deletes never touch virtual placements...
        for target in ["a", "A", "c", "x,x=1", "y,y=1", "p,x=1,y=1", "z,z=0"] {
            harness.command(format!("Ga=d,d={target},q=2").as_bytes());
        }
        assert!(harness.graphics.has_virtual_placements());
        assert_eq!(harness.render_placeholders((40, 16))[0], RED);
        // ...while d=I removes them and frees the image.
        harness.command(b"Ga=d,d=I,i=42,q=2");
        assert!(!harness.graphics.has_virtual_placements());
        assert!(!harness.graphics.images.contains_key(&42));
        assert_eq!(harness.render_placeholders((40, 16))[0], 0);
        // d=R by id range.
        harness.command(format!("Ga=T,U=1,f=32,s=2,v=2,i=50,q=2;{image}").as_bytes());
        harness.command(b"Ga=d,d=r,x=40,y=60,q=2");
        assert!(!harness.graphics.has_virtual_placements());
        assert!(
            harness.graphics.images.contains_key(&50),
            "lowercase keeps the data"
        );
    }

    #[test]
    fn placeholder_support_is_reported_and_referenced_images_are_not_evicted() {
        let mut harness = Harness::new(10, 4, (4, 4));
        let reply = harness.command(b"Ga=q,i=31,e=T,U=1");
        assert_eq!(
            reply.response.as_deref(),
            Some(&b"\x1b_Gi=31,e=T,U=1;OK\x1b\\"[..])
        );
        let image = quadrant_image();
        harness.command(format!("Ga=T,U=1,f=32,s=2,v=2,i=1,q=2;{image}").as_bytes());
        assert!(harness.graphics.is_referenced(1));
        let relative = harness.command(b"Ga=p,U=1,i=1,P=2,Q=3");
        assert!(String::from_utf8_lossy(relative.response.as_deref().unwrap()).contains("EINVAL"));
    }

    #[test]
    fn unpadded_base64_is_accepted_like_kitty_does() {
        // kitten icat's probes: 3 bytes "123" sent as "MTIz", and a file
        // name whose base64 form needs padding sent without it.
        let mut harness = Harness::new(8, 4, (8, 16));
        let probe = harness.command(b"Ga=q,f=24,s=1,v=1,S=3,i=1;MTIz");
        assert_eq!(probe.response.unwrap(), b"\x1b_Gi=1;OK\x1b\\");
        // Two RGBA pixels (8 bytes) encode to 11 characters plus "=" padding.
        let unpadded = STANDARD.encode([1u8, 2, 3, 255, 4, 5, 6, 255]);
        let unpadded = unpadded.trim_end_matches('=');
        let reply = harness.command(format!("Ga=q,f=32,s=2,v=1,i=2;{unpadded}").as_bytes());
        assert_eq!(reply.response.unwrap(), b"\x1b_Gi=2;OK\x1b\\");
        // Invalid characters are still rejected.
        let bad = harness.command(b"Ga=q,f=24,s=1,v=1,i=3;M!Iz");
        assert!(String::from_utf8_lossy(bad.response.as_deref().unwrap()).contains("base64"));
    }

    #[test]
    fn answers_terminal_browser_graphics_probe() {
        let mut harness = Harness::new(8, 4, (8, 16));
        let update = harness.command(b"Gi=4207,a=q,t=d,f=24,s=1,v=1;AAAA");
        assert_eq!(update.response.unwrap(), b"\x1b_Gi=4207;OK\x1b\\");
        assert!(!update.changed);
    }

    #[test]
    fn answers_transmission_feature_probe_and_honors_quiet_mode() {
        let mut harness = Harness::new(8, 4, (8, 16));
        let feature = harness.command(b"Gi=4207,a=q,e=T,C=1");
        assert_eq!(feature.response.unwrap(), b"\x1b_Gi=4207,e=T,C=1;OK\x1b\\");
        let quiet = harness.command(b"Gi=4207,a=q,q=1,t=d,f=24,s=1,v=1;AAAA");
        assert!(quiet.response.is_none());
        let silent_error = harness.command(b"Gi=4207,a=q,q=2,f=24;AAAA");
        assert!(silent_error.response.is_none());
        let error = harness.command(b"Gi=4207,a=q,f=24;AAAA");
        assert!(error.response.unwrap().starts_with(b"\x1b_Gi=4207;E"));
    }

    #[test]
    fn transmits_places_renders_and_deletes_rgba_image() {
        let mut harness = Harness::new(4, 3, (2, 2));
        let update = harness.at(1, 2, b"Ga=T,t=d,f=32,s=1,v=1,i=9,c=1,r=1;EjRW/w==");
        assert!(update.response.is_some());
        assert!(update.changed);
        assert_eq!(update.cursor_advance, Some((1, 1)));
        let pixels = harness.render((8, 6), true);
        assert_eq!(pixels[2 * 8 + 4], 0x00123456);

        harness.command(b"Ga=d,d=i,i=9");
        assert!(!harness.graphics.has_placements());
        assert!(harness.graphics.images.contains_key(&9));
        harness.at(0, 0, b"Ga=p,i=9");
        harness.command(b"Ga=d,d=I,i=9");
        assert!(!harness.graphics.images.contains_key(&9));
    }

    #[test]
    fn renders_image_placements_clipped_to_the_pane_area() {
        let mut harness = Harness::new(2, 3, (2, 2));
        harness.at(0, 0, b"Ga=T,t=d,f=32,s=1,v=1,i=9,c=1,r=1;EjRW/w==");
        let view = GraphicsView::capture(
            &harness.graphics,
            &harness.term,
            (2, 2),
            &crate::terminal::screen::snapshot(&harness.term).cells,
        );
        let mut pixels = [0; 24];
        harness.graphics.render_with_clip(
            &mut pixels,
            (4, 6),
            (2, 2),
            true,
            (0, 2),
            (0, 2, 4, 4),
            &view,
        );
        assert!(pixels[..8].iter().all(|pixel| *pixel == 0));
        assert_eq!(pixels[2 * 4], 0x00123456);
        assert_eq!(pixels[3 * 4], 0x00123456);
        assert!(pixels[4 * 4..].iter().all(|pixel| *pixel == 0));
    }

    #[test]
    fn kitty_images_use_the_pane_origin_and_clip_horizontally() {
        let mut harness = Harness::new(2, 2, (2, 2));
        harness.at(0, 0, b"Ga=T,t=d,f=32,s=1,v=1,i=9,c=1,r=1;EjRW/w==");
        let view = GraphicsView::capture(
            &harness.graphics,
            &harness.term,
            (2, 2),
            &crate::terminal::screen::snapshot(&harness.term).cells,
        );
        let mut pixels = [0; 16];
        harness.graphics.render_with_clip(
            &mut pixels,
            (8, 2),
            (2, 2),
            true,
            (4, 0),
            (4, 0, 1, 2),
            &view,
        );
        assert_eq!(pixels[4], 0x00123456);
        assert_eq!(pixels[5], 0);
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[8 + 4], 0x00123456);
    }

    #[test]
    fn assembles_chunked_raw_transfers_before_placing() {
        let mut harness = Harness::new(4, 4, (8, 16));
        let update = harness.command(b"Ga=t,t=d,f=32,s=1,v=1,i=3,m=1;EjQ=");
        assert!(!update.changed);
        let update = harness.command(b"Gm=0;VgA=");
        assert!(update.changed);
        let update = harness.command(b"Ga=p,i=3,c=1,r=1");
        assert!(update.changed);
        assert!(harness.graphics.has_placements());
    }

    #[test]
    fn assembles_idless_transmission_and_uses_first_chunk_action() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let first = harness.at(2, 3, b"Ga=T,t=d,f=32,s=1,v=1,c=1,r=1,m=1;EjRW");
        assert!(!first.changed);
        assert!(first.response.is_none());
        let last = harness.command(b"Gm=0;/w==");
        assert!(last.changed);
        assert!(last.response.is_none());
        assert_eq!(last.cursor_advance, Some((1, 1)));
        assert_eq!(harness.graphics.images.len(), 1);
        let pixels = harness.render((12, 8), true);
        assert_eq!(pixels[4 * 12 + 6], 0x00123456);
    }

    #[test]
    fn uses_destination_offsets_and_stretches_to_columns_and_rows() {
        let mut harness = Harness::new(4, 4, (2, 2));
        let upload = harness.command(b"Ga=t,t=d,f=32,s=2,v=1,i=5;/wAA/wAA//8=");
        assert!(upload.changed);
        // A 2x1 image in a 2x2-cell (4x4 px) box, offset by (1,1): it is
        // stretched to 4x4, red on the left half and blue on the right.
        let placement = harness.at(0, 0, b"Ga=p,i=5,c=2,r=2,X=1,Y=1;");
        assert!(placement.changed);
        let pixels = harness.render((8, 8), true);
        assert_eq!(pixels[8 + 1], 0x00ff0000);
        assert_eq!(pixels[4 * 8 + 2], 0x00ff0000);
        assert_eq!(pixels[8 + 3], 0x000000ff);
        assert_eq!(pixels[4 * 8 + 4], 0x000000ff);
        assert_eq!(pixels[0], 0);
        assert_eq!(pixels[5 * 8 + 1], 0);
        // With only `c`, the height still follows the aspect ratio.
        harness.command(b"Ga=d,d=A");
        harness.command(b"Ga=t,t=d,f=32,s=2,v=1,i=6;/wAA/wAA//8=");
        harness.at(0, 0, b"Ga=p,i=6,c=2;");
        let pixels = harness.render((8, 8), true);
        assert_eq!(pixels[0], 0x00ff0000);
        assert_eq!(pixels[8], 0x00ff0000);
        assert_eq!(pixels[2 * 8], 0);
    }

    #[test]
    fn primary_screen_images_scroll_with_text_and_vanish_on_clear() {
        let mut harness = Harness::new(4, 3, (2, 2));
        harness.at(2, 0, b"Ga=T,f=32,s=1,v=1,i=1,c=1,r=1,C=1;EjRW/w==");
        let pixels = harness.render((8, 6), true);
        assert_eq!(pixels[4 * 8], 0x00123456);
        // Two line feeds at the bottom scroll the anchor up two rows.
        harness.feed(b"\n\n");
        let pixels = harness.render((8, 6), true);
        assert_eq!(pixels[0], 0x00123456);
        assert_eq!(pixels[4 * 8], 0);
        // One more scroll moves the image into the scrollback.
        harness.feed(b"\n");
        let pixels = harness.render((8, 6), true);
        assert!(pixels.iter().all(|pixel| *pixel == 0));
        // Scrolling the viewport back shows it again.
        harness
            .term
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(1));
        let pixels = harness.render((8, 6), true);
        assert_eq!(pixels[0], 0x00123456);
        harness
            .term
            .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        // Clearing the screen and history removes the anchor and the image.
        harness.feed(b"\x1b[3J\x1b[2J");
        let pixels = harness.render((8, 6), true);
        assert!(pixels.iter().all(|pixel| *pixel == 0));
    }

    #[test]
    fn alternate_screen_images_use_screen_cells_and_are_dropped_on_exit() {
        let mut harness = Harness::new(4, 3, (2, 2));
        harness.feed(b"\x1b[?1049h");
        harness.at(1, 1, b"Ga=T,f=32,s=1,v=1,i=1,c=1,r=1;EjRW/w==");
        let pixels = harness.render((8, 6), true);
        assert_eq!(pixels[2 * 8 + 2], 0x00123456);
        harness.feed(b"\x1b[?1049l");
        let pixels = harness.render((8, 6), true);
        assert!(pixels.iter().all(|pixel| *pixel == 0));
        harness.command(b"Ga=q,i=2,e=T");
        assert!(!harness.graphics.has_placements());
    }

    #[test]
    fn decodes_zlib_compressed_rgb_data() {
        use std::io::Write as _;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&[0x12, 0x34, 0x56]).unwrap();
        let compressed = STANDARD.encode(encoder.finish().unwrap());
        let mut harness = Harness::new(4, 3, (2, 2));
        let command = format!("Ga=T,f=24,o=z,s=1,v=1,i=4,c=1,r=1;{compressed}");
        let update = harness.at(0, 0, command.as_bytes());
        assert_eq!(update.response.unwrap(), b"\x1b_Gi=4;OK\x1b\\");
        assert_eq!(harness.render((8, 6), true)[0], 0x00123456);
    }

    #[test]
    fn reads_temporary_files_and_deletes_only_protocol_temp_files() {
        let directory = std::env::temp_dir();
        let path = directory.join(format!(
            "tty-graphics-protocol-rocky-{}",
            std::process::id()
        ));
        std::fs::write(&path, [0u8, 0, 0, 0, 0x12, 0x34, 0x56, 0xff]).unwrap();
        let encoded = STANDARD.encode(path.to_string_lossy().as_bytes());
        let mut harness = Harness::new(4, 3, (2, 2));
        let command = format!("Ga=T,t=t,f=32,s=1,v=1,O=4,S=4,i=6,c=1,r=1;{encoded}");
        let update = harness.at(0, 0, command.as_bytes());
        assert_eq!(update.response.unwrap(), b"\x1b_Gi=6;OK\x1b\\");
        assert!(!path.exists(), "protocol temp file should be deleted");
        assert_eq!(harness.render((8, 6), true)[0], 0x00123456);

        let kept = directory.join(format!("rocky-kitty-keep-{}", std::process::id()));
        std::fs::write(&kept, [0x12u8, 0x34, 0x56, 0xff]).unwrap();
        let encoded = STANDARD.encode(kept.to_string_lossy().as_bytes());
        let command = format!("Ga=t,t=t,f=32,s=1,v=1,i=7;{encoded}");
        harness.command(command.as_bytes());
        assert!(
            kept.exists(),
            "files outside the naming rule are never deleted"
        );
        std::fs::remove_file(kept).unwrap();

        let update = harness.command(
            format!(
                "Ga=t,t=f,f=32,s=1,v=1,i=8;{}",
                STANDARD.encode("/proc/self/environ")
            )
            .as_bytes(),
        );
        assert_eq!(
            update.response.unwrap(),
            b"\x1b_Gi=8;EBADF:Failed to read image file\x1b\\"
        );
    }

    #[test]
    fn reads_and_unlinks_shared_memory() {
        use std::ffi::CString;
        let name = format!("/rocky-kitty-test-{}", std::process::id());
        let c_name = CString::new(name.clone()).unwrap();
        unsafe {
            let fd = libc::shm_open(c_name.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600);
            assert!(fd >= 0);
            let data = [0x12u8, 0x34, 0x56, 0xff];
            assert_eq!(libc::write(fd, data.as_ptr().cast(), 4), 4);
            libc::close(fd);
        }
        let mut harness = Harness::new(4, 3, (2, 2));
        let command = format!(
            "Ga=T,t=s,f=32,s=1,v=1,S=4,i=10,c=1,r=1;{}",
            STANDARD.encode(&name)
        );
        let update = harness.at(0, 0, command.as_bytes());
        assert_eq!(update.response.unwrap(), b"\x1b_Gi=10;OK\x1b\\");
        let fd = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDONLY, 0) };
        assert!(fd < 0, "the shared memory segment must be unlinked");
    }

    #[test]
    fn image_numbers_resolve_to_the_newest_image_and_reply_with_both_keys() {
        let mut harness = Harness::new(4, 3, (2, 2));
        let first = harness.command(b"Ga=t,f=32,s=1,v=1,I=13;EjRW/w==");
        let response = String::from_utf8(first.response.unwrap()).unwrap();
        assert!(response.contains(",I=13;OK"), "{response}");
        harness.command(b"Ga=t,f=32,s=1,v=1,I=13;/wAA/w==");
        harness.at(0, 0, b"Ga=p,I=13,c=1,r=1");
        assert_eq!(harness.render((8, 6), true)[0], 0x00ff0000);
        let conflict = harness.command(b"Ga=p,i=3,I=13");
        assert!(
            String::from_utf8(conflict.response.unwrap())
                .unwrap()
                .contains("EINVAL")
        );
    }

    #[test]
    fn delete_by_cell_and_column_targets_intersecting_placements() {
        let mut harness = Harness::new(6, 4, (2, 2));
        harness.command(b"Ga=t,f=32,s=1,v=1,i=1;EjRW/w==");
        harness.at(0, 0, b"Ga=p,i=1,p=1,c=2,r=2,C=1");
        harness.at(0, 4, b"Ga=p,i=1,p=2,c=1,r=1,C=1");
        harness.command(b"Ga=d,d=p,x=2,y=2");
        assert_eq!(harness.graphics.placements.len(), 1);
        assert_eq!(harness.graphics.placements[0].placement_id, 2);
        harness.command(b"Ga=d,d=x,x=5");
        assert!(!harness.graphics.has_placements());
        assert!(harness.graphics.images.contains_key(&1));
    }

    #[test]
    fn frame_edits_patch_the_root_frame_in_place() {
        let mut harness = Harness::new(10, 5, (10, 20));
        let red = STANDARD.encode([255u8, 0, 0, 255].repeat(4));
        harness.command(format!("Ga=t,f=32,s=2,v=2,i=5,q=2;{red}").as_bytes());
        let placed = harness.command(b"Ga=p,i=5,q=2");
        assert!(placed.changed);
        let before = harness.render((40, 40), true);

        // Replace the bottom-right pixel with blue, sent zlib-compressed in two chunks.
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut encoder, &[0, 0, 255, 255]).unwrap();
        let encoded = STANDARD.encode(encoder.finish().unwrap());
        let (first, second) = encoded.split_at(encoded.len() / 2);
        let update = harness
            .command(format!("Ga=f,r=1,X=1,x=1,y=1,s=1,v=1,f=32,o=z,i=5,m=1;{first}").as_bytes());
        assert!(update.response.is_none());
        let update = harness.command(format!("Gm=0;{second}").as_bytes());
        assert_eq!(update.response.as_deref(), Some(&b"\x1b_Gi=5;OK\x1b\\"[..]));
        assert!(update.changed);
        let stored = &harness.graphics.images[&5].frames[0].image;
        assert_eq!(stored.get_pixel(1, 1).0, [0, 0, 255, 255]);
        assert_eq!(stored.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_ne!(
            harness.render((40, 40), true),
            before,
            "scaled cache is refreshed"
        );

        // Alpha blending is the default composition mode.
        let half_green = STANDARD.encode([0u8, 255, 0, 128]);
        harness.command(format!("Ga=f,r=1,x=0,y=0,s=1,v=1,f=32,i=5,q=2;{half_green}").as_bytes());
        let pixel = harness.graphics.images[&5].frames[0]
            .image
            .get_pixel(0, 0)
            .0;
        assert!(
            pixel[0] > 100 && pixel[1] > 100 && pixel[3] == 255,
            "{pixel:?}"
        );

        // Without `r` a new frame is created instead; unknown images fail.
        let created =
            harness.command(format!("Ga=f,x=0,y=0,s=1,v=1,f=32,i=5;{half_green}").as_bytes());
        assert_eq!(
            created.response.as_deref(),
            Some(&b"\x1b_Gi=5;OK\x1b\\"[..])
        );
        assert_eq!(harness.graphics.images[&5].frames.len(), 2);
        let missing =
            harness.command(format!("Ga=f,r=1,s=1,v=1,f=32,i=99;{half_green}").as_bytes());
        assert!(String::from_utf8_lossy(missing.response.as_deref().unwrap()).contains("ENOENT"));
    }

    fn rgba(color: [u8; 4]) -> String {
        STANDARD.encode(color)
    }

    fn error_of(update: &KittyUpdate) -> String {
        String::from_utf8_lossy(update.response.as_deref().unwrap_or_default()).into_owned()
    }

    #[test]
    fn animation_frames_are_created_composed_and_played() {
        let mut harness = Harness::new(4, 3, (2, 2));
        let (red, green, blue) = (0x00ff_0000, 0x0000_ff00, 0x0000_00ff);
        harness.at(
            0,
            0,
            format!(
                "Ga=T,f=32,s=1,v=1,i=7,c=1,r=1,C=1,q=2;{}",
                rgba([255, 0, 0, 255])
            )
            .as_bytes(),
        );
        // Frame 2: green background (Y) with transparent data on top.
        let reply = harness.command(
            format!(
                "Ga=f,i=7,s=1,v=1,f=32,Y={},z=100;{}",
                0x00ff_00ffu32,
                rgba([0, 0, 0, 0])
            )
            .as_bytes(),
        );
        assert_eq!(reply.response.as_deref(), Some(&b"\x1b_Gi=7;OK\x1b\\"[..]));
        // Frame 3: a copy of frame 1 with blue painted over it (X=1).
        harness.command(
            format!(
                "Ga=f,i=7,c=1,X=1,s=1,v=1,f=32,z=50,q=2;{}",
                rgba([0, 0, 255, 255])
            )
            .as_bytes(),
        );
        let gaps = |harness: &Harness| {
            harness.graphics.images[&7]
                .frames
                .iter()
                .map(|frame| frame.gap)
                .collect::<Vec<_>>()
        };
        assert_eq!(gaps(&harness), vec![DEFAULT_GAP_MS, 100, 50]);
        let shown = |harness: &mut Harness| harness.render((8, 6), true)[0];
        // Animations start stopped: the root frame is shown.
        assert_eq!(shown(&mut harness), red);
        assert_eq!(harness.graphics.advance_animations(Instant::now()).1, None);

        // Running and looping.
        harness.command(b"Ga=a,i=7,s=3,q=2");
        let start = harness.graphics.images[&7].shown_at;
        let at = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(
            harness.graphics.advance_animations(at(39)),
            (false, Some(at(40)))
        );
        let generation = harness.graphics.generation();
        assert!(harness.graphics.advance_animations(at(40)).0);
        assert!(
            harness.graphics.generation() > generation,
            "redraw is triggered"
        );
        assert_eq!(shown(&mut harness), green);
        harness.graphics.advance_animations(at(140));
        assert_eq!(shown(&mut harness), blue);
        harness.graphics.advance_animations(at(190));
        assert_eq!(shown(&mut harness), red, "wraps to the first frame");

        // v=2: one more loop, then it stops on the last frame.
        harness.command(b"Ga=a,i=7,v=2,q=2");
        harness.graphics.advance_animations(at(1000));
        let stored = &harness.graphics.images[&7];
        assert_eq!((stored.current, stored.state), (2, AnimationState::Stopped));
        assert_eq!(shown(&mut harness), blue);

        // c= shows a frame; r= with z= changes a frame's gap.
        harness.command(b"Ga=a,i=7,c=1,r=2,z=10,q=2");
        assert_eq!(shown(&mut harness), red);
        assert_eq!(gaps(&harness)[1], 10);
        // As in kitty: animation control answers only a missing image; a
        // missing frame is only logged, and success is never answered.
        assert!(harness.command(b"Ga=a,i=7,c=9").response.is_none());
        assert!(harness.command(b"Ga=a,i=7,s=1").response.is_none());
        assert!(error_of(&harness.command(b"Ga=a,i=99,s=3")).contains("ENOENT"));
        // Deletes and unknown actions are never answered either.
        assert!(harness.command(b"Ga=d,d=?,i=7").response.is_none());
        assert!(harness.command(b"Ga=?,i=7").response.is_none());

        // Loading mode waits on the last frame until more frames arrive.
        harness.command(b"Ga=a,i=7,s=2,c=3,q=2");
        let now = harness.graphics.images[&7].shown_at;
        let (changed, due) = harness
            .graphics
            .advance_animations(now + Duration::from_secs(5));
        assert!(!changed && due.is_none());
        harness.command(format!("Ga=f,i=7,c=2,s=1,v=1,f=32,q=2;{}", rgba([0, 0, 0, 0])).as_bytes());
        harness
            .graphics
            .advance_animations(now + Duration::from_secs(6));
        assert_eq!(harness.graphics.images[&7].current, 3);
        assert_eq!(shown(&mut harness), green);

        // Composition: the green frame 2 over frame 1 (C=1 replaces).
        harness.command(b"Ga=a,i=7,s=1,c=1,q=2");
        let composed = harness.command(b"Ga=c,i=7,r=2,c=1,C=1");
        assert_eq!(
            composed.response.as_deref(),
            Some(&b"\x1b_Gi=7;OK\x1b\\"[..])
        );
        assert_eq!(shown(&mut harness), green);
        assert!(error_of(&harness.command(b"Ga=c,i=7,r=1,c=1")).contains("EINVAL"));
        assert!(error_of(&harness.command(b"Ga=c,i=7,r=9,c=1")).contains("ENOENT"));
        assert!(error_of(&harness.command(b"Ga=c,i=7,r=1,c=2,w=5")).contains("EINVAL"));
        assert!(
            error_of(
                &harness.command(format!("Ga=f,i=7,r=9,s=1,v=1,f=32;{}", rgba([0; 4])).as_bytes())
            )
            .contains("ENOENT")
        );

        // Deleting frames: d=f removes frame r; the last frame survives d=f
        // and d=F then deletes the image.
        harness.command(b"Ga=d,d=f,i=7,r=2,q=2");
        assert_eq!(harness.graphics.images[&7].frames.len(), 3);
        for _ in 0..5 {
            harness.command(b"Ga=d,d=f,i=7,q=2");
        }
        assert_eq!(harness.graphics.images[&7].frames.len(), 1);
        harness.command(b"Ga=d,d=F,i=7,q=2");
        assert!(!harness.graphics.images.contains_key(&7));
        assert!(harness.render((8, 6), true).iter().all(|pixel| *pixel == 0));
    }

    #[test]
    fn running_animations_are_paced_and_ignore_gapless_frames() {
        let mut graphics = KittyGraphics::default();
        graphics
            .insert_image(1, RgbaImage::new(1, 1), None)
            .unwrap();
        let stored = graphics.images.get_mut(&1).unwrap();
        for gap in [0, 30] {
            stored.frames.push(Frame {
                image: RgbaImage::new(1, 1),
                gap,
            });
        }
        stored.frames[0].gap = 20;
        stored.state = AnimationState::Running;
        let start = stored.shown_at;
        // Not on display: not advanced.
        assert_eq!(
            graphics.advance_animations(start + Duration::from_secs(1)),
            (false, None)
        );
        graphics.virtual_placements.push(VirtualPlacement {
            image_id: 1,
            placement_id: 0,
            columns: None,
            rows: None,
        });
        // Frame 2 is gapless: after 20 ms frame 3 is shown directly.
        graphics.advance_animations(start + Duration::from_millis(20));
        assert_eq!(graphics.images[&1].current, 2);
        // An idle window does not make it race through missed frames.
        let late = start + Duration::from_secs(60);
        let (_, due) = graphics.advance_animations(late);
        assert!(due.unwrap() > late);
        // Only gapless frames: nothing to schedule (no busy loop).
        let stored = graphics.images.get_mut(&1).unwrap();
        stored.frames.iter_mut().for_each(|frame| frame.gap = 0);
        assert_eq!(graphics.advance_animations(late), (false, None));
    }

    #[test]
    fn relative_placements_follow_their_parent() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let (red, blue) = (0x00ff_0000, 0x0000_00ff);
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([255, 0, 0, 255])).as_bytes());
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=2,q=2;{}", rgba([0, 0, 255, 255])).as_bytes());
        harness.at(1, 1, b"Ga=p,i=1,p=10,c=1,r=1,C=1,q=2");
        // Two columns right of and one row below the parent; the cursor stays.
        let child = harness.at(0, 0, b"Ga=p,i=2,p=20,P=1,Q=10,H=2,V=1,c=1,r=1");
        assert_eq!(
            child.response.as_deref(),
            Some(&b"\x1b_Gi=2,p=20;OK\x1b\\"[..])
        );
        assert!(child.cursor_advance.is_none());
        let pixel = |pixels: &[u32], row: usize, column: usize| pixels[row * 2 * 12 + column * 2];
        let pixels = harness.render((12, 8), true);
        assert_eq!(pixel(&pixels, 1, 1), red);
        assert_eq!(pixel(&pixels, 2, 3), blue);
        // The child moves with its parent when the text scrolls.
        harness.feed(b"\x1b[4;1H\n");
        let pixels = harness.render((12, 8), true);
        assert_eq!(pixel(&pixels, 0, 1), red);
        assert_eq!(pixel(&pixels, 1, 3), blue);
        assert_eq!(pixel(&pixels, 2, 3), 0);
        // Deleting by position also finds relative placements.
        let positions = harness.graphics.screen_positions(
            &GraphicsContext::from_term(&harness.term, (2, 2)),
            &harness.term,
        );
        assert_eq!(positions.len(), 2);

        // Errors.
        assert!(error_of(&harness.command(b"Ga=p,i=2,p=21,P=1,Q=99")).contains("ENOPARENT"));
        assert!(error_of(&harness.command(b"Ga=p,i=2,p=21,P=1")).contains("EINVAL"));
        assert!(error_of(&harness.command(b"Ga=p,i=1,p=10,P=1,Q=10")).contains("ECYCLE"));
        assert!(error_of(&harness.command(b"Ga=p,i=1,p=10,P=2,Q=20")).contains("ECYCLE"));
        let mut parent = 20;
        for id in 30..=36 {
            let reply =
                harness.command(format!("Ga=p,i=2,p={id},P=2,Q={parent},V=1,q=1").as_bytes());
            assert!(
                reply.response.is_none(),
                "chain link {id}: {}",
                error_of(&reply)
            );
            parent = id;
        }
        assert!(error_of(&harness.command(b"Ga=p,i=2,p=37,P=2,Q=36")).contains("ETOODEEP"));

        // Deleting the parent deletes its descendants, and image 2, which has
        // no placement left, with them.
        harness.command(b"Ga=d,d=i,i=1,p=10,q=2");
        assert!(harness.graphics.placements.is_empty());
        assert!(!harness.graphics.images.contains_key(&2));
        assert!(harness.graphics.images.contains_key(&1));
        assert!(
            harness
                .render((12, 8), true)
                .iter()
                .all(|pixel| *pixel == 0)
        );
    }

    #[test]
    fn replacing_and_moving_follow_kitty_and_leave_no_orphans() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let red = 0x00ff_0000;
        let blue = 0x0000_00ff;
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([255, 0, 0, 255])).as_bytes());
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=2,q=2;{}", rgba([0, 0, 255, 255])).as_bytes());
        harness.at(0, 0, b"Ga=p,i=1,p=7,c=1,r=1,C=1,q=2");
        harness.command(b"Ga=p,i=2,p=8,P=1,Q=7,H=2,c=1,r=1,q=2");
        harness.command(b"Ga=p,i=1,U=1,p=9,c=1,r=1,q=2");
        let cells_of = |pixels: &[u32], color: u32| {
            let mut cells = pixels
                .iter()
                .enumerate()
                .filter(|(_, pixel)| **pixel == color)
                .map(|(index, _)| (index / 12 / 2, index % 12 / 2))
                .collect::<Vec<_>>();
            cells.dedup();
            cells.sort_unstable();
            cells.dedup();
            cells
        };
        let pixels = harness.render((12, 8), true);
        assert_eq!(cells_of(&pixels, red), vec![(0, 0)]);
        assert_eq!(cells_of(&pixels, blue), vec![(0, 2)]);

        // The same image and placement id again moves the placement (no
        // second copy), and its child follows.
        harness.at(2, 1, b"Ga=p,i=1,p=7,c=1,r=1,C=1,q=2");
        let pixels = harness.render((12, 8), true);
        assert_eq!(cells_of(&pixels, red), vec![(2, 1)]);
        assert_eq!(cells_of(&pixels, blue), vec![(2, 3)]);
        assert_eq!(
            harness
                .graphics
                .placements
                .iter()
                .filter(|placement| placement.image_id == 1)
                .count(),
            1
        );

        // New data for image 1 deletes its placements, virtual ones too,
        // and so the child hanging from it; image 2 is then unplaced and
        // removed with it, as after any cascade.
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([0, 255, 0, 255])).as_bytes());
        let pixels = harness.render((12, 8), true);
        assert!(pixels.iter().all(|pixel| *pixel == 0));
        assert!(harness.graphics.placements.is_empty());
        assert!(!harness.graphics.has_virtual_placements());
        assert!(harness.graphics.images.contains_key(&1));
        assert!(!harness.graphics.images.contains_key(&2));
        // Every remaining placement refers to an existing image.
        assert!(
            harness
                .graphics
                .placements
                .iter()
                .all(|placement| harness.graphics.images.contains_key(&placement.image_id))
        );
        // Placing the new data shows it.
        harness.at(1, 1, b"Ga=p,i=1,c=1,r=1,C=1,q=2");
        assert_eq!(
            cells_of(&harness.render((12, 8), true), 0x0000_ff00),
            vec![(1, 1)]
        );
    }

    #[test]
    fn position_deletes_reach_children_of_virtual_parents() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let blue = 0x0000_00ff;
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([255, 0, 0, 255])).as_bytes());
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=2,q=2;{}", rgba([0, 0, 255, 255])).as_bytes());
        harness.command(b"Ga=p,i=1,U=1,p=50,c=2,r=2,q=2");
        harness.command(b"Ga=p,i=2,p=51,P=1,Q=50,V=2,c=1,r=1,q=2");
        // The parent's top-left placeholder cell at row 0, column 0: the
        // child is two rows below.
        harness.feed("\x1b[1;1H\x1b[38;5;1;58:5:50m\u{10EEEE}\u{0305}\u{0305}\x1b[m".as_bytes());
        let blue_at = |pixels: &[u32]| {
            pixels
                .iter()
                .position(|pixel| *pixel == blue)
                .map(|index| (index / 12 / 2, index % 12 / 2))
        };
        assert_eq!(blue_at(&harness.render((12, 8), true)), Some((2, 0)));
        // A delete at another cell leaves it; one at its cell removes it.
        harness.command(b"Ga=d,d=p,x=2,y=3");
        assert_eq!(blue_at(&harness.render((12, 8), true)), Some((2, 0)));
        harness.command(b"Ga=d,d=p,x=1,y=3");
        assert_eq!(blue_at(&harness.render((12, 8), true)), None);
        assert!(
            !harness
                .graphics
                .placements
                .iter()
                .any(|placement| placement.placement_id == 51)
        );
        // The virtual parent itself is not a positioned placement and stays.
        assert!(harness.graphics.has_virtual_placements());
    }

    #[test]
    fn children_follow_virtual_parents_above_the_viewport_and_back() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let blue = 0x0000_00ff;
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([255, 0, 0, 255])).as_bytes());
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=2,q=2;{}", rgba([0, 0, 255, 255])).as_bytes());
        harness.command(b"Ga=p,i=1,U=1,p=50,c=2,r=2,q=2");
        harness.command(b"Ga=p,i=2,p=51,P=1,Q=50,V=3,c=1,r=1,q=2");
        harness.feed("\x1b[1;1H\x1b[38;5;1;58:5:50m\u{10EEEE}\u{0305}\u{0305}\x1b[m".as_bytes());
        let blue_rows = |pixels: &[u32]| {
            let mut rows = pixels
                .iter()
                .enumerate()
                .filter(|(_, pixel)| **pixel == blue)
                .map(|(index, _)| index / 12 / 2)
                .collect::<Vec<_>>();
            rows.dedup();
            rows
        };
        assert_eq!(blue_rows(&harness.render((12, 8), true)), vec![3]);
        // Two lines scroll the placeholder into the scrollback: the child,
        // three rows below it, is on row 1 and still drawn.
        harness.feed(b"\x1b[4;1H\n\n");
        assert_eq!(blue_rows(&harness.render((12, 8), true)), vec![1]);
        // Scrolling the view back shows the placeholder again, and the
        // child is back on row 3.
        harness
            .term
            .scroll_display(alacritty_terminal::grid::Scroll::Delta(2));
        assert_eq!(blue_rows(&harness.render((12, 8), true)), vec![3]);
        // At the bottom again, a position delete finds the child on row 1
        // although its parent is only in the scrollback.
        harness
            .term
            .scroll_display(alacritty_terminal::grid::Scroll::Bottom);
        harness.command(b"Ga=d,d=p,x=1,y=2");
        assert!(blue_rows(&harness.render((12, 8), true)).is_empty());
    }

    #[test]
    fn relative_placements_can_hang_from_virtual_placements() {
        let mut harness = Harness::new(6, 4, (2, 2));
        let blue = 0x0000_00ff;
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=1,q=2;{}", rgba([255, 0, 0, 255])).as_bytes());
        harness.command(format!("Ga=t,f=32,s=1,v=1,i=2,q=2;{}", rgba([0, 0, 255, 255])).as_bytes());
        harness.command(b"Ga=p,i=1,U=1,p=50,c=2,r=2,q=2");
        let child = harness.at(3, 5, b"Ga=p,i=2,p=51,P=1,Q=50,H=1,V=1,c=1,r=1");
        assert_eq!(
            child.response.as_deref(),
            Some(&b"\x1b_Gi=2,p=51;OK\x1b\\"[..])
        );
        assert!(child.cursor_advance.is_none());
        // A virtual placement cannot itself be relative.
        assert!(error_of(&harness.command(b"Ga=p,i=1,U=1,p=52,P=2,Q=51")).contains("EINVAL"));
        let pixel = |pixels: &[u32], row: usize, column: usize| pixels[row * 2 * 12 + column * 2];
        // No placeholder on screen: the child has no position yet.
        assert!(
            harness
                .render((12, 8), true)
                .iter()
                .all(|pixel| *pixel == 0)
        );

        // One placeholder image whose top-left cell is at row 1, column 2:
        // the child is one row and one column further.
        harness.feed(
            "\x1b[2;3H\x1b[38;5;1;58:5:50m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[m"
                .as_bytes(),
        );
        let pixels = harness.render((12, 8), true);
        assert_eq!(pixel(&pixels, 2, 3), blue);
        assert_eq!(
            pixels.iter().filter(|pixel| **pixel == blue).count(),
            4,
            "exactly one cell of 2x2 pixels"
        );

        // A second instance whose (row 1, column 1) cell is at row 3,
        // column 0, i.e. with its origin at row 2, column -1. The parent is
        // at the minimum row (1) and the minimum column (-1) of all of them.
        harness.feed("\x1b[4;1H\x1b[38;5;1;58:5:50m\u{10EEEE}\u{030D}\u{030D}\x1b[m".as_bytes());
        let pixels = harness.render((12, 8), true);
        assert_eq!(pixel(&pixels, 2, 0), blue);
        assert_ne!(pixel(&pixels, 2, 3), blue);

        // Deleting the virtual parent deletes the child and its image.
        harness.command(b"Ga=d,d=i,i=1,p=50,q=2");
        assert!(harness.graphics.placements.is_empty());
        assert!(!harness.graphics.images.contains_key(&2));
    }

    #[test]
    fn composition_reads_the_source_at_capital_x_y_and_writes_at_x_y() {
        let mut harness = Harness::new(4, 2, (2, 2));
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let pair = STANDARD.encode([red, blue].concat());
        harness.command(format!("Ga=t,f=32,s=2,v=1,i=3,q=2;{pair}").as_bytes());
        // Frame 2 starts as a copy of frame 1: red, blue.
        harness.command(format!("Ga=f,i=3,c=1,x=0,y=0,s=2,v=1,f=32,q=2;{pair}").as_bytes());
        // Copy the source pixel at X=1 (blue) to the destination at x=0.
        let reply = harness.command(b"Ga=c,i=3,r=1,c=2,X=1,Y=0,x=0,y=0,w=1,h=1,C=1");
        assert_eq!(reply.response.as_deref(), Some(&b"\x1b_Gi=3;OK\x1b\\"[..]));
        let frame = &harness.graphics.images[&3].frames[1].image;
        assert_eq!(frame.get_pixel(0, 0).0, blue);
        assert_eq!(frame.get_pixel(1, 0).0, blue);
        assert_eq!(
            harness.graphics.images[&3].frames[0]
                .image
                .get_pixel(0, 0)
                .0,
            red
        );
        // The destination rectangle must fit as well.
        assert!(error_of(&harness.command(b"Ga=c,i=3,r=1,c=2,x=1,w=2,h=1")).contains("EINVAL"));
    }

    #[test]
    fn eviction_frees_unplaced_images_before_refusing_new_ones() {
        let mut graphics = KittyGraphics::default();
        let big = RgbaImage::new(4000, 4000);
        graphics.insert_image(1, big.clone(), None).unwrap();
        graphics.insert_image(2, big.clone(), None).unwrap();
        graphics.insert_image(3, big, None).unwrap();
        assert!(!graphics.images.contains_key(&1));
        assert!(graphics.images.contains_key(&3));
    }
}
