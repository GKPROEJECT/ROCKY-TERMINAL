pub mod background;
mod profile;
mod theme;

pub use background::BackgroundConfig;
pub use profile::Profile;
pub use theme::{Theme, is_hex_color};

use std::{
    collections::BTreeMap,
    env, fs,
    fs::OpenOptions,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    str::FromStr,
};

use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Rgb};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

const DEFAULT_FONT: &str = "/usr/share/fonts/TTF/DejaVuSansMono.ttf";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct RockyConfig {
    #[serde(skip_serializing)]
    pub font: String,
    #[serde(skip_serializing)]
    pub font_size: f32,
    #[serde(skip_serializing)]
    pub typography: TypographyConfig,
    #[serde(skip_serializing)]
    pub window_width: u32,
    #[serde(skip_serializing)]
    pub window_height: u32,
    #[serde(skip_serializing)]
    pub window_title: String,
    #[serde(skip_serializing)]
    pub scrollback_lines: usize,
    #[serde(skip_serializing)]
    pub shell: Option<String>,
    #[serde(skip_serializing)]
    pub shell_args: Vec<String>,
    #[serde(skip_serializing)]
    pub working_directory: Option<String>,
    #[serde(skip_serializing, default = "legacy_cursor_style")]
    pub cursor_style: String,
    #[serde(skip_serializing)]
    pub cursor: CursorConfig,
    #[serde(skip_serializing)]
    pub background: BackgroundConfig,
    #[serde(skip_serializing)]
    pub behavior: TerminalBehavior,
    #[serde(skip_serializing)]
    pub colors: ColorConfig,
    #[serde(skip_serializing)]
    pub keybindings: Keybindings,
    pub active_profile: String,
    pub profiles: BTreeMap<String, Profile>,
    pub themes: BTreeMap<String, Theme>,
    #[serde(skip)]
    resolved_colors: ResolvedColors,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct CursorConfig {
    pub style: String,
    pub blink: bool,
    pub interval_ms: u64,
    pub hide_when_unfocused: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct TypographyConfig {
    pub font_weight: String,
    pub bold_font: Option<String>,
    pub horizontal_spacing: f32,
    pub vertical_spacing: f32,
    pub line_height: Option<f32>,
    pub alignment: String,
    pub antialiasing: bool,
    pub italic_font: Option<String>,
    pub bold_italic_font: Option<String>,
    /// Extra font files or family names tried before automatic fallback.
    pub fallback_fonts: Vec<String>,
    /// Ask fontconfig for fonts covering characters the main font lacks.
    pub automatic_fallback: bool,
    /// Draw box-drawing, block and Powerline characters procedurally.
    pub builtin_box_drawing: bool,
    /// Shape runs of text with the font's ligatures and contextual
    /// alternates (e.g. Fira Code, JetBrains Mono). Glyphs stay on the cell
    /// grid; the cell under the cursor is never part of a ligature.
    pub ligatures: bool,
    /// Draw rows with Hebrew or Arabic text in visual order (Unicode
    /// Bidirectional Algorithm) on the primary screen; the grid, the cursor
    /// movement and selections stay logical.
    pub bidi: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalBehavior {
    pub mouse_reporting: bool,
    pub wheel_scrollback: bool,
    pub select_on_drag: bool,
    pub copy_on_select: bool,
    pub bracketed_paste: bool,
    /// Value of `TERM` for child processes.
    pub term: String,
    /// Extra environment variables for child processes.
    pub env: BTreeMap<String, String>,
    /// Allow applications to enable the Kitty keyboard protocol.
    pub kitty_keyboard: bool,
    /// Close a pane automatically when its process exits.
    pub close_on_exit: bool,
    /// Open new tabs and panes in the focused pane's working directory.
    pub inherit_working_directory: bool,
    /// Ask before closing a pane or window while a program is running.
    pub confirm_close_running: bool,
    /// Draw bold text in the bright variant of the 8 basic colors.
    pub bold_is_bright: bool,
    /// Lines scrolled per mouse wheel step.
    pub wheel_scroll_lines: u32,
    /// Allow applications to read the clipboard through OSC 52.
    pub osc52_read: bool,
    /// Characters that end a word when double-click selecting.
    pub word_separators: String,
    /// Show the tab bar even with a single tab.
    pub always_show_tabs: bool,
    /// Padding between the window edge and the terminal grid, in pixels.
    pub padding: u32,
    /// Width of the divider between panes, in pixels.
    pub divider_width: u32,
    /// Dim panes that do not have focus (0 = off, up to 0.6).
    pub unfocused_dim: f32,
    /// Ring the bell visually.
    pub visual_bell: bool,
    /// Frame-rate cap for redraws while output is streaming.
    pub max_fps: u32,
    /// Load Rocky's shell integration (prompt marks, OSC 133) into zsh
    /// automatically. fish 4 sends the marks itself; bash needs a line in
    /// `.bashrc` (`rocky shell-integration bash`).
    pub shell_integration: bool,
    /// Notify when a command that ran at least this many seconds finishes
    /// while its pane is hidden or the window is unfocused (0 = never).
    /// Needs shell integration.
    pub notify_command_seconds: u32,
    /// Show desktop notifications requested by programs (OSC 9 / OSC 777)
    /// and for finished commands, through `notify-send`.
    pub desktop_notifications: bool,
    /// Right click: `menu` (context menu), `paste` or `none`. Programs that
    /// use the mouse still receive the click; Shift+right click opens the
    /// menu over them.
    pub right_click: String,
    /// Reopen the tabs, splits and directories of the last closed window.
    pub restore_session: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct ColorConfig {
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub selection: String,
    pub selection_text: String,
    pub palette: Vec<String>,
    pub palette_256: Option<Vec<String>>,
    pub scrollbar_track: Option<String>,
    pub scrollbar_thumb: Option<String>,
    pub extra: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Keybindings {
    pub copy: String,
    pub paste: String,
    pub paste_selection: String,
    pub select_all: String,
    pub new_tab: String,
    pub close_tab: String,
    pub next_tab: String,
    pub previous_tab: String,
    pub move_tab_left: String,
    pub move_tab_right: String,
    pub split_horizontal: String,
    pub split_vertical: String,
    pub focus_next_pane: String,
    pub focus_previous_pane: String,
    pub focus_pane_left: String,
    pub focus_pane_right: String,
    pub focus_pane_up: String,
    pub focus_pane_down: String,
    pub close_pane: String,
    pub toggle_pane_zoom: String,
    pub scroll_page_up: String,
    pub scroll_page_down: String,
    pub scroll_line_up: String,
    pub scroll_line_down: String,
    pub scroll_to_top: String,
    pub scroll_to_bottom: String,
    pub clear_scrollback: String,
    pub increase_font_size: String,
    pub decrease_font_size: String,
    pub reset_font_size: String,
    pub search: String,
    pub open_preferences: String,
    pub new_window: String,
    pub toggle_fullscreen: String,
    pub jump_to_previous_prompt: String,
    pub jump_to_next_prompt: String,
    pub copy_last_output: String,
    pub command_palette: String,
    pub rename_tab: String,
}

#[derive(Clone, Debug)]
struct ResolvedColors {
    foreground: u32,
    background: u32,
    cursor: u32,
    selection: u32,
    selection_text: u32,
    palette: [u32; 16],
    palette_256: Option<Box<[u32; 256]>>,
}

impl Default for RockyConfig {
    fn default() -> Self {
        let colors = ColorConfig::default();
        let mut config = Self {
            font: DEFAULT_FONT.to_owned(),
            font_size: 14.0,
            typography: TypographyConfig::default(),
            window_width: 1100,
            window_height: 700,
            window_title: "Rocky Terminal".to_owned(),
            scrollback_lines: 10_000,
            shell: None,
            shell_args: Vec::new(),
            working_directory: None,
            cursor_style: "terminal".to_owned(),
            cursor: CursorConfig::default(),
            background: BackgroundConfig::default(),
            behavior: TerminalBehavior::default(),
            resolved_colors: ResolvedColors::default(),
            colors,
            keybindings: Keybindings::default(),
            active_profile: "default".to_owned(),
            profiles: BTreeMap::new(),
            themes: Theme::builtins(),
        };
        config.resolved_colors = ResolvedColors::from_config(&config.colors);
        config
            .profiles
            .insert("default".to_owned(), Profile::from_config(&config));
        config
    }
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            style: "terminal".to_owned(),
            blink: true,
            interval_ms: 530,
            hide_when_unfocused: true,
        }
    }
}

impl Default for TypographyConfig {
    fn default() -> Self {
        Self {
            font_weight: "normal".to_owned(),
            bold_font: None,
            horizontal_spacing: 0.0,
            vertical_spacing: 0.0,
            line_height: None,
            alignment: "top".to_owned(),
            antialiasing: true,
            italic_font: None,
            bold_italic_font: None,
            fallback_fonts: Vec::new(),
            automatic_fallback: true,
            builtin_box_drawing: true,
            ligatures: false,
            bidi: true,
        }
    }
}

impl Default for TerminalBehavior {
    fn default() -> Self {
        Self {
            mouse_reporting: true,
            wheel_scrollback: true,
            select_on_drag: true,
            copy_on_select: false,
            bracketed_paste: true,
            term: "xterm-256color".to_owned(),
            env: BTreeMap::new(),
            kitty_keyboard: true,
            close_on_exit: true,
            inherit_working_directory: true,
            confirm_close_running: true,
            bold_is_bright: false,
            wheel_scroll_lines: 3,
            osc52_read: false,
            word_separators: ",│`|:\"' ()[]{}<>\t".to_owned(),
            always_show_tabs: true,
            padding: 2,
            divider_width: 2,
            unfocused_dim: 0.0,
            visual_bell: true,
            max_fps: 120,
            shell_integration: true,
            notify_command_seconds: 10,
            desktop_notifications: true,
            right_click: "menu".to_owned(),
            restore_session: false,
        }
    }
}

impl Default for ColorConfig {
    fn default() -> Self {
        Self::from(&Theme::rocky_dark())
    }
}

impl From<&Theme> for ColorConfig {
    fn from(theme: &Theme) -> Self {
        Self {
            foreground: theme.foreground.clone(),
            background: theme.background.clone(),
            cursor: theme.cursor.clone(),
            selection: theme.selection.clone(),
            selection_text: theme.selection_text.clone(),
            palette: theme.palette.clone(),
            palette_256: theme.palette_256.clone(),
            scrollbar_track: theme.scrollbar_track.clone(),
            scrollbar_thumb: theme.scrollbar_thumb.clone(),
            extra: theme.extra.clone(),
        }
    }
}

impl From<&ColorConfig> for Theme {
    fn from(colors: &ColorConfig) -> Self {
        Self {
            foreground: colors.foreground.clone(),
            background: colors.background.clone(),
            cursor: colors.cursor.clone(),
            selection: colors.selection.clone(),
            selection_text: colors.selection_text.clone(),
            palette: colors.palette.clone(),
            palette_256: colors.palette_256.clone(),
            scrollbar_track: colors.scrollbar_track.clone(),
            scrollbar_thumb: colors.scrollbar_thumb.clone(),
            extra: colors.extra.clone(),
        }
    }
}

impl Default for Keybindings {
    fn default() -> Self {
        Self {
            copy: "Ctrl+Shift+C".to_owned(),
            paste: "Ctrl+Shift+V".to_owned(),
            paste_selection: "Shift+Insert".to_owned(),
            select_all: "Ctrl+Shift+A".to_owned(),
            new_tab: "Ctrl+Shift+T".to_owned(),
            close_tab: "Ctrl+Shift+Q".to_owned(),
            next_tab: "Ctrl+Tab, Ctrl+PageDown".to_owned(),
            previous_tab: "Ctrl+Shift+Tab, Ctrl+PageUp".to_owned(),
            move_tab_left: "Ctrl+Shift+PageUp".to_owned(),
            move_tab_right: "Ctrl+Shift+PageDown".to_owned(),
            split_horizontal: "Ctrl+Shift+O".to_owned(),
            split_vertical: "Ctrl+Shift+E".to_owned(),
            focus_next_pane: "Ctrl+Alt+N".to_owned(),
            focus_previous_pane: "Ctrl+Alt+P".to_owned(),
            focus_pane_left: "Ctrl+Alt+Left".to_owned(),
            focus_pane_right: "Ctrl+Alt+Right".to_owned(),
            focus_pane_up: "Ctrl+Alt+Up".to_owned(),
            focus_pane_down: "Ctrl+Alt+Down".to_owned(),
            close_pane: "Ctrl+Shift+W".to_owned(),
            toggle_pane_zoom: "Ctrl+Shift+Z".to_owned(),
            scroll_page_up: "Shift+PageUp".to_owned(),
            scroll_page_down: "Shift+PageDown".to_owned(),
            scroll_line_up: "Ctrl+Shift+Up".to_owned(),
            scroll_line_down: "Ctrl+Shift+Down".to_owned(),
            scroll_to_top: "Shift+Home".to_owned(),
            scroll_to_bottom: "Shift+End".to_owned(),
            clear_scrollback: "Ctrl+Shift+K".to_owned(),
            increase_font_size: "Ctrl+Shift+Plus, Ctrl+Shift+Equal, Ctrl+Plus".to_owned(),
            decrease_font_size: "Ctrl+Shift+Minus".to_owned(),
            reset_font_size: "Ctrl+Shift+Backspace".to_owned(),
            search: "Ctrl+Shift+F".to_owned(),
            open_preferences: "Ctrl+Comma".to_owned(),
            new_window: "Ctrl+Shift+N".to_owned(),
            toggle_fullscreen: "F11".to_owned(),
            jump_to_previous_prompt: "Alt+Shift+Up".to_owned(),
            jump_to_next_prompt: "Alt+Shift+Down".to_owned(),
            copy_last_output: "Ctrl+Shift+G".to_owned(),
            command_palette: "Ctrl+Shift+P".to_owned(),
            rename_tab: "Ctrl+Shift+R".to_owned(),
        }
    }
}

impl Keybindings {
    /// Every configurable action with its binding, in display order.
    pub fn entries(&self) -> Vec<(&'static str, &String)> {
        vec![
            ("copy", &self.copy),
            ("paste", &self.paste),
            ("paste_selection", &self.paste_selection),
            ("select_all", &self.select_all),
            ("new_tab", &self.new_tab),
            ("close_tab", &self.close_tab),
            ("next_tab", &self.next_tab),
            ("previous_tab", &self.previous_tab),
            ("move_tab_left", &self.move_tab_left),
            ("move_tab_right", &self.move_tab_right),
            ("split_horizontal", &self.split_horizontal),
            ("split_vertical", &self.split_vertical),
            ("focus_next_pane", &self.focus_next_pane),
            ("focus_previous_pane", &self.focus_previous_pane),
            ("focus_pane_left", &self.focus_pane_left),
            ("focus_pane_right", &self.focus_pane_right),
            ("focus_pane_up", &self.focus_pane_up),
            ("focus_pane_down", &self.focus_pane_down),
            ("close_pane", &self.close_pane),
            ("toggle_pane_zoom", &self.toggle_pane_zoom),
            ("scroll_page_up", &self.scroll_page_up),
            ("scroll_page_down", &self.scroll_page_down),
            ("scroll_line_up", &self.scroll_line_up),
            ("scroll_line_down", &self.scroll_line_down),
            ("scroll_to_top", &self.scroll_to_top),
            ("scroll_to_bottom", &self.scroll_to_bottom),
            ("clear_scrollback", &self.clear_scrollback),
            ("increase_font_size", &self.increase_font_size),
            ("decrease_font_size", &self.decrease_font_size),
            ("reset_font_size", &self.reset_font_size),
            ("search", &self.search),
            ("open_preferences", &self.open_preferences),
            ("new_window", &self.new_window),
            ("toggle_fullscreen", &self.toggle_fullscreen),
            ("jump_to_previous_prompt", &self.jump_to_previous_prompt),
            ("jump_to_next_prompt", &self.jump_to_next_prompt),
            ("copy_last_output", &self.copy_last_output),
            ("command_palette", &self.command_palette),
            ("rename_tab", &self.rename_tab),
        ]
    }

    pub fn get_mut(&mut self, action: &str) -> Option<&mut String> {
        Some(match action {
            "copy" => &mut self.copy,
            "paste" => &mut self.paste,
            "paste_selection" => &mut self.paste_selection,
            "select_all" => &mut self.select_all,
            "new_tab" => &mut self.new_tab,
            "close_tab" => &mut self.close_tab,
            "next_tab" => &mut self.next_tab,
            "previous_tab" => &mut self.previous_tab,
            "move_tab_left" => &mut self.move_tab_left,
            "move_tab_right" => &mut self.move_tab_right,
            "split_horizontal" => &mut self.split_horizontal,
            "split_vertical" => &mut self.split_vertical,
            "focus_next_pane" => &mut self.focus_next_pane,
            "focus_previous_pane" => &mut self.focus_previous_pane,
            "focus_pane_left" => &mut self.focus_pane_left,
            "focus_pane_right" => &mut self.focus_pane_right,
            "focus_pane_up" => &mut self.focus_pane_up,
            "focus_pane_down" => &mut self.focus_pane_down,
            "close_pane" => &mut self.close_pane,
            "toggle_pane_zoom" => &mut self.toggle_pane_zoom,
            "scroll_page_up" => &mut self.scroll_page_up,
            "scroll_page_down" => &mut self.scroll_page_down,
            "scroll_line_up" => &mut self.scroll_line_up,
            "scroll_line_down" => &mut self.scroll_line_down,
            "scroll_to_top" => &mut self.scroll_to_top,
            "scroll_to_bottom" => &mut self.scroll_to_bottom,
            "clear_scrollback" => &mut self.clear_scrollback,
            "increase_font_size" => &mut self.increase_font_size,
            "decrease_font_size" => &mut self.decrease_font_size,
            "reset_font_size" => &mut self.reset_font_size,
            "search" => &mut self.search,
            "open_preferences" => &mut self.open_preferences,
            "new_window" => &mut self.new_window,
            "toggle_fullscreen" => &mut self.toggle_fullscreen,
            "jump_to_previous_prompt" => &mut self.jump_to_previous_prompt,
            "jump_to_next_prompt" => &mut self.jump_to_next_prompt,
            "copy_last_output" => &mut self.copy_last_output,
            "command_palette" => &mut self.command_palette,
            "rename_tab" => &mut self.rename_tab,
            _ => return None,
        })
    }

    fn validate(&mut self, profile: &str) {
        let defaults = Self::default();
        let names = self
            .entries()
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        for name in names {
            let default = defaults
                .entries()
                .into_iter()
                .find(|(candidate, _)| *candidate == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            if let Some(value) = self.get_mut(name)
                && !valid_keybinding(value)
            {
                eprintln!(
                    "Rocky profile {profile}: invalid keybinding {name} = {value:?}; using {default:?}."
                );
                *value = default;
            }
        }
    }
}

impl Profile {
    fn from_config(config: &RockyConfig) -> Self {
        Self {
            font: config.font.clone(),
            font_size: config.font_size,
            typography: config.typography.clone(),
            theme: "rocky-dark".to_owned(),
            background: config.background.clone(),
            cursor: config.cursor.clone(),
            window_width: config.window_width,
            window_height: config.window_height,
            window_title: config.window_title.clone(),
            scrollback_lines: config.scrollback_lines,
            shell: config.shell.clone(),
            shell_args: config.shell_args.clone(),
            working_directory: config.working_directory.clone(),
            keybindings: config.keybindings.clone(),
            behavior: config.behavior.clone(),
        }
    }
}

impl ResolvedColors {
    fn from_config(config: &ColorConfig) -> Self {
        let defaults = Theme::rocky_dark();
        let palette = std::array::from_fn(|index| {
            parse_color(
                &config.palette[index],
                parse_color(&defaults.palette[index], 0x00d8dee9),
            )
        });
        let palette_256 = config.palette_256.as_ref().and_then(|palette| {
            let values = palette
                .iter()
                .enumerate()
                .map(|(index, color)| parse_color(color, xterm_color(index)))
                .collect::<Vec<_>>();
            values.try_into().ok().map(Box::new)
        });
        Self {
            foreground: parse_color(&config.foreground, 0x00d8dee9),
            background: parse_color(&config.background, 0x00151a22),
            cursor: parse_color(&config.cursor, 0x006f8499),
            selection: parse_color(&config.selection, 0x003b536d),
            selection_text: parse_color(&config.selection_text, 0x00ffffff),
            palette,
            palette_256,
        }
    }
}

impl Default for ResolvedColors {
    fn default() -> Self {
        Self::from_config(&ColorConfig::default())
    }
}

impl RockyConfig {
    pub fn load_or_create() -> Self {
        let Some(path) = config_path() else {
            eprintln!("Rocky config: HOME and XDG_CONFIG_HOME are unset; using defaults.");
            return Self::default();
        };
        Self::load_path(&path)
    }

    fn load_path(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(contents) => match Self::parse(&contents) {
                Ok(config) => config,
                Err(error) => {
                    eprintln!(
                        "Rocky config at {} is invalid ({error:#}); using safe defaults.",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = Self::default();
                if let Err(error) = write_default_config(path, &config) {
                    eprintln!(
                        "Could not create Rocky config at {} ({error}); using defaults.",
                        path.display()
                    );
                }
                config
            }
            Err(error) => {
                eprintln!(
                    "Could not read Rocky config at {} ({error}); using safe defaults.",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn load_for_reload(path: &Path) -> Result<Self> {
        let contents = fs::read_to_string(path)
            .with_context(|| format!("could not read config {}", path.display()))?;
        Self::parse(&contents)
    }

    /// Parses and validates configuration text without touching any file.
    pub fn validate_text(contents: &str) -> Result<Self> {
        Self::parse(contents)
    }

    fn parse(contents: &str) -> Result<Self> {
        let document: toml::Value = toml::from_str(contents).context("invalid TOML")?;
        let has_cursor_table = document.get("cursor").is_some();
        let has_profiles = document
            .get("profiles")
            .and_then(toml::Value::as_table)
            .is_some_and(|profiles| !profiles.is_empty());
        let mut config: Self = document.try_into().context("invalid Rocky settings")?;
        merge_theme_defaults(&mut config.themes);
        if !has_cursor_table {
            config.cursor.style = config.cursor_style.clone();
        }
        if !has_profiles {
            let custom_theme = "user-custom".to_owned();
            config
                .themes
                .insert(custom_theme.clone(), Theme::from(&config.colors));
            config.active_profile = "default".to_owned();
            let mut profile = Profile::from_config(&config);
            profile.theme = custom_theme;
            config.profiles.insert("default".to_owned(), profile);
        }
        config.profiles.entry("default".to_owned()).or_default();
        config.validate();
        config.apply_profile(&config.active_profile.clone())?;
        config.validate_active();
        Ok(config)
    }

    pub fn foreground(&self) -> u32 {
        self.resolved_colors.foreground
    }

    pub fn background(&self) -> u32 {
        self.resolved_colors.background
    }

    pub fn cursor_color(&self) -> u32 {
        self.resolved_colors.cursor
    }

    pub fn selection_color(&self) -> u32 {
        self.resolved_colors.selection
    }

    pub fn selection_text_color(&self) -> u32 {
        self.resolved_colors.selection_text
    }

    pub fn terminal_cursor_style(&self) -> CursorStyle {
        CursorStyle {
            shape: CursorShape::Block,
            blinking: true,
        }
    }

    pub fn display_cursor_shape(&self, terminal_shape: CursorShape) -> CursorShape {
        match self.cursor.style.to_ascii_lowercase().as_str() {
            "underline" => CursorShape::Underline,
            "beam" => CursorShape::Beam,
            "block" | "block_blink" => CursorShape::Block,
            _ => terminal_shape,
        }
    }

    pub fn palette_color(&self, index: usize) -> u32 {
        if let Some(color) = self
            .resolved_colors
            .palette_256
            .as_ref()
            .and_then(|palette| palette.get(index))
        {
            return *color;
        }
        self.resolved_colors
            .palette
            .get(index)
            .copied()
            .unwrap_or_else(|| xterm_color(index.min(255)))
    }

    pub fn active_theme_name(&self) -> &str {
        self.profiles
            .get(&self.active_profile)
            .map(|profile| profile.theme.as_str())
            .unwrap_or("rocky-dark")
    }

    /// This configuration with the theme, colours and background of
    /// `other`: what the preferences preview while they are open.
    pub fn with_look_of(&self, other: &RockyConfig) -> RockyConfig {
        let mut config = self.clone();
        config.background = other.background.clone();
        config.colors = other.colors.clone();
        config.themes = other.themes.clone();
        config.resolved_colors = other.resolved_colors.clone();
        if let (Some(profile), Some(source)) = (
            config.profiles.get_mut(&config.active_profile),
            other.profiles.get(&other.active_profile),
        ) {
            profile.theme = source.theme.clone();
            profile.background = source.background.clone();
        }
        config
    }

    pub fn apply_profile(&mut self, name: &str) -> Result<()> {
        let profile = self
            .profiles
            .get(name)
            .cloned()
            .ok_or_else(|| anyhow!("unknown profile {name:?}"))?;
        self.active_profile = name.to_owned();
        self.font = profile.font;
        self.font_size = profile.font_size;
        self.typography = profile.typography;
        self.background = profile.background;
        self.cursor = profile.cursor;
        self.window_width = profile.window_width;
        self.window_height = profile.window_height;
        self.window_title = profile.window_title;
        self.scrollback_lines = profile.scrollback_lines;
        self.shell = profile.shell;
        self.shell_args = profile.shell_args;
        self.working_directory = profile.working_directory;
        self.keybindings = profile.keybindings;
        self.behavior = profile.behavior;
        let theme = self
            .themes
            .get(&profile.theme)
            .cloned()
            .or_else(|| {
                eprintln!(
                    "Rocky profile {name}: theme {:?} is missing; using Rocky Dark.",
                    profile.theme
                );
                self.themes.get("rocky-dark").cloned()
            })
            .ok_or_else(|| anyhow!("built-in Rocky Dark theme is unavailable"))?;
        self.colors = ColorConfig::from(&theme);
        self.validate_active();
        Ok(())
    }

    pub fn set_active_theme(&mut self, theme: &str) -> Result<()> {
        if !self.themes.contains_key(theme) {
            bail!("unknown theme {theme:?}");
        }
        let profile = self
            .profiles
            .get_mut(&self.active_profile)
            .ok_or_else(|| anyhow!("active profile is missing"))?;
        profile.theme = theme.to_owned();
        self.apply_profile(&self.active_profile.clone())
    }

    pub fn duplicate_theme(&mut self, source: &str, destination: &str) -> Result<()> {
        validate_name(destination)?;
        if self.themes.contains_key(destination) {
            bail!("theme {destination:?} already exists");
        }
        let theme = self
            .themes
            .get(source)
            .cloned()
            .ok_or_else(|| anyhow!("unknown theme {source:?}"))?;
        self.themes.insert(destination.to_owned(), theme);
        Ok(())
    }

    pub fn create_theme(&mut self, name: &str, source: &str) -> Result<()> {
        validate_name(name)?;
        if self.themes.contains_key(name) {
            bail!("theme {name:?} already exists");
        }
        let theme = self
            .themes
            .get(source)
            .cloned()
            .ok_or_else(|| anyhow!("unknown source theme {source:?}"))?;
        self.themes.insert(name.to_owned(), theme);
        Ok(())
    }

    pub fn import_theme(&mut self, name: &str, path: &Path) -> Result<()> {
        validate_name(name)?;
        if self.themes.contains_key(name) {
            bail!("theme {name:?} already exists");
        }
        let content = fs::read_to_string(path)
            .with_context(|| format!("could not read theme {}", path.display()))?;
        let mut theme: Theme = toml::from_str(&content).context("invalid theme TOML")?;
        theme.validate(name);
        self.themes.insert(name.to_owned(), theme);
        Ok(())
    }

    pub fn export_theme(&self, name: &str, path: &Path) -> Result<()> {
        let theme = self
            .themes
            .get(name)
            .ok_or_else(|| anyhow!("unknown theme {name:?}"))?;
        write_new_file(path, &toml::to_string_pretty(theme)?)
    }

    pub fn delete_theme(&mut self, name: &str) -> Result<()> {
        if Theme::builtins().contains_key(name) {
            bail!("built-in themes cannot be deleted");
        }
        if self.profiles.values().any(|profile| profile.theme == name) {
            bail!("theme {name:?} is still used by a profile");
        }
        self.themes
            .remove(name)
            .ok_or_else(|| anyhow!("unknown theme {name:?}"))?;
        Ok(())
    }

    pub fn duplicate_profile(&mut self, source: &str, destination: &str) -> Result<()> {
        validate_name(destination)?;
        if self.profiles.contains_key(destination) {
            bail!("profile {destination:?} already exists");
        }
        let profile = self
            .profiles
            .get(source)
            .cloned()
            .ok_or_else(|| anyhow!("unknown profile {source:?}"))?;
        self.profiles.insert(destination.to_owned(), profile);
        Ok(())
    }

    pub fn create_profile(&mut self, name: &str, source: &str) -> Result<()> {
        validate_name(name)?;
        if self.profiles.contains_key(name) {
            bail!("profile {name:?} already exists");
        }
        let profile = self
            .profiles
            .get(source)
            .cloned()
            .ok_or_else(|| anyhow!("unknown source profile {source:?}"))?;
        self.profiles.insert(name.to_owned(), profile);
        Ok(())
    }

    pub fn import_profile(&mut self, name: &str, path: &Path) -> Result<()> {
        validate_name(name)?;
        if self.profiles.contains_key(name) {
            bail!("profile {name:?} already exists");
        }
        let content = fs::read_to_string(path)
            .with_context(|| format!("could not read profile {}", path.display()))?;
        let mut profile: Profile = toml::from_str(&content).context("invalid profile TOML")?;
        validate_profile(name, &mut profile, &self.themes);
        self.profiles.insert(name.to_owned(), profile);
        Ok(())
    }

    pub fn export_profile(&self, name: &str, path: &Path) -> Result<()> {
        let profile = self
            .profiles
            .get(name)
            .ok_or_else(|| anyhow!("unknown profile {name:?}"))?;
        write_new_file(path, &toml::to_string_pretty(profile)?)
    }

    pub fn delete_profile(&mut self, name: &str) -> Result<()> {
        if name == "default" {
            bail!("the default profile cannot be deleted");
        }
        if self.active_profile == name {
            bail!("switch to another profile before deleting the active profile");
        }
        self.profiles
            .remove(name)
            .ok_or_else(|| anyhow!("unknown profile {name:?}"))?;
        Ok(())
    }

    /// Saves the configuration, merging it into the existing file so the
    /// user's comments, key order and unknown keys survive. The first save
    /// over an existing file keeps a `rocky.toml.bak` copy.
    pub fn save(&self) -> Result<()> {
        let path = config_path().ok_or_else(|| anyhow!("no config directory is available"))?;
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let serialized = toml::to_string_pretty(self)?;
        let original = match fs::read_to_string(path) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let contents = match &original {
            Some(original) => {
                let mut document = original.parse::<toml_edit::DocumentMut>().context(
                    "the existing configuration is not valid TOML; it was left untouched",
                )?;
                let fresh = serialized.parse::<toml_edit::DocumentMut>()?;
                merge_toml_table(document.as_table_mut(), fresh.as_table(), &[]);
                document.to_string()
            }
            None => serialized,
        };
        Self::parse(&contents).context("refusing to write a configuration that does not load")?;
        if let Some(original) = &original {
            let backup = path.with_extension("toml.bak");
            if !backup.exists() {
                fs::write(&backup, original)
                    .with_context(|| format!("could not write backup {}", backup.display()))?;
            }
        }
        write_atomically(path, &contents)
    }

    fn validate(&mut self) {
        merge_theme_defaults(&mut self.themes);
        for (name, theme) in &mut self.themes {
            theme.validate(name);
        }
        for (name, profile) in &mut self.profiles {
            validate_profile(name, profile, &self.themes);
        }
        if !self.profiles.contains_key(&self.active_profile) {
            eprintln!(
                "Rocky config: active profile {:?} does not exist; using default.",
                self.active_profile
            );
            self.active_profile = "default".to_owned();
        }
    }

    fn validate_active(&mut self) {
        if self.font.trim().is_empty() {
            eprintln!("Rocky config: font path is empty; using the default font.");
            self.font = DEFAULT_FONT.to_owned();
        }
        if !self.font_size.is_finite() || !(6.0..=48.0).contains(&self.font_size) {
            eprintln!("Rocky config: font_size must be 6-48; using 14.");
            self.font_size = 14.0;
        }
        if !(400..=5000).contains(&self.window_width) {
            eprintln!("Rocky config: window_width must be 400-5000; using 1100.");
            self.window_width = 1100;
        }
        if !(300..=5000).contains(&self.window_height) {
            eprintln!("Rocky config: window_height must be 300-5000; using 700.");
            self.window_height = 700;
        }
        if self.scrollback_lines > 1_000_000 {
            eprintln!("Rocky config: scrollback_lines exceeds 1000000; using 10000.");
            self.scrollback_lines = 10_000;
        }
        if self.window_title.trim().is_empty() {
            eprintln!("Rocky config: window_title is empty; using Rocky Terminal.");
            self.window_title = "Rocky Terminal".to_owned();
        }
        if self
            .shell
            .as_deref()
            .is_some_and(|shell| shell.trim().is_empty())
        {
            eprintln!("Rocky config: empty shell path; using the login shell.");
            self.shell = None;
        }
        if self.working_directory.as_deref().is_some_and(str::is_empty) {
            self.working_directory = None;
        }
        self.cursor.validate();
        self.background.validate();
        self.typography.validate();
        self.colors = self
            .themes
            .get(self.active_theme_name())
            .map(ColorConfig::from)
            .unwrap_or_default();
        self.resolved_colors = ResolvedColors::from_config(&self.colors);
        self.keybindings.validate("active");
        let behavior_owner = self.active_profile.clone();
        self.behavior.validate(&behavior_owner);
    }
}

impl TerminalBehavior {
    fn validate(&mut self, profile: &str) {
        let defaults = Self::default();
        let term_valid = !self.term.is_empty()
            && self.term.len() <= 64
            && self
                .term
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
        if !term_valid {
            eprintln!("Rocky profile {profile}: invalid behavior.term; using xterm-256color.");
            self.term = defaults.term.clone();
        }
        self.env.retain(|key, value| {
            let valid = !key.is_empty()
                && !key.contains('=')
                && !key.contains('\0')
                && !value.contains('\0');
            if !valid {
                eprintln!(
                    "Rocky profile {profile}: ignoring invalid environment variable {key:?}."
                );
            }
            valid
        });
        if !(1..=50).contains(&self.wheel_scroll_lines) {
            self.wheel_scroll_lines = defaults.wheel_scroll_lines;
        }
        if self.padding > 64 {
            self.padding = defaults.padding;
        }
        if !(1..=16).contains(&self.divider_width) {
            self.divider_width = defaults.divider_width;
        }
        if !self.unfocused_dim.is_finite() || !(0.0..=0.6).contains(&self.unfocused_dim) {
            self.unfocused_dim = 0.0;
        }
        if !(10..=480).contains(&self.max_fps) {
            self.max_fps = defaults.max_fps;
        }
        if self.word_separators.chars().count() > 128 {
            self.word_separators = defaults.word_separators;
        }
        if self.notify_command_seconds > 86_400 {
            self.notify_command_seconds = defaults.notify_command_seconds;
        }
        if !matches!(self.right_click.as_str(), "menu" | "paste" | "none") {
            eprintln!(
                "Rocky profile {profile}: behavior.right_click must be menu, paste or none; using menu."
            );
            self.right_click = defaults.right_click;
        }
    }
}

impl CursorConfig {
    fn validate(&mut self) {
        if !matches!(
            self.style.to_ascii_lowercase().as_str(),
            "terminal" | "block" | "block_blink" | "underline" | "beam"
        ) {
            eprintln!("Rocky config: unsupported cursor.style; using terminal.");
            self.style = "terminal".to_owned();
        }
        if !(100..=2000).contains(&self.interval_ms) {
            eprintln!("Rocky config: cursor.interval_ms must be 100-2000; using 530.");
            self.interval_ms = 530;
        }
    }
}

impl TypographyConfig {
    fn validate(&mut self) {
        if !self.horizontal_spacing.is_finite() || !(-8.0..=16.0).contains(&self.horizontal_spacing)
        {
            eprintln!("Rocky config: invalid typography.horizontal_spacing; using 0.");
            self.horizontal_spacing = 0.0;
        }
        if !self.vertical_spacing.is_finite() || !(-8.0..=16.0).contains(&self.vertical_spacing) {
            eprintln!("Rocky config: invalid typography.vertical_spacing; using 0.");
            self.vertical_spacing = 0.0;
        }
        if self
            .line_height
            .is_some_and(|height| !height.is_finite() || !(6.0..=96.0).contains(&height))
        {
            eprintln!("Rocky config: invalid typography.line_height; using the font default.");
            self.line_height = None;
        }
        if !matches!(
            self.alignment.to_ascii_lowercase().as_str(),
            "top" | "center" | "bottom"
        ) {
            eprintln!("Rocky config: invalid typography.alignment; using center.");
            self.alignment = "center".to_owned();
        }
        if !matches!(
            self.font_weight.to_ascii_lowercase().as_str(),
            "normal" | "bold"
        ) {
            eprintln!("Rocky config: font_weight must be normal or bold; using normal.");
            self.font_weight = "normal".to_owned();
        }
        for face in [
            &mut self.bold_font,
            &mut self.italic_font,
            &mut self.bold_italic_font,
        ] {
            if face.as_deref().is_some_and(|value| value.trim().is_empty()) {
                *face = None;
            }
        }
        self.fallback_fonts.retain(|font| !font.trim().is_empty());
        self.fallback_fonts.truncate(16);
    }
}

fn validate_profile(name: &str, profile: &mut Profile, themes: &BTreeMap<String, Theme>) {
    if profile.font.trim().is_empty() {
        eprintln!("Rocky profile {name}: font is empty; using the default.");
        profile.font = DEFAULT_FONT.to_owned();
    }
    if !profile.font_size.is_finite() || !(6.0..=48.0).contains(&profile.font_size) {
        eprintln!("Rocky profile {name}: font_size must be 6-48; using 14.");
        profile.font_size = 14.0;
    }
    if !themes.contains_key(&profile.theme) {
        eprintln!(
            "Rocky profile {name}: unknown theme {:?}; using Rocky Dark.",
            profile.theme
        );
        profile.theme = "rocky-dark".to_owned();
    }
    if !(400..=5000).contains(&profile.window_width) {
        eprintln!("Rocky profile {name}: invalid window_width; using 1100.");
        profile.window_width = 1100;
    }
    if !(300..=5000).contains(&profile.window_height) {
        eprintln!("Rocky profile {name}: invalid window_height; using 700.");
        profile.window_height = 700;
    }
    if profile.scrollback_lines > 1_000_000 {
        eprintln!("Rocky profile {name}: scrollback exceeds limit; using 10000.");
        profile.scrollback_lines = 10_000;
    }
    if profile.window_title.trim().is_empty() {
        eprintln!("Rocky profile {name}: window_title is empty; using Rocky Terminal.");
        profile.window_title = "Rocky Terminal".to_owned();
    }
    profile.cursor.validate();
    profile.background.validate();
    profile.typography.validate();
    if profile
        .shell
        .as_deref()
        .is_some_and(|shell| shell.trim().is_empty())
    {
        profile.shell = None;
    }
    if profile
        .working_directory
        .as_deref()
        .is_some_and(str::is_empty)
    {
        profile.working_directory = None;
    }
    profile.keybindings.validate(name);
    profile.behavior.validate(name);
}

fn merge_theme_defaults(themes: &mut BTreeMap<String, Theme>) {
    for (name, theme) in Theme::builtins() {
        themes.entry(name).or_insert(theme);
    }
}

fn write_default_config(path: &Path, config: &RockyConfig) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "config path has no parent",
        )
    })?;
    fs::create_dir_all(parent)?;
    let contents =
        toml::to_string_pretty(config).map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(error),
    };
    file.write_all(contents.as_bytes())
}

fn write_new_file(path: &Path, contents: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| {
            format!(
                "could not create {} (existing files are never replaced)",
                path.display()
            )
        })?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        bail!("name must contain 1-64 ASCII letters, digits, '-' or '_'");
    }
    Ok(())
}

fn legacy_cursor_style() -> String {
    "block".to_owned()
}

pub fn config_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("XDG_CONFIG_HOME") {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return Some(path.join("rocky/rocky.toml"));
        }
        eprintln!("Rocky config: XDG_CONFIG_HOME must be absolute; falling back to HOME.");
    }
    env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/rocky/rocky.toml"))
}

