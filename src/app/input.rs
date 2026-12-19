//! Keyboard, mouse, selection and clipboard handling.

use std::time::{Duration, Instant};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::TermMode,
};
use winit::{
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta},
    keyboard::{Key, NamedKey},
    platform::modifier_supplement::KeyEventExtModifierSupplement,
    window::CursorIcon,
};

use super::{App, Overlay, PendingClose, links};
use crate::{
    clipboard::{self, ClipboardKind},
    input::{
        keyboard::{self, KeyStroke, Mods},
        mouse::{self, MouseAction, MouseButtonCode},
    },
    terminal::{panes::PaneGeometry, pty::RockyEvent, session::SessionId, tabs::TabId},
};

const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(400);

impl App {
    fn mods(&self) -> Mods {
        Mods::from_winit(self.modifiers)
    }

    // ----- keyboard ---------------------------------------------------------

    pub(super) fn handle_key(&mut self, event: &KeyEvent) {
        let pressed = event.state == ElementState::Pressed;
        let unmodified = event.key_without_modifiers();

        if !matches!(self.overlay, Overlay::None) {
            if pressed {
                self.handle_overlay_key(event, &unmodified);
            }
            return;
        }

        if pressed && let Some(action) = self.action_for(&event.logical_key, &unmodified) {
            self.perform(action);
            return;
        }

        // Ctrl+1..9 selects a tab.
        if pressed
            && self.modifiers.control_key()
            && !self.modifiers.shift_key()
            && !self.modifiers.alt_key()
            && let Key::Character(text) = &unmodified
            && let Some(digit) = text.chars().next().and_then(|c| c.to_digit(10))
            && (1..=9).contains(&digit)
        {
            let target = if digit == 9 {
                self.tabs.iter().last().map(|tab| tab.id)
            } else {
                self.tabs.iter().nth(digit as usize - 1).map(|tab| tab.id)
            };
            if let Some(target) = target {
                self.activate_tab(target);
                return;
            }
        }

        let Some(session_id) = self.sessions.active_id() else {
            return;
        };
        if self.active_pane().is_some_and(|pane| pane.exited.is_some()) {
            if pressed && matches!(event.logical_key, Key::Named(NamedKey::Enter)) {
                self.close_session(session_id);
            }
            return;
        }
        if self.ime_preedit.is_some() {
            return;
        }
        let Some(terminal) = self.active_terminal() else {
            return;
        };
        let mode = terminal.modes();
        let stroke = KeyStroke {
            key: &event.logical_key,
            unmodified: &unmodified,
            text: event.text.as_deref(),
            location: event.location,
            state: event.state,
            repeat: event.repeat,
        };
        let Some(bytes) = keyboard::encode(&stroke, self.mods(), mode) else {
            return;
        };
        if pressed {
            // Typing returns to the live screen and clears a selection.
            let mut term = terminal.terminal.lock();
            if term.grid().display_offset() != 0 {
                term.scroll_display(Scroll::Bottom);
            }
            if term.selection.is_some()
                && !matches!(
                    event.logical_key,
                    Key::Named(
                        NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super
                    )
                )
            {
                term.selection = None;
            }
        }
        if let Err(error) = terminal.write(&bytes) {
            eprintln!("Keyboard input error: {error:#}");
        }
        self.reset_cursor_blink();
        self.request_redraw();
    }

