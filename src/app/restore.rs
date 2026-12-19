//! Saving and restoring the window's session: tabs, their splits and
//! proportions, each pane's working directory, tab names, and which tab
//! and pane had the focus.
//!
//! Only with `behavior.restore_session = true`: the session is written to
//! `$XDG_STATE_HOME/rocky/session.toml` (`~/.local/state/rocky`) every 30
//! seconds when it changed and when the window closes, and Rocky reopens it
//! when it starts while no other Rocky window is open (new windows opened
//! from a running Rocky start empty). Closing the last tab, rather than the
//! window, forgets the session. Programs are not started again: each
//! pane gets a new shell in its directory, which is what can be restored
//! safely.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::App;
use crate::terminal::{
    panes::{Direction, LayoutTree, SplitAxis},
    session::SessionId,
};

pub const SAVE_INTERVAL: Duration = Duration::from_secs(30);
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSession {
    pub version: u32,
    /// Position of the active tab.
    pub active_tab: usize,
    pub tabs: Vec<SavedTab>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    /// Name the user gave the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Position of the focused pane, in layout order.
    #[serde(default)]
    pub focused: usize,
    pub layout: SavedNode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SavedNode {
    Pane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<PathBuf>,
    },
    Split {
        /// `vertical`: side by side; `horizontal`: one above the other.
        axis: String,
        /// Share of the first child.
        ratio: f32,
        first: Box<SavedNode>,
        second: Box<SavedNode>,
    },
}

impl SavedNode {
    fn first_directory(&self) -> Option<PathBuf> {
        match self {
            Self::Pane { directory } => directory.clone(),
            Self::Split { first, .. } => first.first_directory(),
        }
    }

    fn depth(&self) -> usize {
        match self {
            Self::Pane { .. } => 0,
            Self::Split { first, second, .. } => 1 + first.depth().max(second.depth()),
        }
    }
}

/// `$XDG_STATE_HOME/rocky/session.toml`, or `~/.local/state/rocky/...`.
pub fn session_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local").join("state"))
        })?;
    Some(state.join("rocky").join("session.toml"))
}

pub fn load(path: &Path) -> Result<SavedSession> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))?;
    let session: SavedSession = toml::from_str(&text)
        .with_context(|| format!("{} is not a valid session", path.display()))?;
    if session.version != VERSION {
        anyhow::bail!("{} has an unknown version", path.display());
    }
    Ok(session)
}

