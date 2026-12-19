use super::session::SessionId;

pub const DIVIDER_SIZE: u32 = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct PaneRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PaneRect {
    fn contains(self, point: (u32, u32)) -> bool {
        point.0 >= self.x
            && point.1 >= self.y
            && point.0 < self.x.saturating_add(self.width)
            && point.1 < self.y.saturating_add(self.height)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MinimumPaneSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PaneGeometry {
    pub session_id: SessionId,
    pub rect: PaneRect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Finds the pane adjacent to `from` in `direction`: the closest pane whose
/// edge faces the focused pane and that overlaps it on the other axis.
pub fn neighbor(
    geometries: &[PaneGeometry],
    from: SessionId,
    direction: Direction,
) -> Option<SessionId> {
    let origin = geometries.iter().find(|pane| pane.session_id == from)?.rect;
    let (ox0, oy0) = (i64::from(origin.x), i64::from(origin.y));
    let (ox1, oy1) = (
        ox0 + i64::from(origin.width),
        oy0 + i64::from(origin.height),
    );
    let center = ((ox0 + ox1) / 2, (oy0 + oy1) / 2);
    geometries
        .iter()
        .filter(|pane| pane.session_id != from)
        .filter_map(|pane| {
            let rect = pane.rect;
            let (x0, y0) = (i64::from(rect.x), i64::from(rect.y));
            let (x1, y1) = (x0 + i64::from(rect.width), y0 + i64::from(rect.height));
            let overlaps_vertically = y0 < oy1 && y1 > oy0;
            let overlaps_horizontally = x0 < ox1 && x1 > ox0;
            let distance = match direction {
                Direction::Left if overlaps_vertically && x1 <= ox0 => ox0 - x1,
                Direction::Right if overlaps_vertically && x0 >= ox1 => x0 - ox1,
                Direction::Up if overlaps_horizontally && y1 <= oy0 => oy0 - y1,
                Direction::Down if overlaps_horizontally && y0 >= oy1 => y0 - oy1,
                _ => return None,
            };
            // Prefer the pane closest to the focused pane's center line.
            let offset = match direction {
                Direction::Left | Direction::Right => (center.1 - (y0 + y1) / 2).abs(),
                Direction::Up | Direction::Down => (center.0 - (x0 + x1) / 2).abs(),
            };
            Some(((distance, offset), pane.session_id))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, id)| id)
}

pub fn grid_dimensions(rect: PaneRect, cell: (u32, u32)) -> (usize, usize) {
    (
        (rect.width / cell.0.max(1)).clamp(2, u32::from(u16::MAX)) as usize,
        (rect.height / cell.1.max(1)).clamp(2, u32::from(u16::MAX)) as usize,
    )
}

#[derive(Clone, Debug)]
pub struct DividerHandle {
    path: Vec<bool>,
    axis: SplitAxis,
    bounds: PaneRect,
    first_session: SessionId,
    second_session: SessionId,
}

impl DividerHandle {
    pub fn axis(&self) -> SplitAxis {
        self.axis
    }
}

#[derive(Clone, Debug)]
enum PaneNode {
    Leaf(SessionId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<PaneNode>,
        second: Box<PaneNode>,
    },
}

/// A pane tree without geometry, to save and restore layouts. `ratio` is
/// the share of the first child.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutTree {
    Pane(SessionId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<LayoutTree>,
        second: Box<LayoutTree>,
    },
}

fn export(node: &PaneNode) -> LayoutTree {
    match node {
        PaneNode::Leaf(id) => LayoutTree::Pane(*id),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => LayoutTree::Split {
            axis: *axis,
            ratio: *ratio,
            first: Box::new(export(first)),
            second: Box::new(export(second)),
        },
    }
}

#[derive(Clone, Debug)]
pub struct PaneLayout {
    root: PaneNode,
    focused: SessionId,
}

impl PaneLayout {
    pub fn new(session_id: SessionId) -> Self {
        Self {
            root: PaneNode::Leaf(session_id),
            focused: session_id,
        }
    }

    pub fn focused(&self) -> SessionId {
        self.focused
    }

    pub fn tree(&self) -> LayoutTree {
        export(&self.root)
    }

    pub fn focus(&mut self, session_id: SessionId) -> bool {
        if !self.contains(session_id) {
            return false;
        }
        self.focused = session_id;
        true
    }

    pub fn focus_next(&mut self, backwards: bool) {
        let panes = self.session_ids();
        if panes.len() < 2 {
            return;
        }
        let current = panes.iter().position(|id| *id == self.focused).unwrap_or(0);
        let next = if backwards {
            (current + panes.len() - 1) % panes.len()
        } else {
            (current + 1) % panes.len()
        };
        self.focused = panes[next];
    }

    #[cfg(test)]
    pub fn split_focused(
        &mut self,
        new_session: SessionId,
        axis: SplitAxis,
        bounds: PaneRect,
        minimum: MinimumPaneSize,
    ) -> bool {
        self.split(self.focused, new_session, axis, false, 0.5, bounds, minimum)
    }

    /// Splits `target`, putting `new_session` after it (right/below) or,
    /// with `before`, ahead of it (left/above). `fraction` is the share of
    /// the space the new pane takes. The new pane gets the focus.
    #[allow(clippy::too_many_arguments)]
    pub fn split(
        &mut self,
        target: SessionId,
        new_session: SessionId,
        axis: SplitAxis,
        before: bool,
        fraction: f32,
        bounds: PaneRect,
        minimum: MinimumPaneSize,
    ) -> bool {
        if self.contains(new_session)
            || !self.contains(target)
            || !can_split(axis, bounds, minimum, DIVIDER_SIZE)
        {
            return false;
        }
        let fraction = fraction.clamp(0.05, 0.95);
        let ratio = if before { fraction } else { 1.0 - fraction };
        if !split_leaf(&mut self.root, target, new_session, axis, before, ratio) {
            return false;
        }
        if !fits(&self.root, bounds, minimum, DIVIDER_SIZE) {
            remove_leaf(&mut self.root, new_session);
            return false;
        }
        self.focused = new_session;
        true
    }

    pub fn close(&mut self, session_id: SessionId) -> Option<SessionId> {
        if self.session_count() <= 1 || !self.contains(session_id) {
            return None;
        }
        let replacement = adjacent_session(&self.root, session_id)?;
        let focused = self.focused;
        remove_leaf(&mut self.root, session_id).then(|| {
            if focused == session_id {
                self.focused = replacement;
            }
            self.focused
        })
    }

    pub fn session_ids(&self) -> Vec<SessionId> {
        let mut ids = Vec::new();
        collect_ids(&self.root, &mut ids);
        ids
    }

    pub fn session_count(&self) -> usize {
        self.session_ids().len()
    }

    pub fn geometries(&self, bounds: PaneRect) -> Vec<PaneGeometry> {
        let mut geometries = Vec::with_capacity(self.session_count());
        collect_geometry(&self.root, bounds, &mut geometries);
        geometries
    }

    pub fn dividers(&self, bounds: PaneRect) -> Vec<PaneRect> {
        let mut dividers = Vec::with_capacity(self.session_count().saturating_sub(1));
        collect_dividers(&self.root, bounds, &mut dividers);
        dividers
    }

    pub fn divider_at(&self, point: (u32, u32), bounds: PaneRect) -> Option<DividerHandle> {
        find_divider(&self.root, bounds, point, &mut Vec::new())
    }

    pub fn resize_divider(
        &mut self,
        handle: &DividerHandle,
        point: (u32, u32),
        minimum: MinimumPaneSize,
    ) -> bool {
        let Some(node) = node_at_path_mut(&mut self.root, &handle.path) else {
            return false;
        };
        let PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } = node
        else {
            return false;
        };
        if *axis != handle.axis
            || first.first_session() != Some(handle.first_session)
            || second.first_session() != Some(handle.second_session)
        {
            return false;
        }

        let (position, origin, extent) = match *axis {
            SplitAxis::Vertical => (point.0, handle.bounds.x, handle.bounds.width),
            SplitAxis::Horizontal => (point.1, handle.bounds.y, handle.bounds.height),
        };
        let available = extent.saturating_sub(DIVIDER_SIZE);
        let minimum_first = minimum_extent(first, *axis, minimum, DIVIDER_SIZE);
        let minimum_second = minimum_extent(second, *axis, minimum, DIVIDER_SIZE);
        if available < minimum_first.saturating_add(minimum_second) {
            return false;
        }
        let desired = position
            .saturating_sub(origin)
            .saturating_sub(DIVIDER_SIZE / 2)
            .min(available);
        let first = desired.clamp(minimum_first, available - minimum_second);
        *ratio = first as f32 / available as f32;
        true
    }

    fn contains(&self, session_id: SessionId) -> bool {
        self.session_ids().contains(&session_id)
    }
}

fn split_leaf(
    node: &mut PaneNode,
    target: SessionId,
    new_session: SessionId,
    axis: SplitAxis,
    before: bool,
    ratio: f32,
) -> bool {
    match node {
        PaneNode::Leaf(id) if *id == target => {
            let existing = Box::new(PaneNode::Leaf(*id));
            let created = Box::new(PaneNode::Leaf(new_session));
            let (first, second) = if before {
                (created, existing)
            } else {
                (existing, created)
            };
            *node = PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            };
            true
        }
        PaneNode::Split { first, second, .. } => {
            split_leaf(first, target, new_session, axis, before, ratio)
                || split_leaf(second, target, new_session, axis, before, ratio)
        }
        PaneNode::Leaf(_) => false,
    }
}

