//! Remote control: a Unix socket through which programs running inside
//! Rocky (or the `rocky ctl` command) list panes, split them, start
//! commands, focus panes and send text.
//!
//! The socket lives in `$XDG_RUNTIME_DIR/rocky/` (a 0700 directory), is
//! created with mode 0600 and only accepts peers with the same user id
//! (checked with `SO_PEERCRED`). Its path reaches child processes through
//! `ROCKY_SOCKET`; each pane also gets `ROCKY_SESSION_ID`. Requests and
//! responses are small TOML documents, one per connection.

use std::{
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use winit::event_loop::EventLoopProxy;

use crate::terminal::pty::RockyEvent;

const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum Request {
    Ls,
    Split {
        pane: Option<u64>,
        direction: String,
        size: Option<f32>,
        cwd: Option<String>,
        #[serde(default)]
        program: Vec<String>,
    },
    NewTab {
        cwd: Option<String>,
        #[serde(default)]
        program: Vec<String>,
    },
    Focus {
        pane: u64,
    },
    SendText {
        pane: Option<u64>,
        text: String,
    },
    Close {
        pane: u64,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panes: Vec<PaneInfo>,
}

impl Response {
    pub fn success(pane: Option<u64>) -> Self {
        Self {
            ok: true,
            pane,
            ..Self::default()
        }
    }

    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct PaneInfo {
    pub id: u64,
    pub tab: usize,
    pub focused: bool,
    pub active_tab: bool,
    pub title: String,
    pub columns: usize,
    pub lines: usize,
    /// Position and size in cells inside the window's content area.
    pub left: u32,
    pub top: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
}

/// A request waiting for the UI thread's answer.
#[derive(Debug)]
pub struct Pending {
    pub request: Request,
    pub reply: mpsc::Sender<Response>,
}

/// Whether another Rocky window (process) of this user is running: one
/// with a control socket whose process still exists.
pub fn other_instances_running() -> bool {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return false;
    };
    let Ok(entries) = fs::read_dir(runtime.join("rocky")) else {
        return false;
    };
    let own = std::process::id();
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_prefix("rocky-"))
            .and_then(|name| name.strip_suffix(".sock"))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            return false;
        };
        pid != own
            && fs::read_to_string(format!("/proc/{pid}/comm"))
                .is_ok_and(|comm| comm.trim().starts_with("rocky"))
    })
}

/// The listening socket; removed from disk when dropped.
pub struct RemoteServer {
    path: PathBuf,
}

impl RemoteServer {
    pub fn start(proxy: EventLoopProxy<RockyEvent>) -> Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set; remote control is disabled"))?;
        let directory = runtime.join("rocky");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .with_context(|| format!("could not create {}", directory.display()))?;
        let path = directory.join(format!("rocky-{}.sock", std::process::id()));
        // A stale socket can only be left by a previous process with our pid.
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("could not listen on {}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        thread::Builder::new()
            .name("rocky-remote".to_owned())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let proxy = proxy.clone();
                    let _ = thread::Builder::new()
                        .name("rocky-remote-client".to_owned())
                        .spawn(move || serve(stream, &proxy));
                }
            })?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RemoteServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn serve(mut stream: UnixStream, proxy: &EventLoopProxy<RockyEvent>) {
    let response = match handle_connection(&mut stream, proxy) {
        Ok(response) => response,
        Err(error) => Response::failure(format!("{error:#}")),
    };
    if let Ok(text) = toml::to_string(&response) {
        let _ = stream.write_all(text.as_bytes());
    }
}

fn handle_connection(
    stream: &mut UnixStream,
    proxy: &EventLoopProxy<RockyEvent>,
) -> Result<Response> {
    if peer_uid(stream)? != unsafe { libc::geteuid() } {
        bail!("permission denied: the client belongs to another user");
    }
    stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
    let mut text = String::new();
    stream
        .take(MAX_REQUEST_BYTES)
        .read_to_string(&mut text)
        .context("could not read the request")?;
    let request: Request = toml::from_str(&text).context("invalid request")?;
    let (reply, answer) = mpsc::channel();
    proxy
        .send_event(RockyEvent::Remote(Pending { request, reply }))
        .map_err(|_| anyhow!("Rocky is shutting down"))?;
    answer
        .recv_timeout(REPLY_TIMEOUT)
        .map_err(|_| anyhow!("Rocky did not answer in time"))
}