    fn handle_overlay_key(&mut self, event: &KeyEvent, unmodified: &Key) {
        let key = &event.logical_key;
        match &mut self.overlay {
            Overlay::None => {}
            Overlay::Confirm { action, .. } => match key {
                Key::Named(NamedKey::Enter) => {
                    let action = action.clone();
                    self.overlay = Overlay::None;
                    self.perform_close(action);
                    self.request_redraw();
                }
                Key::Named(NamedKey::Escape) => {
                    self.overlay = Overlay::None;
                    self.request_redraw();
                }
                Key::Character(text) if text.eq_ignore_ascii_case("y") => {
                    let action = action.clone();
                    self.overlay = Overlay::None;
                    self.perform_close(action);
                }
                Key::Character(text) if text.eq_ignore_ascii_case("n") => {
                    self.overlay = Overlay::None;
                    self.request_redraw();
                }
                _ => {}
            },
            Overlay::Search(state) => match key {
                Key::Named(NamedKey::Escape) => self.close_search(false),
                Key::Named(NamedKey::Enter) => {
                    let direction = if self.modifiers.shift_key() {
                        Direction::Right
                    } else {
                        Direction::Left
                    };
                    self.search_step(direction, false);
                }
                Key::Named(NamedKey::Backspace) => {
                    state.query.pop();
                    self.search_step(Direction::Left, true);
                }
                _ => {
                    if let Some(action) = self.action_for(key, unmodified)
                        && action == super::Action::Paste
                    {
                        // Paste into the search field synchronously is not
                        // possible without blocking; ignore paste here.
                        return;
                    }
                    if !self.modifiers.control_key()
                        && let Some(text) = event.text.as_deref()
                        && !text.chars().any(char::is_control)
                        && let Overlay::Search(state) = &mut self.overlay
                    {
                        state.query.push_str(text);
                        self.search_step(Direction::Left, true);
                    }
                }
            },
            Overlay::Menu(_) => self.handle_menu_key(key, event.text.as_deref()),
            Overlay::Rename { .. } => self.handle_rename_key(key, event.text.as_deref()),
            Overlay::Preferences(_) => {
                let mods = self.mods();
                let outcome = match &mut self.overlay {
                    Overlay::Preferences(preferences) => {
                        preferences.handle_key(key, event.text.as_deref(), mods)
                    }
                    _ => return,
                };
                self.apply_preferences_outcome(outcome);
            }
        }
    }

    pub(super) fn handle_ime_commit(&mut self, text: &str) {
        self.ime_preedit = None;
        if let Overlay::Search(state) = &mut self.overlay {
            state.query.push_str(text);
            self.search_step(Direction::Left, true);
            return;
        }
        match self.overlay {
            Overlay::Menu(_) => return self.menu_text(text),
            Overlay::Rename { .. } => return self.rename_text(text),
            _ => {}
        }
        if !matches!(self.overlay, Overlay::None) {
            return;
        }
        if let Some(terminal) = self.active_terminal()
            && let Err(error) = terminal.write(text.as_bytes())
        {
            eprintln!("IME input error: {error:#}");
        }
    }

    // ----- clipboard --------------------------------------------------------

    pub(super) fn copy_selection(&mut self, kind: ClipboardKind) {
        let Some(text) = self
            .active_terminal()
            .and_then(|terminal| terminal.terminal.lock().selection_to_string())
            .filter(|text| !text.is_empty())
        else {
            return;
        };
        spawn_clipboard_task(move || {
            if let Err(error) = clipboard::set_text(kind, &text) {
                eprintln!("Could not copy the selection: {error:#}");
            }
        });
    }

    pub(super) fn paste(&mut self, kind: ClipboardKind) {
        let Some(session_id) = self.sessions.active_id() else {
            return;
        };
        if self.active_pane().is_some_and(|pane| pane.exited.is_some()) {
            return;
        }
        let proxy = self.proxy.clone();
        spawn_clipboard_task(move || {
            let result = clipboard::get_text(kind).map_err(|error| format!("{error:#}"));
            let _ = proxy.send_event(RockyEvent::ClipboardText { session_id, result });
        });
    }

    /// Writes clipboard text received from a worker into a session.
    pub(super) fn deliver_paste(&mut self, session_id: SessionId, text: &str) {
        let Some(terminal) = self.terminal_for(session_id) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let bracketed = self.config.behavior.bracketed_paste
            && terminal.modes().contains(TermMode::BRACKETED_PASTE);
        let bytes = clipboard::prepare_paste(text, bracketed);
        terminal.scroll(Scroll::Bottom);
        if let Err(error) = terminal.write(&bytes) {
            eprintln!("Paste failed: {error:#}");
        }
        self.request_redraw();
    }