fn remove_leaf(node: &mut PaneNode, target: SessionId) -> bool {
    let PaneNode::Split { first, second, .. } = node else {
        return false;
    };
    if matches!(first.as_ref(), PaneNode::Leaf(id) if *id == target) {
        *node = *std::mem::replace(second, Box::new(PaneNode::Leaf(target)));
        return true;
    }
    if matches!(second.as_ref(), PaneNode::Leaf(id) if *id == target) {
        *node = *std::mem::replace(first, Box::new(PaneNode::Leaf(target)));
        return true;
    }
    remove_leaf(first, target) || remove_leaf(second, target)
}

fn adjacent_session(node: &PaneNode, target: SessionId) -> Option<SessionId> {
    match node {
        PaneNode::Leaf(_) => None,
        PaneNode::Split { first, second, .. } => {
            if first.contains(target) {
                if matches!(first.as_ref(), PaneNode::Leaf(id) if *id == target) {
                    return second.first_session();
                }
                adjacent_session(first, target)
            } else if second.contains(target) {
                if matches!(second.as_ref(), PaneNode::Leaf(id) if *id == target) {
                    return first.first_session();
                }
                adjacent_session(second, target)
            } else {
                None
            }
        }
    }
}

impl PaneNode {
    fn contains(&self, session_id: SessionId) -> bool {
        match self {
            Self::Leaf(id) => *id == session_id,
            Self::Split { first, second, .. } => {
                first.contains(session_id) || second.contains(session_id)
            }
        }
    }

