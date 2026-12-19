//! Menus: the command palette (every action, searchable), the context menu
//! of the terminal area and of the tab bar, and the tab rename field.

use winit::keyboard::{Key, NamedKey};

use super::{Action, App, Overlay, PendingClose};
use crate::{
    app::render::{draw_text, fit_text},
    clipboard::{self, ClipboardKind},
    input::bindings,
    renderer::{
        draw::{Canvas, Clip, mix},
        text::TextRenderer,
    },
    terminal::tabs::TabId,
};

/// Most rows the palette shows at once; the rest scroll.
const MAX_VISIBLE_ROWS: usize = 14;
/// Context menus show every entry up to this many rows.
const MAX_CONTEXT_ROWS: usize = 28;
const PALETTE_COLUMNS: u32 = 72;

/// What choosing a menu entry does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    Action(Action),
    OpenLink(String),
    CopyLink(String),
    ActivateTab(TabId),
    RenameTab(TabId),
    CloseTab(TabId),
    CloseOtherTabs(TabId),
    MoveTab(TabId, isize),
}

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub label: String,
    /// Shortcut or other hint shown on the right.
    pub hint: String,
    /// `None` for a separator.
    pub command: Option<MenuCommand>,
    pub enabled: bool,
}

impl MenuItem {
    fn new(label: impl Into<String>, hint: impl Into<String>, command: MenuCommand) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
            command: Some(command),
            enabled: true,
        }
    }

    fn separator() -> Self {
        Self {
            label: String::new(),
            hint: String::new(),
            command: None,
            enabled: false,
        }
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn selectable(&self) -> bool {
        self.command.is_some() && self.enabled
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuKind {
    /// Centred near the top, with a search field.
    Palette,
    /// At a window position (the pointer).
    Context { x: i32, y: i32 },
}

pub struct MenuState {
    pub kind: MenuKind,
    items: Vec<MenuItem>,
    pub query: String,
    /// Indices into `items` that match the query, best first.
    filtered: Vec<usize>,
    /// Position in `filtered`.
    selected: usize,
    scroll: usize,
}

impl MenuState {
    fn new(kind: MenuKind, items: Vec<MenuItem>) -> Self {
        let mut menu = Self {
            kind,
            items,
            query: String::new(),
            filtered: Vec::new(),
            selected: 0,
            scroll: 0,
        };
        menu.refilter();
        menu
    }

    fn refilter(&mut self) {
        if self.query.trim().is_empty() {
            self.filtered = (0..self.items.len()).collect();
        } else {
            let mut scored = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.command.is_some())
                .filter_map(|(index, item)| {
                    // The label first; the shortcut alone also finds it.
                    fuzzy_score(&item.label, &self.query)
                        .map(|score| score + 20)
                        .or_else(|| fuzzy_score(&item.hint, &self.query))
                        .map(|score| (score, index))
                })
                .collect::<Vec<_>>();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            self.filtered = scored.into_iter().map(|(_, index)| index).collect();
        }
        self.selected = 0;
        self.scroll = 0;
        if !self.current().is_some_and(MenuItem::selectable) {
            self.move_selection(1);
        }
    }

    fn current(&self) -> Option<&MenuItem> {
        self.filtered
            .get(self.selected)
            .and_then(|index| self.items.get(*index))
    }

    /// Moves to the next selectable entry `steps` away (negative: up),
    /// without wrapping past the ends.
    fn move_selection(&mut self, steps: isize) {
        if self.filtered.is_empty() {
            return;
        }
        let direction = steps.signum().max(-1);
        let direction = if direction == 0 { 1 } else { direction };
        let mut remaining = steps.unsigned_abs().max(1);
        let mut position = self.selected as isize;
        let last = self.filtered.len() as isize - 1;
        let mut best = self.selected;
        while remaining > 0 {
            position += direction;
            if position < 0 || position > last {
                break;
            }
            if self.items[self.filtered[position as usize]].selectable() {
                best = position as usize;
                remaining -= 1;
            }
        }
        if !self.items[self.filtered[best]].selectable() {
            // The starting entry was not selectable: look the other way.
            if let Some(found) = (0..self.filtered.len())
                .find(|index| self.items[self.filtered[*index]].selectable())
            {
                best = found;
            }
        }
        self.selected = best;
        self.keep_visible();
    }

    fn keep_visible(&mut self) {
        let rows = self.max_rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + rows {
            self.scroll = self.selected + 1 - rows;
        }
    }

    fn max_rows(&self) -> usize {
        match self.kind {
            MenuKind::Palette => MAX_VISIBLE_ROWS,
            MenuKind::Context { .. } => MAX_CONTEXT_ROWS,
        }
    }

    fn visible_rows(&self) -> usize {
        self.filtered.len().clamp(1, self.max_rows())
    }
}

/// Fuzzy match: every character of the query appears in order. Higher is
/// better: consecutive characters and word starts count more.
pub fn fuzzy_score(text: &str, query: &str) -> Option<i32> {
    let text = text.to_lowercase().chars().collect::<Vec<_>>();
    let mut score = 0i32;
    let mut position = 0usize;
    let mut previous: Option<usize> = None;
    for wanted in query
        .to_lowercase()
        .chars()
        .filter(|character| !character.is_whitespace())
    {
        let found = position + text.get(position..)?.iter().position(|c| *c == wanted)?;
        if previous.is_some_and(|previous| previous + 1 == found) {
            score += 6;
        }
        if found == 0 || !text[found - 1].is_alphanumeric() {
            score += 4;
        }
        score -= (found - position).min(20) as i32 / 3;
        previous = Some(found);
        position = found + 1;
    }
    Some(score - text.len() as i32 / 16)
}

/// Readable name of an action, for menus.
pub fn action_label(action: Action) -> &'static str {
    use crate::terminal::panes::Direction;
    match action {
        Action::Copy => "Copy",
        Action::Paste => "Paste",
        Action::PasteSelection => "Paste primary selection",
        Action::SelectAll => "Select all",
        Action::NewTab => "New tab",
        Action::CloseTab => "Close tab",
        Action::NextTab => "Next tab",
        Action::PreviousTab => "Previous tab",
        Action::MoveTabLeft => "Move tab left",
        Action::MoveTabRight => "Move tab right",
        Action::SplitHorizontal => "Split pane down (top/bottom)",
        Action::SplitVertical => "Split pane right (left/right)",
        Action::FocusNextPane => "Focus next pane",
        Action::FocusPreviousPane => "Focus previous pane",
        Action::FocusPane(Direction::Left) => "Focus pane on the left",
        Action::FocusPane(Direction::Right) => "Focus pane on the right",
        Action::FocusPane(Direction::Up) => "Focus pane above",
        Action::FocusPane(Direction::Down) => "Focus pane below",
        Action::ClosePane => "Close pane",
        Action::TogglePaneZoom => "Zoom pane (toggle)",
        Action::ScrollPageUp => "Scroll up one page",
        Action::ScrollPageDown => "Scroll down one page",
        Action::ScrollLineUp => "Scroll up one line",
        Action::ScrollLineDown => "Scroll down one line",
        Action::ScrollToTop => "Scroll to the top",
        Action::ScrollToBottom => "Scroll to the bottom",
        Action::ClearScrollback => "Clear scrollback",
        Action::IncreaseFontSize => "Increase font size",
        Action::DecreaseFontSize => "Decrease font size",
        Action::ResetFontSize => "Reset font size",
        Action::Search => "Search scrollback",
        Action::OpenPreferences => "Preferences",
        Action::NewWindow => "New window",
        Action::ToggleFullscreen => "Fullscreen (toggle)",
        Action::JumpToPreviousPrompt => "Jump to previous prompt",
        Action::JumpToNextPrompt => "Jump to next prompt",
        Action::CopyLastOutput => "Copy last command output",
        Action::CommandPalette => "Command palette",
        Action::RenameTab => "Rename tab",
    }
}

