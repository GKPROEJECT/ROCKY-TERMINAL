//! Hyperlinks: OSC 8 links and URLs detected in the visible text.

use crate::terminal::session::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoveredLink {
    pub session: SessionId,
    pub uri: String,
    /// Viewport row and column range of a detected (non-OSC 8) URL.
    pub span: Option<(usize, usize, usize)>,
}

const SCHEMES: [&str; 6] = [
    "https://",
    "http://",
    "ftp://",
    "file://",
    "mailto:",
    "gemini://",
];

/// Finds a URL in `line` that covers `column`, returning (start, end, url)
/// with `end` exclusive.
pub fn find_url(line: &[char], column: usize) -> Option<(usize, usize, String)> {
    let text: String = line.iter().collect();
    let char_indices: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
    let byte_to_char = |byte: usize| char_indices.iter().position(|index| *index == byte);
    let mut search_from = 0;
    while search_from < text.len() {
        let (start, scheme) = SCHEMES
            .iter()
            .filter_map(|scheme| {
                text[search_from..]
                    .find(scheme)
                    .map(|at| (search_from + at, *scheme))
            })
            .min_by_key(|(at, _)| *at)?;
        let body_start = start + scheme.len();
        let end = text[body_start..]
            .char_indices()
            .find(|(_, character)| {
                character.is_whitespace()
                    || character.is_control()
                    || matches!(character, '<' | '>' | '"' | '`' | '│' | '\u{0}')
            })
            .map_or(text.len(), |(offset, _)| body_start + offset);
        // Trim trailing punctuation and unbalanced closing brackets.
        let mut url = &text[start..end];
        loop {
            let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
            let unbalanced_paren = trimmed.ends_with(')')
                && trimmed.matches('(').count() < trimmed.matches(')').count();
            let unbalanced_bracket = trimmed.ends_with(']') && !trimmed.contains('[');
            let trimmed = if unbalanced_paren || unbalanced_bracket {
                &trimmed[..trimmed.len() - 1]
            } else {
                trimmed
            };
            if trimmed.len() == url.len() {
                break;
            }
            url = trimmed;
        }
        let end = start + url.len();
        let start_column = byte_to_char(start)?;
        let end_column = byte_to_char(end).unwrap_or(line.len());
        if url.len() > scheme.len() && column >= start_column && column < end_column {
            return Some((start_column, end_column, url.to_owned()));
        }
        search_from = end.max(start + 1);
    }
    None
}

/// Whether Rocky may hand this URI to the desktop's default handler.
pub fn openable(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    SCHEMES.iter().any(|scheme| lower.starts_with(scheme))
        && !uri.chars().any(|character| character.is_control())
}

pub fn open(uri: &str) {
    if !openable(uri) {
        eprintln!("Refusing to open link with an unsupported scheme: {uri:?}");
        return;
    }
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(uri)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    super::actions::spawn_detached(command, "xdg-open");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn detects_urls_under_the_pointer_and_trims_punctuation() {
        let line = chars("see https://example.com/a_(b), and more");
        let (start, end, url) = find_url(&line, 10).unwrap();
        assert_eq!(url, "https://example.com/a_(b)");
        assert_eq!((start, end), (4, 29));
        assert!(find_url(&line, 2).is_none());
        assert!(find_url(&line, 31).is_none());
    }

    #[test]
    fn handles_multiple_urls_wrapped_in_brackets_and_unicode_text() {
        let line = chars("ñ (http://a.io) [https://b.io/x]");
        assert_eq!(find_url(&line, 5).unwrap().2, "http://a.io");
        assert_eq!(find_url(&line, 20).unwrap().2, "https://b.io/x");
    }

    #[test]
    fn only_known_schemes_are_opened() {
        assert!(openable("https://example.com"));
        assert!(openable("file:///tmp/x"));
        assert!(!openable("javascript:alert(1)"));
        assert!(!openable("ssh://host"));
        assert!(!openable("https://a\n"));
    }
}