    fn first_session(&self) -> Option<SessionId> {
        match self {
            Self::Leaf(id) => Some(*id),
            Self::Split { first, .. } => first.first_session(),
        }
    }
}

fn collect_ids(node: &PaneNode, ids: &mut Vec<SessionId>) {
    match node {
        PaneNode::Leaf(id) => ids.push(*id),
        PaneNode::Split { first, second, .. } => {
            collect_ids(first, ids);
            collect_ids(second, ids);
        }
    }
}

fn collect_geometry(node: &PaneNode, bounds: PaneRect, output: &mut Vec<PaneGeometry>) {
    match node {
        PaneNode::Leaf(session_id) => output.push(PaneGeometry {
            session_id: *session_id,
            rect: bounds,
        }),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let available = match axis {
                SplitAxis::Vertical => bounds.width,
                SplitAxis::Horizontal => bounds.height,
            }
            .saturating_sub(DIVIDER_SIZE);
            let first_extent = ((available as f32 * ratio).round() as u32).min(available);
            let second_start = first_extent.saturating_add(DIVIDER_SIZE);
            let (first_bounds, second_bounds) = match axis {
                SplitAxis::Vertical => (
                    PaneRect {
                        width: first_extent,
                        ..bounds
                    },
                    PaneRect {
                        x: bounds.x.saturating_add(second_start),
                        width: available.saturating_sub(first_extent),
                        ..bounds
                    },
                ),
                SplitAxis::Horizontal => (
                    PaneRect {
                        height: first_extent,
                        ..bounds
                    },
                    PaneRect {
                        y: bounds.y.saturating_add(second_start),
                        height: available.saturating_sub(first_extent),
                        ..bounds
                    },
                ),
            };
            collect_geometry(first, first_bounds, output);
            collect_geometry(second, second_bounds, output);
        }
    }
}