impl App {
    fn shortcut_hint(&self, action: Action) -> String {
        self.config
            .keybindings
            .entries()
            .into_iter()
            .find(|(name, _)| Action::from_name(name) == Some(action))
            .map(|(_, binding)| {
                let text = bindings::describe(binding);
                if text == "(disabled)" {
                    String::new()
                } else {
                    // The first alternative is enough in a menu.
                    text.split(',').next().unwrap_or_default().trim().to_owned()
                }
            })
            .unwrap_or_default()
    }

    fn action_item(&self, action: Action) -> MenuItem {
        MenuItem::new(
            action_label(action),
            self.shortcut_hint(action),
            MenuCommand::Action(action),
        )
    }

    pub(super) fn open_command_palette(&mut self) {
        let mut items = Vec::new();
        for (name, _) in self.config.keybindings.entries() {
            if let Some(action) = Action::from_name(name)
                && action != Action::CommandPalette
            {
                items.push(self.action_item(action));
            }
        }
        if let Some(active) = self.tabs.active_id() {
            items.push(MenuItem::new(
                "Close other tabs",
                "",
                MenuCommand::CloseOtherTabs(active),
            ));
        }
        for (index, tab) in self.tabs.iter().enumerate() {
            items.push(MenuItem::new(
                format!("Go to tab {}: {}", index + 1, tab.title),
                "",
                MenuCommand::ActivateTab(tab.id),
            ));
        }
        self.overlay = Overlay::Menu(MenuState::new(MenuKind::Palette, items));
        self.request_redraw();
    }