    pub(super) fn select_all(&mut self) {
        if let Some(terminal) = self.active_terminal() {
            let mut term = terminal.terminal.lock();
            let top = Point::new(Line(-(term.grid().history_size() as i32)), Column(0));
            let bottom = Point::new(
                Line(term.screen_lines() as i32 - 1),
                Column(term.columns() - 1),
            );
            let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
            selection.update(bottom, Side::Right);
            term.selection = Some(selection);
            drop(term);
            self.copy_selection(ClipboardKind::Primary);
            self.request_redraw();
        }
    }

    // ----- mouse ------------------------------------------------------------

    fn pane_at(&self, point: (f64, f64)) -> Option<(TabId, PaneGeometry)> {
        let tab = self.tabs.active()?;
        let (x, y) = (point.0.max(0.0) as u32, point.1.max(0.0) as u32);
        self.visible_panes()
            .into_iter()
            .find(|pane| {
                x >= pane.rect.x
                    && y >= pane.rect.y
                    && x < pane.rect.x + pane.rect.width
                    && y < pane.rect.y + pane.rect.height
            })
            .map(|pane| (tab.id, pane))
    }

    /// Viewport cell under the pointer in the active pane, clamped to the grid,
    /// plus the side of the cell the pointer is on.
    fn pointer_cell(&self) -> Option<(usize, usize, Side)> {
        let pane = self.active_pane()?;
        let (cell_width, cell_height) = self.cell_size();
        let x = (self.mouse.position.0 - f64::from(pane.rect.x)).max(0.0);
        let y = (self.mouse.position.1 - f64::from(pane.rect.y)).max(0.0);
        let term = pane.terminal.terminal.lock();
        let column = ((x / f64::from(cell_width)) as usize).min(term.columns() - 1);
        let row = ((y / f64::from(cell_height)) as usize).min(term.screen_lines() - 1);
        let within = x % f64::from(cell_width);
        let mut side = if within < f64::from(cell_width) / 2.0 {
            Side::Left
        } else {
            Side::Right
        };
        // A row drawn in visual order (bidi): map the column back to the
        // logical cell drawn there; in a right-to-left run its left half is
        // the logical end of the cell.
        let mut column = column;
        if self.config.typography.bidi
            && !term.mode().contains(TermMode::ALT_SCREEN)
            && let Some((logical, rtl)) = bidi_logical_column(&term, row, column)
        {
            column = logical;
            if rtl {
                side = match side {
                    Side::Left => Side::Right,
                    Side::Right => Side::Left,
                };
            }
        }
        Some((row, column, side))
    }

    fn pointer_point(&self) -> Option<(Point, Side)> {
        let (row, column, side) = self.pointer_cell()?;
        let offset = self
            .active_terminal()?
            .terminal
            .lock()
            .grid()
            .display_offset();
        Some((
            Point::new(Line(row as i32 - offset as i32), Column(column)),
            side,
        ))
    }

    fn app_mouse_mode(&self) -> Option<TermMode> {
        if !self.config.behavior.mouse_reporting || self.modifiers.shift_key() {
            return None;
        }
        let mode = self.active_terminal()?.modes();
        mode.intersects(TermMode::MOUSE_MODE).then_some(mode)
    }

    fn report_mouse(&mut self, button: MouseButtonCode, action: MouseAction) {
        let Some(mode) = self.app_mouse_mode() else {
            return;
        };
        let Some((row, column, _)) = self.pointer_cell() else {
            return;
        };
        if action == MouseAction::Motion && self.mouse.last_report_cell == Some((row, column)) {
            return;
        }
        self.mouse.last_report_cell = Some((row, column));
        if let Some(bytes) = mouse::encode_report(button, action, self.mods(), mode, column, row)
            && let Some(terminal) = self.active_terminal()
            && let Err(error) = terminal.write(&bytes)
        {
            eprintln!("Mouse report failed: {error:#}");
        }
    }