fn collect_dividers(node: &PaneNode, bounds: PaneRect, output: &mut Vec<PaneRect>) {
    let PaneNode::Split {
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return;
    };
    let extent = match axis {
        SplitAxis::Vertical => bounds.width,
        SplitAxis::Horizontal => bounds.height,
    };
    let available = extent.saturating_sub(DIVIDER_SIZE);
    let first_extent = ((available as f32 * ratio).round() as u32).min(available);
    let second_start = first_extent.saturating_add(DIVIDER_SIZE);
    let (first_bounds, second_bounds, divider) = match axis {
        SplitAxis::Vertical => (
            PaneRect {
                width: first_extent,
                ..bounds
            },
            PaneRect {
                x: bounds.x.saturating_add(second_start),
                width: available.saturating_sub(first_extent),
                ..bounds
            },
            PaneRect {
                x: bounds.x.saturating_add(first_extent),
                y: bounds.y,
                width: DIVIDER_SIZE.min(bounds.width.saturating_sub(first_extent)),
                height: bounds.height,
            },
        ),
        SplitAxis::Horizontal => (
            PaneRect {
                height: first_extent,
                ..bounds
            },
            PaneRect {
                y: bounds.y.saturating_add(second_start),
                height: available.saturating_sub(first_extent),
                ..bounds
            },
            PaneRect {
                x: bounds.x,
                y: bounds.y.saturating_add(first_extent),
                width: bounds.width,
                height: DIVIDER_SIZE.min(bounds.height.saturating_sub(first_extent)),
            },
        ),
    };
    output.push(divider);
    collect_dividers(first, first_bounds, output);
    collect_dividers(second, second_bounds, output);
}

fn find_divider(
    node: &PaneNode,
    bounds: PaneRect,
    point: (u32, u32),
    path: &mut Vec<bool>,
) -> Option<DividerHandle> {
    let PaneNode::Split {
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return None;
    };
    let extent = match axis {
        SplitAxis::Vertical => bounds.width,
        SplitAxis::Horizontal => bounds.height,
    };
    let available = extent.saturating_sub(DIVIDER_SIZE);
    let first_extent = ((available as f32 * ratio).round() as u32).min(available);
    let divider = match axis {
        SplitAxis::Vertical => PaneRect {
            x: bounds.x.saturating_add(first_extent),
            y: bounds.y,
            width: DIVIDER_SIZE.min(bounds.width.saturating_sub(first_extent)),
            height: bounds.height,
        },
        SplitAxis::Horizontal => PaneRect {
            x: bounds.x,
            y: bounds.y.saturating_add(first_extent),
            width: bounds.width,
            height: DIVIDER_SIZE.min(bounds.height.saturating_sub(first_extent)),
        },
    };
    if divider.contains(point) {
        return Some(DividerHandle {
            path: path.clone(),
            axis: *axis,
            bounds,
            first_session: first.first_session()?,
            second_session: second.first_session()?,
        });
    }

    let first_bounds = match axis {
        SplitAxis::Vertical => PaneRect {
            width: first_extent,
            ..bounds
        },
        SplitAxis::Horizontal => PaneRect {
            height: first_extent,
            ..bounds
        },
    };
    let second_start = first_extent.saturating_add(DIVIDER_SIZE);
    let second_bounds = match axis {
        SplitAxis::Vertical => PaneRect {
            x: bounds.x.saturating_add(second_start),
            width: available.saturating_sub(first_extent),
            ..bounds
        },
        SplitAxis::Horizontal => PaneRect {
            y: bounds.y.saturating_add(second_start),
            height: available.saturating_sub(first_extent),
            ..bounds
        },
    };
    path.push(false);
    let first_result = find_divider(first, first_bounds, point, path);
    path.pop();
    if first_result.is_some() {
        return first_result;
    }
    path.push(true);
    let second_result = find_divider(second, second_bounds, point, path);
    path.pop();
    second_result
}

fn node_at_path_mut<'a>(node: &'a mut PaneNode, path: &[bool]) -> Option<&'a mut PaneNode> {
    if let Some((first, rest)) = path.split_first() {
        let PaneNode::Split {
            first: left,
            second: right,
            ..
        } = node
        else {
            return None;
        };
        node_at_path_mut(if *first { right } else { left }, rest)
    } else {
        Some(node)
    }
}

fn can_split(axis: SplitAxis, bounds: PaneRect, minimum: MinimumPaneSize, divider: u32) -> bool {
    match axis {
        SplitAxis::Vertical => {
            bounds.width >= minimum.width.saturating_mul(2).saturating_add(divider)
                && bounds.height >= minimum.height
        }
        SplitAxis::Horizontal => {
            bounds.height >= minimum.height.saturating_mul(2).saturating_add(divider)
                && bounds.width >= minimum.width
        }
    }
}