    /// Context menu of the terminal area, at the pointer.
    pub(super) fn open_context_menu(&mut self) {
        let has_selection = self.active_terminal().is_some_and(|terminal| {
            terminal
                .terminal
                .lock()
                .selection
                .as_ref()
                .is_some_and(|selection| !selection.is_empty())
        });
        let link = self.link_under_pointer().map(|link| link.uri);
        let mut items = Vec::new();
        if let Some(uri) = link {
            items.push(
                MenuItem::new("Open link", "", MenuCommand::OpenLink(uri.clone()))
                    .enabled(super::links::openable(&uri)),
            );
            items.push(MenuItem::new("Copy link", "", MenuCommand::CopyLink(uri)));
            items.push(MenuItem::separator());
        }
        items.push(self.action_item(Action::Copy).enabled(has_selection));
        items.push(self.action_item(Action::Paste));
        items.push(self.action_item(Action::SelectAll));
        items.push(self.action_item(Action::CopyLastOutput));
        items.push(MenuItem::separator());
        items.push(self.action_item(Action::SplitVertical));
        items.push(self.action_item(Action::SplitHorizontal));
        let split = self
            .tabs
            .active()
            .is_some_and(|tab| tab.panes.session_count() > 1);
        items.push(self.action_item(Action::TogglePaneZoom).enabled(split));
        items.push(self.action_item(Action::ClosePane));
        items.push(MenuItem::separator());
        items.push(self.action_item(Action::NewTab));
        items.push(self.action_item(Action::NewWindow));
        items.push(MenuItem::separator());
        items.push(self.action_item(Action::Search));
        items.push(self.action_item(Action::ClearScrollback));
        items.push(self.action_item(Action::CommandPalette));
        items.push(self.action_item(Action::OpenPreferences));
        self.open_menu_at_pointer(items);
    }

