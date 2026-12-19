//! PTY process management and the per-session I/O thread.
//!
//! Rocky runs its own PTY I/O loop instead of `alacritty_terminal`'s
//! `EventLoop`. The loop feeds the child's output to Alacritty's VT parser and,
//! in the same thread and while the terminal is locked, executes Kitty
//! graphics commands at the exact byte position where they appear in the
//! stream. That keeps image placement and cursor movement in sync with the
//! surrounding text, which an asynchronous hand-off cannot guarantee.

use std::{
    collections::VecDeque,
    io::{self, ErrorKind, Read, Write},
    num::NonZeroUsize,
    os::fd::{AsRawFd, OwnedFd},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow};
use winit::event_loop::EventLoopProxy;

use alacritty_terminal::{
    event::{Event, EventListener, OnResize, WindowSize},
    grid::{Dimensions, Scroll},
    sync::FairMutex,
    term::{Config, Term, TermMode},
    tty::{self, ChildEvent, EventedPty, EventedReadWrite},
    vte::ansi::{CursorStyle, Processor, StdSyncHandler},
};
use polling::{Event as PollEvent, Events, PollMode, Poller};

use super::session::SessionId;
use super::{
    graphemes::{GraphemeState, Graphemes},
    graphics::{ApcScanner, Intercepted},
    queries,
};
use crate::renderer::kitty::{GraphicsContext, KittyGraphics};

/// Poller keys used by `alacritty_terminal::tty::Pty::register` (crate-private
/// there, stable since 0.20): 0 for PTY I/O, 1 for the child-exit signal pipe.
const PTY_READ_WRITE_TOKEN: usize = 0;
const PTY_CHILD_EVENT_TOKEN: usize = 1;

/// Bytes read from the PTY per `read` call.
const READ_BUFFER_SIZE: usize = 0x1_0000;
/// Maximum bytes parsed while holding the terminal lock before yielding.
const MAX_LOCKED_READ: usize = 0x4_0000;

/// Events Rocky receives from terminal sessions and helper threads.
#[derive(Debug)]
pub enum RockyEvent {
    Terminal {
        session_id: SessionId,
        event: Event,
    },
    ClipboardText {
        session_id: SessionId,
        result: Result<String, String>,
    },
    /// Something outside a terminal (e.g. a newly loaded fallback font)
    /// needs the window to be redrawn.
    Redraw,
    /// A request from the remote-control socket.
    Remote(crate::remote::Pending),
    /// Shell integration (OSC 133) or a notification from a program.
    Shell {
        session_id: SessionId,
        event: super::shell_integration::ShellEvent,
    },
    /// SIGTERM, SIGINT or SIGHUP: close every session and exit.
    Quit,
    /// The background-image file chooser closed: the chosen path, `None`
    /// when cancelled, or why no chooser could be shown.
    ImageChosen(Result<Option<String>, String>),
}

/// Forwards Alacritty events to the winit event loop.
#[derive(Clone)]
pub struct RockyListener {
    proxy: EventLoopProxy<RockyEvent>,
    session_id: SessionId,
}

impl RockyListener {
    pub fn new(proxy: EventLoopProxy<RockyEvent>, session_id: SessionId) -> Self {
        Self { proxy, session_id }
    }
}

impl RockyListener {
    fn send_shell(&self, event: super::shell_integration::ShellEvent) {
        let _ = self.proxy.send_event(RockyEvent::Shell {
            session_id: self.session_id,
            event,
        });
    }
}

impl EventListener for RockyListener {
    fn send_event(&self, event: Event) {
        let _ = self.proxy.send_event(RockyEvent::Terminal {
            session_id: self.session_id,
            event,
        });
    }
}

pub struct TerminalDimensions {
    pub columns: usize,
    pub lines: usize,
}

