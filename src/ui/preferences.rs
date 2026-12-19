//! The integrated preferences window.
//!
//! Edits a working copy of the active profile (and of the active theme when
//! it is a user theme). Saving writes only the changed keys into
//! `rocky.toml` with `toml_edit`, so comments, ordering and every other
//! setting of the user's file are preserved, and keeps a one-time backup.

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, anyhow};
use toml_edit::{DocumentMut, Item, Table, value};
use winit::keyboard::{Key, NamedKey};

use crate::{
    app::render::{draw_text, fit_text},
    config::{Profile, RockyConfig, Theme},
    input::{bindings, keyboard::Mods},
    renderer::{
        draw::{Canvas, Clip, mix},
        text::TextRenderer,
    },
};

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Bool,
    Choice(Vec<String>),
    Number {
        min: f64,
        max: f64,
        step: f64,
        integer: bool,
    },
    /// Free text; `optional` text is removed from the file when empty.
    Text {
        optional: bool,
    },
    Color,
    Shortcut,
    /// A button that runs an action.
    Action,
    /// A section title inside a category; not selectable.
    Header,
    /// One theme of the theme list; choosing it makes it the active theme.
    ThemeOption(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl Value {
    fn display(&self, kind: &Kind) -> String {
        match (self, kind) {
            (Value::Bool(true), _) => "On".to_owned(),
            (Value::Bool(false), _) => "Off".to_owned(),
            (Value::Number(number), Kind::Number { integer: true, .. }) => {
                format!("{}", number.round() as i64)
            }
            (Value::Number(number), _) => format!("{number:.2}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned(),
            (Value::Text(text), Kind::Shortcut) => bindings::describe(text),
            (Value::Text(text), Kind::Text { optional: true }) if text.is_empty() => {
                "(default)".to_owned()
            }
            (Value::Text(text), _) => text.clone(),
        }
    }
}

struct Setting {
    key: String,
    label: String,
    kind: Kind,
    /// Drawn and set with the mouse as a slider (numbers only).
    slider: bool,
}

impl Setting {
    fn new(key: &str, label: &str, kind: Kind) -> Self {
        Self {
            key: key.to_owned(),
            label: label.to_owned(),
            kind,
            slider: false,
        }
    }

    fn slider(mut self) -> Self {
        self.slider = true;
        self
    }

    fn selectable(&self) -> bool {
        self.kind != Kind::Header
    }
}

/// Character cells a slider track takes.
const SLIDER_COLUMNS: i32 = 22;

/// Settings shown live on the terminal while the preferences are open.
fn previews_live(key: &str) -> bool {
    key == "theme" || key.starts_with("background.") || key.starts_with("color.")
}

const CATEGORIES: [&str; 9] = [
    "Theme",
    "Appearance",
    "Colors",
    "Cursor",
    "Terminal",
    "Mouse & Clipboard",
    "Tabs & Panes",
    "Shortcuts",
    "Performance",
];

fn choice(options: &[&str]) -> Kind {
    Kind::Choice(options.iter().map(|option| (*option).to_owned()).collect())
}

fn number(min: f64, max: f64, step: f64) -> Kind {
    Kind::Number {
        min,
        max,
        step,
        integer: false,
    }
}

fn integer(min: f64, max: f64, step: f64) -> Kind {
    Kind::Number {
        min,
        max,
        step,
        integer: true,
    }
}

const PALETTE_NAMES: [&str; 16] = [
    "Black",
    "Red",
    "Green",
    "Yellow",
    "Blue",
    "Magenta",
    "Cyan",
    "White",
    "Bright black",
    "Bright red",
    "Bright green",
    "Bright yellow",
    "Bright blue",
    "Bright magenta",
    "Bright cyan",
    "Bright white",
];

pub struct Preferences {
    profile_name: String,
    profile: Profile,
    defaults: Profile,
    theme_name: String,
    theme: Theme,
    theme_editable: bool,
    themes: Vec<String>,
    all_themes: BTreeMap<String, Theme>,
    category: usize,
    row: usize,
    scroll: usize,
    editing: Option<String>,
    capturing: bool,
    changed: BTreeMap<String, Value>,
    status: String,
    confirm_discard: bool,
    /// A live setting changed since the last outcome (see `previews_live`).
    pending_preview: bool,
    /// Row of a slider being dragged with the mouse.
    dragging: Option<usize>,
    /// Decoded thumbnail of the background image, for the preview.
    thumbnail: std::cell::RefCell<Option<Thumbnail>>,
}

/// A small copy of the background image, decoded once per file.
struct Thumbnail {
    path: std::path::PathBuf,
    result: std::result::Result<(image::RgbaImage, (u32, u32)), String>,
    /// The last composed preview and what it was composed for.
    composed: Option<(PreviewKey, std::rc::Rc<Vec<u32>>)>,
}

/// Preview pixels and the image's own size.
type ComposedPreview = (std::rc::Rc<Vec<u32>>, (u32, u32));

/// Everything the composed preview depends on.
#[derive(Clone, PartialEq)]
struct PreviewKey {
    size: (u32, u32),
    colors: (u32, u32),
    fit: String,
    opacity: u32,
    intensity: u32,
    readable_text: bool,
}

/// Longest side of the preview thumbnail, in pixels.
const THUMBNAIL_SIZE: u32 = 640;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub redraw: bool,
    pub close: bool,
    pub save: bool,
    /// A setting shown live changed: preview it on the terminal.
    pub preview: bool,
    /// Open the system's file chooser for the background image.
    pub pick_image: bool,
}

impl Outcome {
    fn redraw() -> Self {
        Self {
            redraw: true,
            ..Self::default()
        }
    }
}

impl Preferences {
    pub fn new(config: &RockyConfig) -> Self {
        let profile_name = config.active_profile.clone();
        let profile = config
            .profiles
            .get(&profile_name)
            .cloned()
            .unwrap_or_default();
        let theme_name = profile.theme.clone();
        let theme = config.themes.get(&theme_name).cloned().unwrap_or_default();
        let mut preferences = Self {
            theme_editable: !Theme::builtins().contains_key(&theme_name),
            themes: config.themes.keys().cloned().collect(),
            all_themes: config.themes.clone(),
            profile_name,
            profile,
            defaults: Profile::default(),
            theme_name,
            theme,
            category: 0,
            row: 0,
            scroll: 0,
            editing: None,
            capturing: false,
            changed: BTreeMap::new(),
            status: "Theme and background changes show at once; Ctrl+S saves them.".to_owned(),
            confirm_discard: false,
            pending_preview: false,
            dragging: None,
            thumbnail: std::cell::RefCell::new(None),
        };
        // Start on the active theme in the theme list.
        let active = format!("theme.option.{}", preferences.theme_name);
        preferences.row = preferences
            .settings()
            .iter()
            .position(|setting| setting.key == active)
            .unwrap_or(0);
        preferences.normalize_row(1);
        preferences
    }

    /// Moves the selection off section titles, in `direction` first.
    fn normalize_row(&mut self, direction: i32) {
        let settings = self.settings();
        if settings.get(self.row).is_some_and(Setting::selectable) {
            return;
        }
        let forward = (self.row..settings.len()).find(|index| settings[*index].selectable());
        let backward = (0..self.row)
            .rev()
            .find(|index| settings[*index].selectable());
        let found = if direction >= 0 {
            forward.or(backward)
        } else {
            backward.or(forward)
        };
        self.row = found.unwrap_or(0);
    }

    /// Moves the selection by `rows`, skipping section titles.
    fn step(&mut self, rows: i32) {
        let count = self.settings().len();
        self.row = (self.row as i32 + rows).clamp(0, count.saturating_sub(1) as i32) as usize;
        self.normalize_row(rows.signum());
    }

    /// Adds the live-preview flag to an outcome.
    fn finish(&mut self, mut outcome: Outcome) -> Outcome {
        if std::mem::take(&mut self.pending_preview) {
            outcome.preview = true;
            outcome.redraw = true;
        }
        outcome
    }

    /// Whether the theme section is shown (the terminal behind it is then
    /// dimmed less, so the live preview can be seen).
    pub fn showing_theme(&self) -> bool {
        self.category == 0
    }

    /// The configuration as it would be after saving: `original` (the
    /// file's text) with the pending changes applied. Nothing is written.
    pub fn preview_config(&self, original: &str) -> Result<RockyConfig> {
        let mut document = original
            .parse::<DocumentMut>()
            .context("the configuration file is not valid TOML")?;
        self.apply_to_document(&mut document)?;
        RockyConfig::validate_text(&document.to_string())
    }

    /// Folder the file chooser starts in: that of the current image.
    pub fn image_directory(&self) -> Option<std::path::PathBuf> {
        let image = self.profile.background.image.as_deref()?;
        crate::config::expand_home(image.trim())
            .parent()
            .filter(|parent| parent.is_dir())
            .map(std::path::Path::to_path_buf)
    }

    /// The file chooser returned: `Ok(None)` when it was cancelled.
    pub fn image_chosen(&mut self, result: std::result::Result<Option<String>, String>) -> Outcome {
        match result {
            Ok(Some(path)) => {
                match crate::renderer::background::decode(std::path::Path::new(&path)) {
                    Ok(image) => {
                        self.set("background.image", Value::Text(path.clone()));
                        if self.get("background.enabled") != Value::Bool(true) {
                            self.set("background.enabled", Value::Bool(true));
                        }
                        self.status = format!(
                            "Background {}×{} selected; Ctrl+S saves it.",
                            image.width(),
                            image.height()
                        );
                    }
                    Err(error) => self.status = format!("Cannot use that image: {error:#}"),
                }
            }
            Ok(None) => self.status = "No image chosen.".to_owned(),
            Err(error) => self.status = error,
        }
        let outcome = Outcome::redraw();
        self.finish(outcome)
    }

    pub fn set_status(&mut self, status: impl Into<String>) {
        self.status = status.into();
    }

    pub fn has_changes(&self) -> bool {
        !self.changed.is_empty()
    }

    fn settings(&self) -> Vec<Setting> {
        let mut settings = Vec::new();
        match self.category {
            0 => {
                settings.push(Setting::new("header.themes", "Themes", Kind::Header));
                for name in &self.themes {
                    settings.push(Setting::new(
                        &format!("theme.option.{name}"),
                        name,
                        Kind::ThemeOption(name.clone()),
                    ));
                }
                settings.push(Setting::new(
                    "header.background",
                    "Custom background",
                    Kind::Header,
                ));
                settings.push(Setting::new(
                    "background.enabled",
                    "Show the background image",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "action.choose_background",
                    "Choose an image…",
                    Kind::Action,
                ));
                settings.push(Setting::new(
                    "background.image",
                    "Image file",
                    Kind::Text { optional: true },
                ));
                settings.push(Setting::new(
                    "action.remove_background",
                    "Remove the image",
                    Kind::Action,
                ));
                settings.push(
                    Setting::new(
                        "background.opacity",
                        "Image opacity",
                        number(0.0, 1.0, 0.05),
                    )
                    .slider(),
                );
                settings.push(
                    Setting::new(
                        "background.intensity",
                        "Image brightness",
                        number(0.0, 1.0, 0.05),
                    )
                    .slider(),
                );
                settings.push(Setting::new(
                    "background.fit",
                    "Fit",
                    choice(&crate::config::background::FIT_MODES),
                ));
                settings.push(Setting::new(
                    "background.readable_text",
                    "Keep text readable",
                    Kind::Bool,
                ));
            }
            1 => {
                settings.push(Setting::new(
                    "font",
                    "Font (family or file)",
                    Kind::Text { optional: false },
                ));
                settings.push(Setting::new(
                    "font_size",
                    "Font size",
                    number(6.0, 48.0, 0.5),
                ));
                settings.push(Setting::new(
                    "typography.font_weight",
                    "Font weight",
                    choice(&["normal", "bold"]),
                ));
                settings.push(Setting::new(
                    "typography.bold_font",
                    "Bold font",
                    Kind::Text { optional: true },
                ));
                settings.push(Setting::new(
                    "typography.italic_font",
                    "Italic font",
                    Kind::Text { optional: true },
                ));
                settings.push(Setting::new(
                    "typography.horizontal_spacing",
                    "Letter spacing",
                    number(-8.0, 16.0, 0.5),
                ));
                settings.push(Setting::new(
                    "typography.vertical_spacing",
                    "Line spacing",
                    number(-8.0, 16.0, 0.5),
                ));
                settings.push(Setting::new(
                    "typography.alignment",
                    "Vertical alignment",
                    choice(&["top", "center", "bottom"]),
                ));
                settings.push(Setting::new(
                    "typography.antialiasing",
                    "Antialiasing",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "typography.builtin_box_drawing",
                    "Built-in box drawing",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "typography.ligatures",
                    "Ligatures",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "typography.automatic_fallback",
                    "Automatic font fallback",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.padding",
                    "Window padding (px)",
                    integer(0.0, 64.0, 1.0),
                ));
                settings.push(Setting::new(
                    "window_width",
                    "Initial width",
                    integer(400.0, 5000.0, 10.0),
                ));
                settings.push(Setting::new(
                    "window_height",
                    "Initial height",
                    integer(300.0, 5000.0, 10.0),
                ));
                settings.push(Setting::new(
                    "window_title",
                    "Window title",
                    Kind::Text { optional: false },
                ));
            }
            2 => {
                settings.push(Setting::new(
                    "theme",
                    "Theme",
                    Kind::Choice(self.themes.clone()),
                ));
                if !self.theme_editable {
                    settings.push(Setting::new(
                        "action.copy_theme",
                        "Make an editable copy of this theme",
                        Kind::Action,
                    ));
                }
                for (key, label) in [
                    ("foreground", "Foreground"),
                    ("background", "Background"),
                    ("cursor", "Cursor"),
                    ("selection", "Selection"),
                    ("selection_text", "Selection text"),
                ] {
                    settings.push(Setting::new(&format!("color.{key}"), label, Kind::Color));
                }
                for (index, name) in PALETTE_NAMES.iter().enumerate() {
                    settings.push(Setting::new(
                        &format!("color.palette.{index}"),
                        name,
                        Kind::Color,
                    ));
                }
            }
            3 => {
                settings.push(Setting::new(
                    "cursor.style",
                    "Shape",
                    choice(&["terminal", "block", "underline", "beam"]),
                ));
                settings.push(Setting::new("cursor.blink", "Blink", Kind::Bool));
                settings.push(Setting::new(
                    "cursor.interval_ms",
                    "Blink interval (ms)",
                    integer(100.0, 2000.0, 10.0),
                ));
                settings.push(Setting::new(
                    "cursor.hide_when_unfocused",
                    "Hide when unfocused",
                    Kind::Bool,
                ));
            }
            4 => {
                settings.push(Setting::new(
                    "shell",
                    "Shell (empty: login shell)",
                    Kind::Text { optional: true },
                ));
                settings.push(Setting::new(
                    "shell_args",
                    "Shell arguments",
                    Kind::Text { optional: false },
                ));
                settings.push(Setting::new(
                    "working_directory",
                    "Start directory",
                    Kind::Text { optional: true },
                ));
                settings.push(Setting::new(
                    "behavior.term",
                    "TERM",
                    Kind::Text { optional: false },
                ));
                settings.push(Setting::new(
                    "scrollback_lines",
                    "Scrollback lines",
                    integer(0.0, 1_000_000.0, 1000.0),
                ));
                settings.push(Setting::new(
                    "behavior.close_on_exit",
                    "Close pane when process exits",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.confirm_close_running",
                    "Confirm closing running programs",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.kitty_keyboard",
                    "Kitty keyboard protocol",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.bold_is_bright",
                    "Bold text uses bright colors",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.visual_bell",
                    "Visual bell",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.osc52_read",
                    "Let programs read the clipboard (OSC 52)",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.shell_integration",
                    "Shell integration for zsh (prompt marks)",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.desktop_notifications",
                    "Desktop notifications",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.notify_command_seconds",
                    "Notify when hidden commands finish after (s, 0 = never)",
                    integer(0.0, 3600.0, 5.0),
                ));
            }
            5 => {
                settings.push(Setting::new(
                    "behavior.mouse_reporting",
                    "Send mouse events to programs",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.wheel_scrollback",
                    "Wheel scrolls history",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.wheel_scroll_lines",
                    "Lines per wheel step",
                    integer(1.0, 50.0, 1.0),
                ));
                settings.push(Setting::new(
                    "behavior.select_on_drag",
                    "Select by dragging",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.copy_on_select",
                    "Copy selection to clipboard",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.bracketed_paste",
                    "Bracketed paste",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.word_separators",
                    "Word separators",
                    Kind::Text { optional: false },
                ));
                settings.push(Setting::new(
                    "behavior.right_click",
                    "Right click",
                    choice(&["menu", "paste", "none"]),
                ));
            }
            6 => {
                settings.push(Setting::new(
                    "behavior.always_show_tabs",
                    "Always show the tab bar",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.inherit_working_directory",
                    "New tabs/panes keep the directory",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.restore_session",
                    "Reopen tabs and splits on start",
                    Kind::Bool,
                ));
                settings.push(Setting::new(
                    "behavior.divider_width",
                    "Divider width (px)",
                    integer(1.0, 16.0, 1.0),
                ));
                settings.push(Setting::new(
                    "behavior.unfocused_dim",
                    "Dim unfocused panes",
                    number(0.0, 0.6, 0.05),
                ));
            }
            7 => {
                for (name, _) in self.profile.keybindings.entries() {
                    let label = name.replace('_', " ");
                    let mut label_chars = label.chars();
                    let label = label_chars
                        .next()
                        .map(|first| {
                            first.to_uppercase().collect::<String>() + label_chars.as_str()
                        })
                        .unwrap_or_default();
                    settings.push(Setting::new(
                        &format!("keybindings.{name}"),
                        &label,
                        Kind::Shortcut,
                    ));
                }
            }
            _ => {
                settings.push(Setting::new(
                    "behavior.max_fps",
                    "Maximum frames per second",
                    integer(10.0, 480.0, 10.0),
                ));
            }
        }
        settings.push(Setting::new(
            "action.reset_category",
            "Restore defaults for this section",
            Kind::Action,
        ));
        settings
    }

    fn get(&self, key: &str) -> Value {
        get_value(&self.profile, &self.theme, key)
    }

    fn set(&mut self, key: &str, new: Value) {
        if key == "theme" {
            if let Value::Text(name) = &new {
                let had_color_edits = self.changed.keys().any(|key| key.starts_with("color."));
                self.changed
                    .retain(|key, _| !key.starts_with("color.") && key != "theme.create");
                self.theme = self.all_themes.get(name).cloned().unwrap_or_default();
                self.theme_name.clone_from(name);
                self.theme_editable = !Theme::builtins().contains_key(name);
                self.status = if had_color_edits {
                    format!("Theme {name} selected; unsaved color edits were discarded.")
                } else {
                    format!(
                        "Theme {name} selected (the background image is kept); Ctrl+S saves it."
                    )
                };
            }
        } else if key.starts_with("color.") && !self.theme_editable {
            self.status = "Built-in themes are read-only; make an editable copy first.".to_owned();
            return;
        }
        if let Err(error) = set_value(&mut self.profile, &mut self.theme, key, &new) {
            self.status = error.to_string();
            return;
        }
        if previews_live(key) {
            self.pending_preview = true;
        }
        self.changed.insert(key.to_owned(), new);
    }

    fn selected(&self) -> Option<Setting> {
        self.settings().into_iter().nth(self.row)
    }

    pub fn scroll(&mut self, rows: i32) {
        self.step(rows);
    }

    pub fn handle_key(&mut self, key: &Key, text: Option<&str>, mods: Mods) -> Outcome {
        let outcome = self.handle_key_inner(key, text, mods);
        self.finish(outcome)
    }

    fn handle_key_inner(&mut self, key: &Key, text: Option<&str>, mods: Mods) -> Outcome {
        if self.capturing {
            return self.capture_shortcut(key, mods);
        }
        if let Some(buffer) = self.editing.as_mut() {
            match key {
                Key::Named(NamedKey::Enter) => {
                    let buffer = buffer.clone();
                    self.editing = None;
                    if let Some(setting) = self.selected() {
                        let new = match setting.kind {
                            Kind::Number { min, max, .. } => match buffer.trim().parse::<f64>() {
                                Ok(number) if (min..=max).contains(&number) => {
                                    Value::Number(number)
                                }
                                _ => {
                                    self.status = format!("Enter a number from {min} to {max}.");
                                    return Outcome::redraw();
                                }
                            },
                            Kind::Color => {
                                if !crate::config::is_hex_color(buffer.trim()) {
                                    self.status = "Colors use the #rrggbb format.".to_owned();
                                    return Outcome::redraw();
                                }
                                Value::Text(buffer.trim().to_owned())
                            }
                            _ => Value::Text(buffer),
                        };
                        self.set(&setting.key, new);
                    }
                }
                Key::Named(NamedKey::Escape) => self.editing = None,
                Key::Named(NamedKey::Backspace) => {
                    buffer.pop();
                }
                _ => {
                    if !mods.ctrl
                        && let Some(text) = text
                        && !text.chars().any(char::is_control)
                    {
                        buffer.push_str(text);
                    }
                }
            }
            return Outcome::redraw();
        }

        let count = self.settings().len();
        if !matches!(key, Key::Named(NamedKey::Escape)) {
            self.confirm_discard = false;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                if self.has_changes() && !self.confirm_discard {
                    self.confirm_discard = true;
                    self.status =
                        "Unsaved changes: press Esc again to discard, Ctrl+S to save.".to_owned();
                    return Outcome::redraw();
                }
                return Outcome {
                    close: true,
                    redraw: true,
                    ..Outcome::default()
                };
            }
            Key::Character(character) if mods.ctrl && character.eq_ignore_ascii_case("s") => {
                return Outcome {
                    save: true,
                    redraw: true,
                    ..Outcome::default()
                };
            }
            Key::Named(NamedKey::ArrowUp) => self.step(-1),
            Key::Named(NamedKey::ArrowDown) => self.step(1),
            Key::Named(NamedKey::PageUp) => self.step(-10),
            Key::Named(NamedKey::PageDown) => self.step(10),
            Key::Named(NamedKey::Home) => {
                self.row = 0;
                self.normalize_row(1);
            }
            Key::Named(NamedKey::End) => {
                self.row = count.saturating_sub(1);
                self.normalize_row(-1);
            }
            Key::Named(NamedKey::Tab) => {
                self.category = if mods.shift {
                    (self.category + CATEGORIES.len() - 1) % CATEGORIES.len()
                } else {
                    (self.category + 1) % CATEGORIES.len()
                };
                self.row = 0;
                self.scroll = 0;
                self.normalize_row(1);
            }
            Key::Named(NamedKey::ArrowLeft) => self.adjust(-1),
            Key::Named(NamedKey::ArrowRight) => self.adjust(1),
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                if self.activate() {
                    return Outcome {
                        pick_image: true,
                        redraw: true,
                        ..Outcome::default()
                    };
                }
            }
            Key::Named(NamedKey::Delete) => {
                if let Some(setting) = self.selected()
                    && matches!(setting.kind, Kind::Shortcut | Kind::Text { optional: true })
                {
                    self.set(&setting.key, Value::Text(String::new()));
                }
            }
            _ => return Outcome::default(),
        }
        Outcome::redraw()
    }

    fn capture_shortcut(&mut self, key: &Key, mods: Mods) -> Outcome {
        let name = match key {
            Key::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super) => {
                return Outcome::default();
            }
            Key::Named(NamedKey::Escape) if !mods.ctrl && !mods.alt && !mods.shift => {
                self.capturing = false;
                self.status = "Shortcut unchanged.".to_owned();
                return Outcome::redraw();
            }
            Key::Named(named) => match named_key_name(*named) {
                Some(name) => name.to_owned(),
                None => return Outcome::default(),
            },
            Key::Character(text) => match text.as_str() {
                "+" => "Plus".to_owned(),
                "-" => "Minus".to_owned(),
                "=" => "Equal".to_owned(),
                "," => "Comma".to_owned(),
                other => other.to_uppercase(),
            },
            _ => return Outcome::default(),
        };
        let mut parts = Vec::new();
        if mods.ctrl {
            parts.push("Ctrl");
        }
        if mods.alt {
            parts.push("Alt");
        }
        if mods.shift {
            parts.push("Shift");
        }
        if mods.logo {
            parts.push("Super");
        }
        let binding = if parts.is_empty() {
            name
        } else {
            format!("{}+{name}", parts.join("+"))
        };
        self.capturing = false;
        if let Some(setting) = self.selected() {
            if bindings::valid_binding(&binding) {
                self.status = format!("Shortcut set to {binding}.");
                self.set(&setting.key, Value::Text(binding));
            } else {
                self.status = format!("{binding} cannot be used as a shortcut.");
            }
        }
        Outcome::redraw()
    }

    fn adjust(&mut self, direction: i32) {
        let Some(setting) = self.selected() else {
            return;
        };
        let current = self.get(&setting.key);
        let new = match (&setting.kind, current) {
            (Kind::Bool, Value::Bool(value)) => Value::Bool(!value),
            (Kind::Choice(options), Value::Text(value)) => {
                let index = options
                    .iter()
                    .position(|option| *option == value)
                    .unwrap_or(0) as i32;
                let next = (index + direction).rem_euclid(options.len().max(1) as i32) as usize;
                Value::Text(options.get(next).cloned().unwrap_or(value))
            }
            (Kind::Number { min, max, step, .. }, Value::Number(value)) => {
                Value::Number((value + step * f64::from(direction)).clamp(*min, *max))
            }
            _ => return,
        };
        self.set(&setting.key, new);
    }

    /// Runs the selected row. Returns true when the file chooser should
    /// open.
    fn activate(&mut self) -> bool {
        let Some(setting) = self.selected() else {
            return false;
        };
        match setting.kind {
            Kind::Header => {}
            Kind::ThemeOption(name) => {
                if self.theme_name != name {
                    self.set("theme", Value::Text(name));
                }
            }
            Kind::Bool | Kind::Choice(_) => self.adjust(1),
            Kind::Shortcut => {
                self.capturing = true;
                self.status =
                    "Press the new shortcut (Esc cancels, Delete in the list disables it)."
                        .to_owned();
            }
            Kind::Text { .. } | Kind::Color | Kind::Number { .. } => {
                let current = self.get(&setting.key);
                self.editing = Some(match current {
                    Value::Text(text) => text,
                    other => other.display(&setting.kind),
                });
            }
            Kind::Action => match setting.key.as_str() {
                "action.copy_theme" => self.copy_theme(),
                "action.reset_category" => self.reset_category(),
                "action.choose_background" => {
                    self.status = "Choose an image in the file chooser…".to_owned();
                    return true;
                }
                "action.remove_background" => {
                    if self.get("background.image") == Value::Text(String::new()) {
                        self.status = "There is no background image.".to_owned();
                    } else {
                        self.set("background.image", Value::Text(String::new()));
                        self.status =
                            "Background image removed; the theme's colour is used.".to_owned();
                    }
                }
                _ => {}
            },
        }
        false
    }

    fn copy_theme(&mut self) {
        let mut name = format!("{}-custom", self.theme_name);
        let mut counter = 2;
        while self.themes.contains(&name) {
            name = format!("{}-custom-{counter}", self.theme_name);
            counter += 1;
        }
        self.theme_name.clone_from(&name);
        self.theme_editable = true;
        self.all_themes.insert(name.clone(), self.theme.clone());
        self.themes.push(name.clone());
        self.themes.sort();
        self.profile.theme.clone_from(&name);
        self.changed
            .insert("theme".to_owned(), Value::Text(name.clone()));
        self.changed
            .insert("theme.create".to_owned(), Value::Text(name.clone()));
        self.status = format!("Created editable theme {name}; it is written when you save.");
        self.row = 0;
    }

    fn reset_category(&mut self) {
        let keys = self
            .settings()
            .into_iter()
            .filter(|setting| {
                !matches!(
                    setting.kind,
                    Kind::Action | Kind::Header | Kind::ThemeOption(_)
                ) && !setting.key.starts_with("color.")
            })
            .map(|setting| setting.key)
            .collect::<Vec<_>>();
        let defaults_theme = Theme::default();
        for key in keys {
            let default = get_value(&self.defaults, &defaults_theme, &key);
            if self.get(&key) != default {
                self.set(&key, default);
            }
        }
        self.status = "Section restored to defaults; save to keep it.".to_owned();
    }

    // ----- layout and drawing ---------------------------------------------

    fn layout(&self, window: (u32, u32), cell: (u32, u32)) -> Layout {
        let (width, height) = window;
        let margin = (width.min(height) / 20).max(8) as i32;
        let panel_x = margin;
        let panel_y = margin;
        let panel_width = width as i32 - margin * 2;
        let panel_height = height as i32 - margin * 2;
        let row_height = cell.1 as i32 + 8;
        let sidebar_width = (cell.0 as i32 * 22).min(panel_width / 3);
        let list_top = panel_y + row_height * 2;
        let list_bottom = panel_y + panel_height - row_height * 2;
        let visible_rows = ((list_bottom - list_top) / row_height).max(1) as usize;
        Layout {
            panel: (panel_x, panel_y, panel_width, panel_height),
            sidebar_width,
            row_height,
            list_top,
            visible_rows,
        }
    }

    fn first_visible(&self, visible_rows: usize) -> usize {
        if self.row < self.scroll {
            self.row
        } else if self.row >= self.scroll + visible_rows {
            self.row + 1 - visible_rows
        } else {
            self.scroll
        }
    }

    pub fn handle_click(
        &mut self,
        point: (i32, i32),
        window: (u32, u32),
        cell: (u32, u32),
    ) -> Outcome {
        let outcome = self.handle_click_inner(point, window, cell);
        self.finish(outcome)
    }

    fn handle_click_inner(
        &mut self,
        point: (i32, i32),
        window: (u32, u32),
        cell: (u32, u32),
    ) -> Outcome {
        if self.capturing || self.editing.is_some() {
            return Outcome::default();
        }
        let layout = self.layout(window, cell);
        let (panel_x, _, _, _) = layout.panel;
        if point.0 >= panel_x && point.0 < panel_x + layout.sidebar_width {
            let index = (point.1 - layout.list_top) / layout.row_height;
            if index >= 0 && (index as usize) < CATEGORIES.len() && point.1 >= layout.list_top {
                self.category = index as usize;
                self.row = 0;
                self.scroll = 0;
                self.normalize_row(1);
                return Outcome::redraw();
            }
            return Outcome::default();
        }
        let columns = self.columns(&layout, cell);
        if point.0 >= columns.list_x - 6
            && point.0 < columns.list_x + columns.list_width + 6
            && point.1 >= layout.list_top
        {
            let first = self.first_visible(layout.visible_rows);
            let index = ((point.1 - layout.list_top) / layout.row_height) as usize + first;
            let settings = self.settings();
            let Some(setting) = settings
                .get(index)
                .filter(|_| index < first + layout.visible_rows)
            else {
                return Outcome::default();
            };
            if !setting.selectable() {
                return Outcome::default();
            }
            self.row = index;
            if setting.slider {
                let (track_x, track_width) = columns.slider(cell);
                if point.0 >= track_x - 6 && point.0 <= track_x + track_width + 6 {
                    self.dragging = Some(index);
                    self.slide_to(point.0, track_x, track_width);
                    return Outcome::redraw();
                }
            }
            let on_value = point.0 >= columns.value_x;
            if (on_value || matches!(setting.kind, Kind::ThemeOption(_))) && self.activate() {
                return Outcome {
                    pick_image: true,
                    redraw: true,
                    ..Outcome::default()
                };
            }
            return Outcome::redraw();
        }
        Outcome::default()
    }

    /// Pointer motion with the left button held: moves a dragged slider.
    pub fn handle_drag(
        &mut self,
        point: (i32, i32),
        window: (u32, u32),
        cell: (u32, u32),
    ) -> Outcome {
        let Some(row) = self.dragging else {
            return Outcome::default();
        };
        if self.row != row {
            self.dragging = None;
            return Outcome::default();
        }
        let layout = self.layout(window, cell);
        let (track_x, track_width) = self.columns(&layout, cell).slider(cell);
        self.slide_to(point.0, track_x, track_width);
        let outcome = Outcome::redraw();
        self.finish(outcome)
    }

    pub fn end_drag(&mut self) {
        self.dragging = None;
    }

    /// Sets the selected slider from a pointer position on its track.
    fn slide_to(&mut self, x: i32, track_x: i32, track_width: i32) {
        let Some(setting) = self.selected() else {
            return;
        };
        let Kind::Number { min, max, step, .. } = setting.kind else {
            return;
        };
        let fraction = f64::from(x - track_x) / f64::from(track_width.max(1));
        let raw = min + (max - min) * fraction.clamp(0.0, 1.0);
        let stepped = ((raw - min) / step).round() * step + min;
        let value = Value::Number((stepped * 100.0).round() / 100.0);
        if self.get(&setting.key) != value {
            self.set(&setting.key, value);
        }
    }

    fn columns(&self, layout: &Layout, cell: (u32, u32)) -> Columns {
        let (panel_x, _, panel_width, _) = layout.panel;
        let cell_width = cell.0 as i32;
        let list_x = panel_x + layout.sidebar_width + 12;
        let full = panel_width - layout.sidebar_width - 24;
        let preview = (self.showing_theme() && full >= cell_width * 84).then(|| {
            let width = (full * 2 / 5).min(cell_width * 64);
            let height = (width * 9 / 16 + layout.row_height * 3)
                .min(layout.visible_rows as i32 * layout.row_height);
            (list_x + full - width, layout.list_top, width, height)
        });
        let list_width = match preview {
            Some((x, ..)) => x - list_x - cell_width * 2,
            None => full,
        };
        Columns {
            list_x,
            list_width,
            value_x: list_x + list_width / 2,
            preview,
        }
    }

    #[allow(clippy::too_many_arguments)] // one row: target, position, state and colours
    fn draw_theme_option(
        &self,
        canvas: &mut Canvas<'_>,
        renderer: &TextRenderer,
        clip: Clip,
        name: &str,
        (list_x, value_x, y): (i32, i32, i32),
        (row_height, text_offset): (i32, i32),
        (selected, label_columns, value_columns): (bool, usize, usize),
        (foreground, muted, accent): (u32, u32, u32),
    ) {
        let active = self.theme_name == name;
        let label = fit_text(
            &format!("{} {name}", if active { "●" } else { "○" }),
            label_columns,
        );
        draw_text(
            canvas,
            renderer,
            clip,
            &label,
            list_x,
            y + text_offset,
            if active { accent } else { foreground },
            active,
        );
        let Some(theme) = self.all_themes.get(name) else {
            return;
        };
        let color = |text: &str| crate::config::parse_hex_color(text).unwrap_or(0);
        let swatch = (row_height - 8).max(4);
        let mut x = value_x;
        // The theme's background with a sample of its text, then colours.
        let sample_width = swatch * 3;
        canvas.fill(
            clip,
            x,
            y + 4,
            sample_width,
            swatch,
            color(&theme.background),
        );
        canvas.outline(clip, x, y + 4, sample_width, swatch, 1, muted);
        let glyph_y = y + text_offset;
        draw_text(
            canvas,
            renderer,
            clip,
            "Aa",
            x + (sample_width - renderer.cell_size().0 as i32 * 2) / 2,
            glyph_y,
            color(&theme.foreground),
            false,
        );
        x += sample_width + 4;
        for index in [1usize, 2, 3, 4, 5, 6] {
            let value = theme
                .palette
                .get(index)
                .map(String::as_str)
                .unwrap_or("#000000");
            canvas.fill(clip, x, y + 4, swatch, swatch, color(value));
            x += swatch + 2;
        }
        let note = if active {
            "in use"
        } else if selected {
            "Enter: use"
        } else {
            ""
        };
        let used = (x - value_x) / renderer.cell_size().0 as i32 + 1;
        let room = value_columns.saturating_sub(used.max(0) as usize);
        if room > 2 && !note.is_empty() {
            draw_text(
                canvas,
                renderer,
                clip,
                &fit_text(note, room),
                x + renderer.cell_size().0 as i32,
                y + text_offset,
                if active { accent } else { muted },
                false,
            );
        }
    }

    /// The image at `path` composed as the terminal would show it in a
    /// `size` area, and the image's own size. Decoded once per file and
    /// composed again only when a setting changes.
    fn composed_preview(
        &self,
        path: &std::path::Path,
        size: (u32, u32),
        colors: (u32, u32),
        background: &crate::config::BackgroundConfig,
    ) -> std::result::Result<ComposedPreview, String> {
        let key = PreviewKey {
            size,
            colors,
            fit: background.fit.clone(),
            opacity: background.opacity.to_bits(),
            intensity: background.intensity.to_bits(),
            readable_text: background.readable_text,
        };
        self.thumbnail(path)?;
        let mut cache = self.thumbnail.borrow_mut();
        let thumbnail = cache.as_mut().expect("thumbnail was just loaded");
        let (image, original) = thumbnail.result.as_ref().map_err(Clone::clone)?;
        let original = *original;
        if let Some((cached, pixels)) = &thumbnail.composed
            && *cached == key
        {
            return Ok((pixels.clone(), original));
        }
        let pixels = std::rc::Rc::new(crate::renderer::background::compose(
            image, size.0, size.1, colors.0, colors.1, background,
        ));
        thumbnail.composed = Some((key, pixels.clone()));
        Ok((pixels, original))
    }

    /// Small copy of the image at `path`, decoded once.
    fn thumbnail(&self, path: &std::path::Path) -> std::result::Result<(), String> {
        let mut cache = self.thumbnail.borrow_mut();
        if let Some(thumbnail) = cache.as_ref()
            && thumbnail.path == path
        {
            return thumbnail.result.as_ref().map(|_| ()).map_err(Clone::clone);
        }
        let result = crate::renderer::background::decode(path)
            .map(|image| {
                let size = (image.width(), image.height());
                let image = if size.0.max(size.1) > THUMBNAIL_SIZE {
                    let scale = THUMBNAIL_SIZE as f32 / size.0.max(size.1) as f32;
                    image::imageops::thumbnail(
                        &image,
                        ((size.0 as f32 * scale) as u32).max(1),
                        ((size.1 as f32 * scale) as u32).max(1),
                    )
                } else {
                    image
                };
                (image, size)
            })
            .map_err(|error| format!("{error:#}"));
        let answer = result.as_ref().map(|_| ()).map_err(Clone::clone);
        *cache = Some(Thumbnail {
            path: path.to_path_buf(),
            result,
            composed: None,
        });
        answer
    }

    /// The theme with the background image and some sample text, as the
    /// terminal will show them.
    fn draw_preview(
        &self,
        canvas: &mut Canvas<'_>,
        renderer: &TextRenderer,
        clip: Clip,
        (x, y, width, height): (i32, i32, i32, i32),
        (foreground_ui, muted): (u32, u32),
    ) {
        let (cell_width, cell_height) = renderer.cell_size();
        let (cell_width, cell_height) = (cell_width as i32, cell_height as i32);
        draw_text(
            canvas,
            renderer,
            clip,
            "Preview",
            x,
            y + 4,
            foreground_ui,
            true,
        );
        let box_y = y + cell_height + 10;
        let box_height = (height - cell_height * 3 - 16).max(cell_height * 4);
        let color =
            |text: &str, fallback: u32| crate::config::parse_hex_color(text).unwrap_or(fallback);
        let base = color(&self.theme.background, 0x00151a22);
        let text = color(&self.theme.foreground, 0x00d8dee9);
        let palette = |index: usize| {
            self.theme
                .palette
                .get(index)
                .map_or(text, |value| color(value, text))
        };
        let background = &self.profile.background;
        let mut info = "No image: the theme's colour only".to_owned();
        let mut drawn = false;
        if let Some(path) = background.active_image() {
            match self.composed_preview(
                &path,
                (width.max(1) as u32, box_height.max(1) as u32),
                (base, text),
                background,
            ) {
                Ok((pixels, size)) => {
                    blit(canvas, clip, x, box_y, width, box_height, &pixels);
                    drawn = true;
                    info = format!(
                        "{}×{} · {} · opacity {}%{}",
                        size.0,
                        size.1,
                        background.fit,
                        (background.opacity * 100.0).round() as i64,
                        if background.readable_text {
                            " · readable"
                        } else {
                            ""
                        }
                    );
                }
                Err(error) => info = format!("Cannot show the image: {error}"),
            }
        } else if background.image.is_some() {
            info = "Image turned off: the theme's colour only".to_owned();
        }
        if !drawn {
            canvas.fill(clip, x, box_y, width, box_height, base);
        }
        canvas.outline(clip, x, box_y, width, box_height, 1, muted);
        let inner = Clip::new(
            x.max(0) as u32,
            box_y.max(0) as u32,
            width.max(0) as u32,
            box_height.max(0) as u32,
            canvas.size(),
        );
        let lines: [&[(&str, u32)]; 5] = [
            &[
                ("~/projects ", palette(4)),
                ("$ ", text),
                ("ls --color", text),
            ],
            &[
                ("Cargo.toml  README.md  ", text),
                ("src/  target/", palette(4)),
            ],
            &[("$ ", text), ("cargo test", text)],
            &[
                ("test result: ", text),
                ("ok", palette(2)),
                (". 172 passed", text),
            ],
            &[
                ("warning", palette(3)),
                (": unused  ", text),
                ("error", palette(1)),
                (": failed", text),
            ],
        ];
        for (row, parts) in lines.iter().enumerate() {
            let mut column = x + cell_width;
            let line_y = box_y + cell_height / 2 + row as i32 * cell_height;
            if line_y + cell_height > box_y + box_height {
                break;
            }
            for (part, part_color) in *parts {
                column = draw_text(
                    canvas,
                    renderer,
                    inner,
                    part,
                    column,
                    line_y,
                    *part_color,
                    false,
                );
            }
        }
        // A selection and a block cursor, which are drawn over the image too.
        let cursor_y = box_y + cell_height / 2 + 5 * cell_height;
        if cursor_y + cell_height <= box_y + box_height {
            let selection = color(&self.theme.selection, 0x003b536d);
            canvas.fill(
                inner,
                x + cell_width,
                cursor_y,
                cell_width * 8,
                cell_height,
                selection,
            );
            draw_text(
                canvas,
                renderer,
                inner,
                "selected",
                x + cell_width,
                cursor_y,
                color(&self.theme.selection_text, 0x00ffffff),
                false,
            );
            canvas.fill(
                inner,
                x + cell_width * 10,
                cursor_y,
                cell_width,
                cell_height,
                color(&self.theme.cursor, text),
            );
        }
        let columns = (width / cell_width).max(1) as usize;
        draw_text(
            canvas,
            renderer,
            clip,
            &fit_text(&info, columns),
            x,
            box_y + box_height + 6,
            muted,
            false,
        );
    }

    pub fn render(&self, canvas: &mut Canvas<'_>, renderer: &TextRenderer, config: &RockyConfig) {
        let (width, height) = canvas.size();
        let cell = renderer.cell_size();
        let layout = self.layout((width, height), cell);
        let screen = Clip::screen((width, height));
        let background = config.background();
        let foreground = config.foreground();
        let accent = config.cursor_color();
        let panel = mix(background, foreground, 0.05);
        let sidebar = mix(background, foreground, 0.1);
        let muted = mix(foreground, background, 0.4);
        let (panel_x, panel_y, panel_width, panel_height) = layout.panel;
        let row_height = layout.row_height;
        let text_offset = (row_height - cell.1 as i32) / 2;

        let dim = if self.showing_theme() { 60 } else { 140 };
        canvas.blend_fill(screen, 0, 0, width as i32, height as i32, 0, dim);
        canvas.fill(screen, panel_x, panel_y, panel_width, panel_height, panel);
        canvas.outline(
            screen,
            panel_x,
            panel_y,
            panel_width,
            panel_height,
            1,
            mix(panel, foreground, 0.25),
        );
        let clip = Clip::new(
            panel_x.max(0) as u32,
            panel_y.max(0) as u32,
            panel_width.max(0) as u32,
            panel_height.max(0) as u32,
            (width, height),
        );

        // Header.
        let title = format!("Rocky Preferences — profile “{}”", self.profile_name);
        draw_text(
            canvas,
            renderer,
            clip,
            &title,
            panel_x + 12,
            panel_y + text_offset + 4,
            foreground,
            true,
        );
        canvas.fill(
            clip,
            panel_x,
            panel_y + row_height + 6,
            panel_width,
            1,
            mix(panel, foreground, 0.2),
        );

        // Sidebar.
        canvas.fill(
            clip,
            panel_x,
            layout.list_top,
            layout.sidebar_width,
            panel_height - (layout.list_top - panel_y) - row_height * 2,
            sidebar,
        );
        for (index, name) in CATEGORIES.iter().enumerate() {
            let y = layout.list_top + index as i32 * row_height;
            if index == self.category {
                canvas.fill(
                    clip,
                    panel_x,
                    y,
                    layout.sidebar_width,
                    row_height,
                    mix(sidebar, accent, 0.3),
                );
                canvas.fill(clip, panel_x, y, 3, row_height, accent);
            }
            draw_text(
                canvas,
                renderer,
                clip,
                name,
                panel_x + 12,
                y + text_offset,
                if index == self.category {
                    foreground
                } else {
                    muted
                },
                index == self.category,
            );
        }

        // Settings list.
        let columns = self.columns(&layout, cell);
        let (list_x, list_width, value_x) = (columns.list_x, columns.list_width, columns.value_x);
        let settings = self.settings();
        let first = self.first_visible(layout.visible_rows);
        let label_columns = ((value_x - list_x - 8) / cell.0 as i32).max(1) as usize;
        let value_columns = ((list_x + list_width - value_x) / cell.0 as i32 - 1).max(1) as usize;
        for (offset, setting) in settings
            .iter()
            .enumerate()
            .skip(first)
            .take(layout.visible_rows)
        {
            let y = layout.list_top + (offset - first) as i32 * row_height;
            if setting.kind == Kind::Header {
                draw_text(
                    canvas,
                    renderer,
                    clip,
                    &fit_text(&setting.label, label_columns + value_columns),
                    list_x,
                    y + text_offset,
                    accent,
                    true,
                );
                canvas.fill(
                    clip,
                    list_x,
                    y + row_height - 3,
                    list_width,
                    1,
                    mix(panel, accent, 0.5),
                );
                continue;
            }
            let selected = offset == self.row;
            if selected {
                canvas.fill(
                    clip,
                    list_x - 6,
                    y,
                    list_width + 12,
                    row_height,
                    mix(panel, accent, 0.18),
                );
            }
            if let Kind::ThemeOption(name) = &setting.kind {
                self.draw_theme_option(
                    canvas,
                    renderer,
                    clip,
                    name,
                    (list_x, value_x, y),
                    (row_height, text_offset),
                    (selected, label_columns, value_columns),
                    (foreground, muted, accent),
                );
                continue;
            }
            let changed = self.changed.contains_key(&setting.key);
            let label = fit_text(
                &format!("{}{}", setting.label, if changed { " •" } else { "" }),
                label_columns,
            );
            draw_text(
                canvas,
                renderer,
                clip,
                &label,
                list_x,
                y + text_offset,
                foreground,
                false,
            );
            let mut x = value_x;
            if setting.slider
                && !(selected && self.editing.is_some())
                && let Value::Number(number) = self.get(&setting.key)
                && let Kind::Number { min, max, .. } = setting.kind
            {
                let (track_x, track_width) = columns.slider(cell);
                let fraction = ((number - min) / (max - min).max(f64::EPSILON)).clamp(0.0, 1.0);
                let middle = y + row_height / 2;
                canvas.fill(
                    clip,
                    track_x,
                    middle - 1,
                    track_width,
                    3,
                    mix(panel, foreground, 0.25),
                );
                let filled = (f64::from(track_width) * fraction).round() as i32;
                canvas.fill(clip, track_x, middle - 1, filled, 3, accent);
                let knob = (row_height / 2).max(6);
                canvas.fill(
                    clip,
                    track_x + filled - knob / 2,
                    middle - knob / 2,
                    knob,
                    knob,
                    if selected { accent } else { foreground },
                );
                x = track_x + track_width + cell.0 as i32 * 2;
            }
            let value_text = if setting.kind == Kind::Action {
                "[ Run ]".to_owned()
            } else if selected && let Some(buffer) = &self.editing {
                format!("{buffer}▏")
            } else if selected && self.capturing {
                "Press a shortcut…".to_owned()
            } else if setting.slider
                && let Value::Number(number) = self.get(&setting.key)
            {
                format!("{}%", (number * 100.0).round() as i64)
            } else {
                let value = self.get(&setting.key);
                match &setting.kind {
                    Kind::Choice(_) | Kind::Number { .. } => {
                        format!("‹ {} ›", value.display(&setting.kind))
                    }
                    Kind::Text { optional: true }
                        if setting.key == "background.image"
                            && value == Value::Text(String::new()) =>
                    {
                        "(none)".to_owned()
                    }
                    _ => value.display(&setting.kind),
                }
            };
            if setting.kind == Kind::Color
                && let Value::Text(color) = self.get(&setting.key)
                && let Some(rgb) = crate::config::parse_hex_color(&color)
            {
                canvas.fill(clip, x, y + 4, cell.0 as i32 * 2, row_height - 8, rgb);
                canvas.outline(clip, x, y + 4, cell.0 as i32 * 2, row_height - 8, 1, muted);
                x += cell.0 as i32 * 3;
            }
            let used = (x - value_x) / cell.0 as i32;
            // Long paths keep their end (the file name) visible.
            let room = value_columns.saturating_sub(used.max(0) as usize).max(1);
            let value_text = if setting.key == "background.image"
                && value_text.chars().count() > room
                && !(selected && self.editing.is_some())
            {
                let tail = value_text
                    .chars()
                    .rev()
                    .take(room.saturating_sub(1))
                    .collect::<Vec<_>>();
                format!("…{}", tail.into_iter().rev().collect::<String>())
            } else {
                fit_text(&value_text, room)
            };
            draw_text(
                canvas,
                renderer,
                clip,
                &value_text,
                x,
                y + text_offset,
                if selected { accent } else { muted },
                selected,
            );
        }
        if settings.len() > layout.visible_rows {
            let track = layout.visible_rows as i32 * row_height;
            let thumb = (track * layout.visible_rows as i32 / settings.len() as i32).max(8);
            let top = (track - thumb) * first as i32
                / (settings.len() - layout.visible_rows).max(1) as i32;
            canvas.fill(
                clip,
                list_x + list_width + 4,
                layout.list_top + top,
                3,
                thumb,
                muted,
            );
        }
        if let Some(area) = columns.preview {
            self.draw_preview(canvas, renderer, clip, area, (foreground, muted));
        }

        // Footer.
        let footer_y = panel_y + panel_height - row_height * 2;
        canvas.fill(
            clip,
            panel_x,
            footer_y,
            panel_width,
            1,
            mix(panel, foreground, 0.2),
        );
        let footer_columns = ((panel_width - 24) / cell.0 as i32).max(1) as usize;
        let status = fit_text(&self.status, footer_columns);
        draw_text(
            canvas,
            renderer,
            clip,
            &status,
            panel_x + 12,
            footer_y + text_offset,
            accent,
            false,
        );
        let hints = fit_text(
            "Tab: section  ↑↓: select  ←→: change  Enter: edit  Del: clear  Ctrl+S: save  Esc: close",
            footer_columns,
        );
        draw_text(
            canvas,
            renderer,
            clip,
            &hints,
            panel_x + 12,
            footer_y + row_height + text_offset,
            muted,
            false,
        );
    }

    // ----- saving -----------------------------------------------------------

    /// Writes the changed settings into the configuration file at `path`.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        if self.changed.is_empty() {
            self.status = "Nothing to save.".to_owned();
            return Ok(());
        }
        let original = match std::fs::read_to_string(path) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        let mut document = original
            .as_deref()
            .unwrap_or("")
            .parse::<DocumentMut>()
            .context("the configuration file is not valid TOML; fix it before saving")?;
        self.apply_to_document(&mut document)?;
        let contents = document.to_string();
        // Validate before replacing the user's file.
        crate::config::RockyConfig::validate_text(&contents)?;
        if let Some(original) = &original {
            let backup = path.with_extension("toml.bak");
            if !backup.exists() {
                std::fs::write(&backup, original)
                    .with_context(|| format!("could not write backup {}", backup.display()))?;
            }
        }
        crate::config::write_atomically(path, &contents)?;
        self.changed.clear();
        self.status = "Saved and applied.".to_owned();
        Ok(())
    }

    fn apply_to_document(&self, document: &mut DocumentMut) -> Result<()> {
        if !document.contains_key("active_profile") {
            document["active_profile"] = value(self.profile_name.clone());
        }
        // A new editable theme is written in full first.
        if let Some(Value::Text(name)) = self.changed.get("theme.create") {
            let serialized = toml::to_string(&self.theme)
                .map_err(|error| anyhow!("could not serialize theme: {error}"))?
                .parse::<DocumentMut>()?;
            let themes = table_at(document.as_table_mut(), &["themes"])?;
            themes.insert(name, Item::Table(serialized.as_table().clone()));
        }
        for (key, new) in &self.changed {
            if key == "theme.create" {
                continue;
            }
            if let Some(color_key) = key.strip_prefix("color.") {
                let theme = table_at(document.as_table_mut(), &["themes", &self.theme_name])?;
                if let Some(index) = color_key.strip_prefix("palette.") {
                    // The whole palette is rewritten so it stays a 16-entry array.
                    let _: usize = index.parse()?;
                    let palette = self
                        .theme
                        .palette
                        .iter()
                        .map(String::as_str)
                        .collect::<toml_edit::Array>();
                    theme.insert("palette", value(palette));
                } else if let Value::Text(color) = new {
                    theme.insert(color_key, value(color.clone()));
                }
                continue;
            }
            let path = profile_path(key);
            let (parents, leaf) = path.split_at(path.len() - 1);
            let mut full = vec!["profiles", self.profile_name.as_str()];
            full.extend(parents.iter().map(String::as_str));
            let table = table_at(document.as_table_mut(), &full)?;
            match (key.as_str(), new) {
                ("shell_args", Value::Text(text)) => {
                    let args = split_arguments(text)
                        .iter()
                        .map(String::as_str)
                        .collect::<toml_edit::Array>();
                    table.insert(&leaf[0], value(args));
                }
                (_, Value::Text(text)) if text.is_empty() && is_optional(key) => {
                    table.remove(&leaf[0]);
                }
                (_, Value::Text(text)) => {
                    replace_value(table, &leaf[0], value(text.clone()));
                }
                (_, Value::Bool(flag)) => {
                    replace_value(table, &leaf[0], value(*flag));
                }
                (_, Value::Number(number)) => {
                    if is_integer(key) {
                        replace_value(table, &leaf[0], value(number.round() as i64));
                    } else {
                        replace_value(table, &leaf[0], value(*number));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Sets `key`, keeping the comments around a value it replaces.
fn replace_value(table: &mut Table, key: &str, mut item: Item) {
    if let (Some(Item::Value(old)), Item::Value(new)) = (table.get(key), &mut item) {
        *new.decor_mut() = old.decor().clone();
    }
    table.insert(key, item);
}

/// Copies a `width` x `height` block of pixels onto the canvas.
fn blit(
    canvas: &mut Canvas<'_>,
    clip: Clip,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    pixels: &[u32],
) {
    let (canvas_width, _) = canvas.size();
    for row in 0..height {
        let target_y = y + row;
        if target_y < clip.y || target_y >= clip.bottom {
            continue;
        }
        for column in 0..width {
            let target_x = x + column;
            if target_x < clip.x || target_x >= clip.right {
                continue;
            }
            let Some(pixel) = pixels.get((row * width + column) as usize) else {
                return;
            };
            canvas.buffer[target_y as usize * canvas_width as usize + target_x as usize] = *pixel;
        }
    }
}

struct Layout {
    panel: (i32, i32, i32, i32),
    sidebar_width: i32,
    row_height: i32,
    list_top: i32,
    visible_rows: usize,
}

/// Horizontal layout of the settings list (and of the preview, in the
/// theme section).
struct Columns {
    list_x: i32,
    list_width: i32,
    value_x: i32,
    /// x, y, width, height of the preview.
    preview: Option<(i32, i32, i32, i32)>,
}

impl Columns {
    /// Start and width of a slider track.
    fn slider(&self, cell: (u32, u32)) -> (i32, i32) {
        let available = self.list_x + self.list_width - self.value_x - cell.0 as i32 * 7;
        (
            self.value_x,
            (SLIDER_COLUMNS * cell.0 as i32)
                .min(available)
                .max(cell.0 as i32 * 4),
        )
    }
}

fn table_at<'a>(root: &'a mut Table, path: &[&str]) -> Result<&'a mut Table> {
    let mut table = root;
    for part in path {
        let entry = table.entry(part).or_insert_with(|| {
            let mut new = Table::new();
            new.set_implicit(true);
            Item::Table(new)
        });
        table = entry
            .as_table_mut()
            .ok_or_else(|| anyhow!("configuration key {part:?} is not a table"))?;
    }
    Ok(table)
}

fn profile_path(key: &str) -> Vec<String> {
    key.split('.').map(str::to_owned).collect()
}

fn is_optional(key: &str) -> bool {
    matches!(
        key,
        "shell"
            | "working_directory"
            | "background.image"
            | "typography.bold_font"
            | "typography.italic_font"
    )
}

fn is_integer(key: &str) -> bool {
    matches!(
        key,
        "window_width"
            | "window_height"
            | "scrollback_lines"
            | "cursor.interval_ms"
            | "behavior.padding"
            | "behavior.divider_width"
            | "behavior.wheel_scroll_lines"
            | "behavior.max_fps"
            | "behavior.notify_command_seconds"
    )
}

/// Splits shell arguments on whitespace, honouring simple quotes.
fn split_arguments(text: &str) -> Vec<String> {
    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    for character in text.chars() {
        match (quote, character) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(character);
                has_token = true;
            }
            (None, c) if c.is_whitespace() => {
                if has_token {
                    arguments.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            (_, c) => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        arguments.push(current);
    }
    arguments
}

fn join_arguments(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|argument| {
            if argument.is_empty() || argument.chars().any(char::is_whitespace) {
                format!("\"{argument}\"")
            } else {
                argument.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn named_key_name(key: NamedKey) -> Option<&'static str> {
    Some(match key {
        NamedKey::Tab => "Tab",
        NamedKey::Enter => "Enter",
        NamedKey::Space => "Space",
        NamedKey::Backspace => "Backspace",
        NamedKey::Delete => "Delete",
        NamedKey::Insert => "Insert",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        NamedKey::ArrowUp => "Up",
        NamedKey::ArrowDown => "Down",
        NamedKey::ArrowLeft => "Left",
        NamedKey::ArrowRight => "Right",
        NamedKey::Escape => "Escape",
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        _ => return None,
    })
}

fn optional_text(value: &Option<String>) -> Value {
    Value::Text(value.clone().unwrap_or_default())
}

fn get_value(profile: &Profile, theme: &Theme, key: &str) -> Value {
    let behavior = &profile.behavior;
    let typography = &profile.typography;
    match key {
        "theme" => Value::Text(profile.theme.clone()),
        "font" => Value::Text(profile.font.clone()),
        "font_size" => Value::Number(f64::from(profile.font_size)),
        "window_width" => Value::Number(f64::from(profile.window_width)),
        "window_height" => Value::Number(f64::from(profile.window_height)),
        "window_title" => Value::Text(profile.window_title.clone()),
        "scrollback_lines" => Value::Number(profile.scrollback_lines as f64),
        "shell" => optional_text(&profile.shell),
        "shell_args" => Value::Text(join_arguments(&profile.shell_args)),
        "working_directory" => optional_text(&profile.working_directory),
        "typography.font_weight" => Value::Text(typography.font_weight.clone()),
        "typography.bold_font" => optional_text(&typography.bold_font),
        "typography.italic_font" => optional_text(&typography.italic_font),
        "typography.horizontal_spacing" => Value::Number(f64::from(typography.horizontal_spacing)),
        "typography.vertical_spacing" => Value::Number(f64::from(typography.vertical_spacing)),
        "typography.alignment" => Value::Text(typography.alignment.clone()),
        "typography.antialiasing" => Value::Bool(typography.antialiasing),
        "typography.builtin_box_drawing" => Value::Bool(typography.builtin_box_drawing),
        "typography.ligatures" => Value::Bool(typography.ligatures),
        "typography.automatic_fallback" => Value::Bool(typography.automatic_fallback),
        "cursor.style" => Value::Text(profile.cursor.style.clone()),
        "cursor.blink" => Value::Bool(profile.cursor.blink),
        "cursor.interval_ms" => Value::Number(profile.cursor.interval_ms as f64),
        "cursor.hide_when_unfocused" => Value::Bool(profile.cursor.hide_when_unfocused),
        "background.image" => optional_text(&profile.background.image),
        "background.fit" => Value::Text(profile.background.fit.clone()),
        "background.opacity" => Value::Number(f64::from(profile.background.opacity)),
        "background.intensity" => Value::Number(f64::from(profile.background.intensity)),
        "background.enabled" => Value::Bool(profile.background.enabled),
        "background.readable_text" => Value::Bool(profile.background.readable_text),
        "behavior.term" => Value::Text(behavior.term.clone()),
        "behavior.close_on_exit" => Value::Bool(behavior.close_on_exit),
        "behavior.confirm_close_running" => Value::Bool(behavior.confirm_close_running),
        "behavior.kitty_keyboard" => Value::Bool(behavior.kitty_keyboard),
        "behavior.bold_is_bright" => Value::Bool(behavior.bold_is_bright),
        "behavior.visual_bell" => Value::Bool(behavior.visual_bell),
        "behavior.osc52_read" => Value::Bool(behavior.osc52_read),
        "behavior.mouse_reporting" => Value::Bool(behavior.mouse_reporting),
        "behavior.wheel_scrollback" => Value::Bool(behavior.wheel_scrollback),
        "behavior.wheel_scroll_lines" => Value::Number(f64::from(behavior.wheel_scroll_lines)),
        "behavior.select_on_drag" => Value::Bool(behavior.select_on_drag),
        "behavior.copy_on_select" => Value::Bool(behavior.copy_on_select),
        "behavior.bracketed_paste" => Value::Bool(behavior.bracketed_paste),
        "behavior.word_separators" => Value::Text(behavior.word_separators.clone()),
        "behavior.always_show_tabs" => Value::Bool(behavior.always_show_tabs),
        "behavior.inherit_working_directory" => Value::Bool(behavior.inherit_working_directory),
        "behavior.divider_width" => Value::Number(f64::from(behavior.divider_width)),
        "behavior.unfocused_dim" => Value::Number(f64::from(behavior.unfocused_dim)),
        "behavior.padding" => Value::Number(f64::from(behavior.padding)),
        "behavior.max_fps" => Value::Number(f64::from(behavior.max_fps)),
        "behavior.shell_integration" => Value::Bool(behavior.shell_integration),
        "behavior.desktop_notifications" => Value::Bool(behavior.desktop_notifications),
        "behavior.notify_command_seconds" => {
            Value::Number(f64::from(behavior.notify_command_seconds))
        }
        "behavior.right_click" => Value::Text(behavior.right_click.clone()),
        "behavior.restore_session" => Value::Bool(behavior.restore_session),
        "color.foreground" => Value::Text(theme.foreground.clone()),
        "color.background" => Value::Text(theme.background.clone()),
        "color.cursor" => Value::Text(theme.cursor.clone()),
        "color.selection" => Value::Text(theme.selection.clone()),
        "color.selection_text" => Value::Text(theme.selection_text.clone()),
        _ => {
            if let Some(index) = key
                .strip_prefix("color.palette.")
                .and_then(|i| i.parse::<usize>().ok())
            {
                return Value::Text(theme.palette.get(index).cloned().unwrap_or_default());
            }
            if let Some(action) = key.strip_prefix("keybindings.") {
                return Value::Text(
                    profile
                        .keybindings
                        .entries()
                        .into_iter()
                        .find(|(name, _)| *name == action)
                        .map(|(_, binding)| binding.clone())
                        .unwrap_or_default(),
                );
            }
            Value::Text(String::new())
        }
    }
}

fn set_value(profile: &mut Profile, theme: &mut Theme, key: &str, new: &Value) -> Result<()> {
    let text = || match new {
        Value::Text(text) => Ok(text.clone()),
        _ => Err(anyhow!("expected text for {key}")),
    };
    let optional = || text().map(|text| (!text.trim().is_empty()).then_some(text));
    let flag = || match new {
        Value::Bool(flag) => Ok(*flag),
        _ => Err(anyhow!("expected on/off for {key}")),
    };
    let number = || match new {
        Value::Number(number) => Ok(*number),
        _ => Err(anyhow!("expected a number for {key}")),
    };
    let behavior = &mut profile.behavior;
    let typography = &mut profile.typography;
    match key {
        "theme" => profile.theme = text()?,
        "font" => {
            let font = text()?;
            if font.trim().is_empty() {
                return Err(anyhow!("the font cannot be empty"));
            }
            profile.font = font;
        }
        "font_size" => profile.font_size = number()? as f32,
        "window_width" => profile.window_width = number()? as u32,
        "window_height" => profile.window_height = number()? as u32,
        "window_title" => profile.window_title = text()?,
        "scrollback_lines" => profile.scrollback_lines = number()? as usize,
        "shell" => profile.shell = optional()?,
        "shell_args" => profile.shell_args = split_arguments(&text()?),
        "working_directory" => profile.working_directory = optional()?,
        "typography.font_weight" => typography.font_weight = text()?,
        "typography.bold_font" => typography.bold_font = optional()?,
        "typography.italic_font" => typography.italic_font = optional()?,
        "typography.horizontal_spacing" => typography.horizontal_spacing = number()? as f32,
        "typography.vertical_spacing" => typography.vertical_spacing = number()? as f32,
        "typography.alignment" => typography.alignment = text()?,
        "typography.antialiasing" => typography.antialiasing = flag()?,
        "typography.builtin_box_drawing" => typography.builtin_box_drawing = flag()?,
        "typography.ligatures" => typography.ligatures = flag()?,
        "typography.automatic_fallback" => typography.automatic_fallback = flag()?,
        "cursor.style" => profile.cursor.style = text()?,
        "cursor.blink" => profile.cursor.blink = flag()?,
        "cursor.interval_ms" => profile.cursor.interval_ms = number()? as u64,
        "cursor.hide_when_unfocused" => profile.cursor.hide_when_unfocused = flag()?,
        "background.image" => profile.background.image = optional()?,
        "background.fit" => profile.background.fit = text()?,
        "background.opacity" => profile.background.opacity = number()? as f32,
        "background.intensity" => profile.background.intensity = number()? as f32,
        "background.enabled" => profile.background.enabled = flag()?,
        "background.readable_text" => profile.background.readable_text = flag()?,
        "behavior.term" => behavior.term = text()?,
        "behavior.close_on_exit" => behavior.close_on_exit = flag()?,
        "behavior.confirm_close_running" => behavior.confirm_close_running = flag()?,
        "behavior.kitty_keyboard" => behavior.kitty_keyboard = flag()?,
        "behavior.bold_is_bright" => behavior.bold_is_bright = flag()?,
        "behavior.visual_bell" => behavior.visual_bell = flag()?,
        "behavior.osc52_read" => behavior.osc52_read = flag()?,
        "behavior.mouse_reporting" => behavior.mouse_reporting = flag()?,
        "behavior.wheel_scrollback" => behavior.wheel_scrollback = flag()?,
        "behavior.wheel_scroll_lines" => behavior.wheel_scroll_lines = number()? as u32,
        "behavior.select_on_drag" => behavior.select_on_drag = flag()?,
        "behavior.copy_on_select" => behavior.copy_on_select = flag()?,
        "behavior.bracketed_paste" => behavior.bracketed_paste = flag()?,
        "behavior.word_separators" => behavior.word_separators = text()?,
        "behavior.always_show_tabs" => behavior.always_show_tabs = flag()?,
        "behavior.inherit_working_directory" => behavior.inherit_working_directory = flag()?,
        "behavior.divider_width" => behavior.divider_width = number()? as u32,
        "behavior.unfocused_dim" => behavior.unfocused_dim = number()? as f32,
        "behavior.padding" => behavior.padding = number()? as u32,
        "behavior.max_fps" => behavior.max_fps = number()? as u32,
        "behavior.shell_integration" => behavior.shell_integration = flag()?,
        "behavior.desktop_notifications" => behavior.desktop_notifications = flag()?,
        "behavior.notify_command_seconds" => behavior.notify_command_seconds = number()? as u32,
        "behavior.right_click" => behavior.right_click = text()?,
        "behavior.restore_session" => behavior.restore_session = flag()?,
        "color.foreground" => theme.foreground = text()?,
        "color.background" => theme.background = text()?,
        "color.cursor" => theme.cursor = text()?,
        "color.selection" => theme.selection = text()?,
        "color.selection_text" => theme.selection_text = text()?,
        _ => {
            if let Some(index) = key
                .strip_prefix("color.palette.")
                .and_then(|i| i.parse::<usize>().ok())
            {
                let color = text()?;
                if let Some(slot) = theme.palette.get_mut(index) {
                    *slot = color;
                    return Ok(());
                }
                return Err(anyhow!("palette index {index} is out of range"));
            }
            if let Some(action) = key.strip_prefix("keybindings.") {
                let binding = text()?;
                let slot = profile
                    .keybindings
                    .get_mut(action)
                    .ok_or_else(|| anyhow!("unknown shortcut {action}"))?;
                *slot = binding;
                return Ok(());
            }
            return Err(anyhow!("unknown setting {key}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(text: &str) -> RockyConfig {
        RockyConfig::validate_text(text).unwrap()
    }

    #[test]
    fn argument_splitting_round_trips_quotes() {
        assert_eq!(
            split_arguments("--login -c 'echo hi'"),
            ["--login", "-c", "echo hi"]
        );
        assert_eq!(
            join_arguments(&["-c".into(), "echo hi".into()]),
            "-c \"echo hi\""
        );
        assert_eq!(split_arguments(""), Vec::<String>::new());
    }

    #[test]
    fn saving_changes_only_touches_changed_keys_and_keeps_comments() {
        let directory = std::env::temp_dir().join(format!("rocky-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("rocky.toml");
        let original = "# my settings\nactive_profile = \"default\"\n\n[profiles.default]\nfont_size = 13.0 # keep this comment\ntheme = \"nord\"\n";
        std::fs::write(&path, original).unwrap();
        let config = config_with(original);
        let mut preferences = Preferences::new(&config);
        preferences.set("cursor.blink", Value::Bool(false));
        preferences.set("keybindings.new_tab", Value::Text("Ctrl+Alt+T".into()));
        preferences.set("shell_args", Value::Text("--login -i".into()));
        preferences.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# my settings"));
        assert!(saved.contains("font_size = 13.0 # keep this comment"));
        assert!(saved.contains("blink = false"));
        assert!(saved.contains("new_tab = \"Ctrl+Alt+T\""));
        let reloaded = config_with(&saved);
        let profile = &reloaded.profiles["default"];
        assert!(!profile.cursor.blink);
        assert_eq!(profile.shell_args, ["--login", "-i"]);
        assert_eq!(profile.font_size, 13.0);
        assert_eq!(profile.theme, "nord");
        assert_eq!(
            std::fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            original
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn builtin_themes_require_a_copy_before_editing_colors() {
        let config = RockyConfig::default();
        let mut preferences = Preferences::new(&config);
        preferences.set("color.foreground", Value::Text("#ffffff".into()));
        assert!(!preferences.changed.contains_key("color.foreground"));
        preferences.copy_theme();
        preferences.set("color.foreground", Value::Text("#ffffff".into()));
        let mut document = DocumentMut::new();
        preferences.apply_to_document(&mut document).unwrap();
        let text = document.to_string();
        let reloaded = config_with(&text);
        let name = &preferences.theme_name;
        assert_eq!(reloaded.themes[name].foreground, "#ffffff");
        assert_eq!(reloaded.profiles["default"].theme, *name);
    }

    #[test]
    fn numbers_and_choices_cycle_within_their_bounds() {
        let config = RockyConfig::default();
        let mut preferences = Preferences::new(&config);
        preferences.category = 3;
        preferences.row = 2; // blink interval
        let before = preferences.get("cursor.interval_ms");
        preferences.adjust(1);
        assert_ne!(preferences.get("cursor.interval_ms"), before);
        preferences.row = 0; // cursor shape
        preferences.adjust(-1);
        assert_eq!(preferences.get("cursor.style"), Value::Text("beam".into()));
    }

    #[test]
    fn shortcut_capture_records_modifiers() {
        let config = RockyConfig::default();
        let mut preferences = Preferences::new(&config);
        preferences.category = 7;
        preferences.row = 0;
        preferences.activate();
        assert!(preferences.capturing);
        let key = Key::Character("k".into());
        preferences.capture_shortcut(
            &key,
            Mods {
                ctrl: true,
                shift: true,
                ..Mods::default()
            },
        );
        assert_eq!(
            preferences.get("keybindings.copy"),
            Value::Text("Ctrl+Shift+K".into())
        );
    }

    fn select_key(preferences: &mut Preferences, key: &str) {
        preferences.row = preferences
            .settings()
            .iter()
            .position(|setting| setting.key == key)
            .unwrap_or_else(|| panic!("{key} is not in the category"));
    }

    #[test]
    fn theme_section_lists_every_theme_and_marks_the_active_one() {
        let config = config_with("[profiles.default]\ntheme = \"nord\"\n");
        let preferences = Preferences::new(&config);
        assert_eq!(CATEGORIES[0], "Theme");
        let settings = preferences.settings();
        let listed: Vec<_> = settings
            .iter()
            .filter_map(|setting| match &setting.kind {
                Kind::ThemeOption(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(listed, config.themes.keys().cloned().collect::<Vec<_>>());
        // Opens on the active theme, never on a section title.
        assert_eq!(settings[preferences.row].key, "theme.option.nord");
        assert!(settings.iter().any(|s| s.key == "background.enabled"));
        assert!(settings.iter().any(|s| s.key == "action.choose_background"));
    }

    #[test]
    fn choosing_a_theme_keeps_the_background_and_previews_it() {
        let directory = std::env::temp_dir().join(format!("rocky-theme-bg-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let image = directory.join("bg.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 255]))
            .save(&image)
            .unwrap();
        let text = format!(
            "[profiles.default]\ntheme = \"nord\"\n[profiles.default.background]\nimage = {:?}\nopacity = 0.4\n",
            image.to_string_lossy()
        );
        let config = config_with(&text);
        let mut preferences = Preferences::new(&config);
        let other = config
            .themes
            .keys()
            .find(|name| *name != "nord")
            .unwrap()
            .clone();
        select_key(&mut preferences, &format!("theme.option.{other}"));
        let outcome = preferences.handle_key(&Key::Named(NamedKey::Enter), None, Mods::default());
        assert!(outcome.preview, "a theme change is shown at once");
        assert_eq!(preferences.theme_name, other);
        let preview = preferences.preview_config(&text).unwrap();
        assert_eq!(preview.profiles["default"].theme, other);
        assert_eq!(preview.background.opacity, 0.4);
        assert_eq!(preview.background.active_image(), Some(image.clone()));

        // Turning the image off keeps it, and keeps the theme.
        select_key(&mut preferences, "background.enabled");
        let outcome = preferences.handle_key(&Key::Named(NamedKey::Enter), None, Mods::default());
        assert!(outcome.preview);
        let preview = preferences.preview_config(&text).unwrap();
        assert_eq!(preview.background.active_image(), None);
        assert!(preview.background.image.is_some());
        assert_eq!(preview.profiles["default"].theme, other);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn background_actions_choose_remove_and_save() {
        let directory = std::env::temp_dir().join(format!("rocky-bg-save-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let image = directory.join("picked.webp");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([1, 2, 3, 255]),
        ))
        .write_to(&mut encoded, image::ImageFormat::WebP)
        .unwrap();
        std::fs::write(&image, encoded.into_inner()).unwrap();
        let path = directory.join("rocky.toml");
        let original = "[profiles.default.background]\nenabled = false\nfit = \"cover\" # mine\n";
        std::fs::write(&path, original).unwrap();
        let config = config_with(original);
        let mut preferences = Preferences::new(&config);

        select_key(&mut preferences, "action.choose_background");
        let outcome = preferences.handle_key(&Key::Named(NamedKey::Enter), None, Mods::default());
        assert!(outcome.pick_image, "the chooser is asked for");
        // A file that is not an image is refused.
        let outcome = preferences.image_chosen(Ok(Some(path.to_string_lossy().into_owned())));
        assert!(!outcome.preview);
        assert!(preferences.status.starts_with("Cannot use that image"));
        let outcome = preferences.image_chosen(Ok(Some(image.to_string_lossy().into_owned())));
        assert!(outcome.preview);
        assert!(preferences.status.contains("4×3"));
        assert_eq!(preferences.get("background.enabled"), Value::Bool(true));

        select_key(&mut preferences, "background.fit");
        preferences.set("background.fit", Value::Text("stretch".into()));
        preferences.set("background.opacity", Value::Number(0.35));
        preferences.save(&path).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# mine"), "{saved}");
        let reloaded = config_with(&saved);
        assert!(reloaded.background.enabled);
        assert_eq!(reloaded.background.fit, "stretch");
        assert!((reloaded.background.opacity - 0.35).abs() < 1e-6);
        assert_eq!(reloaded.background.active_image(), Some(image.clone()));

        // Remove the image: the key goes away, the other settings stay.
        let mut preferences = Preferences::new(&reloaded);
        select_key(&mut preferences, "action.remove_background");
        preferences.handle_key(&Key::Named(NamedKey::Enter), None, Mods::default());
        preferences.save(&path).unwrap();
        let reloaded = config_with(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(reloaded.background.image, None);
        assert_eq!(reloaded.background.fit, "stretch");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn sliders_follow_the_pointer_in_steps() {
        let config = RockyConfig::default();
        let mut preferences = Preferences::new(&config);
        select_key(&mut preferences, "background.opacity");
        let row = preferences.row;
        preferences.dragging = Some(row);
        preferences.slide_to(150, 100, 200);
        assert_eq!(preferences.get("background.opacity"), Value::Number(0.25));
        preferences.slide_to(10_000, 100, 200);
        assert_eq!(preferences.get("background.opacity"), Value::Number(1.0));
        preferences.slide_to(-50, 100, 200);
        assert_eq!(preferences.get("background.opacity"), Value::Number(0.0));
        // Arrow keys skip section titles.
        preferences.row = 0;
        preferences.normalize_row(1);
        assert!(preferences.settings()[preferences.row].selectable());
    }
}