    /// Context menu of a tab in the tab bar.
    pub(super) fn open_tab_menu(&mut self, tab: TabId) {
        let count = self.tabs.len();
        let position = self.tabs.position(tab).unwrap_or(0);
        let items = vec![
            MenuItem::new("Rename tab…", "", MenuCommand::RenameTab(tab)),
            MenuItem::new("Move left", "", MenuCommand::MoveTab(tab, -1)).enabled(position > 0),
            MenuItem::new("Move right", "", MenuCommand::MoveTab(tab, 1))
                .enabled(position + 1 < count),
            MenuItem::separator(),
            self.action_item(Action::NewTab),
            MenuItem::separator(),
            MenuItem::new("Close tab", "", MenuCommand::CloseTab(tab)),
            MenuItem::new("Close other tabs", "", MenuCommand::CloseOtherTabs(tab))
                .enabled(count > 1),
        ];
        self.open_menu_at_pointer(items);
    }

    fn open_menu_at_pointer(&mut self, items: Vec<MenuItem>) {
        let (x, y) = self.mouse.position;
        self.overlay = Overlay::Menu(MenuState::new(
            MenuKind::Context {
                x: x as i32,
                y: y as i32,
            },
            items,
        ));
        self.request_redraw();
    }

    // ----- layout -----------------------------------------------------------

    /// Menu geometry: (x, y, width, top of the first row, row height).
    fn menu_geometry(
        &self,
        menu: &MenuState,
        renderer: &TextRenderer,
    ) -> (i32, i32, i32, i32, i32) {
        let (width, height) = self.window_size();
        let (cell_width, cell_height) = renderer.cell_size();
        let (cell_width, cell_height) = (cell_width as i32, cell_height as i32);
        let row_height = cell_height + cell_height / 3;
        let rows = menu.visible_rows() as i32;
        match menu.kind {
            MenuKind::Palette => {
                let columns = (PALETTE_COLUMNS as i32)
                    .min(width as i32 / cell_width - 4)
                    .max(20);
                let menu_width = columns * cell_width;
                let x = (width as i32 - menu_width) / 2;
                let y = self.tab_bar_height() as i32 + cell_height;
                let first_row = y + row_height + 6;
                (x, y, menu_width, first_row, row_height)
            }
            MenuKind::Context { x, y } => {
                let widest = menu
                    .items
                    .iter()
                    .map(|item| item.label.chars().count() + item.hint.chars().count() + 6)
                    .max()
                    .unwrap_or(20) as i32;
                let menu_width = (widest * cell_width).min(width as i32 - 8);
                let menu_height = rows * row_height + 8;
                let x = x.min(width as i32 - menu_width - 4).max(4);
                let y = if y + menu_height > height as i32 {
                    (y - menu_height).max(4)
                } else {
                    y
                };
                (x, y, menu_width, y + 4, row_height)
            }
        }
    }

    /// Index in `filtered` of the row at a window position.
    fn menu_row_at(&self, position: (f64, f64)) -> Option<usize> {
        let Overlay::Menu(menu) = &self.overlay else {
            return None;
        };
        let renderer = self.renderer.as_ref()?;
        let (x, _, menu_width, first_row, row_height) = self.menu_geometry(menu, renderer);
        let (px, py) = (position.0 as i32, position.1 as i32);
        if px < x || px >= x + menu_width || py < first_row {
            return None;
        }
        let row = ((py - first_row) / row_height) as usize;
        (row < menu.visible_rows()).then_some(menu.scroll + row)
    }

    fn menu_contains(&self, position: (f64, f64)) -> bool {
        let Overlay::Menu(menu) = &self.overlay else {
            return false;
        };
        let Some(renderer) = self.renderer.as_ref() else {
            return false;
        };
        let (x, y, menu_width, first_row, row_height) = self.menu_geometry(menu, renderer);
        let bottom = first_row + menu.visible_rows() as i32 * row_height + 4;
        let (px, py) = (position.0 as i32, position.1 as i32);
        px >= x && px < x + menu_width && py >= y && py < bottom
    }

    // ----- input ------------------------------------------------------------

