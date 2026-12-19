use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Image drawn behind the terminal. Independent of the theme: changing the
/// theme keeps the image, and turning the image off keeps the theme.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct BackgroundConfig {
    /// Show the image. Turning it off keeps `image`, so it can be turned
    /// back on later (0.5.1; files without the key keep showing their image).
    pub enabled: bool,
    pub image: Option<String>,
    /// cover, contain, stretch, center or tile.
    pub fit: String,
    /// How much of the image shows through the theme's background colour.
    pub opacity: f32,
    /// Brightness of the image itself (1 = unchanged).
    pub intensity: f32,
    /// Fade the image wherever it would leave too little contrast with the
    /// theme's text colour (0.5.1).
    pub readable_text: bool,
}

pub const FIT_MODES: [&str; 5] = ["cover", "contain", "stretch", "center", "tile"];

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            image: None,
            fit: "cover".to_owned(),
            opacity: 1.0,
            intensity: 1.0,
            readable_text: true,
        }
    }
}

impl BackgroundConfig {
    pub fn validate(&mut self) {
        self.fit = self.fit.to_ascii_lowercase();
        if !FIT_MODES.contains(&self.fit.as_str()) {
            eprintln!(
                "Rocky config: background.fit must be cover, contain, stretch, center, or tile; using cover."
            );
            self.fit = "cover".to_owned();
        }
        if !self.opacity.is_finite() || !(0.0..=1.0).contains(&self.opacity) {
            eprintln!("Rocky config: background.opacity must be between 0 and 1; using 1.");
            self.opacity = 1.0;
        }
        if !self.intensity.is_finite() || !(0.0..=1.0).contains(&self.intensity) {
            eprintln!("Rocky config: background.intensity must be between 0 and 1; using 1.");
            self.intensity = 1.0;
        }
        if self
            .image
            .as_deref()
            .is_some_and(|image| image.trim().is_empty())
        {
            self.image = None;
        }
    }

    /// The image to draw, with `~` expanded: `None` when there is none or
    /// it is turned off.
    pub fn active_image(&self) -> Option<PathBuf> {
        if !self.enabled {
            return None;
        }
        self.image
            .as_deref()
            .map(str::trim)
            .filter(|image| !image.is_empty())
            .map(super::expand_home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_image_is_kept_while_turned_off_and_home_is_expanded() {
        let mut background = BackgroundConfig {
            image: Some("~/Pictures/sea.webp".to_owned()),
            ..BackgroundConfig::default()
        };
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(
                background.active_image(),
                Some(PathBuf::from(home).join("Pictures/sea.webp"))
            );
        }
        background.enabled = false;
        assert_eq!(background.active_image(), None);
        assert_eq!(background.image.as_deref(), Some("~/Pictures/sea.webp"));
    }

    #[test]
    fn old_files_keep_their_image_and_stretch_is_accepted() {
        // 0.5.0 files have no `enabled` or `readable_text` keys.
        let mut background: BackgroundConfig =
            toml::from_str("image = '/tmp/a.png'\nfit = 'Stretch'\n").unwrap();
        background.validate();
        assert!(background.enabled);
        assert!(background.readable_text);
        assert_eq!(background.fit, "stretch");
        let mut invalid: BackgroundConfig = toml::from_str("fit = 'zoom'\nimage = ' '").unwrap();
        invalid.validate();
        assert_eq!(invalid.fit, "cover");
        assert_eq!(invalid.image, None);
    }
}