    pub(super) fn handle_cursor_moved(&mut self, position: (f64, f64)) {
        self.mouse.position = position;
        if let Some(handle) = self.mouse.dragging_divider.clone() {
            let minimum = self.minimum_pane_size();
            let point = (position.0.max(0.0) as u32, position.1.max(0.0) as u32);
            if let Some(tab_id) = self.tabs.active_id()
                && let Some(tab) = self.tabs.get_mut(tab_id)
                && tab.panes.resize_divider(&handle, point, minimum)
            {
                self.layout();
            }
            return;
        }
        match self.overlay {
            Overlay::Preferences(_) => {
                if self.mouse.left_pressed {
                    let window = self.window_size();
                    let cell = self.renderer.as_ref().map_or((8, 16), |r| r.cell_size());
                    let point = (position.0 as i32, position.1 as i32);
                    let outcome = match &mut self.overlay {
                        Overlay::Preferences(preferences) => {
                            preferences.handle_drag(point, window, cell)
                        }
                        _ => return,
                    };
                    self.apply_preferences_outcome(outcome);
                }
                return;
            }
            Overlay::Rename { .. } => return,
            Overlay::Menu(_) => return self.handle_menu_hover(position),
            _ => {}
        }
        if let Some(mode) = self.app_mouse_mode() {
            let held = self.mouse.app_button;
            if mode.contains(TermMode::MOUSE_MOTION)
                || (held.is_some() && mode.contains(TermMode::MOUSE_DRAG))
            {
                self.report_mouse(held.unwrap_or(MouseButtonCode::None), MouseAction::Motion);
            }
            return;
        }
        if self.mouse.selecting {
            self.extend_selection_to_pointer();
            return;
        }
        self.update_hovered_link();
        self.update_pointer_icon();
    }

    fn update_pointer_icon(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let (x, y) = (
            self.mouse.position.0.max(0.0) as u32,
            self.mouse.position.1.max(0.0) as u32,
        );
        let bounds = self.content_rect();
        let on_divider = self
            .tabs
            .active()
            .filter(|tab| tab.zoomed.is_none())
            .and_then(|tab| tab.panes.divider_at((x, y), bounds))
            .map(|handle| handle.axis());
        let icon = if self.mouse.hovered_link.is_some() {
            CursorIcon::Pointer
        } else if let Some(axis) = on_divider {
            match axis {
                crate::terminal::panes::SplitAxis::Vertical => CursorIcon::ColResize,
                crate::terminal::panes::SplitAxis::Horizontal => CursorIcon::RowResize,
            }
        } else if y < self.tab_bar_height() {
            CursorIcon::Default
        } else {
            CursorIcon::Text
        };
        window.set_cursor(icon);
    }

    pub(super) fn update_hovered_link(&mut self) {
        let previous = self.mouse.hovered_link.take();
        if self.modifiers.control_key()
            && let Some(link) = self.link_under_pointer()
        {
            self.mouse.hovered_link = Some(link);
        }
        if previous != self.mouse.hovered_link {
            self.update_pointer_icon();
            self.request_redraw();
        }
    }

    pub(super) fn link_under_pointer(&self) -> Option<links::HoveredLink> {
        let (pane_tab, geometry) = self.pane_at(self.mouse.position)?;
        if Some(pane_tab) != self.tabs.active_id()
            || Some(geometry.session_id) != self.sessions.active_id()
        {
            return None;
        }
        let (point, _) = self.pointer_point()?;
        let (row, column, _) = self.pointer_cell()?;
        let terminal = self.active_terminal()?;
        let term = terminal.terminal.lock();
        let cell = &term.grid()[point];
        if let Some(link) = cell.hyperlink()
            && !crate::renderer::kitty::is_anchor_uri(link.uri())
        {
            return Some(links::HoveredLink {
                session: geometry.session_id,
                uri: link.uri().to_owned(),
                span: None,
            });
        }
        let row_cells = &term.grid()[point.line];
        let line = (0..term.columns())
            .map(|index| row_cells[Column(index)].c)
            .collect::<Vec<_>>();
        let (start, end, url) = links::find_url(&line, column)?;
        Some(links::HoveredLink {
            session: geometry.session_id,
            uri: url,
            span: Some((row, start, end)),
        })
    }