    pub(super) fn handle_menu_key(&mut self, key: &Key, text: Option<&str>) {
        let Overlay::Menu(menu) = &mut self.overlay else {
            return;
        };
        let page = MAX_VISIBLE_ROWS as isize - 1;
        match key {
            Key::Named(NamedKey::Escape) => {
                self.overlay = Overlay::None;
            }
            Key::Named(NamedKey::Enter) => {
                let command = menu
                    .current()
                    .filter(|item| item.selectable())
                    .and_then(|item| item.command.clone());
                self.overlay = Overlay::None;
                if let Some(command) = command {
                    self.run_menu_command(command);
                }
            }
            Key::Named(NamedKey::ArrowDown) => menu.move_selection(1),
            Key::Named(NamedKey::ArrowUp) => menu.move_selection(-1),
            Key::Named(NamedKey::Tab) if self.modifiers.shift_key() => menu.move_selection(-1),
            Key::Named(NamedKey::Tab) => menu.move_selection(1),
            Key::Named(NamedKey::PageDown) => menu.move_selection(page),
            Key::Named(NamedKey::PageUp) => menu.move_selection(-page),
            Key::Named(NamedKey::Home) => menu.move_selection(-(menu.filtered.len() as isize)),
            Key::Named(NamedKey::End) => menu.move_selection(menu.filtered.len() as isize),
            Key::Named(NamedKey::Backspace) if menu.kind == MenuKind::Palette => {
                menu.query.pop();
                menu.refilter();
            }
            _ => {
                if menu.kind == MenuKind::Palette
                    && !self.modifiers.control_key()
                    && let Some(text) = text
                    && !text.chars().any(char::is_control)
                {
                    menu.query.push_str(text);
                    menu.refilter();
                }
            }
        }
        self.request_redraw();
    }

    /// Text committed by an input method while the palette is open.
    pub(super) fn menu_text(&mut self, text: &str) {
        if let Overlay::Menu(menu) = &mut self.overlay
            && menu.kind == MenuKind::Palette
        {
            menu.query.push_str(text);
            menu.refilter();
            self.request_redraw();
        }
    }

    pub(super) fn handle_menu_hover(&mut self, position: (f64, f64)) {
        let row = self.menu_row_at(position);
        if let Overlay::Menu(menu) = &mut self.overlay
            && let Some(row) = row
            && row != menu.selected
            && menu
                .filtered
                .get(row)
                .is_some_and(|index| menu.items[*index].selectable())
        {
            menu.selected = row;
            self.request_redraw();
        }
    }

    /// A click while a menu is open: chooses the entry under the pointer,
    /// or closes the menu when the click is outside it.
    pub(super) fn handle_menu_click(&mut self, position: (f64, f64)) {
        if !self.menu_contains(position) {
            self.overlay = Overlay::None;
            self.request_redraw();
            return;
        }
        let command = self
            .menu_row_at(position)
            .and_then(|row| match &self.overlay {
                Overlay::Menu(menu) => menu
                    .filtered
                    .get(row)
                    .and_then(|index| menu.items.get(*index))
                    .filter(|item| item.selectable())
                    .and_then(|item| item.command.clone()),
                _ => None,
            });
        if let Some(command) = command {
            self.overlay = Overlay::None;
            self.run_menu_command(command);
            self.request_redraw();
        }
    }

    pub(super) fn handle_menu_wheel(&mut self, lines: i32) {
        if let Overlay::Menu(menu) = &mut self.overlay {
            let rows = menu.max_rows();
            let maximum = menu.filtered.len().saturating_sub(rows);
            menu.scroll = (menu.scroll as i32 - lines).clamp(0, maximum as i32) as usize;
            if menu.selected < menu.scroll || menu.selected >= menu.scroll + rows {
                menu.selected = menu.scroll;
                if !menu.current().is_some_and(MenuItem::selectable) {
                    menu.move_selection(1);
                }
            }
            self.request_redraw();
        }
    }

