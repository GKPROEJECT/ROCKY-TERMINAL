//! User actions reachable through keyboard shortcuts.

use alacritty_terminal::{grid::Scroll, term::TermMode};
use winit::window::Fullscreen;

use super::{App, Overlay, PendingClose};
use crate::{
    clipboard::ClipboardKind,
    config::Keybindings,
    input::bindings::{KeyCombo, parse_binding},
    terminal::panes::{Direction, SplitAxis, neighbor},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Copy,
    Paste,
    PasteSelection,
    SelectAll,
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
    MoveTabLeft,
    MoveTabRight,
    SplitHorizontal,
    SplitVertical,
    FocusNextPane,
    FocusPreviousPane,
    FocusPane(Direction),
    ClosePane,
    TogglePaneZoom,
    ScrollPageUp,
    ScrollPageDown,
    ScrollLineUp,
    ScrollLineDown,
    ScrollToTop,
    ScrollToBottom,
    ClearScrollback,
    IncreaseFontSize,
    DecreaseFontSize,
    ResetFontSize,
    Search,
    OpenPreferences,
    NewWindow,
    ToggleFullscreen,
    JumpToPreviousPrompt,
    JumpToNextPrompt,
    CopyLastOutput,
    CommandPalette,
    RenameTab,
}

impl Action {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            "paste_selection" => Self::PasteSelection,
            "select_all" => Self::SelectAll,
            "new_tab" => Self::NewTab,
            "close_tab" => Self::CloseTab,
            "next_tab" => Self::NextTab,
            "previous_tab" => Self::PreviousTab,
            "move_tab_left" => Self::MoveTabLeft,
            "move_tab_right" => Self::MoveTabRight,
            "split_horizontal" => Self::SplitHorizontal,
            "split_vertical" => Self::SplitVertical,
            "focus_next_pane" => Self::FocusNextPane,
            "focus_previous_pane" => Self::FocusPreviousPane,
            "focus_pane_left" => Self::FocusPane(Direction::Left),
            "focus_pane_right" => Self::FocusPane(Direction::Right),
            "focus_pane_up" => Self::FocusPane(Direction::Up),
            "focus_pane_down" => Self::FocusPane(Direction::Down),
            "close_pane" => Self::ClosePane,
            "toggle_pane_zoom" => Self::TogglePaneZoom,
            "scroll_page_up" => Self::ScrollPageUp,
            "scroll_page_down" => Self::ScrollPageDown,
            "scroll_line_up" => Self::ScrollLineUp,
            "scroll_line_down" => Self::ScrollLineDown,
            "scroll_to_top" => Self::ScrollToTop,
            "scroll_to_bottom" => Self::ScrollToBottom,
            "clear_scrollback" => Self::ClearScrollback,
            "increase_font_size" => Self::IncreaseFontSize,
            "decrease_font_size" => Self::DecreaseFontSize,
            "reset_font_size" => Self::ResetFontSize,
            "search" => Self::Search,
            "open_preferences" => Self::OpenPreferences,
            "new_window" => Self::NewWindow,
            "toggle_fullscreen" => Self::ToggleFullscreen,
            "jump_to_previous_prompt" => Self::JumpToPreviousPrompt,
            "jump_to_next_prompt" => Self::JumpToNextPrompt,
            "copy_last_output" => Self::CopyLastOutput,
            "command_palette" => Self::CommandPalette,
            "rename_tab" => Self::RenameTab,
            _ => return None,
        })
    }

    /// Scroll actions are handed to full-screen applications instead, which
    /// manage their own scrolling.
    fn is_scrollback(self) -> bool {
        matches!(
            self,
            Self::ScrollPageUp
                | Self::ScrollPageDown
                | Self::ScrollLineUp
                | Self::ScrollLineDown
                | Self::ScrollToTop
                | Self::ScrollToBottom
                | Self::JumpToPreviousPrompt
                | Self::JumpToNextPrompt
        )
    }
}

pub fn compile_bindings(keybindings: &Keybindings) -> Vec<(Action, Vec<KeyCombo>)> {
    keybindings
        .entries()
        .into_iter()
        .filter_map(|(name, binding)| {
            let action = Action::from_name(name)?;
            Some((action, parse_binding(binding).unwrap_or_default()))
        })
        .collect()
}

impl App {
    /// Returns the action bound to a key press, if any applies right now.
    pub(super) fn action_for(
        &self,
        key: &winit::keyboard::Key,
        unmodified: &winit::keyboard::Key,
    ) -> Option<Action> {
        let mods = crate::input::keyboard::Mods::from_winit(self.modifiers);
        let alt_screen = self
            .active_terminal()
            .is_some_and(|terminal| terminal.modes().contains(TermMode::ALT_SCREEN));
        self.bindings
            .iter()
            .find(|(action, combos)| {
                !(alt_screen && action.is_scrollback())
                    && combos
                        .iter()
                        .any(|combo| combo.matches(key, unmodified, mods))
            })
            .map(|(action, _)| *action)
    }