fn peer_uid(stream: &UnixStream) -> Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the buffer and its length describe a valid `ucred`.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut length,
        )
    };
    if result != 0 {
        bail!(
            "could not identify the client: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(credentials.uid)
}

// ----- client side ----------------------------------------------------------

pub fn send(request: &Request) -> Result<Response> {
    let path = std::env::var_os("ROCKY_SOCKET")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("ROCKY_SOCKET is not set: run this inside a Rocky pane"))?;
    let mut stream = UnixStream::connect(&path)
        .with_context(|| format!("could not connect to {}", path.display()))?;
    stream.set_read_timeout(Some(REPLY_TIMEOUT + Duration::from_secs(1)))?;
    stream.write_all(toml::to_string(request)?.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut text = String::new();
    stream
        .take(16 * 1024 * 1024)
        .read_to_string(&mut text)
        .context("could not read Rocky's answer")?;
    let response: Response = toml::from_str(&text).context("invalid answer from Rocky")?;
    if !response.ok {
        bail!("{}", response.error.as_deref().unwrap_or("request failed"));
    }
    Ok(response)
}

const CTL_HELP: &str = "Usage: rocky ctl COMMAND [OPTIONS]\n\
Control the Rocky window this command runs in (through $ROCKY_SOCKET).\n\n\
Commands:\n\
  ls [--toml]                          List tabs and panes\n\
  split [--direction right|left|down|up] [--size 0.05-0.95] [--pane ID] [--cwd DIR] [-- PROGRAM ARGS...]\n\
                                       Split a pane (default: this one) and run PROGRAM or the shell\n\
  new-tab [--cwd DIR] [-- PROGRAM ARGS...]\n\
                                       Open a tab running PROGRAM or the shell\n\
  focus ID                             Focus a pane (and its tab)\n\
  send-text [--pane ID] TEXT           Type TEXT into a pane, as a paste\n\
  close ID                             Close a pane\n\n\
Pane ids are printed by `rocky ctl ls` and exported as $ROCKY_SESSION_ID.";

pub fn run_ctl(args: &[String]) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        println!("{CTL_HELP}");
        return Ok(());
    };
    if matches!(command.as_str(), "-h" | "--help" | "help") {
        println!("{CTL_HELP}");
        return Ok(());
    }
    let request = match command.as_str() {
        "ls" => Request::Ls,
        "split" => {
            let options = parse_options(rest, &["--direction", "--size", "--pane", "--cwd"])?;
            Request::Split {
                pane: options.number("--pane")?.or_else(own_pane),
                direction: options.value("--direction").unwrap_or("right").to_owned(),
                size: options.fraction("--size")?,
                cwd: Some(
                    options
                        .value("--cwd")
                        .map_or_else(current_directory, str::to_owned),
                ),
                program: options.program,
            }
        }
        "new-tab" => {
            let options = parse_options(rest, &["--cwd"])?;
            Request::NewTab {
                cwd: Some(
                    options
                        .value("--cwd")
                        .map_or_else(current_directory, str::to_owned),
                ),
                program: options.program,
            }
        }
        "focus" | "close" => {
            let [id] = rest else {
                bail!("usage: rocky ctl {command} ID");
            };
            let pane = id.parse().context("pane ids are numbers")?;
            if command == "focus" {
                Request::Focus { pane }
            } else {
                Request::Close { pane }
            }
        }
        "send-text" => {
            let options = parse_options(rest, &["--pane"])?;
            let [text] = options.positional.as_slice() else {
                bail!("usage: rocky ctl send-text [--pane ID] TEXT");
            };
            Request::SendText {
                pane: options.number("--pane")?.or_else(own_pane),
                text: text.clone(),
            }
        }
        other => bail!("unknown ctl command {other:?}; see `rocky ctl --help`"),
    };
    let response = send(&request)?;
    match request {
        Request::Ls if rest.iter().any(|arg| arg == "--toml") => {
            print!("{}", toml::to_string(&response)?);
        }
        Request::Ls => {
            println!(
                "{:<6} {:<4} {:<3} {:<9} {:<24} TITLE",
                "PANE", "TAB", "", "SIZE", "CWD"
            );
            for pane in &response.panes {
                println!(
                    "{:<6} {:<4} {:<3} {:<9} {:<24} {}",
                    pane.id,
                    pane.tab,
                    if pane.focused && pane.active_tab {
                        "*"
                    } else {
                        ""
                    },
                    format!("{}x{}", pane.columns, pane.lines),
                    pane.cwd.as_deref().unwrap_or("-"),
                    pane.title
                );
            }
        }
        _ => {
            if let Some(pane) = response.pane {
                println!("{pane}");
            }
        }
    }
    Ok(())
}