fn minimum_extent(node: &PaneNode, axis: SplitAxis, minimum: MinimumPaneSize, divider: u32) -> u32 {
    match node {
        PaneNode::Leaf(_) => match axis {
            SplitAxis::Vertical => minimum.width,
            SplitAxis::Horizontal => minimum.height,
        },
        PaneNode::Split {
            axis: split_axis,
            first,
            second,
            ..
        } if *split_axis == axis => minimum_extent(first, axis, minimum, divider)
            .saturating_add(divider)
            .saturating_add(minimum_extent(second, axis, minimum, divider)),
        PaneNode::Split { first, second, .. } => minimum_extent(first, axis, minimum, divider)
            .max(minimum_extent(second, axis, minimum, divider)),
    }
}

fn fits(node: &PaneNode, bounds: PaneRect, minimum: MinimumPaneSize, divider: u32) -> bool {
    match node {
        PaneNode::Leaf(_) => bounds.width >= minimum.width && bounds.height >= minimum.height,
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            if !can_split(*axis, bounds, minimum, divider) {
                return false;
            }
            let available = match axis {
                SplitAxis::Vertical => bounds.width,
                SplitAxis::Horizontal => bounds.height,
            }
            .saturating_sub(divider);
            let first_extent = ((available as f32 * ratio).round() as u32).min(available);
            let second_start = first_extent.saturating_add(divider);
            let (first_bounds, second_bounds) = match axis {
                SplitAxis::Vertical => (
                    PaneRect {
                        width: first_extent,
                        ..bounds
                    },
                    PaneRect {
                        x: bounds.x.saturating_add(second_start),
                        width: available.saturating_sub(first_extent),
                        ..bounds
                    },
                ),
                SplitAxis::Horizontal => (
                    PaneRect {
                        height: first_extent,
                        ..bounds
                    },
                    PaneRect {
                        y: bounds.y.saturating_add(second_start),
                        height: available.saturating_sub(first_extent),
                        ..bounds
                    },
                ),
            };
            fits(first, first_bounds, minimum, divider)
                && fits(second, second_bounds, minimum, divider)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> PaneRect {
        PaneRect {
            x: 0,
            y: 26,
            width: 1000,
            height: 774,
        }
    }

    fn minimum() -> MinimumPaneSize {
        MinimumPaneSize {
            width: 160,
            height: 80,
        }
    }

    #[test]
    fn splits_can_go_before_the_target_with_a_custom_share() {
        let bounds = PaneRect {
            x: 0,
            y: 0,
            width: 1005,
            height: 600,
        };
        let minimum = MinimumPaneSize {
            width: 20,
            height: 20,
        };
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split(
            first,
            second,
            SplitAxis::Vertical,
            true,
            0.3,
            bounds,
            minimum
        ));
        assert_eq!(layout.focused(), second);
        let geometries = layout.geometries(bounds);
        let new = geometries
            .iter()
            .find(|pane| pane.session_id == second)
            .unwrap();
        let old = geometries
            .iter()
            .find(|pane| pane.session_id == first)
            .unwrap();
        assert_eq!(new.rect.x, 0, "the new pane is on the left");
        assert_eq!(new.rect.width, 300);
        assert!(old.rect.x > new.rect.x);
        let missing = SessionId::allocate();
        assert!(!layout.split(
            missing,
            SessionId::allocate(),
            SplitAxis::Vertical,
            false,
            0.5,
            bounds,
            minimum
        ));
    }

    #[test]
    fn directional_focus_finds_the_adjacent_pane() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let third = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        assert!(layout.split_focused(third, SplitAxis::Horizontal, bounds(), minimum()));
        let geometries = layout.geometries(bounds());
        assert_eq!(neighbor(&geometries, first, Direction::Right), Some(second));
        assert_eq!(neighbor(&geometries, second, Direction::Down), Some(third));
        assert_eq!(neighbor(&geometries, third, Direction::Up), Some(second));
        assert_eq!(neighbor(&geometries, third, Direction::Left), Some(first));
        assert_eq!(neighbor(&geometries, first, Direction::Left), None);
    }

    #[test]
    fn split_directions_create_independent_regions_and_focus_new_pane() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut layout = PaneLayout::new(first);

        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        assert_eq!(layout.focused(), second);
        let regions = layout.geometries(bounds());
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].rect.x, bounds().x);
        assert!(regions[1].rect.x > regions[0].rect.x);

        let third = SessionId::allocate();
        assert!(layout.split_focused(third, SplitAxis::Horizontal, bounds(), minimum()));
        let regions = layout.geometries(bounds());
        assert_eq!(regions.len(), 3);
        assert_ne!(regions[1].rect.y, regions[2].rect.y);
    }

    #[test]
    fn nested_splits_cover_the_parent_without_overlapping_dividers() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let third = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        assert!(layout.split_focused(third, SplitAxis::Horizontal, bounds(), minimum()));

        let regions = layout.geometries(bounds());
        assert_eq!(regions.len(), 3);
        for region in &regions {
            assert!(region.rect.width >= minimum().width);
            assert!(region.rect.height >= minimum().height);
        }
        assert!(regions.iter().any(|region| region.session_id == first));
        assert!(regions.iter().any(|region| region.session_id == second));
        assert!(regions.iter().any(|region| region.session_id == third));
    }

    #[test]
    fn closing_a_leaf_collapses_its_parent_and_keeps_a_valid_focus() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let third = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        assert!(layout.split_focused(third, SplitAxis::Horizontal, bounds(), minimum()));

        assert_eq!(layout.close(third), Some(second));
        assert_eq!(layout.session_count(), 2);
        assert_eq!(layout.focused(), second);
        assert_eq!(layout.close(first), Some(second));
        assert_eq!(layout.close(second), None);
        assert_eq!(layout.session_ids(), vec![second]);
    }

    #[test]
    fn focus_cycles_and_rejects_unknown_sessions() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));

        layout.focus_next(false);
        assert_eq!(layout.focused(), first);
        layout.focus_next(true);
        assert_eq!(layout.focused(), second);
        assert!(!layout.focus(SessionId::allocate()));
    }

    #[test]
    fn divider_resize_changes_geometry_and_rejects_stale_handles() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        let handle = layout.divider_at((500, 300), bounds()).unwrap();

        assert!(layout.resize_divider(&handle, (700, 300), minimum()));
        let regions = layout.geometries(bounds());
        assert!(regions[0].rect.width > 600);
        assert!(regions[1].rect.width >= minimum().width);

        assert_eq!(layout.close(second), Some(first));
        assert!(!layout.resize_divider(&handle, (600, 300), minimum()));
    }

    #[test]
    fn horizontal_divider_resizes_top_and_bottom_pane_heights() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Horizontal, bounds(), minimum()));
        let handle = layout.divider_at((300, 412), bounds()).unwrap();

        assert!(layout.resize_divider(&handle, (300, 600), minimum()));
        let regions = layout.geometries(bounds());
        assert!(regions[0].rect.height > 550);
        assert!(regions[1].rect.height >= minimum().height);
    }

    #[test]
    fn parent_divider_preserves_minimum_size_of_nested_panes() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let third = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(layout.split_focused(second, SplitAxis::Vertical, bounds(), minimum()));
        assert!(layout.split_focused(third, SplitAxis::Vertical, bounds(), minimum()));

        let outer_divider = layout.divider_at((500, 300), bounds()).unwrap();
        assert!(layout.resize_divider(&outer_divider, (850, 300), minimum()));

        let regions = layout.geometries(bounds());
        assert!(
            regions
                .iter()
                .all(|region| region.rect.width >= minimum().width)
        );
    }

    #[test]
    fn split_refuses_duplicate_ids_and_insufficient_geometry() {
        let first = SessionId::allocate();
        let mut layout = PaneLayout::new(first);
        assert!(!layout.split_focused(first, SplitAxis::Vertical, bounds(), minimum()));
        assert!(!layout.split_focused(
            SessionId::allocate(),
            SplitAxis::Vertical,
            PaneRect {
                width: 200,
                ..bounds()
            },
            minimum()
        ));
        assert_eq!(layout.session_count(), 1);
    }

    #[test]
    fn pane_geometry_converts_to_minimum_pty_grid_dimensions() {
        assert_eq!(
            grid_dimensions(
                PaneRect {
                    width: 800,
                    height: 600,
                    ..Default::default()
                },
                (8, 16)
            ),
            (100, 37)
        );
        assert_eq!(
            grid_dimensions(
                PaneRect {
                    width: 0,
                    height: 0,
                    ..Default::default()
                },
                (0, 0)
            ),
            (2, 2)
        );
        assert_eq!(
            grid_dimensions(
                PaneRect {
                    width: u32::MAX,
                    height: u32::MAX,
                    ..Default::default()
                },
                (1, 1)
            ),
            (usize::from(u16::MAX), usize::from(u16::MAX))
        );
    }
}