    pub(super) fn run_menu_command(&mut self, command: MenuCommand) {
        match command {
            MenuCommand::Action(action) => self.perform(action),
            MenuCommand::OpenLink(uri) => super::links::open(&uri),
            MenuCommand::CopyLink(uri) => {
                std::thread::spawn(move || {
                    if let Err(error) = clipboard::set_text(ClipboardKind::Clipboard, &uri) {
                        eprintln!("Could not copy the link: {error:#}");
                    }
                });
            }
            MenuCommand::ActivateTab(tab) => {
                self.activate_tab(tab);
            }
            MenuCommand::RenameTab(tab) => self.open_rename(tab),
            MenuCommand::CloseTab(tab) => self.request_close(PendingClose::Tab(tab)),
            MenuCommand::CloseOtherTabs(keep) => {
                self.request_close(PendingClose::OtherTabs(keep));
            }
            MenuCommand::MoveTab(tab, offset) => {
                self.tabs.move_tab(tab, offset);
                self.request_redraw();
            }
        }
    }

    // ----- tab rename -------------------------------------------------------

    pub(super) fn open_rename(&mut self, tab: TabId) {
        let Some(current) = self.tabs.get(tab) else {
            return;
        };
        let text = current
            .custom_title
            .clone()
            .unwrap_or_else(|| current.title.clone());
        self.overlay = Overlay::Rename {
            tab,
            text,
            fresh: true,
        };
        self.request_redraw();
    }

    pub(super) fn handle_rename_key(&mut self, key: &Key, text: Option<&str>) {
        let Overlay::Rename {
            tab,
            text: title,
            fresh,
        } = &mut self.overlay
        else {
            return;
        };
        // The current name starts selected: typing replaces it.
        let was_fresh = std::mem::replace(fresh, false);
        match key {
            Key::Named(NamedKey::Escape) => self.overlay = Overlay::None,
            Key::Named(NamedKey::Enter) => {
                let tab = *tab;
                let title = title.trim().to_owned();
                self.overlay = Overlay::None;
                if let Some(entry) = self.tabs.get_mut(tab) {
                    // An empty name gives the tab back to the program's title.
                    entry.custom_title = (!title.is_empty()).then_some(title);
                }
                self.update_titles();
            }
            Key::Named(NamedKey::Backspace) => {
                if self.modifiers.control_key() || was_fresh {
                    title.clear();
                } else {
                    title.pop();
                }
            }
            _ => {
                if !self.modifiers.control_key()
                    && let Some(text) = text
                    && !text.chars().any(char::is_control)
                {
                    if was_fresh {
                        title.clear();
                    }
                    if title.chars().count() < 120 {
                        title.push_str(text);
                    }
                }
            }
        }
        self.request_redraw();
    }

    pub(super) fn rename_text(&mut self, text: &str) {
        if let Overlay::Rename {
            text: title, fresh, ..
        } = &mut self.overlay
        {
            if std::mem::replace(fresh, false) {
                title.clear();
            }
            title.push_str(text);
            self.request_redraw();
        }
    }

    // ----- drawing ----------------------------------------------------------

