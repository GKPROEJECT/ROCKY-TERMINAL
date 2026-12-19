//! The Rocky application: window, tabs, panes and their terminal sessions.

mod actions;
mod control;
mod events;
mod input;
pub mod links;
mod menu;
pub mod render;
mod restore;
mod search;
mod shell;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::term::{Config as TermConfig, Osc52, TermMode};
use anyhow::{Result, anyhow};
use softbuffer::{Context, Surface};
use winit::{event_loop::EventLoopProxy, keyboard::ModifiersState, window::Window};

use crate::{
    config::RockyConfig,
    input::bindings::KeyCombo,
    renderer::{background::BackgroundRenderer, cursor::CursorBlink, text::TextRenderer},
    terminal::{
        panes::{Direction, DividerHandle, MinimumPaneSize, PaneRect, SplitAxis, grid_dimensions},
        pty::{RockyEvent, SpawnOptions, TerminalBackend},
        session::{SessionId, SessionRegistry},
        tabs::{TabId, TabRegistry, TerminalTab},
    },
};

pub use actions::{Action, spawn_detached};
use search::SearchState;

const TAB_BAR_HEIGHT: u32 = 28;
const TAB_ADD_WIDTH: u32 = 32;
const MIN_FONT_SIZE: f32 = 6.0;
const MAX_FONT_SIZE: f32 = 72.0;

/// One terminal pane: a PTY session plus its presentation state.
pub struct Pane {
    pub terminal: TerminalBackend,
    /// Exit status text once the child process has exited.
    pub exited: Option<String>,
    pub rect: PaneRect,
    pub bell_until: Option<Instant>,
    /// Command the shell reported as running (shell integration).
    pub command: Option<shell::RunningCommand>,
    /// Exit status of the last command the shell reported.
    pub last_exit: Option<i32>,
    /// When the pane's program last showed a notification.
    pub last_notification: Option<Instant>,
}

/// Something that needs the user's confirmation before it happens.
#[derive(Clone, Debug)]
pub enum PendingClose {
    Pane(SessionId),
    Tab(TabId),
    /// Every tab except this one.
    OtherTabs(TabId),
    Window,
}

pub enum Overlay {
    None,
    Search(SearchState),
    Confirm {
        message: String,
        action: PendingClose,
    },
    Preferences(Box<crate::ui::preferences::Preferences>),
    /// Command palette or context menu.
    Menu(menu::MenuState),
    /// Editing a tab's name.
    /// `fresh`: the current name is still selected and typing replaces it.
    Rename {
        tab: TabId,
        text: String,
        fresh: bool,
    },
}

#[derive(Default)]
pub struct MouseState {
    pub position: (f64, f64),
    pub dragging_divider: Option<DividerHandle>,
    pub selecting: bool,
    /// Button held while an application receives mouse reports.
    pub app_button: Option<crate::input::mouse::MouseButtonCode>,
    pub last_report_cell: Option<(usize, usize)>,
    pub last_click: Option<(Instant, (usize, usize))>,
    pub click_count: u8,
    pub scroll_remainder: f64,
    pub hovered_link: Option<links::HoveredLink>,
    /// Last left click on a tab, to recognise a double click.
    pub last_tab_click: Option<(Instant, TabId)>,
    /// The left button is held (slider drags in the preferences).
    pub left_pressed: bool,
}

pub struct App {
    window: Option<Arc<Window>>,
    _context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
    tabs: TabRegistry,
    sessions: SessionRegistry<Pane>,
    renderer: Option<TextRenderer>,
    background_renderer: BackgroundRenderer,
    proxy: EventLoopProxy<RockyEvent>,
    modifiers: ModifiersState,
    config: RockyConfig,
    config_path: Option<PathBuf>,
    config_fingerprint: Option<u64>,
    next_config_check: Instant,
    cursor_blink: CursorBlink,
    focused: bool,
    font_size_delta: f32,
    mouse: MouseState,
    overlay: Overlay,
    bindings: Vec<(Action, Vec<KeyCombo>)>,
    redraw_requested: bool,
    last_frame: Instant,
    exit_requested: bool,
    ime_preedit: Option<Preedit>,
    fullscreen: bool,
    remote: Option<crate::remote::RemoteServer>,
    /// Damage tracking: the persistent back buffer and what it shows.
    render_state: render::RenderState,
    /// Status message at the bottom of the window.
    toast: Option<shell::Toast>,
    /// Next periodic session save, and the text last written.
    next_session_save: Instant,
    saved_session: Option<String>,
    /// The configuration as saved, while the preferences preview a theme
    /// or background; shown again if they close without saving.
    look_before_preview: Option<RockyConfig>,
    /// The background-image file chooser is open.
    choosing_image: bool,
}

