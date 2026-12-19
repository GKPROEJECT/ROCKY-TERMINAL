use std::sync::atomic::{AtomicU64, Ordering};

use super::{panes::PaneLayout, session::SessionId};

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabId(u64);

impl TabId {
    pub fn allocate() -> Self {
        Self(NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed))
    }
}

pub struct TerminalTab {
    pub id: TabId,
    pub title: String,
    pub panes: PaneLayout,
    /// Pane shown alone over the whole tab, if zoomed.
    pub zoomed: Option<SessionId>,
    /// Something happened in the tab while the user was elsewhere (bell,
    /// finished command, notification); shown as a dot until it is opened.
    pub attention: bool,
    /// Title the user gave the tab; replaces the program's title.
    pub custom_title: Option<String>,
}

impl TerminalTab {
    pub fn new(id: TabId, title: String, first_session: SessionId) -> Self {
        Self {
            id,
            title,
            panes: PaneLayout::new(first_session),
            zoomed: None,
            attention: false,
            custom_title: None,
        }
    }
}

#[derive(Default)]
pub struct TabRegistry {
    tabs: Vec<TerminalTab>,
    active: Option<TabId>,
}

impl TabRegistry {
    pub fn insert(&mut self, tab: TerminalTab) -> bool {
        if self.get(tab.id).is_some() {
            return false;
        }
        self.tabs.push(tab);
        if self.active.is_none() {
            self.active = self.tabs.last().map(|tab| tab.id);
        }
        true
    }

    pub fn select(&mut self, id: TabId) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.active = Some(id);
        true
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    pub fn active(&self) -> Option<&TerminalTab> {
        self.active.and_then(|id| self.get(id))
    }

    pub fn get(&self, id: TabId) -> Option<&TerminalTab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut TerminalTab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn remove(&mut self, id: TabId) -> Option<TerminalTab> {
        let index = self.tabs.iter().position(|tab| tab.id == id)?;
        let removed = self.tabs.remove(index);
        if self.active == Some(id) {
            self.active = self
                .tabs
                .get(index.min(self.tabs.len().saturating_sub(1)))
                .map(|tab| tab.id);
        }
        Some(removed)
    }

    pub fn position(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// Moves a tab by `offset` positions, wrapping around the ends.
    pub fn move_tab(&mut self, id: TabId, offset: isize) -> bool {
        let Some(index) = self.position(id) else {
            return false;
        };
        let count = self.tabs.len() as isize;
        if count < 2 {
            return false;
        }
        let target = (index as isize + offset).rem_euclid(count) as usize;
        let tab = self.tabs.remove(index);
        self.tabs.insert(target, tab);
        true
    }

    pub fn iter(&self) -> impl Iterator<Item = &TerminalTab> {
        self.tabs.iter()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tabs_can_be_reordered_with_wraparound() {
        let mut registry = TabRegistry::default();
        let ids = (0..3)
            .map(|index| {
                let id = TabId::allocate();
                registry.insert(TerminalTab::new(
                    id,
                    format!("{index}"),
                    SessionId::allocate(),
                ));
                id
            })
            .collect::<Vec<_>>();
        assert!(registry.move_tab(ids[0], 1));
        assert_eq!(registry.position(ids[0]), Some(1));
        assert!(registry.move_tab(ids[0], -2));
        assert_eq!(registry.position(ids[0]), Some(2));
    }

    use super::*;

    #[test]
    fn tabs_preserve_independent_pane_layouts_and_focused_sessions() {
        let first_session = SessionId::allocate();
        let second_session = SessionId::allocate();
        let split_session = SessionId::allocate();
        let first_tab = TabId::allocate();
        let second_tab = TabId::allocate();
        let mut tabs = TabRegistry::default();
        let mut first = TerminalTab::new(first_tab, "one".into(), first_session);
        assert!(first.panes.split_focused(
            split_session,
            super::super::panes::SplitAxis::Vertical,
            super::super::panes::PaneRect {
                width: 800,
                height: 600,
                ..Default::default()
            },
            super::super::panes::MinimumPaneSize {
                width: 100,
                height: 80,
            }
        ));
        assert!(tabs.insert(first));
        assert!(tabs.insert(TerminalTab::new(second_tab, "two".into(), second_session)));

        assert!(tabs.select(second_tab));
        assert_eq!(tabs.active().unwrap().panes.focused(), second_session);
        assert!(tabs.select(first_tab));
        assert_eq!(tabs.active().unwrap().panes.focused(), split_session);
        assert_eq!(tabs.active().unwrap().panes.session_count(), 2);
    }

    #[test]
    fn removing_last_tab_selects_neighbor_and_empty_registry_is_safe() {
        let first_tab = TabId::allocate();
        let second_tab = TabId::allocate();
        let mut tabs = TabRegistry::default();
        tabs.insert(TerminalTab::new(
            first_tab,
            "one".into(),
            SessionId::allocate(),
        ));
        tabs.insert(TerminalTab::new(
            second_tab,
            "two".into(),
            SessionId::allocate(),
        ));
        tabs.select(second_tab);
        assert!(tabs.remove(second_tab).is_some());
        assert_eq!(tabs.active_id(), Some(first_tab));
        assert!(tabs.remove(first_tab).is_some());
        assert_eq!(tabs.active_id(), None);
        assert!(tabs.is_empty());
    }

    #[test]
    fn registry_rejects_duplicate_tab_ids_and_unknown_selection() {
        let id = TabId::allocate();
        let mut tabs = TabRegistry::default();
        assert!(tabs.insert(TerminalTab::new(id, "first".into(), SessionId::allocate())));
        assert!(!tabs.insert(TerminalTab::new(
            id,
            "duplicate".into(),
            SessionId::allocate()
        )));
        assert!(!tabs.select(TabId::allocate()));
        assert_eq!(tabs.len(), 1);
    }
}
