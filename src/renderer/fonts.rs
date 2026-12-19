//! Font discovery through fontconfig's command-line tools.
//!
//! Rocky keeps fontdue for rasterisation and asks fontconfig (`fc-match`,
//! `fc-scan`, always present where fontconfig is installed) to resolve family
//! names, styled faces and per-character fallbacks. No new library is linked.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use fontdue::{Font, FontSettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceStyle {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

impl FaceStyle {
    fn pattern(self) -> &'static str {
        match self {
            Self::Regular => ":weight=regular:slant=roman",
            Self::Bold => ":weight=bold:slant=roman",
            Self::Italic => ":weight=regular:slant=italic",
            Self::BoldItalic => ":weight=bold:slant=italic",
        }
    }
}

const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub fn load_font(path: &Path) -> Result<Font> {
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("could not read font {}", path.display()))?;
    if !metadata.is_file() || metadata.len() > MAX_FONT_FILE_BYTES {
        anyhow::bail!("{} is not a usable font file", path.display());
    }
    let data =
        std::fs::read(path).with_context(|| format!("could not read font {}", path.display()))?;
    Font::from_bytes(data, FontSettings::default())
        .map_err(|error| anyhow::anyhow!("invalid font {}: {error}", path.display()))
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether a font setting is a file path rather than a family name.
pub fn is_path(spec: &str) -> bool {
    spec.contains('/')
}

/// Resolves a family name (or path) and style to a font file.
pub fn resolve(spec: &str, style: FaceStyle) -> Option<PathBuf> {
    if is_path(spec) {
        return (style == FaceStyle::Regular).then(|| PathBuf::from(spec));
    }
    let pattern = format!("{spec}{}", style.pattern());
    let file = run("fc-match", &["--format=%{file}", &pattern])?;
    let path = PathBuf::from(file.trim());
    path.is_file().then_some(path)
}

/// Finds the styled face belonging to the family of a regular font file.
pub fn styled_sibling(regular: &Path, style: FaceStyle) -> Option<PathBuf> {
    let family = run(
        "fc-scan",
        &["--format=%{family[0]}", &regular.to_string_lossy()],
    )?;
    let family = family.lines().next()?.trim();
    if family.is_empty() {
        return None;
    }
    let candidate = resolve(family, style)?;
    // fontconfig returns the best match even if the family lacks that
    // style; only accept a different file of the same family.
    let candidate_family = run(
        "fc-scan",
        &["--format=%{family[0]}", &candidate.to_string_lossy()],
    )?;
    (candidate != regular && candidate_family.lines().next()?.trim() == family).then_some(candidate)
}

/// Font files that may contain `character`, best matches first.
pub fn fallback_candidates(character: char) -> Vec<PathBuf> {
    let pattern = format!("monospace:charset={:x}", character as u32);
    run("fc-match", &["--sort", "--format=%{file}\\n", &pattern])
        .map(|output| {
            output
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(12)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Colour emoji fonts known to fontconfig, best matches first.
pub fn color_font_candidates() -> Vec<PathBuf> {
    run(
        "fc-match",
        &["--sort", "--format=%{file}\\n", "emoji:color=true"],
    )
    .map(|output| {
        output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(4)
            .map(PathBuf::from)
            .collect()
    })
    .unwrap_or_default()
}

/// Whether fontconfig's command-line tools are available.
pub fn fontconfig_available() -> bool {
    run("fc-match", &["--version"]).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_used_directly_and_families_go_through_fontconfig() {
        assert!(is_path("/usr/share/fonts/TTF/DejaVuSansMono.ttf"));
        assert!(!is_path("DejaVu Sans Mono"));
        assert_eq!(
            resolve("/tmp/font.ttf", FaceStyle::Regular),
            Some(PathBuf::from("/tmp/font.ttf"))
        );
        assert_eq!(resolve("/tmp/font.ttf", FaceStyle::Bold), None);
    }
}