impl App {
    pub fn new(proxy: EventLoopProxy<RockyEvent>, config: RockyConfig) -> Self {
        // A missing or broken image is reported on screen and the theme's
        // colour is used; the setting itself is kept so it works again once
        // the file is back.
        let mut background_error = None;
        let background_renderer = match BackgroundRenderer::new(&config.background) {
            Ok(renderer) => renderer,
            Err(error) => {
                background_error = Some(format!("Background image not shown: {error:#}"));
                BackgroundRenderer::empty()
            }
        };
        let config_path = crate::config::config_path();
        let config_fingerprint = config_path
            .as_deref()
            .and_then(crate::config::file_fingerprint);
        let bindings = actions::compile_bindings(&config.keybindings);
        let remote = match crate::remote::RemoteServer::start(proxy.clone()) {
            Ok(server) => Some(server),
            Err(error) => {
                eprintln!("Remote control unavailable: {error:#}");
                None
            }
        };
        let mut app = Self {
            window: None,
            _context: None,
            surface: None,
            tabs: TabRegistry::default(),
            sessions: SessionRegistry::default(),
            renderer: None,
            background_renderer,
            proxy,
            modifiers: ModifiersState::empty(),
            config,
            config_path,
            config_fingerprint,
            next_config_check: Instant::now() + Duration::from_secs(1),
            cursor_blink: CursorBlink::default(),
            focused: true,
            font_size_delta: 0.0,
            mouse: MouseState::default(),
            overlay: Overlay::None,
            bindings,
            redraw_requested: true,
            last_frame: Instant::now(),
            exit_requested: false,
            ime_preedit: None,
            fullscreen: false,
            remote,
            render_state: render::RenderState::default(),
            toast: None,
            next_session_save: Instant::now() + restore::SAVE_INTERVAL,
            saved_session: None,
            look_before_preview: None,
            choosing_image: false,
        };
        if let Some(message) = background_error {
            app.show_toast(message);
        }
        app
    }

    // ----- layout -----------------------------------------------------------

    fn window_size(&self) -> (u32, u32) {
        self.window
            .as_ref()
            .map(|window| {
                let size = window.inner_size();
                (size.width, size.height)
            })
            .unwrap_or((0, 0))
    }

    fn tab_bar_visible(&self) -> bool {
        self.config.behavior.always_show_tabs || self.tabs.len() > 1
    }

    fn tab_bar_height(&self) -> u32 {
        if self.tab_bar_visible() {
            let scale = self.scale_factor();
            (f64::from(TAB_BAR_HEIGHT) * scale).round() as u32
        } else {
            0
        }
    }

    fn scale_factor(&self) -> f64 {
        self.window
            .as_ref()
            .map_or(1.0, |window| window.scale_factor())
            .clamp(0.5, 4.0)
    }

    /// Area available to the panes of the active tab.
    fn content_rect(&self) -> PaneRect {
        let (width, height) = self.window_size();
        let top = self.tab_bar_height();
        let padding = (f64::from(self.config.behavior.padding) * self.scale_factor()) as u32;
        PaneRect {
            x: padding.min(width / 4),
            y: top + padding.min(height / 4),
            width: width.saturating_sub(padding.min(width / 4) * 2),
            height: height
                .saturating_sub(top)
                .saturating_sub(padding.min(height / 4) * 2),
        }
    }

    fn cell_size(&self) -> (u32, u32) {
        self.renderer
            .as_ref()
            .map(TextRenderer::cell_size)
            .unwrap_or((8, 16))
    }

    fn minimum_pane_size(&self) -> MinimumPaneSize {
        let (cell_width, cell_height) = self.cell_size();
        MinimumPaneSize {
            width: cell_width.saturating_mul(4),
            height: cell_height.saturating_mul(2),
        }
    }