impl Dimensions for TerminalDimensions {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// Everything needed to start a child process in a new PTY.
#[derive(Clone, Debug, Default)]
pub struct SpawnOptions {
    pub shell: Option<String>,
    pub shell_args: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub term: String,
    pub env: Vec<(String, String)>,
    pub scrollback_lines: usize,
    pub cursor_style: CursorStyle,
    pub kitty_keyboard: bool,
}

impl SpawnOptions {
    pub fn with_env(mut self, variable: Option<(String, String)>) -> Self {
        self.env.extend(variable);
        self
    }
}

enum Msg {
    Input(Vec<u8>),
    Resize(WindowSize),
    Shutdown,
}

pub struct TerminalBackend {
    pub terminal: Arc<FairMutex<Term<RockyListener>>>,
    pub graphics: Arc<Mutex<KittyGraphics>>,
    sender: Sender<Msg>,
    poller: Arc<Poller>,
    thread: Option<JoinHandle<()>>,
    child_pid: u32,
    /// A duplicate of the PTY controller, for `tcgetpgrp`. `None` once the
    /// session is shutting down: it must be closed for the child to see the
    /// hangup.
    master: Option<OwnedFd>,
    cell_size: std::cell::Cell<(u16, u16)>,
}

impl TerminalBackend {
    pub fn new(
        session_id: SessionId,
        columns: usize,
        lines: usize,
        cell_width: u16,
        cell_height: u16,
        options: &SpawnOptions,
        proxy: EventLoopProxy<RockyEvent>,
    ) -> Result<Self> {
        let dimensions = TerminalDimensions {
            columns: columns.clamp(2, u16::MAX as usize),
            lines: lines.clamp(1, u16::MAX as usize),
        };
        let window_size = WindowSize {
            num_lines: dimensions.lines as u16,
            num_cols: dimensions.columns as u16,
            cell_width,
            cell_height,
        };

        let listener = RockyListener::new(proxy, session_id);
        let terminal_config = Config {
            scrolling_history: options.scrollback_lines,
            default_cursor_style: options.cursor_style,
            kitty_keyboard: options.kitty_keyboard,
            ..Config::default()
        };
        let terminal = Arc::new(FairMutex::new(Term::new(
            terminal_config,
            &dimensions,
            listener.clone(),
        )));

        let mut env: std::collections::HashMap<String, String> = [
            ("TERM".to_owned(), options.term.clone()),
            ("COLORTERM".to_owned(), "truecolor".to_owned()),
            ("TERM_PROGRAM".to_owned(), "rocky".to_owned()),
            (
                "TERM_PROGRAM_VERSION".to_owned(),
                env!("CARGO_PKG_VERSION").to_owned(),
            ),
            ("ROCKY_SESSION_ID".to_owned(), session_id.get().to_string()),
        ]
        .into_iter()
        .collect();
        for (key, value) in &options.env {
            env.insert(key.clone(), value.clone());
        }
        let tty_options = tty::Options {
            shell: options
                .shell
                .clone()
                .map(|program| tty::Shell::new(program, options.shell_args.clone())),
            working_directory: options.working_directory.clone(),
            env,
            ..tty::Options::default()
        };

        let pty = tty::new(&tty_options, window_size, session_id.get())
            .context("could not start the PTY child process")?;
        let child_pid = pty.child().id();
        let master = pty
            .file()
            .try_clone()
            .context("could not duplicate the PTY controller")?
            .into();
        let poller = Arc::new(Poller::new().context("could not create the PTY poller")?);
        let (sender, receiver) = mpsc::channel();
        let graphics = Arc::new(Mutex::new(KittyGraphics::default()));

        let io = PtyIo {
            pty,
            poller: poller.clone(),
            receiver,
            terminal: terminal.clone(),
            graphics: graphics.clone(),
            listener,
            cell_size: (cell_width, cell_height),
            parser: Processor::new(),
            graphemes: GraphemeState::default(),
            scanner: ApcScanner::default(),
            write_list: VecDeque::new(),
            term_name: options.term.clone(),
        };
        let thread = std::thread::Builder::new()
            .name(format!("rocky-pty-{}", session_id.get()))
            .spawn(move || io.run())
            .context("could not start the PTY I/O thread")?;

        Ok(Self {
            terminal,
            graphics,
            sender,
            poller,
            thread: Some(thread),
            child_pid,
            master: Some(master),
            cell_size: std::cell::Cell::new((cell_width, cell_height)),
        })
    }

