//! Shell integration in the window: prompt navigation, the last command's
//! output, notifications for finished commands, and short status messages.

use std::time::{Duration, Instant};

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::Side,
    selection::{Selection, SelectionType},
};

use super::App;
use crate::{
    clipboard::ClipboardKind,
    terminal::{
        session::SessionId,
        shell_integration::{self, ShellEvent},
    },
};

/// How long a status message stays on screen.
const TOAST_DURATION: Duration = Duration::from_millis(3500);
/// Programs may not show more than one notification per pane this often.
const NOTIFY_INTERVAL: Duration = Duration::from_secs(1);

const NO_MARKS: &str = "No prompt marks in this pane. zsh and fish 4 send them automatically; for bash see `rocky shell-integration bash`.";

/// A command the shell reported as running.
#[derive(Clone, Debug)]
pub struct RunningCommand {
    pub started: Instant,
    pub text: Option<String>,
}

/// A short message shown at the bottom of the window.
#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub until: Instant,
}

impl App {
    /// Shows a short status message (errors and confirmations that would
    /// otherwise only reach stderr).
    pub(super) fn show_toast(&mut self, text: impl Into<String>) {
        let text = text.into();
        eprintln!("{text}");
        self.toast = Some(Toast {
            text,
            until: Instant::now() + TOAST_DURATION,
        });
        self.request_redraw();
    }

    pub(super) fn shell_event(&mut self, session_id: SessionId, event: ShellEvent) {
        let now = Instant::now();
        match event {
            ShellEvent::CommandStarted { command } => {
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.payload.command = Some(RunningCommand {
                        started: now,
                        text: command,
                    });
                }
            }
            ShellEvent::CommandFinished { exit } => {
                let Some(session) = self.sessions.get_mut(session_id) else {
                    return;
                };
                session.payload.last_exit = exit;
                // fish 4 and a manually sourced script may both report the
                // end of a command: only the first counts.
                let Some(command) = session.payload.command.take() else {
                    return;
                };
                let elapsed = now.saturating_duration_since(command.started);
                let threshold = self.config.behavior.notify_command_seconds;
                let hidden = !self.focused || !self.session_visible(session_id);
                if threshold == 0 || elapsed < Duration::from_secs(u64::from(threshold)) || !hidden
                {
                    return;
                }
                let title = match exit {
                    Some(0) | None => "Command finished".to_owned(),
                    Some(code) => format!("Command failed (exit {code})"),
                };
                let mut body = command.text.unwrap_or_else(|| "Command".to_owned());
                body.push_str(&format!(
                    "\n{} · {}",
                    crate::desktop::format_duration(elapsed),
                    self.pane_location(session_id)
                ));
                self.alert(session_id, &title, &body);
            }
            ShellEvent::Notify { title, body } => {
                let Some(session) = self.sessions.get_mut(session_id) else {
                    return;
                };
                if session
                    .payload
                    .last_notification
                    .is_some_and(|last| now.saturating_duration_since(last) < NOTIFY_INTERVAL)
                {
                    return;
                }
                session.payload.last_notification = Some(now);
                let title = if title.is_empty() {
                    session.title.clone()
                } else {
                    title
                };
                self.alert(session_id, &title, &body);
            }
        }
    }

    /// "tab 2", or "tab 2, pane 3" when the tab is split.
    fn pane_location(&self, session_id: SessionId) -> String {
        let Some(tab_id) = self.tab_of(session_id) else {
            return String::new();
        };
        let index = self.tabs.position(tab_id).unwrap_or(0) + 1;
        let panes = self
            .tabs
            .get(tab_id)
            .map_or(1, |tab| tab.panes.session_count());
        if panes > 1 {
            format!("tab {index}, pane {}", session_id.get())
        } else {
            format!("tab {index}")
        }
    }

    /// Draws the user's attention to a pane: a desktop notification, the
    /// activity dot on its tab and the window's urgency hint.
    fn alert(&mut self, session_id: SessionId, title: &str, body: &str) {
        if self.config.behavior.desktop_notifications {
            crate::desktop::notify(title, body);
        }
        self.mark_attention(session_id);
        if !self.focused
            && let Some(window) = &self.window
        {
            window.request_user_attention(Some(winit::window::UserAttentionType::Informational));
        }
    }

    /// Shows the activity dot on the tab of a pane the user is not looking at.
    pub(super) fn mark_attention(&mut self, session_id: SessionId) {
        let Some(tab_id) = self.tab_of(session_id) else {
            return;
        };
        if self.tabs.active_id() == Some(tab_id) && self.focused {
            return;
        }
        if let Some(tab) = self.tabs.get_mut(tab_id)
            && !tab.attention
        {
            tab.attention = true;
            self.request_redraw();
        }
    }

    /// Scrolls the active pane so the previous (or next) prompt is at the
    /// top of the view.
    pub(super) fn jump_to_prompt(&mut self, up: bool) {
        let Some(terminal) = self.active_terminal() else {
            return;
        };
        let mut term = terminal.terminal.lock();
        let marks = shell_integration::scan_all(&term);
        let prompts = shell_integration::prompt_lines(&marks);
        if prompts.is_empty() {
            drop(term);
            self.show_toast(NO_MARKS);
            return;
        }
        let offset = term.grid().display_offset() as i32;
        let history = term.grid().history_size() as i32;
        match shell_integration::jump_target(&prompts, -offset, up) {
            Some(line) => {
                let target = (-line).clamp(0, history);
                term.scroll_display(Scroll::Delta(target - offset));
            }
            None if !up => term.scroll_display(Scroll::Bottom),
            None => {}
        }
        drop(term);
        self.request_redraw();
    }

    /// Selects the output of the last finished command and copies it.
    pub(super) fn copy_last_output(&mut self) {
        let Some(terminal) = self.active_terminal() else {
            return;
        };
        let mut term = terminal.terminal.lock();
        let marks = shell_integration::scan_all(&term);
        if marks.is_empty() {
            drop(term);
            self.show_toast(NO_MARKS);
            return;
        }
        let Some((start, end)) = shell_integration::last_output(&term, &marks) else {
            drop(term);
            self.show_toast("No finished command with output in this pane.");
            return;
        };
        let mut selection = Selection::new(SelectionType::Lines, start, Side::Left);
        selection.update(end, Side::Right);
        term.selection = Some(selection);
        term.scroll_to_point(start);
        let lines = end.line.0 - start.line.0 + 1;
        drop(term);
        self.copy_selection(ClipboardKind::Clipboard);
        self.show_toast(format!(
            "Copied the last command's output ({lines} line{}).",
            if lines == 1 { "" } else { "s" }
        ));
    }
}