    /// Geometries of the visible panes of the active tab (only the zoomed
    /// pane when one is zoomed).
    fn visible_panes(&self) -> Vec<crate::terminal::panes::PaneGeometry> {
        let Some(tab) = self.tabs.active() else {
            return Vec::new();
        };
        let bounds = self.content_rect();
        if let Some(zoomed) = tab.zoomed {
            return vec![crate::terminal::panes::PaneGeometry {
                session_id: zoomed,
                rect: bounds,
            }];
        }
        tab.panes.geometries(bounds)
    }

    /// Applies the current layout to every pane of the active tab.
    fn layout(&mut self) {
        let cell = self.cell_size();
        for pane in self.visible_panes() {
            if let Some(session) = self.sessions.get_mut(pane.session_id) {
                let (columns, lines) = grid_dimensions(pane.rect, cell);
                match session.payload.terminal.resize(columns, lines, cell) {
                    Ok(()) => session.payload.rect = pane.rect,
                    Err(error) => eprintln!("Terminal resize failed: {error:#}"),
                }
            }
        }
        self.request_redraw();
    }

    pub fn request_redraw(&mut self) {
        self.redraw_requested = true;
    }

    // ----- sessions ---------------------------------------------------------

    fn active_pane(&self) -> Option<&Pane> {
        self.sessions.active().map(|session| &session.payload)
    }

    fn active_terminal(&self) -> Option<&TerminalBackend> {
        self.active_pane().map(|pane| &pane.terminal)
    }

    fn terminal_for(&self, id: SessionId) -> Option<&TerminalBackend> {
        self.sessions
            .get(id)
            .map(|session| &session.payload.terminal)
    }

