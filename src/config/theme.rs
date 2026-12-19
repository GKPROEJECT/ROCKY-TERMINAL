use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Theme {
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

impl Theme {
    pub fn validate(&mut self, name: &str) {
        let fallback = Self::default();
        sanitize(
            name,
            "foreground",
            &mut self.foreground,
            &fallback.foreground,
        );
        sanitize(
            name,
            "background",
            &mut self.background,
            &fallback.background,
        );
        sanitize(name, "cursor", &mut self.cursor, &fallback.cursor);
        sanitize(name, "selection", &mut self.selection, &fallback.selection);
        sanitize(
            name,
            "selection_text",
            &mut self.selection_text,
            &fallback.selection_text,
        );
        if self.palette.len() != 16 {
            eprintln!("Rocky theme {name}: palette must have 16 colors; using Rocky Dark.");
            self.palette = fallback.palette;
        } else {
            for (index, color) in self.palette.iter_mut().enumerate() {
                sanitize(
                    name,
                    &format!("palette[{index}]"),
                    color,
                    &fallback.palette[index],
                );
            }
        }
        if let Some(palette) = &mut self.palette_256 {
            if palette.len() != 256 {
                eprintln!("Rocky theme {name}: palette_256 must have 256 colors; ignoring it.");
                self.palette_256 = None;
            } else {
                for (index, color) in palette.iter_mut().enumerate() {
                    sanitize(
                        name,
                        &format!("palette_256[{index}]"),
                        color,
                        &xterm_color(index),
                    );
                }
            }
        }
        if let Some(color) = &mut self.scrollbar_track {
            sanitize(name, "scrollbar_track", color, fallback.background.as_str());
        }
        if let Some(color) = &mut self.scrollbar_thumb {
            sanitize(name, "scrollbar_thumb", color, fallback.cursor.as_str());
        }
        self.extra.retain(|extra_name, value| {
            if !is_hex_color(value) {
                eprintln!("Rocky theme {name}: invalid extra color {extra_name:?}; ignoring it.");
                false
            } else {
                true
            }
        });
    }

    pub fn rocky_dark() -> Self {
        theme(
            "#d8dee9",
            "#151a22",
            "#6f8499",
            "#3b536d",
            "#ffffff",
            [
                "#282c34", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2",
                "#abb2bf", "#5c6370", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd",
                "#56b6c2", "#ffffff",
            ],
        )
    }

    pub fn builtins() -> BTreeMap<String, Self> {
        let mut themes = BTreeMap::new();
        for (name, value) in [
            ("rocky-dark", Self::rocky_dark()),
            (
                "rocky-light",
                theme(
                    "#242933",
                    "#f5f6f8",
                    "#52627a",
                    "#cbd8ea",
                    "#17202c",
                    [
                        "#303846", "#c0394b", "#39734c", "#9a6d00", "#316fa8", "#86519a",
                        "#247b83", "#d9dde5", "#697386", "#d93d52", "#4a8f5e", "#b18113",
                        "#4688c6", "#9b64ae", "#3195a0", "#ffffff",
                    ],
                ),
            ),
            (
                "nord",
                theme(
                    "#d8dee9",
                    "#2e3440",
                    "#88c0d0",
                    "#434c5e",
                    "#eceff4",
                    [
                        "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead",
                        "#88c0d0", "#e5e9f0", "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b",
                        "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4",
                    ],
                ),
            ),
            (
                "dracula",
                theme(
                    "#f8f8f2",
                    "#282a36",
                    "#bd93f9",
                    "#44475a",
                    "#f8f8f2",
                    [
                        "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6",
                        "#8be9fd", "#f8f8f2", "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5",
                        "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
                    ],
                ),
            ),
            (
                "tokyo-night",
                theme(
                    "#c0caf5",
                    "#1a1b26",
                    "#7aa2f7",
                    "#283457",
                    "#c0caf5",
                    [
                        "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7",
                        "#7dcfff", "#a9b1d6", "#414868", "#f7768e", "#9ece6a", "#e0af68",
                        "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5",
                    ],
                ),
            ),
            (
                "catppuccin-mocha",
                theme(
                    "#cdd6f4",
                    "#1e1e2e",
                    "#f5c2e7",
                    "#45475a",
                    "#cdd6f4",
                    [
                        "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7",
                        "#94e2d5", "#bac2de", "#585b70", "#f38ba8", "#a6e3a1", "#f9e2af",
                        "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
                    ],
                ),
            ),
            (
                "gruvbox-dark",
                theme(
                    "#ebdbb2",
                    "#282828",
                    "#fabd2f",
                    "#504945",
                    "#fbf1c7",
                    [
                        "#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286",
                        "#689d6a", "#a89984", "#928374", "#fb4934", "#b8bb26", "#fabd2f",
                        "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
                    ],
                ),
            ),
            (
                "monokai",
                theme(
                    "#f8f8f2",
                    "#272822",
                    "#f8f8f0",
                    "#49483e",
                    "#ffffff",
                    [
                        "#272822", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff",
                        "#a1efe4", "#f8f8f2", "#75715e", "#f92672", "#a6e22e", "#f4bf75",
                        "#66d9ef", "#ae81ff", "#a1efe4", "#f9f8f5",
                    ],
                ),
            ),
            (
                "solarized-dark",
                theme(
                    "#839496",
                    "#002b36",
                    "#93a1a1",
                    "#073642",
                    "#fdf6e3",
                    [
                        "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682",
                        "#2aa198", "#eee8d5", "#002b36", "#cb4b16", "#586e75", "#657b83",
                        "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
                    ],
                ),
            ),
            (
                "solarized-light",
                theme(
                    "#657b83",
                    "#fdf6e3",
                    "#586e75",
                    "#eee8d5",
                    "#073642",
                    [
                        "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682",
                        "#2aa198", "#eee8d5", "#002b36", "#cb4b16", "#586e75", "#657b83",
                        "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
                    ],
                ),
            ),
        ] {
            themes.insert(name.to_owned(), value);
        }
        themes
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::rocky_dark()
    }
}

fn theme(
    foreground: &str,
    background: &str,
    cursor: &str,
    selection: &str,
    selection_text: &str,
    palette: [&str; 16],
) -> Theme {
    Theme {
        foreground: foreground.to_owned(),
        background: background.to_owned(),
        cursor: cursor.to_owned(),
        selection: selection.to_owned(),
        selection_text: selection_text.to_owned(),
        palette: palette.into_iter().map(str::to_owned).collect(),
        palette_256: None,
        scrollbar_track: None,
        scrollbar_thumb: None,
        extra: BTreeMap::new(),
    }
}

fn sanitize(theme: &str, field: &str, value: &mut String, fallback: &str) {
    if !is_hex_color(value) {
        eprintln!("Rocky theme {theme}: invalid {field}; using {fallback}.");
        *value = fallback.to_owned();
    }
}

pub fn is_hex_color(value: &str) -> bool {
    let value = value.strip_prefix('#').unwrap_or_default();
    value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn xterm_color(index: usize) -> String {
    let value = if index < 16 {
        const BASE: [&str; 16] = [
            "#000000", "#800000", "#008000", "#808000", "#000080", "#800080", "#008080", "#c0c0c0",
            "#808080", "#ff0000", "#00ff00", "#ffff00", "#0000ff", "#ff00ff", "#00ffff", "#ffffff",
        ];
        return BASE[index].to_owned();
    } else if index < 232 {
        let cube = index - 16;
        let level = |component: usize| {
            if component == 0 {
                0
            } else {
                55 + component * 40
            }
        };
        (level(cube / 36), level((cube / 6) % 6), level(cube % 6))
    } else {
        let shade = 8 + (index - 232) * 10;
        (shade, shade, shade)
    };
    format!("#{:02x}{:02x}{:02x}", value.0, value.1, value.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ships_requested_theme_presets_with_valid_ansi_palettes() {
        let themes = Theme::builtins();
        for name in [
            "rocky-dark",
            "rocky-light",
            "nord",
            "dracula",
            "tokyo-night",
            "catppuccin-mocha",
            "gruvbox-dark",
            "monokai",
            "solarized-dark",
            "solarized-light",
        ] {
            let theme = themes.get(name).expect("preset should be present");
            assert_eq!(theme.palette.len(), 16, "{name}");
            assert!(theme.palette.iter().all(|color| is_hex_color(color)));
        }
    }

    #[test]
    fn rejects_bad_color_values_and_malformed_256_color_palettes() {
        let mut theme = Theme {
            background: "transparent".to_owned(),
            palette_256: Some(vec!["#000000".to_owned()]),
            ..Theme::default()
        };
        theme.validate("test");
        assert_eq!(theme.background, Theme::default().background);
        assert!(theme.palette_256.is_none());
    }
}