/// Merges `source` into `target`, changing only values that differ so
/// comments and formatting in `target` are kept. Named collections
/// (`themes`, `profiles`) also lose entries that `source` no longer has.
fn merge_toml_table(target: &mut toml_edit::Table, source: &toml_edit::Table, path: &[&str]) {
    use toml_edit::Item;
    for (key, item) in source.iter() {
        match (target.get_mut(key), item) {
            (Some(Item::Table(existing)), Item::Table(new)) => {
                let mut child = path.to_vec();
                child.push(key);
                merge_toml_table(existing, new, &child);
            }
            (Some(Item::Value(existing)), Item::Value(new)) => {
                let mut current = existing.clone();
                current.decor_mut().clear();
                let mut fresh = new.clone();
                fresh.decor_mut().clear();
                if current.to_string() != fresh.to_string() {
                    let decor = existing.decor().clone();
                    *existing = fresh;
                    *existing.decor_mut() = decor;
                }
            }
            _ => {
                target.insert(key, item.clone());
            }
        }
    }
    if matches!(path, [collection] if *collection == "themes" || *collection == "profiles") {
        let stale = target
            .iter()
            .map(|(key, _)| key.to_owned())
            .filter(|key| !source.contains_key(key))
            .collect::<Vec<_>>();
        for key in stale {
            target.remove(&key);
        }
    }
}