    fn tab_of(&self, id: SessionId) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|tab| tab.panes.session_ids().contains(&id))
            .map(|tab| tab.id)
    }

    fn session_visible(&self, id: SessionId) -> bool {
        self.visible_panes()
            .iter()
            .any(|pane| pane.session_id == id)
    }

    fn effective_font_size(&self) -> f32 {
        (self.config.font_size + self.font_size_delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }

    fn term_options(&self) -> TermConfig {
        TermConfig {
            scrolling_history: self.config.scrollback_lines,
            default_cursor_style: self.config.terminal_cursor_style(),
            kitty_keyboard: self.config.behavior.kitty_keyboard,
            semantic_escape_chars: self.config.behavior.word_separators.clone(),
            osc52: if self.config.behavior.osc52_read {
                Osc52::CopyPaste
            } else {
                Osc52::OnlyCopy
            },
            ..TermConfig::default()
        }
    }

    fn spawn_options(&self, working_directory: Option<PathBuf>) -> SpawnOptions {
        let shell = self.config.shell.as_ref().and_then(|shell| {
            if crate::config::is_executable(std::path::Path::new(shell)) {
                Some(shell.clone())
            } else {
                eprintln!("Configured shell {shell:?} is not executable; using the login shell.");
                None
            }
        });
        let configured_directory = self.config.working_directory.as_ref().and_then(|dir| {
            let path = crate::config::expand_home(dir);
            if path.is_dir() {
                Some(path)
            } else {
                eprintln!("Configured working directory {dir:?} is unavailable; using $HOME.");
                None
            }
        });
        SpawnOptions {
            shell,
            shell_args: self.config.shell_args.clone(),
            working_directory: working_directory
                .filter(|path| path.is_dir())
                .or(configured_directory),
            term: self.config.behavior.term.clone(),
            env: self
                .config
                .behavior
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            scrollback_lines: self.config.scrollback_lines,
            cursor_style: self.config.terminal_cursor_style(),
            kitty_keyboard: self.config.behavior.kitty_keyboard,
        }
        .with_env(self.remote.as_ref().map(|remote| {
            (
                "ROCKY_SOCKET".to_owned(),
                remote.path().display().to_string(),
            )
        }))
    }

    fn inherited_directory(&self) -> Option<PathBuf> {
        if !self.config.behavior.inherit_working_directory {
            return None;
        }
        self.active_terminal()
            .and_then(TerminalBackend::current_directory)
    }

    fn create_pane(
        &self,
        id: SessionId,
        rect: PaneRect,
        directory: Option<PathBuf>,
        command: Option<&[String]>,
    ) -> Result<Pane> {
        let (cell_width, cell_height) = self.cell_size();
        let (columns, lines) = grid_dimensions(rect, (cell_width, cell_height));
        let mut options = self.spawn_options(directory);
        if let Some((program, arguments)) = command.and_then(|command| command.split_first()) {
            options.shell = Some(program.clone());
            options.shell_args = arguments.to_vec();
        }
        if self.config.behavior.shell_integration
            && let Some(program) = options
                .shell
                .clone()
                .or_else(|| std::env::var("SHELL").ok())
        {
            let configured = &self.config.behavior.env;
            let lookup = |name: &str| {
                configured
                    .get(name)
                    .cloned()
                    .or_else(|| std::env::var(name).ok())
            };
            let variables = crate::terminal::shell_integration::inject(&program, &lookup);
            options.env.extend(variables);
        }
        let terminal = TerminalBackend::new(
            id,
            columns,
            lines,
            cell_width.min(u32::from(u16::MAX)) as u16,
            cell_height.min(u32::from(u16::MAX)) as u16,
            &options,
            self.proxy.clone(),
        )?;
        terminal.terminal.lock().set_options(self.term_options());
        Ok(Pane {
            terminal,
            exited: None,
            rect,
            bell_until: None,
            command: None,
            last_exit: None,
            last_notification: None,
        })
    }

    pub fn create_tab(&mut self) -> Result<TabId> {
        self.create_tab_with(self.inherited_directory(), None)
            .map(|(tab, _)| tab)
    }

    pub fn create_tab_with(
        &mut self,
        directory: Option<PathBuf>,
        command: Option<&[String]>,
    ) -> Result<(TabId, SessionId)> {
        let id = SessionId::allocate();
        let rect = self.content_rect();
        let pane = self.create_pane(id, rect, directory, command)?;
        let title = self.config.window_title.clone();
        if !self.sessions.insert(id, title.clone(), pane) {
            return Err(anyhow!("generated a duplicate session id"));
        }
        let tab_id = TabId::allocate();
        if !self.tabs.insert(TerminalTab::new(tab_id, title, id)) {
            drop(self.sessions.remove(id));
            return Err(anyhow!("generated a duplicate tab id"));
        }
        // Insert the new tab right after the current one.
        if let (Some(active), Some(new_position)) =
            (self.tabs.active_id(), self.tabs.position(tab_id))
            && let Some(active_position) = self.tabs.position(active)
        {
            let offset = active_position as isize + 1 - new_position as isize;
            if offset != 0 {
                self.tabs.move_tab(tab_id, offset);
            }
        }
        self.activate_tab(tab_id);
        self.layout();
        Ok((tab_id, id))
    }

    pub fn split(&mut self, axis: SplitAxis) -> Result<()> {
        let target = self
            .sessions
            .active_id()
            .ok_or_else(|| anyhow!("no active pane"))?;
        let direction = match axis {
            SplitAxis::Horizontal => Direction::Down,
            SplitAxis::Vertical => Direction::Right,
        };
        let directory = self.inherited_directory();
        self.split_pane(target, direction, 0.5, directory, None)
            .map(|_| ())
    }

    /// Splits `target` (in whichever tab holds it) and starts `command`, or
    /// the configured shell, in the new pane, which receives the focus.
    pub fn split_pane(
        &mut self,
        target: SessionId,
        direction: Direction,
        fraction: f32,
        directory: Option<PathBuf>,
        command: Option<&[String]>,
    ) -> Result<SessionId> {
        let tab_id = self
            .tab_of(target)
            .ok_or_else(|| anyhow!("pane {} does not exist", target.get()))?;
        let bounds = self.content_rect();
        let minimum = self.minimum_pane_size();
        let (axis, before) = match direction {
            Direction::Left => (SplitAxis::Vertical, true),
            Direction::Right => (SplitAxis::Vertical, false),
            Direction::Up => (SplitAxis::Horizontal, true),
            Direction::Down => (SplitAxis::Horizontal, false),
        };
        let id = SessionId::allocate();
        let tab = self
            .tabs
            .get_mut(tab_id)
            .ok_or_else(|| anyhow!("missing tab"))?;
        tab.zoomed = None;
        if !tab
            .panes
            .split(target, id, axis, before, fraction, bounds, minimum)
        {
            return Err(anyhow!("the pane is too small to split in that direction"));
        }
        let rect = tab
            .panes
            .geometries(bounds)
            .into_iter()
            .find(|pane| pane.session_id == id)
            .map(|pane| pane.rect)
            .ok_or_else(|| anyhow!("new pane geometry was not created"))?;
        let pane = match self.create_pane(id, rect, directory, command) {
            Ok(pane) => pane,
            Err(error) => {
                if let Some(tab) = self.tabs.get_mut(tab_id) {
                    let _ = tab.panes.close(id);
                }
                return Err(error);
            }
        };
        let title = self.config.window_title.clone();
        if !self.sessions.insert(id, title, pane) {
            if let Some(tab) = self.tabs.get_mut(tab_id) {
                let _ = tab.panes.close(id);
            }
            return Err(anyhow!("generated a duplicate session id"));
        }
        self.activate_pane(tab_id, id);
        self.layout();
        Ok(id)
    }

    fn send_focus_event(&self, id: Option<SessionId>, focused: bool) {
        if let Some(terminal) = id.and_then(|id| self.terminal_for(id))
            && terminal.modes().contains(TermMode::FOCUS_IN_OUT)
        {
            let sequence: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
            if let Err(error) = terminal.write(sequence) {
                eprintln!("Focus event write failed: {error:#}");
            }
        }
    }

    pub fn activate_tab(&mut self, tab_id: TabId) -> bool {
        let Some(pane) = self.tabs.get(tab_id).map(|tab| tab.panes.focused()) else {
            return false;
        };
        self.activate_pane(tab_id, pane)
    }

    pub fn activate_pane(&mut self, tab_id: TabId, id: SessionId) -> bool {
        if self.sessions.get(id).is_none() {
            return false;
        }
        let tab_changed = self.tabs.active_id() != Some(tab_id);
        let previous = self.sessions.active_id();
        if previous == Some(id) && !tab_changed {
            return true;
        }
        if !self.tabs.select(tab_id)
            || !self
                .tabs
                .get_mut(tab_id)
                .is_some_and(|tab| tab.panes.focus(id))
            || !self.sessions.select(id)
        {
            return false;
        }
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            if tab.zoomed.is_some_and(|zoomed| zoomed != id) {
                tab.zoomed = None;
            }
            tab.attention = false;
        }
        if self.focused {
            self.send_focus_event(previous, false);
            self.send_focus_event(Some(id), true);
        }
        self.mouse.selecting = false;
        self.mouse.app_button = None;
        self.mouse.hovered_link = None;
        if matches!(self.overlay, Overlay::Search(_)) {
            self.overlay = Overlay::None;
        }
        self.update_titles();
        if tab_changed {
            self.layout();
        }
        self.reset_cursor_blink();
        self.request_redraw();
        true
    }

    /// Title of a pane: the program's own (OSC 0/2) or, while it has not
    /// set one, the foreground program and the working directory
    /// (`~/src`, `nvim — ~/src`).
    fn pane_title(&self, session: &crate::terminal::session::Session<Pane>) -> String {
        if session.title != self.config.window_title || session.payload.exited.is_some() {
            return session.title.clone();
        }
        let terminal = &session.payload.terminal;
        let Some(directory) = terminal.current_directory() else {
            return session.title.clone();
        };
        let directory = short_directory(&directory);
        match terminal.foreground_process_name() {
            Some(program) => format!("{program} — {directory}"),
            None => directory,
        }
    }

    /// Recomputes the automatic titles (called about once a second: the
    /// directory and the foreground program change without any event).
    pub(super) fn refresh_automatic_titles(&mut self) {
        let changed = self.tabs.iter().any(|tab| {
            tab.custom_title.is_none()
                && self
                    .sessions
                    .get(tab.panes.focused())
                    .is_some_and(|session| {
                        session.title == self.config.window_title
                            && self.pane_title(session) != tab.title
                    })
        });
        if changed {
            self.update_titles();
        }
    }

    /// Keeps tab titles and the window title in sync with focused panes.
    fn update_titles(&mut self) {
        let titles = self
            .tabs
            .iter()
            .map(|tab| {
                let focused = tab.panes.focused();
                let title = self
                    .sessions
                    .get(focused)
                    .map(|session| {
                        let mut title = self.pane_title(session);
                        if let Some(status) = &session.payload.exited {
                            title = format!("{title} ({status})");
                        }
                        title
                    })
                    .unwrap_or_default();
                (tab.id, tab.custom_title.clone().unwrap_or(title))
            })
            .collect::<Vec<_>>();
        for (id, title) in titles {
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.title = title;
            }
        }
        if let (Some(window), Some(tab)) = (&self.window, self.tabs.active()) {
            window.set_title(&tab.title);
        }
        self.request_redraw();
    }

    /// Closes a pane, its tab if it was the last pane, and the window if it
    /// was the last tab. The PTY child receives SIGHUP when the pane drops.
    pub fn close_session(&mut self, id: SessionId) {
        let Some(tab_id) = self.tab_of(id) else {
            drop(self.sessions.remove(id));
            return;
        };
        let pane_count = self
            .tabs
            .get(tab_id)
            .map_or(0, |tab| tab.panes.session_count());
        if pane_count <= 1 {
            self.close_tab(tab_id);
            return;
        }
        let was_active = self.sessions.active_id() == Some(id);
        let next = self.tabs.get_mut(tab_id).and_then(|tab| {
            if tab.zoomed == Some(id) {
                tab.zoomed = None;
            }
            tab.panes.close(id)
        });
        drop(self.sessions.remove(id));
        if let Some(next) = next
            && (was_active || self.tabs.active_id() == Some(tab_id))
        {
            self.activate_pane(tab_id, next);
        }
        self.layout();
        self.update_titles();
    }

    pub fn close_tab(&mut self, tab_id: TabId) {
        let ids = self
            .tabs
            .get(tab_id)
            .map(|tab| tab.panes.session_ids())
            .unwrap_or_default();
        let was_active = self.tabs.active_id() == Some(tab_id);
        let _ = self.tabs.remove(tab_id);
        for id in ids {
            drop(self.sessions.remove(id));
        }
        if self.tabs.is_empty() {
            self.exit_requested = true;
            return;
        }
        if was_active && let Some(next) = self.tabs.active_id() {
            self.activate_tab(next);
        }
        self.layout();
        self.update_titles();
    }

    /// Name of a program other than the shell running in the session.
    fn running_program(&self, id: SessionId) -> Option<String> {
        let pane = &self.sessions.get(id)?.payload;
        if pane.exited.is_some() {
            return None;
        }
        pane.terminal.foreground_process_name()
    }

    fn running_programs(&self, ids: &[SessionId]) -> Vec<String> {
        ids.iter()
            .filter_map(|id| self.running_program(*id))
            .collect()
    }

    /// Closes after confirmation if a program is still running.
    pub fn request_close(&mut self, target: PendingClose) {
        let ids = match &target {
            PendingClose::Pane(id) => vec![*id],
            PendingClose::Tab(tab) => self
                .tabs
                .get(*tab)
                .map(|tab| tab.panes.session_ids())
                .unwrap_or_default(),
            PendingClose::OtherTabs(keep) => self
                .tabs
                .iter()
                .filter(|tab| tab.id != *keep)
                .flat_map(|tab| tab.panes.session_ids())
                .collect(),
            PendingClose::Window => self
                .tabs
                .iter()
                .flat_map(|tab| tab.panes.session_ids())
                .collect(),
        };
        let running = if self.config.behavior.confirm_close_running {
            self.running_programs(&ids)
        } else {
            Vec::new()
        };
        if running.is_empty() {
            self.perform_close(target);
        } else {
            let what = match target {
                PendingClose::Pane(_) => "this pane",
                PendingClose::Tab(_) => "this tab",
                PendingClose::OtherTabs(_) => "the other tabs",
                PendingClose::Window => "Rocky",
            };
            let mut programs = running;
            programs.sort();
            programs.dedup();
            self.overlay = Overlay::Confirm {
                message: format!(
                    "{} still running. Close {what}?  [Enter] close   [Esc] cancel",
                    programs.join(", ") + if programs.len() == 1 { " is" } else { " are" }
                ),
                action: target,
            };
            self.request_redraw();
        }
    }

    pub fn perform_close(&mut self, target: PendingClose) {
        match target {
            PendingClose::Pane(id) => self.close_session(id),
            PendingClose::Tab(id) => self.close_tab(id),
            PendingClose::OtherTabs(keep) => {
                let others = self
                    .tabs
                    .iter()
                    .map(|tab| tab.id)
                    .filter(|id| *id != keep)
                    .collect::<Vec<_>>();
                for id in others {
                    self.close_tab(id);
                }
                self.activate_tab(keep);
            }
            PendingClose::Window => self.exit_requested = true,
        }
    }

    fn reset_cursor_blink(&mut self) {
        self.cursor_blink.reset(
            Instant::now(),
            Duration::from_millis(self.config.cursor.interval_ms),
        );
    }

    fn cursor_should_blink(&self) -> bool {
        self.focused
            && self.config.cursor.blink
            && self
                .active_terminal()
                .is_some_and(TerminalBackend::cursor_blinking)
    }

    fn load_text_renderer(&self) -> Result<TextRenderer> {
        let scale = self.scale_factor();
        let size = self.effective_font_size() * scale as f32;
        let proxy = self.proxy.clone();
        let notify: crate::renderer::text::Notify = Arc::new(move || {
            let _ = proxy.send_event(RockyEvent::Redraw);
        });
        load_text_renderer(&self.config, size, scale, Some(notify))
    }
}