/// `rocky browser [URL] [--split DIRECTION] [--size FRACTION]`.
///
/// With `--split`, Rocky itself splits the pane and runs `terminal-browser
/// open` in the new one (terminal-browser has no host adapter for Rocky, so
/// its own `--split` cannot be used here). Without it, the browser opens in
/// the current pane.
pub fn run_browser(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!(
            "Usage: rocky browser [URL] [--split right|left|down|up] [--size 0.2-0.95] [terminal-browser options]\n\
             Open terminal-browser in this pane, or in a new Rocky pane with --split.\n\
             Pages are drawn with Kitty graphics (shared memory, zlib, frame updates)."
        );
        return Ok(());
    }
    let options = parse_options(args, &["--split", "--size"])?;
    let mut command = vec!["terminal-browser".to_owned(), "open".to_owned()];
    command.extend(options.positional.iter().cloned());
    command.extend(options.passthrough.iter().cloned());
    let Some(direction) = options.value("--split") else {
        let status = std::process::Command::new(&command[0])
            .args(&command[1..])
            .status()
            .context("could not launch terminal-browser; install it and ensure it is in PATH")?;
        if !status.success() {
            bail!("terminal-browser exited with {status}");
        }
        return Ok(());
    };
    if !executable_in_path("terminal-browser") {
        bail!("terminal-browser is not installed or not in PATH");
    }
    let response = send(&Request::Split {
        pane: own_pane(),
        direction: direction.to_owned(),
        size: options.fraction("--size")?.or(Some(0.5)),
        cwd: Some(current_directory()),
        program: command,
    })?;
    if let Some(pane) = response.pane {
        println!("terminal-browser opened in pane {pane}");
    }
    Ok(())
}

struct Options {
    values: Vec<(String, String)>,
    positional: Vec<String>,
    /// Unknown `--flags` (and their values) passed through untouched.
    passthrough: Vec<String>,
    /// Everything after `--`.
    program: Vec<String>,
}

impl Options {
    fn value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn number(&self, name: &str) -> Result<Option<u64>> {
        self.value(name)
            .map(|value| {
                value
                    .parse()
                    .with_context(|| format!("{name} needs a number"))
            })
            .transpose()
    }

    fn fraction(&self, name: &str) -> Result<Option<f32>> {
        self.value(name)
            .map(|value| {
                value
                    .parse::<f32>()
                    .ok()
                    .filter(|fraction| (0.05..=0.95).contains(fraction))
                    .ok_or_else(|| anyhow!("{name} must be between 0.05 and 0.95"))
            })
            .transpose()
    }
}

fn parse_options(args: &[String], known: &[&str]) -> Result<Options> {
    let mut options = Options {
        values: Vec::new(),
        positional: Vec::new(),
        passthrough: Vec::new(),
        program: Vec::new(),
    };
    let mut iterator = args.iter();
    while let Some(argument) = iterator.next() {
        if argument == "--" {
            options.program = iterator.cloned().collect();
            break;
        }
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (argument.as_str(), None),
        };
        if known.contains(&name) {
            let value = match inline {
                Some(value) => value,
                None => iterator
                    .next()
                    .cloned()
                    .ok_or_else(|| anyhow!("{name} needs a value"))?,
            };
            options.values.push((name.to_owned(), value));
        } else if argument.starts_with("--") {
            options.passthrough.push(argument.clone());
        } else {
            options.positional.push(argument.clone());
        }
    }
    Ok(options)
}

fn own_pane() -> Option<u64> {
    std::env::var("ROCKY_SESSION_ID").ok()?.parse().ok()
}

fn current_directory() -> String {
    std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_default()
}

fn executable_in_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths)
            .any(|directory| crate::config::is_executable(&directory.join(program)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn requests_round_trip_through_toml() {
        let request = Request::Split {
            pane: Some(3),
            direction: "down".into(),
            size: Some(0.4),
            cwd: Some("/tmp".into()),
            program: strings(&["htop", "-d", "10"]),
        };
        let text = toml::to_string(&request).unwrap();
        assert!(text.contains("command = \"split\""));
        assert_eq!(toml::from_str::<Request>(&text).unwrap(), request);
        let response = Response {
            ok: true,
            panes: vec![PaneInfo {
                id: 1,
                title: "fish".into(),
                ..PaneInfo::default()
            }],
            ..Response::default()
        };
        let text = toml::to_string(&response).unwrap();
        assert_eq!(toml::from_str::<Response>(&text).unwrap(), response);
    }

    #[test]
    fn option_parsing_keeps_unknown_flags_and_the_program() {
        let options = parse_options(
            &strings(&[
                "example.org",
                "--split",
                "right",
                "--size=0.4",
                "--transparent",
                "--",
                "a",
                "--b",
            ]),
            &["--split", "--size"],
        )
        .unwrap();
        assert_eq!(options.value("--split"), Some("right"));
        assert_eq!(options.fraction("--size").unwrap(), Some(0.4));
        assert_eq!(options.positional, ["example.org"]);
        assert_eq!(options.passthrough, ["--transparent"]);
        assert_eq!(options.program, ["a", "--b"]);
        assert!(parse_options(&strings(&["--split"]), &["--split"]).is_err());
        let bad = parse_options(&strings(&["--size", "2"]), &["--size"]).unwrap();
        assert!(bad.fraction("--size").is_err());
    }
}