    pub(super) fn perform(&mut self, action: Action) {
        match action {
            Action::Copy => self.copy_selection(ClipboardKind::Clipboard),
            Action::Paste => self.paste(ClipboardKind::Clipboard),
            Action::PasteSelection => self.paste(ClipboardKind::Primary),
            Action::SelectAll => self.select_all(),
            Action::NewTab => {
                if let Err(error) = self.create_tab() {
                    eprintln!("Could not create a tab: {error:#}");
                }
            }
            Action::CloseTab => {
                if let Some(tab) = self.tabs.active_id() {
                    self.request_close(PendingClose::Tab(tab));
                }
            }
            Action::NextTab | Action::PreviousTab => {
                let ids = self.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
                if ids.len() > 1
                    && let Some(current) =
                        self.tabs.active_id().and_then(|id| self.tabs.position(id))
                {
                    let next = if action == Action::NextTab {
                        (current + 1) % ids.len()
                    } else {
                        (current + ids.len() - 1) % ids.len()
                    };
                    self.activate_tab(ids[next]);
                }
            }
            Action::MoveTabLeft | Action::MoveTabRight => {
                if let Some(id) = self.tabs.active_id() {
                    let offset = if action == Action::MoveTabLeft { -1 } else { 1 };
                    self.tabs.move_tab(id, offset);
                    self.request_redraw();
                }
            }
            Action::SplitHorizontal | Action::SplitVertical => {
                let axis = if action == Action::SplitHorizontal {
                    SplitAxis::Horizontal
                } else {
                    SplitAxis::Vertical
                };
                if let Err(error) = self.split(axis) {
                    eprintln!("Could not split the pane: {error:#}");
                }
            }
            Action::FocusNextPane | Action::FocusPreviousPane => {
                if let Some(tab_id) = self.tabs.active_id()
                    && let Some(tab) = self.tabs.get_mut(tab_id)
                {
                    tab.panes.focus_next(action == Action::FocusPreviousPane);
                    let focused = tab.panes.focused();
                    self.activate_pane(tab_id, focused);
                }
            }
            Action::FocusPane(direction) => {
                if let (Some(tab_id), Some(current)) =
                    (self.tabs.active_id(), self.sessions.active_id())
                {
                    let bounds = self.content_rect();
                    let target = self.tabs.get(tab_id).and_then(|tab| {
                        neighbor(&tab.panes.geometries(bounds), current, direction)
                    });
                    if let Some(target) = target {
                        self.activate_pane(tab_id, target);
                    }
                }
            }
            Action::ClosePane => {
                if let Some(id) = self.sessions.active_id() {
                    self.request_close(PendingClose::Pane(id));
                }
            }
            Action::TogglePaneZoom => {
                if let (Some(tab_id), Some(current)) =
                    (self.tabs.active_id(), self.sessions.active_id())
                    && let Some(tab) = self.tabs.get_mut(tab_id)
                    && tab.panes.session_count() > 1
                {
                    tab.zoomed = match tab.zoomed {
                        Some(_) => None,
                        None => Some(current),
                    };
                    self.layout();
                }
            }
            Action::ScrollPageUp => self.scroll(Scroll::PageUp),
            Action::ScrollPageDown => self.scroll(Scroll::PageDown),
            Action::ScrollLineUp => self.scroll(Scroll::Delta(1)),
            Action::ScrollLineDown => self.scroll(Scroll::Delta(-1)),
            Action::ScrollToTop => self.scroll(Scroll::Top),
            Action::ScrollToBottom => self.scroll(Scroll::Bottom),
            Action::ClearScrollback => {
                if let Some(terminal) = self.active_terminal() {
                    let mut term = terminal.terminal.lock();
                    term.grid_mut().clear_history();
                    term.scroll_display(Scroll::Bottom);
                    drop(term);
                    self.request_redraw();
                }
            }
            Action::IncreaseFontSize => self.change_font_size(1.0),
            Action::DecreaseFontSize => self.change_font_size(-1.0),
            Action::ResetFontSize => {
                self.font_size_delta = 0.0;
                self.reload_font();
            }
            Action::Search => self.open_search(),
            Action::OpenPreferences => self.open_preferences(),
            Action::NewWindow => self.spawn_new_window(),
            Action::JumpToPreviousPrompt => self.jump_to_prompt(true),
            Action::JumpToNextPrompt => self.jump_to_prompt(false),
            Action::CopyLastOutput => self.copy_last_output(),
            Action::CommandPalette => self.open_command_palette(),
            Action::RenameTab => {
                if let Some(tab) = self.tabs.active_id() {
                    self.open_rename(tab);
                }
            }
            Action::ToggleFullscreen => {
                if let Some(window) = &self.window {
                    self.fullscreen = !self.fullscreen;
                    window.set_fullscreen(self.fullscreen.then_some(Fullscreen::Borderless(None)));
                }
            }
        }
    }

    fn scroll(&mut self, scroll: Scroll) {
        if let Some(terminal) = self.active_terminal() {
            terminal.scroll(scroll);
            self.request_redraw();
        }
    }