/// A directory for a title: `~` for the home directory and at most the
/// last three components (`…/b/c/d`).
fn short_directory(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let (prefix, rest) = match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => ("~", rest.to_path_buf()),
        None => ("", path.to_path_buf()),
    };
    let parts = rest
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return if prefix.is_empty() {
            "/".to_owned()
        } else {
            "~".to_owned()
        };
    }
    let shown = parts.len().min(3);
    let tail = parts[parts.len() - shown..].join("/");
    match (prefix, parts.len() > shown) {
        (_, true) => format!("…/{tail}"),
        ("~", false) => format!("~/{tail}"),
        _ => format!("/{tail}"),
    }
}

#[cfg(test)]
mod title_tests {
    #[test]
    fn directories_are_shortened_for_titles() {
        use std::path::Path;
        assert_eq!(super::short_directory(Path::new("/")), "/");
        assert_eq!(super::short_directory(Path::new("/etc")), "/etc");
        assert_eq!(
            super::short_directory(Path::new("/usr/share/fonts/TTF")),
            "…/share/fonts/TTF"
        );
        if let Some(home) = std::env::var_os("HOME") {
            let home = std::path::PathBuf::from(home);
            assert_eq!(super::short_directory(&home), "~");
            assert_eq!(super::short_directory(&home.join("src")), "~/src");
        }
    }
}

/// Loads the configured font, falling back to common monospace fonts.
pub fn load_text_renderer(
    config: &RockyConfig,
    pixel_size: f32,
    scale: f64,
    notify: Option<crate::renderer::text::Notify>,
) -> Result<TextRenderer> {
    let candidates = [
        config.font.as_str(),
        "monospace",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
    ];
    let mut last_error = None;
    for (index, candidate) in candidates.iter().enumerate() {
        if candidates[..index].contains(candidate) {
            continue;
        }
        match TextRenderer::new(
            candidate,
            pixel_size,
            &config.typography,
            scale,
            notify.clone(),
        ) {
            Ok(renderer) => {
                if index > 0 {
                    eprintln!(
                        "Configured font {:?} is unavailable; using {}.",
                        config.font,
                        renderer.font_path().display()
                    );
                }
                return Ok(renderer);
            }
            Err(error) => {
                if index == 0 {
                    eprintln!("Configured font could not be loaded: {error:#}");
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("no usable font was found")))
}

/// Text an input method is composing, shown at the cursor until committed.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct Preedit {
    pub text: String,
    /// Byte range of the composition cursor or highlighted clause.
    pub cursor: Option<(usize, usize)>,
}