    fn send(&self, message: Msg) -> Result<()> {
        self.sender
            .send(message)
            .map_err(|_| anyhow!("the PTY I/O thread has stopped"))?;
        self.poller
            .notify()
            .map_err(|error| anyhow!("could not wake the PTY I/O thread: {error}"))
    }

    pub fn write(&self, input: &[u8]) -> Result<()> {
        if input.is_empty() {
            return Ok(());
        }
        self.send(Msg::Input(input.to_vec()))
    }

    pub fn resize(&self, columns: usize, lines: usize, cell: (u32, u32)) -> Result<()> {
        let columns = columns.clamp(2, u16::MAX as usize);
        let lines = lines.clamp(1, u16::MAX as usize);
        let cell = (
            cell.0.clamp(1, u32::from(u16::MAX)) as u16,
            cell.1.clamp(1, u32::from(u16::MAX)) as u16,
        );
        {
            let mut terminal = self.terminal.lock();
            if terminal.columns() == columns
                && terminal.screen_lines() == lines
                && self.cell_size.get() == cell
            {
                return Ok(());
            }
            terminal.resize(TerminalDimensions { columns, lines });
        }
        self.cell_size.set(cell);
        self.send(Msg::Resize(WindowSize {
            num_lines: lines as u16,
            num_cols: columns as u16,
            cell_width: cell.0,
            cell_height: cell.1,
        }))
    }

    pub fn modes(&self) -> TermMode {
        *self.terminal.lock().mode()
    }

    pub fn cursor_blinking(&self) -> bool {
        self.terminal.lock().cursor_style().blinking
    }

    pub fn scroll(&self, scroll: Scroll) {
        self.terminal.lock().scroll_display(scroll);
    }

    /// Process group currently in the foreground of the PTY, if any.
    pub fn foreground_pid(&self) -> Option<u32> {
        // SAFETY: tcgetpgrp only reads the descriptor's foreground process group.
        let pgid = unsafe { libc::tcgetpgrp(self.master.as_ref()?.as_raw_fd()) };
        (pgid > 0).then_some(pgid as u32)
    }

    /// Current working directory of the foreground process (or the shell).
    pub fn current_directory(&self) -> Option<PathBuf> {
        let pid = self.foreground_pid().unwrap_or(self.child_pid);
        std::fs::read_link(format!("/proc/{pid}/cwd"))
            .or_else(|_| std::fs::read_link(format!("/proc/{}/cwd", self.child_pid)))
            .ok()
    }

    /// Name of the foreground process when it is not the session's shell.
    pub fn foreground_process_name(&self) -> Option<String> {
        let pid = self.foreground_pid()?;
        if pid == self.child_pid {
            return None;
        }
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
    }
}

impl Drop for TerminalBackend {
    fn drop(&mut self) {
        // The I/O thread owns the PTY and hangs it up when it stops (see
        // `hang_up`); this duplicate of the controller has to be closed first
        // or the terminal would stay open.
        self.master = None;
        let _ = self.send(Msg::Shutdown);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("Terminal I/O thread panicked during shutdown.");
        }
    }
}

struct PtyIo {
    pty: tty::Pty,
    poller: Arc<Poller>,
    receiver: Receiver<Msg>,
    terminal: Arc<FairMutex<Term<RockyListener>>>,
    graphics: Arc<Mutex<KittyGraphics>>,
    listener: RockyListener,
    cell_size: (u16, u16),
    parser: Processor<StdSyncHandler>,
    /// Mode 2027 (grapheme clusters) state; see `graphemes`.
    graphemes: GraphemeState,
    scanner: ApcScanner,
    write_list: VecDeque<(Vec<u8>, usize)>,
    term_name: String,
}