    fn change_font_size(&mut self, delta: f32) {
        let current = self.effective_font_size();
        let target = (current + delta).clamp(super::MIN_FONT_SIZE, super::MAX_FONT_SIZE);
        self.font_size_delta = target - self.config.font_size;
        self.reload_font();
    }

    pub(super) fn reload_font(&mut self) {
        self.render_state.invalidate();
        match self.load_text_renderer() {
            Ok(renderer) => {
                self.renderer = Some(renderer);
                self.layout();
            }
            Err(error) => eprintln!("Could not load the font: {error:#}"),
        }
    }

    pub(super) fn open_preferences(&mut self) {
        let preferences = crate::ui::preferences::Preferences::new(&self.config);
        self.overlay = Overlay::Preferences(Box::new(preferences));
        self.request_redraw();
    }

    pub(super) fn apply_preferences_outcome(&mut self, outcome: crate::ui::preferences::Outcome) {
        if outcome.preview && !outcome.save {
            self.preview_preferences();
        }
        if outcome.pick_image {
            self.choose_background_image();
        }
        if outcome.save {
            let path = self.config_path.clone();
            let result = match (&mut self.overlay, path.as_deref()) {
                (Overlay::Preferences(preferences), Some(path)) => preferences.save(path),
                (_, None) => Err(anyhow::anyhow!("no configuration path is available")),
                _ => Ok(()),
            };
            match result {
                Ok(()) => {
                    if let Some(path) = path {
                        match crate::config::RockyConfig::load_for_reload(&path) {
                            Ok(config) => {
                                self.config_fingerprint = crate::config::file_fingerprint(&path);
                                self.apply_config(config);
                            }
                            Err(error) => self.set_preferences_status(format!(
                                "Saved, but the file did not reload: {error:#}"
                            )),
                        }
                    }
                }
                Err(error) => self.set_preferences_status(format!("Could not save: {error:#}")),
            }
        }
        if outcome.close {
            self.overlay = Overlay::None;
            // Closed without saving: show the saved look again.
            if let Some(saved) = self.look_before_preview.take() {
                self.show_look(&saved);
            }
        }
        if outcome.redraw || outcome.save || outcome.close {
            self.request_redraw();
        }
    }

    /// Shows the theme and background being edited on the terminal, without
    /// saving anything.
    fn preview_preferences(&mut self) {
        let Overlay::Preferences(preferences) = &self.overlay else {
            return;
        };
        let original = self
            .config_path
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        match preferences.preview_config(&original) {
            Ok(preview) => {
                if self.look_before_preview.is_none() {
                    self.look_before_preview = Some(self.config.clone());
                }
                self.show_look(&preview);
            }
            Err(error) => self.set_preferences_status(format!("Cannot preview: {error:#}")),
        }
    }

    /// Takes the theme, colours and background of `source`.
    fn show_look(&mut self, source: &crate::config::RockyConfig) {
        let updated = self.config.with_look_of(source);
        if let Err(error) = self.background_renderer.update(&updated.background) {
            self.set_preferences_status(format!("Background image not shown: {error:#}"));
            let mut kept = updated;
            kept.background.clone_from(&self.config.background);
            self.config = kept;
        } else {
            self.config = updated;
        }
        self.render_state.invalidate();
        self.request_redraw();
    }

    /// Opens the desktop's file chooser on a thread; the answer comes back
    /// as `RockyEvent::ImageChosen`.
    fn choose_background_image(&mut self) {
        if self.choosing_image {
            self.set_preferences_status("The file chooser is already open.".to_owned());
            return;
        }
        self.choosing_image = true;
        let start = match &self.overlay {
            Overlay::Preferences(preferences) => preferences.image_directory(),
            _ => None,
        };
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("rocky-file-chooser".to_owned())
            .spawn(move || {
                let result = crate::desktop::choose_image(start.as_deref());
                let _ = proxy.send_event(crate::terminal::pty::RockyEvent::ImageChosen(result));
            });
        if let Err(error) = spawned {
            self.choosing_image = false;
            self.set_preferences_status(format!("Could not open the file chooser: {error}"));
        }
    }

    fn set_preferences_status(&mut self, status: String) {
        eprintln!("{status}");
        if let Overlay::Preferences(preferences) = &mut self.overlay {
            preferences.set_status(status);
        }
    }

    fn spawn_new_window(&self) {
        let Ok(executable) = std::env::current_exe() else {
            eprintln!("Could not determine Rocky's executable path.");
            return;
        };
        let mut command = std::process::Command::new(executable);
        if let Some(directory) = self
            .active_terminal()
            .and_then(crate::terminal::pty::TerminalBackend::current_directory)
        {
            command.current_dir(directory);
        }
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        spawn_detached(command, "new Rocky window");
    }
}

/// Starts a program and reaps it from a helper thread so no zombie remains.
pub fn spawn_detached(mut command: std::process::Command, what: &'static str) {
    match command.spawn() {
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("rocky-reaper".to_owned())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        Err(error) => eprintln!("Could not start {what}: {error}"),
    }
}
