//! Shell integration: semantic prompt marks (OSC 133).
//!
//! Shells that emit `OSC 133 ; A` (prompt start), `B` (command line start),
//! `C` (command output start) and `D ; exit` (command finished) let Rocky
//! know where every prompt, command line and command output is. Rocky ships
//! scripts for bash, zsh and fish (`rocky shell-integration SHELL`) and
//! loads them automatically for zsh and fish (see `inject`).
//!
//! Marks are stored in the grid itself, like Kitty image anchors: the first
//! character printed after a mark carries a private hyperlink
//! (`rocky-mark:A`, `rocky-mark:B;exit=1`...). They travel with the text into
//! the scrollback, follow reflow on resize and disappear when the text is
//! erased or leaves the history, so they never point at the wrong line.
//! Private links are never drawn as links nor opened (`is_private_uri`).

use std::path::{Path, PathBuf};

use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{
        Term, TermMode,
        cell::{Flags, Hyperlink},
    },
};

pub const MARK_SCHEME: &str = "rocky-mark:";

/// How many lines above the cursor the start of a command line is looked
/// for when a command starts or ends.
const COMMAND_LOOKBACK: i32 = 200;
/// Longest command text kept for notifications.
const MAX_COMMAND_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    /// `A`: first character of a prompt.
    Prompt,
    /// `B`: first character of the command line the user typed.
    Command,
    /// `C`: first character of a command's output.
    Output,
}

impl MarkKind {
    fn letter(self) -> char {
        match self {
            Self::Prompt => 'A',
            Self::Command => 'B',
            Self::Output => 'C',
        }
    }
}

/// A mark found in the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub line: i32,
    pub column: usize,
    pub kind: MarkKind,
    /// Exit status of the command, on command line marks once it finished.
    pub exit: Option<i32>,
}

/// What the PTY thread reports to the window about shell integration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// The user ran a command (`OSC 133 ; C`); its text when known.
    CommandStarted { command: Option<String> },
    /// The command finished (`OSC 133 ; D`).
    CommandFinished { exit: Option<i32> },
    /// A program asked for a desktop notification (OSC 9 / OSC 777).
    Notify { title: String, body: String },
}

/// Mark state of one terminal, kept by the PTY thread.
#[derive(Debug, Default)]
pub struct MarkState {
    /// Mark to attach to the next printed character.
    pending: Option<MarkKind>,
    next_id: u64,
}

impl MarkState {
    /// Handles the payload of an `OSC 133` sequence while the terminal is
    /// locked. Returns the event to report, if any.
    pub fn handle<T: EventListener>(
        &mut self,
        payload: &[u8],
        term: &mut Term<T>,
    ) -> Option<ShellEvent> {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let mut fields = payload.split(|byte| *byte == b';');
        let kind = fields.next().unwrap_or_default();
        match kind {
            b"A" | b"N" | b"P" => {
                self.pending = Some(MarkKind::Prompt);
                None
            }
            b"B" => {
                self.pending = Some(MarkKind::Command);
                None
            }
            b"C" => {
                self.pending = Some(MarkKind::Output);
                // kitty's `cmdline_url=` (fish 4, Rocky's zsh script) or
                // `cmdline=`; otherwise the text after the `B` mark.
                // `cmdline=` takes the rest of the payload, `;` included.
                let reported = fields
                    .find_map(|field| field.strip_prefix(b"cmdline_url=").map(percent_decode))
                    .or_else(|| {
                        let start = find(payload, b";cmdline=")? + b";cmdline=".len();
                        Some(String::from_utf8_lossy(&payload[start..]).into_owned())
                    });
                let command = reported
                    .map(|text| shorten(&text))
                    .filter(|text| !text.is_empty())
                    .or_else(|| command_text(term));
                Some(ShellEvent::CommandStarted { command })
            }
            b"D" => {
                self.pending = None;
                let exit = fields
                    .next()
                    .and_then(|field| std::str::from_utf8(field).ok())
                    .and_then(|field| field.trim().parse::<i32>().ok());
                if let Some(exit) = exit {
                    record_exit(term, exit);
                }
                Some(ShellEvent::CommandFinished { exit })
            }
            _ => None,
        }
    }