    fn extend_selection_to_pointer(&mut self) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let rect = pane.rect;
        // Auto-scroll while dragging outside the pane.
        let y = self.mouse.position.1;
        if y < f64::from(rect.y) {
            pane.terminal.scroll(Scroll::Delta(1));
        } else if y >= f64::from(rect.y + rect.height) {
            pane.terminal.scroll(Scroll::Delta(-1));
        }
        let Some((point, side)) = self.pointer_point() else {
            return;
        };
        if let Some(terminal) = self.active_terminal() {
            let mut term = terminal.terminal.lock();
            if let Some(selection) = term.selection.as_mut() {
                selection.update(point, side);
            }
        }
        self.request_redraw();
    }

    pub(super) fn handle_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        let pressed = state == ElementState::Pressed;
        let position = self.mouse.position;

        if let Overlay::Preferences(preferences) = &mut self.overlay {
            if button == MouseButton::Left {
                self.mouse.left_pressed = pressed;
                if !pressed {
                    preferences.end_drag();
                }
            }
            if pressed && button == MouseButton::Left {
                let (width, height) = self.window_size();
                let outcome = match &mut self.overlay {
                    Overlay::Preferences(preferences) => preferences.handle_click(
                        (position.0 as i32, position.1 as i32),
                        (width, height),
                        self.renderer
                            .as_ref()
                            .map(|r| r.cell_size())
                            .unwrap_or((8, 16)),
                    ),
                    _ => return,
                };
                self.apply_preferences_outcome(outcome);
            }
            return;
        }
        match self.overlay {
            Overlay::Menu(_) => {
                if pressed {
                    self.handle_menu_click(position);
                }
                return;
            }
            Overlay::Rename { .. } => return,
            _ => {}
        }

        if pressed && position.1 < f64::from(self.tab_bar_height()) {
            self.handle_tab_bar_click(button, position.0);
            return;
        }
        if !pressed && self.mouse.dragging_divider.take().is_some() {
            return;
        }
        if pressed && button == MouseButton::Left {
            let point = (position.0.max(0.0) as u32, position.1.max(0.0) as u32);
            let bounds = self.content_rect();
            if let Some(handle) = self
                .tabs
                .active()
                .filter(|tab| tab.zoomed.is_none())
                .and_then(|tab| tab.panes.divider_at(point, bounds))
            {
                self.mouse.dragging_divider = Some(handle);
                return;
            }
        }
        if pressed
            && let Some((tab_id, pane)) = self.pane_at(position)
            && Some(pane.session_id) != self.sessions.active_id()
        {
            // Clicking another pane only focuses it.
            if let Some(previous) = self.active_terminal() {
                previous.terminal.lock().selection = None;
            }
            self.activate_pane(tab_id, pane.session_id);
            if button == MouseButton::Left && self.app_mouse_mode().is_none() {
                return;
            }
        }

        let code = match button {
            MouseButton::Left => MouseButtonCode::Left,
            MouseButton::Middle => MouseButtonCode::Middle,
            MouseButton::Right => MouseButtonCode::Right,
            MouseButton::Back => MouseButtonCode::Back,
            MouseButton::Forward => MouseButtonCode::Forward,
            MouseButton::Other(_) => return,
        };

        // Right click outside programs that use the mouse (Shift bypasses
        // them): the context menu or paste, as configured.
        if button == MouseButton::Right && pressed && self.app_mouse_mode().is_none() {
            match self.config.behavior.right_click.as_str() {
                "menu" => self.open_context_menu(),
                "paste" => self.paste(ClipboardKind::Clipboard),
                _ => {}
            }
            return;
        }

        if self.app_mouse_mode().is_some() {
            if pressed {
                self.mouse.app_button = Some(code);
                self.mouse.last_report_cell = None;
                self.report_mouse(code, MouseAction::Press);
            } else if self.mouse.app_button.is_some() {
                self.mouse.app_button = None;
                self.report_mouse(code, MouseAction::Release);
            }
            return;
        }
        if !pressed && self.mouse.app_button.take().is_some() {
            return;
        }

        match (button, pressed) {
            (MouseButton::Left, true) => {
                if self.modifiers.control_key()
                    && let Some(link) = self.link_under_pointer()
                {
                    links::open(&link.uri);
                    return;
                }
                if self.config.behavior.select_on_drag {
                    self.start_selection();
                }
            }
            (MouseButton::Left, false) => {
                if self.mouse.selecting {
                    self.mouse.selecting = false;
                    self.finish_selection();
                }
            }
            (MouseButton::Middle, true) => self.paste(ClipboardKind::Primary),
            _ => {}
        }
        self.request_redraw();
    }

    fn start_selection(&mut self) {
        let Some((point, side)) = self.pointer_point() else {
            return;
        };
        let Some((row, column, _)) = self.pointer_cell() else {
            return;
        };
        let now = Instant::now();
        let repeated = self.mouse.last_click.is_some_and(|(time, cell)| {
            now.duration_since(time) < MULTI_CLICK_INTERVAL && cell == (row, column)
        });
        self.mouse.click_count = if repeated {
            (self.mouse.click_count % 3) + 1
        } else {
            1
        };
        self.mouse.last_click = Some((now, (row, column)));
        let extend = self.modifiers.shift_key();
        let block = self.modifiers.alt_key();
        let click_count = self.mouse.click_count;
        let Some(terminal) = self.active_terminal() else {
            return;
        };
        let mut term = terminal.terminal.lock();
        if extend && let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        } else {
            let kind = match click_count {
                2 => SelectionType::Semantic,
                3 => SelectionType::Lines,
                _ if block => SelectionType::Block,
                _ => SelectionType::Simple,
            };
            term.selection = Some(Selection::new(kind, point, side));
        }
        drop(term);
        self.mouse.selecting = true;
        if click_count > 1 {
            self.finish_selection();
        }
    }

    fn finish_selection(&mut self) {
        let has_text = self
            .active_terminal()
            .map(|terminal| {
                let mut term = terminal.terminal.lock();
                let empty = term
                    .selection
                    .as_ref()
                    .is_none_or(|selection| selection.is_empty());
                if empty {
                    term.selection = None;
                }
                !empty
            })
            .unwrap_or(false);
        if has_text {
            self.copy_selection(ClipboardKind::Primary);
            if self.config.behavior.copy_on_select {
                self.copy_selection(ClipboardKind::Clipboard);
            }
        }
        self.request_redraw();
    }

    pub(super) fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        if let Overlay::Menu(_) = self.overlay {
            let lines = match delta {
                MouseScrollDelta::LineDelta(_, y) => y.round() as i32,
                MouseScrollDelta::PixelDelta(position) => (position.y / 20.0) as i32,
            };
            self.handle_menu_wheel(lines);
            return;
        }
        if let Overlay::Preferences(preferences) = &mut self.overlay {
            let lines = match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(position) => (position.y / 20.0) as f32,
            };
            preferences.scroll(-lines.round() as i32);
            self.request_redraw();
            return;
        }
        if let Some((tab_id, pane)) = self.pane_at(self.mouse.position)
            && Some(pane.session_id) != self.sessions.active_id()
        {
            self.activate_pane(tab_id, pane.session_id);
        }
        let horizontal = match delta {
            MouseScrollDelta::LineDelta(x, _) => f64::from(x),
            MouseScrollDelta::PixelDelta(position) => {
                position.x / f64::from(self.cell_size().0.max(1))
            }
        };
        if horizontal.abs() >= 1.0 && self.app_mouse_mode().is_some() {
            let code = if horizontal > 0.0 {
                MouseButtonCode::WheelRight
            } else {
                MouseButtonCode::WheelLeft
            };
            self.mouse.last_report_cell = None;
            self.report_mouse(code, MouseAction::Press);
        }
        let cell_height = f64::from(self.cell_size().1.max(1));
        let steps = match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y),
            MouseScrollDelta::PixelDelta(position) => {
                self.mouse.scroll_remainder += position.y / cell_height;
                let whole = self.mouse.scroll_remainder.trunc();
                self.mouse.scroll_remainder -= whole;
                whole / f64::from(self.config.behavior.wheel_scroll_lines.max(1))
            }
        };
        let lines = (steps * f64::from(self.config.behavior.wheel_scroll_lines)).round() as i32;
        if lines == 0 {
            return;
        }
        if self.app_mouse_mode().is_some() {
            let code = if lines > 0 {
                MouseButtonCode::WheelUp
            } else {
                MouseButtonCode::WheelDown
            };
            for _ in 0..(steps.abs().round() as u32).clamp(1, 10) {
                self.mouse.last_report_cell = None;
                self.report_mouse(code, MouseAction::Press);
            }
            return;
        }
        let Some(terminal) = self.active_terminal() else {
            return;
        };
        let mode = terminal.modes();
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            let bytes = key.repeat(lines.unsigned_abs().min(50) as usize);
            if let Err(error) = terminal.write(&bytes) {
                eprintln!("Alternate-screen scroll failed: {error:#}");
            }
        } else if self.config.behavior.wheel_scrollback {
            terminal.scroll(Scroll::Delta(lines));
            self.request_redraw();
        }
    }

    fn handle_tab_bar_click(&mut self, button: MouseButton, x: f64) {
        let (width, _) = self.window_size();
        let layout = super::render::tab_layout(self, width);
        if let Some(hit) = layout
            .iter()
            .find(|hit| x >= f64::from(hit.left) && x < f64::from(hit.right))
        {
            match button {
                MouseButton::Left if hit.close_hit(x) => {
                    self.request_close(PendingClose::Tab(hit.id))
                }
                MouseButton::Left => {
                    // Double click renames the tab.
                    let now = Instant::now();
                    let double = self.mouse.last_tab_click.is_some_and(|(time, tab)| {
                        tab == hit.id && now.duration_since(time) < MULTI_CLICK_INTERVAL
                    });
                    self.mouse.last_tab_click = Some((now, hit.id));
                    self.activate_tab(hit.id);
                    if double {
                        self.mouse.last_tab_click = None;
                        self.open_rename(hit.id);
                    }
                }
                MouseButton::Middle => self.request_close(PendingClose::Tab(hit.id)),
                MouseButton::Right => self.open_tab_menu(hit.id),
                _ => {}
            }
            return;
        }
        if button == MouseButton::Left
            && x >= f64::from(width.saturating_sub(super::render::add_button_width(self)))
            && let Err(error) = self.create_tab()
        {
            eprintln!("Could not create a tab: {error:#}");
        }
    }
}

fn spawn_clipboard_task(task: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name("rocky-clipboard".to_owned())
        .spawn(task)
    {
        eprintln!("Could not start clipboard worker: {error}");
    }
}

/// The logical column under visual `column` of viewport `row` when that row
/// is drawn in visual order (the same rule as `bidi::reorder`).
fn bidi_logical_column<T: alacritty_terminal::event::EventListener>(
    term: &alacritty_terminal::Term<T>,
    row: usize,
    column: usize,
) -> Option<(usize, bool)> {
    let line = Line(row as i32 - term.grid().display_offset() as i32);
    let cells = &term.grid()[line];
    let columns = term.columns();
    let row_cells = (0..columns).map(|index| &cells[Column(index)]);
    if row_cells
        .clone()
        .any(|cell| cell.c == crate::terminal::placeholder::PLACEHOLDER)
    {
        return None;
    }
    let order = crate::terminal::bidi::visual_order(
        row_cells.map(|cell| (cell.c, cell.zerowidth().unwrap_or(&[]), cell.flags)),
    )?;
    crate::terminal::bidi::logical_column(&order, column)
}