/// Parses `#rrggbb` into a packed 0RGB color.
pub fn parse_hex_color(value: &str) -> Option<u32> {
    is_hex_color(value).then(|| parse_color(value, 0))
}

/// Content hash used to notice configuration changes on disk.
pub fn file_fingerprint(path: &Path) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let contents = fs::read(path).ok()?;
    let mut hasher = DefaultHasher::new();
    contents.hash(&mut hasher);
    Some(hasher.finish())
}

pub fn is_executable(path: &Path) -> bool {
    is_executable_file(path)
}

/// Expands a leading `~` to the home directory.
pub fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if path == "~"
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    PathBuf::from(path)
}

/// Replaces `path` atomically with `contents` (write to a temporary file in
/// the same directory, flush, then rename), keeping the file's permissions.
pub fn write_atomically(path: &Path, contents: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("config path has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("rocky.toml"),
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .with_context(|| format!("could not create {}", temporary.display()))?;
    let result = (|| -> Result<()> {
        file.write_all(contents.as_bytes())?;
        if let Ok(metadata) = fs::metadata(path) {
            file.set_permissions(metadata.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&temporary, path)
            .with_context(|| format!("could not update {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn parse_color(value: &str, fallback: u32) -> u32 {
    Rgb::from_str(value)
        .map(|rgb| (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b))
        .unwrap_or(fallback)
}

fn xterm_color(index: usize) -> u32 {
    if index < 16 {
        const BASE: [u32; 16] = [
            0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0,
            0x808080, 0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
        ];
        return BASE[index];
    }
    if index < 232 {
        let cube = index - 16;
        let level = |component: usize| {
            if component == 0 {
                0
            } else {
                55 + component * 40
            }
        };
        return (level(cube / 36) as u32) << 16
            | (level((cube / 6) % 6) as u32) << 8
            | level(cube % 6) as u32;
    }
    let shade = (8 + (index.min(255) - 232) * 10) as u32;
    (shade << 16) | (shade << 8) | shade
}

pub fn valid_keybinding(binding: &str) -> bool {
    crate::input::bindings::valid_binding(binding)
}

pub fn run_cli(args: &[String]) -> Result<bool> {
    if args.is_empty() {
        return Ok(false);
    }

    match args {
        [arg] if arg == "--help" || arg == "-h" || arg == "help" => {
            print_general_help();
            return Ok(true);
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("rocky {}", env!("CARGO_PKG_VERSION"));
            return Ok(true);
        }
        [arg] if arg == "--config" => {
            let path =
                config_path().ok_or_else(|| anyhow!("could not determine the config path"))?;
            println!("{}", path.display());
            return Ok(true);
        }
        [arg] if arg == "doctor" => {
            run_doctor();
            return Ok(true);
        }
        [arg] if arg == "capabilities" => {
            print_capabilities();
            return Ok(true);
        }
        [arg] if arg == "themes" || arg == "profiles" => {}
        [command]
            if command == "theme"
                || command == "profile"
                || command == "config"
                || command == "doctor"
                || command == "capabilities" =>
        {
            print_command_help(command);
            return Ok(true);
        }
        [command, flag]
            if (command == "theme"
                || command == "profile"
                || command == "config"
                || command == "doctor"
                || command == "capabilities")
                && (flag == "--help" || flag == "-h" || flag == "help") =>
        {
            print_command_help(command);
            return Ok(true);
        }
        [kind, operation, flag]
            if (kind == "theme" || kind == "profile" || kind == "config")
                && (flag == "--help" || flag == "-h") =>
        {
            print_operation_help(kind, operation);
            return Ok(true);
        }
        [command, subcommand]
            if command == "help"
                && (subcommand == "theme"
                    || subcommand == "profile"
                    || subcommand == "config"
                    || subcommand == "doctor"
                    || subcommand == "capabilities") =>
        {
            print_command_help(subcommand);
            return Ok(true);
        }
        _ => {}
    }

    let mut config = RockyConfig::load_or_create();
    match args {
        [command] if command == "themes" => {
            println!("Themes (active: {}):", config.active_theme_name());
            for name in config.themes.keys() {
                println!("{name}");
            }
        }
        [command] if command == "profiles" => {
            println!("Profiles (active: {}):", config.active_profile);
            for name in config.profiles.keys() {
                println!("{name}");
            }
        }
        [kind, operation, name] if kind == "theme" && operation == "set" => {
            config.set_active_theme(name)?;
            config.save()?;
            println!("Active theme: {name}");
        }
        [kind, operation, name] if kind == "theme" && operation == "create" => {
            config.create_theme(name, "rocky-dark")?;
            config.save()?;
            println!("Created theme {name:?} from rocky-dark. Edit it in --config.");
        }
        [kind, operation, name, from_flag, source]
            if kind == "theme" && operation == "create" && from_flag == "--from" =>
        {
            config.create_theme(name, source)?;
            config.save()?;
            println!("Created theme {name:?} from {source}. Edit it in --config.");
        }
        [kind, operation, source, destination]
            if (kind == "theme" || kind == "profile") && operation == "duplicate" =>
        {
            if kind == "theme" {
                config.duplicate_theme(source, destination)?;
            } else {
                config.duplicate_profile(source, destination)?;
            }
            config.save()?;
        }
        [kind, operation, name] if kind == "profile" && operation == "create" => {
            config.create_profile(name, "default")?;
            config.save()?;
            println!("Created profile {name:?} from default. Edit it in --config.");
        }
        [kind, operation, name, from_flag, source]
            if kind == "profile" && operation == "create" && from_flag == "--from" =>
        {
            config.create_profile(name, source)?;
            config.save()?;
            println!("Created profile {name:?} from {source}. Edit it in --config.");
        }
        [kind, operation, name]
            if (kind == "theme" || kind == "profile") && operation == "edit" =>
        {
            let exists = if kind == "theme" {
                config.themes.contains_key(name)
            } else {
                config.profiles.contains_key(name)
            };
            if !exists {
                bail!("unknown {kind} {name:?}");
            }
            edit_config()?;
        }
        [command, operation] if command == "config" && operation == "path" => {
            let path =
                config_path().ok_or_else(|| anyhow!("could not determine the config path"))?;
            println!("{}", path.display());
        }
        [command, operation] if command == "config" && operation == "edit" => edit_config()?,
        [kind, operation, name, path]
            if (kind == "theme" || kind == "profile") && operation == "export" =>
        {
            if kind == "theme" {
                config.export_theme(name, Path::new(path))?;
            } else {
                config.export_profile(name, Path::new(path))?;
            }
        }
        [kind, operation, name, path]
            if (kind == "theme" || kind == "profile") && operation == "import" =>
        {
            if kind == "theme" {
                config.import_theme(name, Path::new(path))?;
            } else {
                config.import_profile(name, Path::new(path))?;
            }
            config.save()?;
        }
        [kind, operation, name]
            if (kind == "theme" || kind == "profile") && operation == "delete" =>
        {
            if kind == "theme" {
                config.delete_theme(name)?;
            } else {
                config.delete_profile(name)?;
            }
            config.save()?;
        }
        [kind, operation, name] if kind == "profile" && operation == "use" => {
            config.apply_profile(name)?;
            config.save()?;
            println!("Active profile: {name}");
        }
        _ => {
            bail!(
                "invalid command or arguments; try `rocky --help` or `rocky {}`",
                command_for_args(args)
            );
        }
    }
    Ok(true)
}

fn command_for_args(args: &[String]) -> &str {
    match args.first().map(String::as_str) {
        Some("theme") => "theme --help",
        Some("profile") => "profile --help",
        Some("config") => "config --help",
        Some("doctor") => "doctor --help",
        Some("capabilities") => "capabilities --help",
        _ => "--help",
    }
}

fn run_doctor() {
    let mut warnings = 0usize;
    println!("Rocky Doctor {}", env!("CARGO_PKG_VERSION"));
    doctor_result(
        &mut warnings,
        "platform",
        true,
        format!("{} {}", env::consts::OS, env::consts::ARCH),
    );

    let wayland = env::var_os("WAYLAND_DISPLAY");
    let x11 = env::var_os("DISPLAY");
    let (session_ok, session) = match (wayland, x11) {
        (Some(display), _) => (true, format!("Wayland ({})", display.to_string_lossy())),
        (None, Some(display)) => (true, format!("X11 ({})", display.to_string_lossy())),
        (None, None) => (false, "no Wayland or X11 display detected".to_owned()),
    };
    doctor_result(&mut warnings, "display", session_ok, session);
    doctor_result(
        &mut warnings,
        "renderer",
        true,
        "softbuffer CPU renderer with fontdue".to_owned(),
    );

    let mut config = None;
    match config_path() {
        Some(path) if path.is_file() => match RockyConfig::load_for_reload(&path) {
            Ok(loaded) => {
                doctor_result(
                    &mut warnings,
                    "configuration",
                    true,
                    format!("valid TOML at {}", path.display()),
                );
                doctor_result(
                    &mut warnings,
                    "active profile",
                    true,
                    format!(
                        "{} / theme {}",
                        loaded.active_profile,
                        loaded.active_theme_name()
                    ),
                );
                config = Some(loaded);
            }
            Err(error) => {
                doctor_result(
                    &mut warnings,
                    "configuration",
                    false,
                    format!("{} ({error:#}); doctor did not modify it", path.display()),
                );
            }
        },
        Some(path) => println!(
            "[info] configuration: {} does not exist; doctor will not create it",
            path.display()
        ),
        None => doctor_result(
            &mut warnings,
            "configuration",
            false,
            "HOME and XDG_CONFIG_HOME are unset".to_owned(),
        ),
    }

    let configured_font = config
        .as_ref()
        .map(|config| config.font.as_str())
        .unwrap_or(DEFAULT_FONT);
    let fallback_fonts = [
        configured_font,
        DEFAULT_FONT,
        "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];
    let usable_font = fallback_fonts
        .iter()
        .find(|font| Path::new(font).is_file())
        .copied();
    doctor_result(
        &mut warnings,
        "font candidate",
        usable_font.is_some(),
        usable_font.map_or_else(
            || "no known font file found".to_owned(),
            |font| format!("{font} (file existence only; rendering validates it at startup)"),
        ),
    );

    let shell = config
        .as_ref()
        .and_then(|config| config.shell.clone())
        .or_else(|| env::var("SHELL").ok())
        .unwrap_or_else(|| "/bin/sh".to_owned());
    doctor_result(&mut warnings, "shell", executable_available(&shell), shell);

    if env::var_os("WAYLAND_DISPLAY").is_some() {
        doctor_result(
            &mut warnings,
            "Wayland clipboard",
            executable_available("wl-copy") && executable_available("wl-paste"),
            "wl-copy and wl-paste".to_owned(),
        );
    } else {
        println!("[info] clipboard: arboard is available as the non-Wayland backend");
    }
    println!(
        "[{}] terminal-browser: {}",
        if executable_available("terminal-browser") {
            "ok"
        } else {
            "info"
        },
        if executable_available("terminal-browser") {
            "found in PATH"
        } else {
            "not installed (optional)"
        }
    );
    let fontconfig = crate::renderer::fonts::fontconfig_available();
    doctor_result(
        &mut warnings,
        "fontconfig",
        fontconfig,
        if fontconfig {
            "fc-match available: font names and per-glyph fallback work".to_owned()
        } else {
            "fc-match not found: only font file paths work and there is no glyph fallback"
                .to_owned()
        },
    );
    match env::var_os("XDG_RUNTIME_DIR") {
        Some(directory) => println!(
            "[ok] remote control: sockets in {}/rocky",
            PathBuf::from(directory).display()
        ),
        None => doctor_result(
            &mut warnings,
            "remote control",
            false,
            "XDG_RUNTIME_DIR is unset; `rocky ctl` and `rocky browser --split` are unavailable"
                .to_owned(),
        ),
    }
    println!(
        "[{}] xdg-open: {}",
        if executable_available("xdg-open") {
            "ok"
        } else {
            "info"
        },
        if executable_available("xdg-open") {
            "Ctrl+click opens links"
        } else {
            "not installed; links cannot be opened (optional)"
        }
    );
    println!(
        "Summary: {warnings} warning(s). Run `rocky capabilities` for exact feature coverage."
    );
}

fn doctor_result(warnings: &mut usize, label: &str, ok: bool, detail: String) {
    if !ok {
        *warnings += 1;
    }
    println!("[{}] {label}: {detail}", if ok { "ok" } else { "warn" });
}

fn executable_available(program: &str) -> bool {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return is_executable_file(path);
    }
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|directory| is_executable_file(&directory.join(program)))
    })
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn print_capabilities() {
    println!("Rocky capabilities {}", env!("CARGO_PKG_VERSION"));
    let lines = [
        (
            "VT engine",
            "alacritty_terminal 0.26 parser/grid; Rocky's own PTY I/O loop (graphics run in stream order)",
        ),
        (
            "Process",
            "real PTY per pane; TERM, COLORTERM=truecolor, TERM_PROGRAM=rocky, ROCKY_SESSION_ID, ROCKY_SOCKET; terminal hung up on close (SIGHUP; a child that keeps running is never waited for on the UI thread); orderly exit on SIGTERM/SIGINT/SIGHUP",
        ),
        (
            "Renderer",
            "softbuffer CPU surface; fontdue rasterization; full-frame redraw only when something changed, paced by max_fps (measure with `rocky debug render-bench`)",
        ),
        (
            "Colors",
            "ANSI 16, xterm 256, true color, OSC 4/10/11/12 queries, dim, reverse, hidden",
        ),
        (
            "Text",
            "UTF-8, wide (CJK) cells, combining marks; grapheme cluster mode (DEC 2027, used by Neovim); bidirectional display of Hebrew/Arabic rows on the primary screen (UAX #9, logical grid kept) with joined Arabic; bold/italic/bold-italic faces; per-glyph fontconfig fallback; built-in box drawing, blocks, braille, powerline",
        ),
        (
            "Not supported",
            "right-to-left paragraphs and application bidi modes (paragraphs are always left to right; the alternate screen is never reordered), COLR vector colour fonts, GPU rendering (see docs/typography.md)",
        ),
        (
            "Decorations",
            "underline (single, double, curly, dotted, dashed), strikeout, underline colors, OSC 8 hyperlinks",
        ),
        (
            "Keyboard",
            "xterm modifier encoding, application cursor/keypad, Kitty keyboard protocol (all flags), IME preedit and commit",
        ),
        (
            "Queries",
            "DA1 (VT220 + ANSI colour), DA2, DSR, DECRQM (incl. 2027), OSC 4/10/11 colours, Kitty keyboard flags, Kitty graphics, XTWINOPS 14t/16t/18t, XTVERSION, XTGETTCAP (TN, Co)",
        ),
        (
            "Mouse",
            "X10/normal/button/any-motion reporting, SGR and UTF-8 encodings, alternate scroll, Shift bypass; selection (word, line, block), Ctrl+click links",
        ),
        (
            "Clipboard",
            "CLIPBOARD and PRIMARY via wl-copy/wl-paste on Wayland, arboard on X11; bracketed paste; OSC 52 write (read opt-in)",
        ),
        (
            "Tabs/panes",
            "nested splits, draggable dividers, zoom, directional focus, reordering, close confirmation for running programs",
        ),
        (
            "Search",
            "regex-escaped incremental search in scrollback (Ctrl+Shift+F)",
        ),
        (
            "Shell integration",
            "OSC 133 prompt marks (A/B/C/D, cmdline/cmdline_url) stored in the grid: jump between prompts, copy the last command's output, exit status, notification when a long hidden command finishes; zsh loaded automatically, fish 4 built in, bash via `rocky shell-integration bash`",
        ),
        (
            "Desktop",
            "OSC 9 / OSC 777 notifications and finished-command notifications via notify-send; urgency hint; activity dot on tabs; automatic tab titles (program and directory)",
        ),
        (
            "Menus/session",
            "command palette (Ctrl+Shift+P), right-click context menus for the terminal and tabs, tab rename (Ctrl+Shift+R, double click), close other tabs; optional session restore (tabs, splits, ratios, directories, names) from $XDG_STATE_HOME/rocky/session.toml",
        ),
        (
            "Themes/background",
            "Theme section in preferences: theme list with live preview; background image (PNG, JPEG, WebP) chosen with the desktop file chooser, on/off without losing the path, cover/contain/stretch/center/tile, opacity and brightness sliders, WCAG 4.5:1 text-contrast guard; drawn behind text, cursor and selection",
        ),
        (
            "Remote control",
            "`rocky ctl` over a per-user Unix socket: ls, split, new-tab, focus, send-text, close",
        ),
        (
            "Kitty graphics",
            "a=t/T/p/d/q; animation: a=f frames (r, c, Y, X, z), a=c compose, a=a control (s, c, r+z, v), d=f/F; relative placements P/Q with H/V (parents may be virtual U=1 placements); f=24/32/100; t=d/f/t/s; o=z; chunking; i/I/p ids; crop, offsets, c/r scaling, z-index above/below text; C=1; Unicode placeholders (U=1); responses as kitty sends them (none for a=d or a successful a=a) and q=1/2; new data for an image id deletes its placements; images scroll with text into scrollback",
        ),
        (
            "Kitty not supported",
            "virtual (U=1) parents are looked up on screen and up to one screen above it; a child whose parent is farther up in the scrollback is not drawn or reached by position-based deletes",
        ),
        (
            "Rendering",
            "CPU, damage tracking (only changed rows are redrawn and presented); colour emoji from bitmap fonts (CBDT/sbix) incl. ZWJ/skin-tone/flag/keycap/VS16 sequences as one glyph; optional ligatures (rustybuzz, cell grid kept); Indic, Sinhala, Tibetan, Myanmar and Khmer clusters shaped on their cells; Arabic joined in right-to-left runs; IME preedit at the cursor, cursor area reported to the input method; no window transparency (softbuffer surface is opaque)",
        ),
        (
            "terminal-browser",
            "runs in a pane via Kitty graphics over shared memory; `rocky browser URL --split right` opens it in a new Rocky pane",
        ),
    ];
    for (name, detail) in lines {
        println!("{name:<20} {detail}");
    }
}

fn edit_config() -> Result<()> {
    let path = config_path().ok_or_else(|| anyhow!("could not determine the config path"))?;
    let editor = env::var_os("VISUAL")
        .or_else(|| env::var_os("EDITOR"))
        .ok_or_else(|| anyhow!("set VISUAL or EDITOR to edit the Rocky configuration"))?;
    let status = Command::new(&editor)
        .arg(&path)
        .status()
        .with_context(|| format!("could not launch editor {:?}", editor))?;
    if !status.success() {
        bail!("editor exited with {status}");
    }
    Ok(())
}

fn print_general_help() {
    println!(
        "Rocky Terminal {}\n\
         Usage: rocky [OPTIONS] [COMMAND]\n\n\
         Options:\n\
           -h, --help       Show help\n\
               --version    Show version\n\
               --config     Print the config file path\n\n\
         Commands:\n\
           themes           List themes\n\
           theme            Manage themes (rocky theme --help)\n\
           profiles         List profiles\n\
           profile          Manage profiles (rocky profile --help)\n\
           config           Show or edit configuration (rocky config --help)\n\
           doctor           Diagnose runtime environment (rocky doctor --help)\n\
           capabilities     List implemented terminal features\n\
           browser [URL]    Open terminal-browser here, or in a new pane with --split DIR\n\
           ctl              Control the running Rocky window (rocky ctl --help)\n\
           shell-integration SHELL  Print the prompt-mark script for bash, zsh or fish\n\
           debug            Diagnostics: render-bench (rocky debug --help)\n\n\
         Run `rocky <command> --help` for command-specific help.",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_command_help(command: &str) {
    match command {
        "theme" => println!(
            "Usage: rocky theme <COMMAND>\n\n\
             Commands:\n\
               set NAME                         Activate a theme\n\
               create NAME [--from SOURCE]      Create a custom theme\n\
               duplicate SOURCE NAME            Duplicate a theme\n\
               edit NAME                        Edit the config in $VISUAL/$EDITOR\n\
               import NAME FILE                 Import a TOML theme\n\
               export NAME FILE                 Export a TOML theme (does not overwrite)\n\
               delete NAME                      Delete an unused custom theme\n\n\
             Use `rocky theme <command> --help` for details."
        ),
        "profile" => println!(
            "Usage: rocky profile <COMMAND>\n\n\
             Commands:\n\
               use NAME                         Activate a profile\n\
               create NAME [--from SOURCE]      Create a custom profile\n\
               duplicate SOURCE NAME            Duplicate a profile\n\
               edit NAME                        Edit the config in $VISUAL/$EDITOR\n\
               import NAME FILE                 Import a TOML profile\n\
               export NAME FILE                 Export a TOML profile (does not overwrite)\n\
               delete NAME                      Delete an inactive custom profile\n\n\
             Use `rocky profile <command> --help` for details."
        ),
        "config" => println!(
            "Usage: rocky config <COMMAND>\n\n\
             Commands:\n\
               path                             Print the config file path\n\
               edit                             Open the config in $VISUAL/$EDITOR\n\n\
             `rocky --config` is an alias for `rocky config path`."
        ),
        "doctor" => println!(
            "Usage: rocky doctor\n\n\
             Inspect Rocky's configuration, display session, shell, font and optional integrations.\n\
             This command is read-only and never creates or changes the config file."
        ),
        "capabilities" => println!(
            "Usage: rocky capabilities\n\n\
             List the terminal engine, renderer and currently implemented feature boundaries."
        ),
        _ => print_general_help(),
    }
}

fn print_operation_help(kind: &str, operation: &str) {
    let usage = match (kind, operation) {
        ("theme", "set") => {
            "Usage: rocky theme set NAME\nActivate a known theme in the active profile."
        }
        ("theme", "create") => {
            "Usage: rocky theme create NAME [--from SOURCE]\nCreate from rocky-dark by default; edit the resulting theme in rocky.toml."
        }
        ("theme", "duplicate") => {
            "Usage: rocky theme duplicate SOURCE NAME\nCopy a theme to a new custom name."
        }
        ("theme", "import") => {
            "Usage: rocky theme import NAME FILE\nImport a TOML theme without replacing an existing theme."
        }
        ("theme", "export") => {
            "Usage: rocky theme export NAME FILE\nExport a TOML theme; existing files are not replaced."
        }
        ("theme", "delete") => "Usage: rocky theme delete NAME\nDelete an unused custom theme.",
        ("theme", "edit") => {
            "Usage: rocky theme edit NAME\nOpen rocky.toml in $VISUAL/$EDITOR to edit the named theme."
        }
        ("profile", "use") => "Usage: rocky profile use NAME\nActivate a known profile.",
        ("profile", "create") => {
            "Usage: rocky profile create NAME [--from SOURCE]\nCreate from default by default; edit the resulting profile in rocky.toml."
        }
        ("profile", "duplicate") => {
            "Usage: rocky profile duplicate SOURCE NAME\nCopy a profile to a new custom name."
        }
        ("profile", "import") => {
            "Usage: rocky profile import NAME FILE\nImport a TOML profile without replacing an existing profile."
        }
        ("profile", "export") => {
            "Usage: rocky profile export NAME FILE\nExport a TOML profile; existing files are not replaced."
        }
        ("profile", "delete") => {
            "Usage: rocky profile delete NAME\nDelete an inactive custom profile; default cannot be deleted."
        }
        ("profile", "edit") => {
            "Usage: rocky profile edit NAME\nOpen rocky.toml in $VISUAL/$EDITOR to edit the named profile."
        }
        ("config", "path") => "Usage: rocky config path\nPrint the config file path.",
        ("config", "edit") => "Usage: rocky config edit\nOpen the config in $VISUAL/$EDITOR.",
        _ => {
            print_command_help(kind);
            return;
        }
    };
    println!("{usage}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_config_falls_back_without_rewriting_it() {
        let directory = test_directory();
        let path = directory.join("rocky.toml");
        fs::write(&path, "font_size = [").unwrap();

        let loaded = RockyConfig::load_path(&path);

        assert_eq!(loaded.font_size, RockyConfig::default().font_size);
        assert_eq!(fs::read_to_string(&path).unwrap(), "font_size = [");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn legacy_flat_settings_and_colors_migrate_to_a_named_profile() {
        let loaded = RockyConfig::parse(
            r##"
font_size = 19.0
cursor_style = "beam"
[colors]
background = "#101112"
"##,
        )
        .unwrap();
        assert_eq!(loaded.font_size, 19.0);
        assert_eq!(loaded.cursor.style, "beam");
        assert_eq!(loaded.active_theme_name(), "user-custom");
        assert_eq!(loaded.background(), 0x00101112);
    }

    #[test]
    fn profile_selection_applies_font_theme_and_cursor_settings() {
        let mut config = RockyConfig::default();
        config.profiles.insert(
            "development".to_owned(),
            Profile {
                font_size: 18.0,
                theme: "nord".to_owned(),
                cursor: CursorConfig {
                    style: "beam".to_owned(),
                    ..CursorConfig::default()
                },
                ..Profile::default()
            },
        );

        config.apply_profile("development").unwrap();

        assert_eq!(config.font_size, 18.0);
        assert_eq!(config.background(), 0x002e3440);
        assert_eq!(config.cursor.style, "beam");
    }

    #[test]
    fn create_commands_clone_valid_sources_and_reject_duplicate_names() {
        let mut config = RockyConfig::default();
        config.create_theme("custom-night", "nord").unwrap();
        config.create_profile("work", "default").unwrap();
        assert_eq!(
            config.themes["custom-night"].background,
            config.themes["nord"].background
        );
        assert_eq!(
            config.profiles["work"].theme,
            config.profiles["default"].theme
        );
        assert!(config.create_theme("bad name", "nord").is_err());
        assert!(config.create_profile("work", "default").is_err());
    }

    #[test]
    fn cursor_shape_override_is_optional_and_does_not_change_engine_blink_mode() {
        let mut config = RockyConfig::default();
        assert_eq!(
            config.display_cursor_shape(CursorShape::Beam),
            CursorShape::Beam
        );
        config.cursor.style = "underline".to_owned();
        config.cursor.blink = false;
        assert_eq!(
            config.display_cursor_shape(CursorShape::Beam),
            CursorShape::Underline
        );
        assert!(config.terminal_cursor_style().blinking);
    }

    #[test]
    fn profile_and_theme_deletion_preserve_defaults_and_references() {
        let mut config = RockyConfig::default();
        config.duplicate_profile("default", "custom").unwrap();
        config
            .duplicate_theme("rocky-dark", "custom-theme")
            .unwrap();
        config.profiles.get_mut("custom").unwrap().theme = "custom-theme".to_owned();
        assert!(config.delete_profile("default").is_err());
        assert!(config.delete_theme("custom-theme").is_err());
        config.apply_profile("default").unwrap();
        config.delete_profile("custom").unwrap();
        config.delete_theme("custom-theme").unwrap();
    }

    #[test]
    fn invalid_config_values_fall_back_to_safe_defaults() {
        let mut config = RockyConfig {
            font_size: f32::NAN,
            window_width: 1,
            scrollback_lines: 1_000_001,
            ..RockyConfig::default()
        };
        config.cursor.interval_ms = 1;
        config.background.opacity = f32::NAN;
        config.keybindings.split_horizontal = "invalid".to_owned();
        config.keybindings.close_pane = "also-invalid".to_owned();
        config.validate_active();

        assert_eq!(config.font_size, 14.0);
        assert_eq!(config.window_width, 1100);
        assert_eq!(config.scrollback_lines, 10_000);
        assert_eq!(config.cursor.interval_ms, 530);
        assert_eq!(config.background.opacity, 1.0);
        assert_eq!(
            config.keybindings.split_horizontal,
            Keybindings::default().split_horizontal
        );
        assert_eq!(
            config.keybindings.close_pane,
            Keybindings::default().close_pane
        );
    }

    #[test]
    fn saving_merges_into_the_file_and_keeps_comments() {
        let directory = test_directory();
        let path = directory.join("rocky.toml");
        let original = "# personal notes\nactive_profile = \"default\" # chosen profile\n\n[profiles.default]\ntheme = \"rocky-dark\" # my theme\nfont_size = 13.0\n\n[profiles.work]\ntheme = \"nord\"\n";
        fs::write(&path, original).unwrap();
        let mut config = RockyConfig::parse(original).unwrap();
        config.set_active_theme("nord").unwrap();
        config.delete_profile("work").unwrap();
        config.save_to(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# personal notes"));
        assert!(saved.contains("active_profile = \"default\" # chosen profile"));
        assert!(saved.contains("theme = \"nord\" # my theme"));
        assert!(!saved.contains("[profiles.work]"));
        let reloaded = RockyConfig::parse(&saved).unwrap();
        assert_eq!(reloaded.profiles["default"].theme, "nord");
        assert_eq!(reloaded.profiles["default"].font_size, 13.0);
        assert!(!reloaded.profiles.contains_key("work"));
        assert_eq!(
            fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            original
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn config_creation_never_replaces_existing_file() {
        let directory = test_directory();
        let path = directory.join("rocky.toml");
        let config = RockyConfig::default();
        write_default_config(&path, &config).unwrap();
        let initial = fs::read_to_string(&path).unwrap();
        write_default_config(&path, &RockyConfig::default()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn example_configuration_loads_with_the_requested_profiles_and_theme() {
        let config = RockyConfig::parse(include_str!("../../data/rocky.example.toml")).unwrap();
        assert_eq!(config.active_profile, "default");
        assert_eq!(config.profiles["development"].theme, "nord");
        assert_eq!(config.themes["my-night"].palette.len(), 16);
        assert_eq!(config.background.fit, "cover");
    }

    #[test]
    fn older_keybinding_tables_receive_defaults_for_split_actions() {
        let bindings: Keybindings = toml::from_str("copy = 'Ctrl+C'\npaste = 'Ctrl+V'\n").unwrap();
        let defaults = Keybindings::default();
        assert_eq!(bindings.copy, "Ctrl+C");
        assert_eq!(bindings.paste, "Ctrl+V");
        assert_eq!(bindings.split_horizontal, defaults.split_horizontal);
        assert_eq!(bindings.split_vertical, defaults.split_vertical);
        assert_eq!(bindings.focus_next_pane, defaults.focus_next_pane);
        assert_eq!(bindings.close_pane, defaults.close_pane);
    }

    #[test]
    fn new_config_serializes_into_profiles_and_theme_sections() {
        let config = RockyConfig::default();
        let serialized = toml::to_string_pretty(&config).unwrap();
        assert!(serialized.contains("[profiles.default]"));
        assert!(serialized.contains("[themes.nord]"));
        let root = serialized.split("\n[").next().unwrap();
        assert!(!root.contains("font ="));
        let parsed = RockyConfig::parse(&serialized).unwrap();
        assert_eq!(parsed.font_size, config.font_size);
        assert_eq!(parsed.active_profile, "default");
    }

    #[test]
    fn profile_export_refuses_to_replace_a_user_file() {
        let directory = test_directory();
        let path = directory.join("profile.toml");
        fs::write(&path, "keep me").unwrap();
        let error = write_new_file(&path, "replace me").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("existing files are never replaced")
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "keep me");
        fs::remove_dir_all(directory).unwrap();
    }

    fn test_directory() -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            env::temp_dir().join(format!("rocky-config-{}-{unique}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        directory
    }
}