    /// Called after every printed character: attaches a pending mark, or
    /// the mark the overwritten cell had (`carried`), to the cell the
    /// character went into.
    #[inline]
    pub fn after_input<T: EventListener>(
        &mut self,
        term: &mut Term<T>,
        carried: Option<Hyperlink>,
    ) {
        if self.pending.is_none() && carried.is_none() {
            return;
        }
        if term.mode().contains(TermMode::ALT_SCREEN) {
            self.pending = None;
            return;
        }
        let link = match self.pending.take() {
            Some(kind) => {
                self.next_id += 1;
                Hyperlink::new(
                    Some(format!("rocky-mark-{}", self.next_id)),
                    format!("{MARK_SCHEME}{}", kind.letter()),
                )
            }
            None => match carried {
                Some(link) => link,
                None => return,
            },
        };
        let grid = term.grid_mut();
        let cursor = &grid.cursor;
        let line = cursor.point.line;
        let mut column = if cursor.input_needs_wrap {
            cursor.point.column.0
        } else {
            cursor.point.column.0.saturating_sub(1)
        };
        while column > 0
            && grid[line][Column(column)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        {
            column -= 1;
        }
        let cell = &mut grid[line][Column(column)];
        if cell.hyperlink().is_some() {
            // Never replace a program's own hyperlink.
            return;
        }
        cell.set_hyperlink(Some(link));
    }
}

/// The mark of the cell the next character will overwrite, so that a shell
/// redrawing its prompt or command line (syntax highlighting, transient
/// prompts, fish repaints) keeps the mark. Erasing the text still removes
/// it. Cheap when there is no mark: one cell lookup.
#[inline]
pub fn carried_mark<T: EventListener>(term: &Term<T>) -> Option<Hyperlink> {
    let grid = term.grid();
    let cursor = &grid.cursor;
    if cursor.input_needs_wrap || cursor.template.hyperlink().is_some() {
        return None;
    }
    let cell = &grid[cursor.point.line][cursor.point.column];
    cell.extra.as_ref()?;
    cell.hyperlink().filter(|link| is_mark_uri(link.uri()))
}

/// Whether a hyperlink URI is one of Rocky's private markers rather than a
/// link a program printed.
pub fn is_mark_uri(uri: &str) -> bool {
    uri.starts_with(MARK_SCHEME)
}

fn parse_mark(uri: &str, line: i32, column: usize) -> Option<Mark> {
    let rest = uri.strip_prefix(MARK_SCHEME)?;
    let mut fields = rest.split(';');
    let kind = match fields.next()? {
        "A" => MarkKind::Prompt,
        "B" => MarkKind::Command,
        "C" => MarkKind::Output,
        _ => return None,
    };
    let exit = fields
        .find_map(|field| field.strip_prefix("exit="))
        .and_then(|value| value.parse().ok());
    Some(Mark {
        line,
        column,
        kind,
        exit,
    })
}

/// Every mark between grid lines `top` and `bottom` (inclusive; negative
/// lines are in the scrollback), top to bottom.
pub fn scan<T: EventListener>(term: &Term<T>, top: i32, bottom: i32) -> Vec<Mark> {
    let grid = term.grid();
    let top = top.max(-(grid.history_size() as i32));
    let bottom = bottom.min(term.screen_lines() as i32 - 1);
    let mut marks = Vec::new();
    for line in top..=bottom {
        let row = &grid[Line(line)];
        for column in 0..term.columns() {
            let cell = &row[Column(column)];
            if cell.extra.is_none() {
                continue;
            }
            if let Some(mark) = cell
                .hyperlink()
                .and_then(|link| parse_mark(link.uri(), line, column))
            {
                marks.push(mark);
            }
        }
    }
    marks
}

/// Every mark in the scrollback and on the screen.
pub fn scan_all<T: EventListener>(term: &Term<T>) -> Vec<Mark> {
    let history = term.grid().history_size() as i32;
    scan(term, -history, term.screen_lines() as i32 - 1)
}

/// Lines where prompts start: `A` marks, or `B` marks for shells that only
/// mark the command line.
pub fn prompt_lines(marks: &[Mark]) -> Vec<i32> {
    let kind = if marks.iter().any(|mark| mark.kind == MarkKind::Prompt) {
        MarkKind::Prompt
    } else {
        MarkKind::Command
    };
    let mut lines = marks
        .iter()
        .filter(|mark| mark.kind == kind)
        .map(|mark| mark.line)
        .collect::<Vec<_>>();
    lines.dedup();
    lines
}

/// The prompt to show at the top of the view when jumping from a view
/// whose top line is `top`: the closest prompt above it (`up`) or below it.
pub fn jump_target(prompts: &[i32], top: i32, up: bool) -> Option<i32> {
    if up {
        prompts.iter().rev().copied().find(|line| *line < top)
    } else {
        prompts.iter().copied().find(|line| *line > top)
    }
}

/// Start and end (inclusive) of the output of the last command that
/// finished: from its `C` mark to the line before the next prompt, without
/// trailing blank lines.
pub fn last_output<T: EventListener>(term: &Term<T>, marks: &[Mark]) -> Option<(Point, Point)> {
    let prompts = prompt_lines(marks);
    let output = marks
        .iter()
        .rev()
        .filter(|mark| mark.kind == MarkKind::Output)
        .find(|mark| prompts.iter().any(|line| *line > mark.line))?;
    let next_prompt = prompts.iter().copied().find(|line| *line > output.line)?;
    let mut end = next_prompt - 1;
    while end > output.line && line_is_blank(term, end) {
        end -= 1;
    }
    let last_column = term.columns().saturating_sub(1);
    Some((
        Point::new(Line(output.line), Column(output.column)),
        Point::new(Line(end.max(output.line)), Column(last_column)),
    ))
}

fn line_is_blank<T: EventListener>(term: &Term<T>, line: i32) -> bool {
    let row = &term.grid()[Line(line)];
    (0..term.columns()).all(|column| {
        let c = row[Column(column)].c;
        c == ' ' || c == '\0' || c == '\t'
    })
}

/// Text from `start` up to (not including) `end`, rows joined without line
/// breaks where the text wrapped and with spaces otherwise.
fn text_between<T: EventListener>(term: &Term<T>, start: Point, end: Point) -> String {
    let grid = term.grid();
    let columns = term.columns();
    let mut text = String::new();
    let mut line = start.line;
    let mut column = start.column.0;
    while line < end.line || (line == end.line && column < end.column.0) {
        let row = &grid[line];
        let stop = if line == end.line {
            end.column.0
        } else {
            columns
        };
        let mut row_text = String::new();
        for index in column..stop.min(columns) {
            let cell = &row[Column(index)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            row_text.push(if cell.c == '\0' { ' ' } else { cell.c });
            if let Some(zerowidth) = cell.zerowidth() {
                row_text.extend(zerowidth);
            }
        }
        let wrapped = row[Column(columns - 1)].flags.contains(Flags::WRAPLINE);
        if wrapped {
            text.push_str(&row_text);
        } else {
            text.push_str(row_text.trim_end());
            text.push(' ');
        }
        if text.chars().count() > MAX_COMMAND_CHARS * 2 {
            break;
        }
        line += 1;
        column = 0;
    }
    text
}

/// The command line the user just ran: the text from the last `B` mark
/// above the cursor to the cursor.
fn command_text<T: EventListener>(term: &Term<T>) -> Option<String> {
    let cursor = term.grid().cursor.point;
    let marks = scan(term, cursor.line.0 - COMMAND_LOOKBACK, cursor.line.0);
    let start = marks
        .iter()
        .rev()
        .find(|mark| mark.kind == MarkKind::Command)?;
    let text = text_between(
        term,
        Point::new(Line(start.line), Column(start.column)),
        cursor,
    );
    let text = shorten(&text);
    (!text.is_empty()).then_some(text)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Collapses whitespace and control characters and limits the length.
fn shorten(text: &str) -> String {
    let text = text
        .split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if text.chars().count() > MAX_COMMAND_CHARS {
        let mut short = text.chars().take(MAX_COMMAND_CHARS).collect::<String>();
        short.push('…');
        short
    } else {
        text
    }
}

fn percent_decode(encoded: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut index = 0;
    while index < encoded.len() {
        let byte = encoded[index];
        if byte == b'%'
            && let Some(pair) = encoded.get(index + 1..index + 3)
            && let Ok(pair) = std::str::from_utf8(pair)
            && let Ok(value) = u8::from_str_radix(pair, 16)
        {
            bytes.push(value);
            index += 3;
            continue;
        }
        bytes.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Stores the exit status on the command line mark of the command that
/// just finished.
fn record_exit<T: EventListener>(term: &mut Term<T>, exit: i32) {
    let cursor = term.grid().cursor.point;
    let history = term.grid().history_size() as i32;
    let top = (cursor.line.0 - COMMAND_LOOKBACK * 50).max(-history);
    let marks = scan(term, top, cursor.line.0);
    // The latest command line, unless a newer prompt (one without a
    // command, like an empty Enter) comes after it.
    let Some(mark) = marks
        .iter()
        .rev()
        .find(|mark| mark.kind != MarkKind::Output)
    else {
        return;
    };
    if mark.kind != MarkKind::Command || mark.exit.is_some() {
        return;
    }
    let cell = &mut term.grid_mut()[Line(mark.line)][Column(mark.column)];
    let id = cell
        .hyperlink()
        .map(|link| link.id().to_owned())
        .unwrap_or_default();
    cell.set_hyperlink(Some(Hyperlink::new(
        Some(id),
        format!("{MARK_SCHEME}B;exit={exit}"),
    )));
}

// ----- automatic loading ---------------------------------------------------

const BASH_SCRIPT: &str = include_str!("../../data/shell-integration/rocky.bash");
const ZSH_SCRIPT: &str = include_str!("../../data/shell-integration/rocky.zsh");
const FISH_SCRIPT: &str = include_str!("../../data/shell-integration/rocky.fish");
const ZSH_ENV: &str = include_str!("../../data/shell-integration/zshenv");

/// The integration script for a shell, for `rocky shell-integration`.
pub fn script(shell: &str) -> Option<&'static str> {
    match shell {
        "bash" => Some(BASH_SCRIPT),
        "zsh" => Some(ZSH_SCRIPT),
        "fish" => Some(FISH_SCRIPT),
        _ => None,
    }
}

/// Environment that makes zsh load Rocky's integration script without
/// touching the user's files, as kitty does: zsh reads `.zshenv` from
/// `ZDOTDIR`, where Rocky's file restores the user's `ZDOTDIR`, sources
/// their own `.zshenv` and then, in interactive shells, the integration.
/// fish 4 emits the marks itself; bash's script is sourced from `.bashrc`
/// (`rocky shell-integration bash`). Returns no variables for other shells
/// or if the files cannot be written.
pub fn inject(shell: &str, environment: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let name = Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name != "zsh" {
        return Vec::new();
    }
    let Some(directory) = integration_root().map(|root| root.join("zsh")) else {
        return Vec::new();
    };
    if write_file(&directory, ".zshenv", ZSH_ENV).is_none()
        || write_file(&directory, "rocky.zsh", ZSH_SCRIPT).is_none()
    {
        return Vec::new();
    }
    let mut variables = vec![
        ("ZDOTDIR".to_owned(), directory.display().to_string()),
        (
            "ROCKY_SHELL_INTEGRATION".to_owned(),
            directory.join("rocky.zsh").display().to_string(),
        ),
    ];
    if let Some(original) = environment("ZDOTDIR") {
        variables.push(("ROCKY_ORIG_ZDOTDIR".to_owned(), original));
    }
    variables
}

/// `$XDG_RUNTIME_DIR/rocky/shell-integration` (or the temp directory),
/// private to the user.
fn integration_root() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(|| {
            // SAFETY: getuid cannot fail.
            std::env::temp_dir().join(format!("rocky-{}", unsafe { libc::getuid() }))
        });
    let root = base.join("rocky").join("shell-integration");
    std::fs::create_dir_all(&root).ok()?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(base.join("rocky"), std::fs::Permissions::from_mode(0o700));
    Some(root)
}

/// Writes `contents` to `directory/name` unless it already holds exactly
/// that, atomically (other Rocky windows may be reading it).
fn write_file(directory: &Path, name: &str, contents: &str) -> Option<()> {
    std::fs::create_dir_all(directory).ok()?;
    let path = directory.join(name);
    if std::fs::read_to_string(&path).is_ok_and(|current| current == contents) {
        return Some(());
    }
    let temporary = directory.join(format!(".{name}.{}", std::process::id()));
    std::fs::write(&temporary, contents).ok()?;
    std::fs::rename(&temporary, &path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::graphemes::{GraphemeState, Graphemes};
    use alacritty_terminal::{
        term::{Config, test::TermSize},
        vte::ansi::{Processor, StdSyncHandler},
    };

    struct Silent;
    impl EventListener for Silent {}

    fn feed(term: &mut Term<Silent>, state: &mut GraphemeState, bytes: &[u8]) -> Vec<ShellEvent> {
        // The PTY thread's path: OSC 133 goes to the mark state, the rest
        // through Rocky's parser handler.
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut scanner = crate::terminal::graphics::ApcScanner::default();
        let mut events = Vec::new();
        let mut start = 0;
        for (end, command) in scanner.advance(bytes) {
            parser.advance(&mut Graphemes { term, state }, &bytes[start..end]);
            start = end;
            if let crate::terminal::graphics::Intercepted::ShellMark(payload) = command {
                events.extend(state.marks.handle(&payload, term));
            }
        }
        parser.advance(&mut Graphemes { term, state }, &bytes[start..]);
        events
    }

    fn session(columns: usize, lines: usize) -> (Term<Silent>, GraphemeState) {
        let size = TermSize::new(columns, lines);
        (
            Term::new(Config::default(), &size, Silent),
            GraphemeState::default(),
        )
    }

    fn prompt(command: &str, output: &str, exit: i32) -> Vec<u8> {
        format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07{command}\r\n\x1b]133;C\x07{output}\x1b]133;D;{exit}\x07"
        )
        .into_bytes()
    }

    #[test]
    fn marks_follow_prompts_commands_and_outputs() {
        let (mut term, mut marks) = session(40, 10);
        let events = feed(&mut term, &mut marks, &prompt("ls", "a\r\nb\r\n", 0));
        assert_eq!(
            events,
            vec![
                ShellEvent::CommandStarted {
                    command: Some("ls".to_owned())
                },
                ShellEvent::CommandFinished { exit: Some(0) },
            ]
        );
        feed(&mut term, &mut marks, &prompt("false", "", 1));
        feed(&mut term, &mut marks, b"\x1b]133;A\x07$ ");
        let found = scan_all(&term);
        let kinds = found
            .iter()
            .map(|mark| (mark.line, mark.column, mark.kind, mark.exit))
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                (0, 0, MarkKind::Prompt, None),
                (0, 2, MarkKind::Command, Some(0)),
                (1, 0, MarkKind::Output, None),
                (3, 0, MarkKind::Prompt, None),
                (3, 2, MarkKind::Command, Some(1)),
                (4, 0, MarkKind::Prompt, None),
            ]
        );
        assert_eq!(prompt_lines(&found), vec![0, 3, 4]);
        // The last finished command with output is `ls` (false printed
        // nothing), lines 1 to 2.
        let (start, end) = last_output(&term, &found).unwrap();
        assert_eq!((start.line.0, start.column.0), (1, 0));
        assert_eq!(end.line.0, 2);
        // Marks never show up as links in the text a user copies.
        assert!(is_mark_uri("rocky-mark:A"));
        assert!(!is_mark_uri("https://example.com"));
    }

    #[test]
    fn marks_scroll_into_the_history() {
        let (mut term, mut marks) = session(20, 4);
        for index in 0..6 {
            feed(
                &mut term,
                &mut marks,
                &prompt(&format!("echo {index}"), &format!("{index}\r\n"), 0),
            );
        }
        let found = scan_all(&term);
        let prompts = prompt_lines(&found);
        assert!(prompts.len() >= 6, "{prompts:?}");
        assert!(prompts[0] < 0, "old prompts are in the scrollback");
        // Jumping up from the screen's top line goes to the closest prompt
        // above it, and further up from there.
        let first = jump_target(&prompts, 0, true).unwrap();
        assert!(first < 0);
        let second = jump_target(&prompts, first, true).unwrap();
        assert!(second < first);
        assert_eq!(jump_target(&prompts, second, false), Some(first));
    }

    #[test]
    fn injection_targets_only_zsh() {
        let none = |_: &str| None;
        assert!(inject("/bin/bash", &none).is_empty());
        assert!(inject("/usr/bin/fish", &none).is_empty());
        assert!(inject("/usr/bin/nu", &none).is_empty());
    }

    #[test]
    fn reported_command_lines_are_decoded() {
        let (mut term, mut marks) = session(40, 5);
        let events = feed(
            &mut term,
            &mut marks,
            b"\x1b]133;A\x07> \x1b]133;B\x07\r\n\x1b]133;C;cmdline_url=make%20-j8%20%C3%B1\x07",
        );
        assert_eq!(
            events,
            vec![ShellEvent::CommandStarted {
                command: Some("make -j8 ñ".to_owned())
            }]
        );
    }
}