    pub(super) fn draw_menu(
        &self,
        canvas: &mut Canvas<'_>,
        renderer: &TextRenderer,
        menu: &MenuState,
    ) {
        let (width, height) = canvas.size();
        let clip = Clip::screen((width, height));
        let config = &self.config;
        let background = config.background();
        let foreground = config.foreground();
        let accent = config.cursor_color();
        let panel = mix(background, foreground, 0.10);
        let muted = mix(panel, foreground, 0.55);
        let (cell_width, cell_height) = renderer.cell_size();
        let (cell_width, cell_height) = (cell_width as i32, cell_height as i32);
        let (x, y, menu_width, first_row, row_height) = self.menu_geometry(menu, renderer);
        let rows = menu.visible_rows() as i32;
        let bottom = first_row + rows * row_height + 4;
        if menu.kind == MenuKind::Palette {
            canvas.blend_fill(clip, 0, 0, width as i32, height as i32, 0, 64);
        }
        canvas.fill(clip, x, y, menu_width, bottom - y, panel);
        canvas.outline(
            clip,
            x,
            y,
            menu_width,
            bottom - y,
            1,
            mix(panel, foreground, 0.3),
        );
        let inner = Clip::new(
            x.max(0) as u32,
            y.max(0) as u32,
            menu_width.max(0) as u32,
            (bottom - y).max(0) as u32,
            (width, height),
        );
        if menu.kind == MenuKind::Palette {
            // Search field.
            let field_y = y + 4;
            let text_y = field_y + (row_height - cell_height) / 2;
            let prompt_end = draw_text(
                canvas,
                renderer,
                inner,
                "> ",
                x + cell_width,
                text_y,
                accent,
                true,
            );
            let shown = if menu.query.is_empty() {
                "Type a command or tab name…"
            } else {
                menu.query.as_str()
            };
            let end = draw_text(
                canvas,
                renderer,
                inner,
                shown,
                prompt_end,
                text_y,
                if menu.query.is_empty() {
                    muted
                } else {
                    foreground
                },
                false,
            );
            let caret = if menu.query.is_empty() {
                prompt_end
            } else {
                end
            };
            canvas.fill(inner, caret, text_y, 2, cell_height, accent);
            canvas.fill(
                inner,
                x,
                field_y + row_height + 1,
                menu_width,
                1,
                mix(panel, foreground, 0.2),
            );
            if menu.filtered.is_empty() {
                draw_text(
                    canvas,
                    renderer,
                    inner,
                    "No matching commands",
                    x + cell_width,
                    first_row + (row_height - cell_height) / 2,
                    muted,
                    false,
                );
            }
        }
        let columns = (menu_width / cell_width - 2).max(1) as usize;
        for (row, index) in menu
            .filtered
            .iter()
            .enumerate()
            .skip(menu.scroll)
            .take(menu.max_rows())
        {
            let item = &menu.items[*index];
            let row_y = first_row + (row - menu.scroll) as i32 * row_height;
            if item.command.is_none() {
                canvas.fill(
                    inner,
                    x + cell_width / 2,
                    row_y + row_height / 2,
                    menu_width - cell_width,
                    1,
                    mix(panel, foreground, 0.2),
                );
                continue;
            }
            let selected = row == menu.selected && item.enabled;
            if selected {
                canvas.fill(
                    inner,
                    x + 2,
                    row_y,
                    menu_width - 4,
                    row_height,
                    config.selection_color(),
                );
            }
            let color = if !item.enabled {
                mix(panel, foreground, 0.35)
            } else if selected {
                config.selection_text_color()
            } else {
                foreground
            };
            let hint_columns = item.hint.chars().count();
            let label = fit_text(&item.label, columns.saturating_sub(hint_columns + 2));
            let text_y = row_y + (row_height - cell_height) / 2;
            draw_text(
                canvas,
                renderer,
                inner,
                &label,
                x + cell_width,
                text_y,
                color,
                false,
            );
            if !item.hint.is_empty() {
                let hint_x = x + menu_width - cell_width - hint_columns as i32 * cell_width;
                draw_text(
                    canvas,
                    renderer,
                    inner,
                    &item.hint,
                    hint_x,
                    text_y,
                    if selected { color } else { muted },
                    false,
                );
            }
        }
        // Scroll position.
        let max_rows = menu.max_rows();
        if menu.filtered.len() > max_rows {
            let track = rows * row_height;
            let thumb = (track * max_rows as i32 / menu.filtered.len() as i32).max(8);
            let top = (track - thumb) * menu.scroll as i32
                / (menu.filtered.len() - max_rows).max(1) as i32;
            canvas.fill(inner, x + menu_width - 4, first_row + top, 2, thumb, muted);
        }
    }

