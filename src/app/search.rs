//! Incremental search through a pane's scrollback.

use alacritty_terminal::{
    grid::Dimensions,
    index::{Boundary, Column, Direction, Point, Side},
    selection::{Selection, SelectionType},
    term::search::RegexSearch,
};

use super::{App, Overlay};
use crate::terminal::session::SessionId;

pub struct SearchState {
    pub session: SessionId,
    pub query: String,
    pub status: String,
    origin: Option<Point>,
}

/// Escapes regex metacharacters so the query is searched literally.
pub fn escape_literal(query: &str) -> String {
    let mut escaped = String::with_capacity(query.len() * 2);
    for character in query.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

impl App {
    pub(super) fn open_search(&mut self) {
        let Some(session) = self.sessions.active_id() else {
            return;
        };
        self.overlay = Overlay::Search(SearchState {
            session,
            query: String::new(),
            status: "Type to search; Enter: older, Shift+Enter: newer, Esc: close".to_owned(),
            origin: None,
        });
        self.request_redraw();
    }

    /// Runs the search from the last match. `restart` searches again from
    /// the bottom of the scrollback after the query changed.
    pub(super) fn search_step(&mut self, direction: Direction, restart: bool) {
        let Overlay::Search(state) = &mut self.overlay else {
            return;
        };
        let session = state.session;
        let query = state.query.clone();
        let origin = if restart { None } else { state.origin };
        let Some(terminal) = self.sessions.get(session).map(|s| &s.payload.terminal) else {
            return;
        };
        let mut term = terminal.terminal.lock();
        if query.is_empty() {
            term.selection = None;
            drop(term);
            if let Overlay::Search(state) = &mut self.overlay {
                state.status = "Type to search".to_owned();
                state.origin = None;
            }
            self.request_redraw();
            return;
        }
        let mut regex = match RegexSearch::new(&escape_literal(&query)) {
            Ok(regex) => regex,
            Err(_) => return,
        };
        let start = origin.unwrap_or_else(|| {
            // Start just below the bottom-right corner so the first result
            // is the most recent match.
            Point::new(
                alacritty_terminal::index::Line(term.screen_lines() as i32 - 1),
                Column(term.columns() - 1),
            )
        });
        let side = if direction == Direction::Left {
            Side::Left
        } else {
            Side::Right
        };
        let found = term.search_next(&mut regex, start, direction, side, None);
        let status = match &found {
            Some(found) => {
                let mut selection =
                    Selection::new(SelectionType::Simple, *found.start(), Side::Left);
                selection.update(*found.end(), Side::Right);
                term.selection = Some(selection);
                term.scroll_to_point(*found.start());
                let age = -found.start().line.0 + term.screen_lines() as i32;
                format!("Match {age} lines up")
            }
            None => {
                term.selection = None;
                "No matches".to_owned()
            }
        };
        // Continue just past the current match next time.
        let next_origin = found.map(|found| {
            if direction == Direction::Left {
                found.start().sub(&*term, Boundary::None, 1)
            } else {
                found.end().add(&*term, Boundary::None, 1)
            }
        });
        drop(term);
        if let Overlay::Search(state) = &mut self.overlay {
            state.status = status;
            state.origin = next_origin;
        }
        self.request_redraw();
    }

    pub(super) fn close_search(&mut self, keep_selection: bool) {
        if let Overlay::Search(state) = &self.overlay
            && !keep_selection
            && let Some(terminal) = self.terminal_for(state.session)
        {
            terminal.terminal.lock().selection = None;
        }
        self.overlay = Overlay::None;
        self.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::test::mock_term;

    #[test]
    fn literal_queries_escape_regex_syntax() {
        assert_eq!(escape_literal("a.b*"), "a\\.b\\*");
        let mut regex = RegexSearch::new(&escape_literal("x.y")).unwrap();
        let term = mock_term("abc\nxzy x.y\nend");
        let found = term
            .search_next(
                &mut regex,
                Point::new(alacritty_terminal::index::Line(2), Column(2)),
                Direction::Left,
                Side::Left,
                None,
            )
            .unwrap();
        assert_eq!(found.start().line.0, 1);
        assert_eq!(found.start().column.0, 4);
    }
}
