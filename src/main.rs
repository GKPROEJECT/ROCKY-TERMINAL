mod app;
mod clipboard;
mod config;
mod debug;
mod desktop;
mod input;
mod remote;
mod renderer;
mod terminal;
mod ui;

use anyhow::Result;
use winit::event_loop::EventLoop;

use crate::{app::App, config::RockyConfig, terminal::pty::RockyEvent};

/// `rocky shell-integration SHELL`: prints the integration script to source.
fn run_shell_integration(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some(shell) if terminal::shell_integration::script(shell).is_some() => {
            print!(
                "{}",
                terminal::shell_integration::script(shell).unwrap_or_default()
            );
            Ok(())
        }
        Some("-h" | "--help") | None => {
            println!(
                "Usage: rocky shell-integration bash|zsh|fish\n\n\
                 Prints Rocky's shell integration script (prompt marks, OSC 133), which\n\
                 enables jumping between prompts (Alt+Shift+Up/Down), copying the last\n\
                 command's output (Ctrl+Shift+G) and notifications for long commands.\n\n\
                 zsh: loaded automatically (behavior.shell_integration = true).\n\
                 fish 4 and newer: built in, nothing to do.\n\
                 bash: add to ~/.bashrc\n\
                 \x20 [[ \"$TERM_PROGRAM\" == rocky ]] && eval \"$(rocky shell-integration bash)\""
            );
            Ok(())
        }
        Some(other) => anyhow::bail!("no shell integration for {other:?}; use bash, zsh or fish"),
    }
}

fn main() -> std::process::ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    type Subcommand = fn(&[String]) -> Result<()>;
    let subcommand: Option<Subcommand> = match args.first().map(String::as_str) {
        Some("debug") => Some(debug::run),
        Some("ctl") => Some(remote::run_ctl),
        Some("browser") => Some(remote::run_browser),
        Some("shell-integration") => Some(run_shell_integration),
        _ => None,
    };
    if let Some(subcommand) = subcommand {
        return match subcommand(&args[1..]) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("rocky: {error:#}");
                std::process::ExitCode::from(2)
            }
        };
    }
    match crate::config::run_cli(&args) {
        Ok(true) => return std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rocky: {error:#}");
            eprintln!("Try `rocky --help` for usage.");
            return std::process::ExitCode::from(2);
        }
        Ok(false) => {}
    }

    match run_terminal() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rocky: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Turns SIGTERM/SIGINT/SIGHUP into an orderly shutdown (sessions are
/// closed, their children receive SIGHUP, the control socket is removed).
/// The handler only writes a byte to a pipe; a thread forwards it.
fn install_signal_handlers(proxy: winit::event_loop::EventLoopProxy<RockyEvent>) {
    use std::{
        io::Read,
        os::fd::FromRawFd,
        sync::atomic::{AtomicI32, Ordering},
    };
    static WRITE_END: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn on_signal(_: libc::c_int) {
        let fd = WRITE_END.load(Ordering::Relaxed);
        if fd >= 0 {
            // SAFETY: write(2) is async-signal-safe; the byte is a constant.
            unsafe { libc::write(fd, [1u8].as_ptr().cast(), 1) };
        }
    }
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 returns.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        eprintln!("Rocky: could not install signal handlers");
        return;
    }
    WRITE_END.store(fds[1], Ordering::Relaxed);
    // SAFETY: the read end is a fresh descriptor owned only by this File.
    let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let spawned = std::thread::Builder::new()
        .name("rocky-signals".to_owned())
        .spawn(move || {
            let mut byte = [0u8; 1];
            while reader.read(&mut byte).is_ok_and(|read| read == 1) {
                if proxy.send_event(RockyEvent::Quit).is_err() {
                    break;
                }
            }
        });
    if spawned.is_err() {
        return;
    }
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: installs a handler that only performs async-signal-safe work.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

fn run_terminal() -> Result<()> {
    let event_loop = EventLoop::<RockyEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    install_signal_handlers(proxy.clone());
    let config = RockyConfig::load_or_create();
    let mut app = App::new(proxy, config);
    event_loop.run_app(&mut app)?;
    Ok(())
}