    pub(super) fn draw_rename(
        &self,
        canvas: &mut Canvas<'_>,
        renderer: &TextRenderer,
        text: &str,
        fresh: bool,
    ) {
        let (width, height) = canvas.size();
        let clip = Clip::screen((width, height));
        let config = &self.config;
        let foreground = config.foreground();
        let panel = mix(config.background(), foreground, 0.12);
        let (cell_width, cell_height) = renderer.cell_size();
        let (cell_width, cell_height) = (cell_width as i32, cell_height as i32);
        let columns = (PALETTE_COLUMNS as i32 - 20)
            .min(width as i32 / cell_width - 4)
            .max(20);
        let box_width = columns * cell_width;
        let box_height = cell_height * 4;
        let x = (width as i32 - box_width) / 2;
        let y = self.tab_bar_height() as i32 + cell_height;
        canvas.blend_fill(clip, 0, 0, width as i32, height as i32, 0, 64);
        canvas.fill(clip, x, y, box_width, box_height, panel);
        canvas.outline(clip, x, y, box_width, box_height, 1, config.cursor_color());
        let muted = mix(panel, foreground, 0.55);
        draw_text(
            canvas,
            renderer,
            clip,
            "Rename tab (empty: use the program's title)",
            x + cell_width,
            y + cell_height / 2,
            muted,
            false,
        );
        let shown = fit_text(text, (columns - 3).max(1) as usize);
        if fresh && !shown.is_empty() {
            canvas.fill(
                clip,
                x + cell_width,
                y + cell_height * 2,
                shown.chars().count() as i32 * cell_width,
                cell_height,
                config.selection_color(),
            );
        }
        let end = draw_text(
            canvas,
            renderer,
            clip,
            &shown,
            x + cell_width,
            y + cell_height * 2,
            foreground,
            true,
        );
        canvas.fill(
            clip,
            end,
            y + cell_height * 2,
            2,
            cell_height,
            config.cursor_color(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matching_prefers_word_starts_and_runs() {
        assert!(fuzzy_score("Split pane right", "spr").is_some());
        assert!(fuzzy_score("Split pane right", "xyz").is_none());
        let close = fuzzy_score("Close tab", "clt").unwrap();
        let scattered = fuzzy_score("Scroll to the top", "clt").unwrap_or(i32::MIN);
        assert!(close > scattered);
        assert!(
            fuzzy_score("New tab", "new").unwrap()
                > fuzzy_score("Next tab", "new").unwrap_or(i32::MIN)
        );
    }

    fn item(label: &str) -> MenuItem {
        MenuItem::new(label, "", MenuCommand::Action(Action::Copy))
    }

    #[test]
    fn selection_skips_separators_and_disabled_entries() {
        let mut menu = MenuState::new(
            MenuKind::Context { x: 0, y: 0 },
            vec![
                item("Copy").enabled(false),
                item("Paste"),
                MenuItem::separator(),
                item("Split"),
            ],
        );
        assert_eq!(menu.current().unwrap().label, "Paste");
        menu.move_selection(1);
        assert_eq!(menu.current().unwrap().label, "Split");
        menu.move_selection(1);
        assert_eq!(menu.current().unwrap().label, "Split");
        menu.move_selection(-5);
        assert_eq!(menu.current().unwrap().label, "Paste");
    }

    #[test]
    fn the_palette_filters_as_you_type() {
        let mut menu = MenuState::new(
            MenuKind::Palette,
            vec![
                item("New tab"),
                item("Close tab"),
                item("Search scrollback"),
            ],
        );
        menu.query = "search".to_owned();
        menu.refilter();
        assert_eq!(menu.filtered.len(), 1);
        assert_eq!(menu.current().unwrap().label, "Search scrollback");
        menu.query = "tab".to_owned();
        menu.refilter();
        assert_eq!(menu.filtered.len(), 2);
    }
}