/// How long closing a session may wait for its child to exit before the
/// rest of the wait moves to a background thread.
const HANG_UP_WAIT: Duration = Duration::from_millis(250);

/// Ends a session's child process without blocking for long, and reaps it.
///
/// alacritty's `Pty` sends SIGHUP and then waits for the child with no time
/// limit while its controller descriptor is still open, so a shell that
/// ignores SIGHUP (`trap '' HUP`) would block the caller forever. Here the
/// controller is first replaced by `/dev/null` (`dup2`, so the descriptor
/// number stays valid for the `Pty` to close later): the kernel then hangs
/// up the terminal, which sends SIGHUP to the session and makes reads fail
/// with EIO, so an interactive shell exits even when it ignores the signal.
/// A child that still runs after `HANG_UP_WAIT` is waited for on a detached
/// thread; it is never killed. Returns whether the child exited in time.
fn hang_up(pty: tty::Pty) -> bool {
    let pid = pty.child().id() as libc::pid_t;
    if !has_exited(pid) {
        if let Ok(null) = std::fs::File::open("/dev/null") {
            // SAFETY: both descriptors are open; dup2 atomically makes the
            // PTY's descriptor refer to /dev/null.
            unsafe { libc::dup2(null.as_raw_fd(), pty.file().as_raw_fd()) };
        }
        // SAFETY: the child has not been reaped (`has_exited` uses WNOWAIT),
        // so its pid cannot have been reused.
        unsafe { libc::kill(pid, libc::SIGHUP) };
        let deadline = Instant::now() + HANG_UP_WAIT;
        while !has_exited(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if has_exited(pid) {
        // Reaps the child immediately.
        drop(pty);
        true
    } else {
        eprintln!("Process {pid} did not exit after its terminal was closed; it keeps running.");
        let reaper = std::thread::Builder::new()
            .name(format!("rocky-reap-{pid}"))
            .spawn(move || drop(pty));
        if let Err(error) = reaper {
            eprintln!("Could not start a thread to wait for process {pid}: {error}");
        }
        false
    }
}

/// Whether the child has exited, without reaping it.
fn has_exited(pid: libc::pid_t) -> bool {
    // SAFETY: waitid only writes to `info`.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    // With WNOHANG, si_pid stays 0 while the child runs; an error means it
    // has already been reaped.
    result != 0 || unsafe { info.si_pid() } != 0
}

impl PtyIo {
    fn run(mut self) {
        let mut interest = PollEvent::readable(0);
        // SAFETY: the PTY is deregistered before it is dropped at the end of `run`.
        if let Err(error) = unsafe { self.pty.register(&self.poller, interest, PollMode::Level) } {
            eprintln!("PTY registration failed: {error}");
            return;
        }
        let mut events = Events::with_capacity(NonZeroUsize::new(64).expect("non-zero"));
        let mut buffer = vec![0u8; READ_BUFFER_SIZE];

        'event_loop: loop {
            let timeout = self
                .parser
                .sync_timeout()
                .sync_timeout()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));
            events.clear();
            if let Err(error) = self.poller.wait(&mut events, timeout) {
                if error.kind() == ErrorKind::Interrupted {
                    continue;
                }
                eprintln!("PTY polling failed: {error}");
                break;
            }

            if events.is_empty() && self.parser.sync_timeout().sync_timeout().is_some() {
                let timed_out = self
                    .parser
                    .sync_timeout()
                    .sync_timeout()
                    .is_some_and(|deadline| deadline <= Instant::now());
                if timed_out {
                    let mut terminal = self.terminal.lock();
                    self.parser.stop_sync(&mut Graphemes {
                        term: &mut terminal,
                        state: &mut self.graphemes,
                    });
                    drop(terminal);
                    self.write_list.extend(
                        self.graphemes
                            .take_replies()
                            .into_iter()
                            .map(|reply| (reply, 0)),
                    );
                    self.listener.send_event(Event::Wakeup);
                }
            }

            loop {
                match self.receiver.try_recv() {
                    Ok(Msg::Input(bytes)) => self.write_list.push_back((bytes, 0)),
                    Ok(Msg::Resize(size)) => {
                        self.cell_size = (size.cell_width, size.cell_height);
                        self.pty.on_resize(size);
                    }
                    Ok(Msg::Shutdown) | Err(TryRecvError::Disconnected) => break 'event_loop,
                    Err(TryRecvError::Empty) => break,
                }
            }

            for event in events.iter() {
                match event.key {
                    PTY_CHILD_EVENT_TOKEN => {
                        if let Some(ChildEvent::Exited(status)) = self.pty.next_child_event() {
                            let _ = self.read(&mut buffer);
                            if let Some(status) = status {
                                self.listener.send_event(Event::ChildExit(status));
                            }
                            self.terminal.lock().exit();
                            self.listener.send_event(Event::Wakeup);
                            break 'event_loop;
                        }
                    }
                    PTY_READ_WRITE_TOKEN => {
                        if event.is_interrupt() {
                            continue;
                        }
                        if event.readable
                            && let Err(error) = self.read(&mut buffer)
                        {
                            // Linux reports EIO once the child side hangs up;
                            // the child-exit event follows.
                            if error.raw_os_error() == Some(libc::EIO) {
                                continue;
                            }
                            eprintln!("PTY read failed: {error}");
                            break 'event_loop;
                        }
                    }
                    _ => {}
                }
            }

            if !self.write_list.is_empty()
                && let Err(error) = self.flush_writes()
            {
                eprintln!("PTY write failed: {error}");
                break;
            }

            let needs_write = !self.write_list.is_empty();
            if needs_write != interest.writable {
                interest.writable = needs_write;
                if let Err(error) = self.pty.reregister(&self.poller, interest, PollMode::Level) {
                    eprintln!("PTY re-registration failed: {error}");
                    break;
                }
            }
        }
        let _ = self.pty.deregister(&self.poller);
        hang_up(self.pty);
    }

    fn flush_writes(&mut self) -> io::Result<()> {
        while let Some((bytes, written)) = self.write_list.front_mut() {
            match self.pty.writer().write(&bytes[*written..]) {
                Ok(0) => break,
                Ok(count) => {
                    *written += count;
                    if *written >= bytes.len() {
                        self.write_list.pop_front();
                    }
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                {
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<()> {
        let _lease = self.terminal.lease();
        let mut processed = 0usize;
        let mut changed_graphics = false;
        loop {
            let count = match self.pty.reader().read(buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                {
                    break;
                }
                Err(error) => return Err(error),
            };
            let bytes = &buffer[..count];
            let commands = self.scanner.advance(bytes);
            let mut terminal = self.terminal.lock_unfair();
            let mut start = 0;
            for (end, command) in commands {
                self.parser.advance(
                    &mut Graphemes {
                        term: &mut terminal,
                        state: &mut self.graphemes,
                    },
                    &bytes[start..end],
                );
                self.write_list.extend(
                    self.graphemes
                        .take_replies()
                        .into_iter()
                        .map(|reply| (reply, 0)),
                );
                start = end;
                let command = match command {
                    Intercepted::Graphics(command) => command,
                    Intercepted::XtVersion => {
                        self.write_list.push_back((queries::xtversion_reply(), 0));
                        continue;
                    }
                    Intercepted::CellSizeReport => {
                        let (width, height) = self.cell_size;
                        self.write_list
                            .push_back((format!("\x1b[6;{height};{width}t").into_bytes(), 0));
                        continue;
                    }
                    Intercepted::XtGetTcap(request) => {
                        self.write_list
                            .push_back((queries::xtgettcap_reply(&request, &self.term_name), 0));
                        continue;
                    }
                    Intercepted::ShellMark(payload) => {
                        if let Some(event) = self.graphemes.marks.handle(&payload, &mut terminal) {
                            self.listener.send_shell(event);
                        }
                        continue;
                    }
                    Intercepted::Notify { title, body } => {
                        self.listener
                            .send_shell(super::shell_integration::ShellEvent::Notify {
                                title,
                                body,
                            });
                        continue;
                    }
                };
                let outcome = {
                    let mut graphics = match self.graphics.lock() {
                        Ok(graphics) => graphics,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let context = GraphicsContext::from_term(&terminal, self.cell_size);
                    graphics.handle(&command, &context, &mut *terminal)
                };
                if let Some((columns, rows)) = outcome.cursor_advance {
                    let mut movement = String::new();
                    if columns > 0 {
                        movement.push_str(&format!("\x1b[{columns}C"));
                    }
                    if rows > 0 {
                        movement.push_str(&format!("\x1b[{rows}B"));
                    }
                    self.parser.advance(
                        &mut Graphemes {
                            term: &mut terminal,
                            state: &mut self.graphemes,
                        },
                        movement.as_bytes(),
                    );
                }
                if let Some(response) = outcome.response {
                    self.write_list.push_back((response, 0));
                }
                changed_graphics |= outcome.changed;
            }
            self.parser.advance(
                &mut Graphemes {
                    term: &mut terminal,
                    state: &mut self.graphemes,
                },
                &bytes[start..],
            );
            self.write_list.extend(
                self.graphemes
                    .take_replies()
                    .into_iter()
                    .map(|reply| (reply, 0)),
            );
            processed += count;
            if processed >= MAX_LOCKED_READ {
                break;
            }
        }
        if (processed > 0 && self.parser.sync_bytes_count() < processed) || changed_graphics {
            self.listener.send_event(Event::Wakeup);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Starts `sh -c script` on a new PTY and waits until it prints "ready".
    fn spawn(script: &str) -> tty::Pty {
        let options = tty::Options {
            shell: Some(tty::Shell::new(
                "/bin/sh".to_owned(),
                vec!["-c".to_owned(), script.to_owned()],
            )),
            ..tty::Options::default()
        };
        let size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let mut pty = tty::new(&options, size, 0).expect("PTY");
        let mut output = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !String::from_utf8_lossy(&output).contains("ready") {
            assert!(Instant::now() < deadline, "the child did not start");
            let mut chunk = [0u8; 256];
            match pty.reader().read(&mut chunk) {
                Ok(count) => output.extend_from_slice(&chunk[..count]),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        pty
    }

    #[test]
    fn hanging_up_ends_a_shell_that_ignores_sighup() {
        // Waits for input like an interactive shell; ignoring SIGHUP used to
        // block closing its pane forever.
        let pty = spawn("trap '' HUP; echo ready; read line; exit 0");
        let started = Instant::now();
        assert!(
            hang_up(pty),
            "the shell should exit once its terminal is gone"
        );
        assert!(started.elapsed() < HANG_UP_WAIT + Duration::from_millis(200));
    }

    #[test]
    fn hanging_up_never_blocks_on_a_child_that_keeps_running() {
        let pty = spawn("trap '' HUP; echo ready; while :; do sleep 0.05; done");
        let pid = pty.child().id() as libc::pid_t;
        let started = Instant::now();
        assert!(
            !hang_up(pty),
            "the child ignores the hangup and keeps running"
        );
        assert!(started.elapsed() < HANG_UP_WAIT + Duration::from_millis(200));
        assert!(!has_exited(pid));
        // The detached thread reaps it once it ends. It has not been
        // reaped, so the pid still belongs to it.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < deadline, "the child was not reaped");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