/// Writes the session atomically, readable only by the user (it lists
/// directories).
pub fn save(path: &Path, text: &str) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let directory = path.parent().context("the session path has no directory")?;
    std::fs::create_dir_all(directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let temporary = directory.join(format!(".session.toml.{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .with_context(|| format!("could not write {}", temporary.display()))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
        .with_context(|| format!("could not replace {}", path.display()))
}

impl App {
    /// The current layout of every tab.
    fn capture_session(&self) -> SavedSession {
        let tabs = self
            .tabs
            .iter()
            .map(|tab| {
                let ids = tab.panes.session_ids();
                SavedTab {
                    title: tab.custom_title.clone(),
                    focused: ids
                        .iter()
                        .position(|id| *id == tab.panes.focused())
                        .unwrap_or(0),
                    layout: self.save_node(&tab.panes.tree()),
                }
            })
            .collect();
        SavedSession {
            version: VERSION,
            active_tab: self
                .tabs
                .active_id()
                .and_then(|id| self.tabs.position(id))
                .unwrap_or(0),
            tabs,
        }
    }

    fn save_node(&self, tree: &LayoutTree) -> SavedNode {
        match tree {
            LayoutTree::Pane(id) => SavedNode::Pane {
                directory: self
                    .sessions
                    .get(*id)
                    .filter(|session| session.payload.exited.is_none())
                    .and_then(|session| session.payload.terminal.current_directory()),
            },
            LayoutTree::Split {
                axis,
                ratio,
                first,
                second,
            } => SavedNode::Split {
                axis: match axis {
                    SplitAxis::Vertical => "vertical",
                    SplitAxis::Horizontal => "horizontal",
                }
                .to_owned(),
                ratio: *ratio,
                first: Box::new(self.save_node(first)),
                second: Box::new(self.save_node(second)),
            },
        }
    }

    /// Writes the session if restoring is enabled and it changed since the
    /// last write.
    pub(super) fn save_session(&mut self) {
        self.next_session_save = Instant::now() + SAVE_INTERVAL;
        if !self.config.behavior.restore_session {
            return;
        }
        let Some(path) = session_path() else {
            return;
        };
        if self.tabs.is_empty() {
            // Every tab was closed one by one: the next start is a fresh
            // one. Closing the window itself keeps its tabs.
            if path.exists()
                && let Err(error) = std::fs::remove_file(&path)
            {
                eprintln!("Could not remove {}: {error}", path.display());
            }
            self.saved_session = None;
            return;
        }
        let text = match toml::to_string(&self.capture_session()) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("Could not serialize the session: {error}");
                return;
            }
        };
        if self.saved_session.as_deref() == Some(text.as_str()) {
            return;
        }
        match save(&path, &text) {
            Ok(()) => self.saved_session = Some(text),
            Err(error) => eprintln!("Could not save the session: {error:#}"),
        }
    }

    /// Reopens the last session when enabled and no other Rocky window is
    /// running. Returns whether any tab was opened.
    pub(super) fn restore_session(&mut self) -> bool {
        if !self.config.behavior.restore_session || crate::remote::other_instances_running() {
            return false;
        }
        let Some(path) = session_path() else {
            return false;
        };
        if !path.exists() {
            return false;
        }
        let session = match load(&path) {
            Ok(session) => session,
            Err(error) => {
                self.show_toast(format!("Could not restore the last session: {error:#}"));
                return false;
            }
        };
        let mut opened = Vec::new();
        for saved in &session.tabs {
            // A corrupted or hand-edited file must not exhaust the stack.
            if saved.layout.depth() > 32 {
                continue;
            }
            let directory = saved.layout.first_directory();
            let (tab_id, first) = match self.create_tab_with(directory, None) {
                Ok(created) => created,
                Err(error) => {
                    eprintln!("Could not restore a tab: {error:#}");
                    continue;
                }
            };
            if let Some(tab) = self.tabs.get_mut(tab_id) {
                tab.custom_title = saved.title.clone();
            }
            let mut leaves = Vec::new();
            self.build_saved(&saved.layout, first, &mut leaves);
            if let Some(focused) = leaves.get(saved.focused).or(leaves.first()) {
                self.activate_pane(tab_id, *focused);
            }
            opened.push(tab_id);
        }
        if let Some(active) = opened.get(session.active_tab).or(opened.first()) {
            self.activate_tab(*active);
        }
        self.update_titles();
        if !opened.is_empty() {
            let panes = self.sessions_count();
            self.show_toast(format!(
                "Restored {} tab{} ({panes} pane{}).",
                opened.len(),
                if opened.len() == 1 { "" } else { "s" },
                if panes == 1 { "" } else { "s" }
            ));
        }
        !opened.is_empty()
    }

    fn sessions_count(&self) -> usize {
        self.tabs.iter().map(|tab| tab.panes.session_count()).sum()
    }

    /// Recreates the splits of `node` inside the pane `leaf`.
    fn build_saved(&mut self, node: &SavedNode, leaf: SessionId, leaves: &mut Vec<SessionId>) {
        match node {
            SavedNode::Pane { .. } => leaves.push(leaf),
            SavedNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let direction = if axis == "horizontal" {
                    Direction::Down
                } else {
                    Direction::Right
                };
                let ratio = if ratio.is_finite() {
                    ratio.clamp(0.05, 0.95)
                } else {
                    0.5
                };
                match self.split_pane(leaf, direction, 1.0 - ratio, second.first_directory(), None)
                {
                    Ok(created) => {
                        self.build_saved(first, leaf, leaves);
                        self.build_saved(second, created, leaves);
                    }
                    Err(error) => {
                        // The window is too small for this split.
                        eprintln!("Could not restore a split: {error:#}");
                        self.build_saved(first, leaf, leaves);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_survive_a_round_trip_through_toml() {
        let session = SavedSession {
            version: VERSION,
            active_tab: 1,
            tabs: vec![
                SavedTab {
                    title: Some("build".to_owned()),
                    focused: 1,
                    layout: SavedNode::Split {
                        axis: "vertical".to_owned(),
                        ratio: 0.6,
                        first: Box::new(SavedNode::Pane {
                            directory: Some(PathBuf::from("/tmp")),
                        }),
                        second: Box::new(SavedNode::Split {
                            axis: "horizontal".to_owned(),
                            ratio: 0.5,
                            first: Box::new(SavedNode::Pane { directory: None }),
                            second: Box::new(SavedNode::Pane {
                                directory: Some(PathBuf::from("/usr")),
                            }),
                        }),
                    },
                },
                SavedTab {
                    title: None,
                    focused: 0,
                    layout: SavedNode::Pane { directory: None },
                },
            ],
        };
        let text = toml::to_string(&session).unwrap();
        let back: SavedSession = toml::from_str(&text).unwrap();
        assert_eq!(back, session);
        assert_eq!(
            back.tabs[0].layout.first_directory(),
            Some(PathBuf::from("/tmp"))
        );
        assert_eq!(back.tabs[0].layout.depth(), 2);
    }

    #[test]
    fn saving_is_atomic_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let directory =
            std::env::temp_dir().join(format!("rocky-session-test-{}", std::process::id()));
        let path = directory.join("state").join("session.toml");
        save(&path, "version = 1\nactive_tab = 0\ntabs = []\n").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(load(&path).unwrap().tabs.len(), 0);
        std::fs::write(&path, "version = 7\nactive_tab = 0\ntabs = []\n").unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
