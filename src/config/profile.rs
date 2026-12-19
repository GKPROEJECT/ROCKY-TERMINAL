use serde::{Deserialize, Serialize};

use super::{BackgroundConfig, CursorConfig, Keybindings, TerminalBehavior, TypographyConfig};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Profile {
    pub font: String,
    pub font_size: f32,
    pub typography: TypographyConfig,
    pub theme: String,
    pub background: BackgroundConfig,
    pub cursor: CursorConfig,
    pub window_width: u32,
    pub window_height: u32,
    pub window_title: String,
    pub scrollback_lines: usize,
    pub shell: Option<String>,
    pub shell_args: Vec<String>,
    pub working_directory: Option<String>,
    pub keybindings: Keybindings,
    pub behavior: TerminalBehavior,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            font: "/usr/share/fonts/TTF/DejaVuSansMono.ttf".to_owned(),
            font_size: 14.0,
            typography: TypographyConfig::default(),
            theme: "rocky-dark".to_owned(),
            background: BackgroundConfig::default(),
            cursor: CursorConfig::default(),
            window_width: 1100,
            window_height: 700,
            window_title: "Rocky Terminal".to_owned(),
            scrollback_lines: 10_000,
            shell: None,
            shell_args: Vec::new(),
            working_directory: None,
            keybindings: Keybindings::default(),
            behavior: TerminalBehavior::default(),
        }
    }
}
