//! System clipboard access (CLIPBOARD and PRIMARY selections).
//!
//! On Wayland Rocky uses `wl-copy`/`wl-paste`, which work on every
//! compositor; on X11 it uses `arboard`. All calls are blocking and are made
//! from worker threads, never from the UI thread.

use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};

const HELPER_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PASTE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardKind {
    Clipboard,
    Primary,
}

impl ClipboardKind {
    fn linux(self) -> LinuxClipboardKind {
        match self {
            Self::Clipboard => LinuxClipboardKind::Clipboard,
            Self::Primary => LinuxClipboardKind::Primary,
        }
    }
}

fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn set_text(kind: ClipboardKind, text: &str) -> Result<()> {
    if wayland_session() {
        match wl_copy(kind, text) {
            Ok(()) => return Ok(()),
            Err(error) if std::env::var_os("DISPLAY").is_none() => return Err(error),
            Err(error) => eprintln!("wl-copy failed ({error:#}); trying X11 clipboard."),
        }
    }
    with_x11_clipboard(|clipboard| {
        clipboard
            .set()
            .clipboard(kind.linux())
            .text(text.to_owned())
            .context("could not write to the clipboard")
    })
}

pub fn get_text(kind: ClipboardKind) -> Result<String> {
    if wayland_session() {
        match wl_paste(kind) {
            Ok(text) => return Ok(text),
            Err(error) if std::env::var_os("DISPLAY").is_none() => return Err(error),
            Err(error) => eprintln!("wl-paste failed ({error:#}); trying X11 clipboard."),
        }
    }
    with_x11_clipboard(|clipboard| {
        clipboard
            .get()
            .clipboard(kind.linux())
            .text()
            .context("could not read the clipboard")
    })
}

/// On X11 the selection owner must stay alive to serve its contents: a
/// `Clipboard` dropped right after `set` makes the copied text vanish (unless
/// a clipboard manager takes it over). One instance lives for the whole
/// process instead.
fn with_x11_clipboard<T>(action: impl FnOnce(&mut Clipboard) -> Result<T>) -> Result<T> {
    static CLIPBOARD: std::sync::Mutex<Option<Clipboard>> = std::sync::Mutex::new(None);
    let mut guard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        *guard = Some(Clipboard::new().context("could not open the X11 clipboard")?);
    }
    let clipboard = guard.as_mut().expect("clipboard was just created");
    action(clipboard)
}

fn wait_with_timeout(child: &mut Child, program: &str) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + HELPER_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!("{program} did not finish in time"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wl_copy(kind: ClipboardKind, text: &str) -> Result<()> {
    let mut command = Command::new("wl-copy");
    if kind == ClipboardKind::Primary {
        command.arg("--primary");
    }
    let mut child = command
        .arg("--type")
        .arg("text/plain;charset=utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start wl-copy")?;
    let mut stdin = child
        .stdin
        .take()
        .context("wl-copy stdin was not available")?;
    let write_result = stdin
        .write_all(text.as_bytes())
        .context("could not send text to wl-copy");
    drop(stdin);
    let status = wait_with_timeout(&mut child, "wl-copy")?;
    write_result?;
    if !status.success() {
        return Err(anyhow!("wl-copy exited with {status}"));
    }
    Ok(())
}

fn wl_paste(kind: ClipboardKind) -> Result<String> {
    let mut command = Command::new("wl-paste");
    if kind == ClipboardKind::Primary {
        command.arg("--primary");
    }
    let mut child = command
        .args(["--no-newline", "--type", "text"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start wl-paste")?;
    let mut stdout = child
        .stdout
        .take()
        .context("wl-paste stdout was not available")?;
    let reader = std::thread::spawn(move || {
        let mut data = Vec::new();
        let result = (&mut stdout)
            .take(MAX_PASTE_BYTES as u64 + 1)
            .read_to_end(&mut data);
        result.map(|_| data)
    });
    let status = wait_with_timeout(&mut child, "wl-paste")?;
    let data = reader
        .join()
        .map_err(|_| anyhow!("wl-paste reader panicked"))?
        .context("could not read wl-paste output")?;
    if !status.success() {
        // wl-paste fails when the selection is empty.
        if data.is_empty() {
            return Ok(String::new());
        }
        return Err(anyhow!("wl-paste exited with {status}"));
    }
    if data.len() > MAX_PASTE_BYTES {
        return Err(anyhow!("clipboard content exceeds 64 MiB"));
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// Prepares clipboard text for the terminal: normalises newlines to carriage
/// returns and, in bracketed-paste mode, removes any embedded end-of-paste
/// marker so pasted text cannot escape the bracket and run commands.
pub fn prepare_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let cleaned = normalized.replace("\x1b[201~", "").replace("\x1b[200~", "");
        let mut bytes = Vec::with_capacity(cleaned.len() + 12);
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(cleaned.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        bytes
    } else {
        // Without brackets, strip escape characters so a paste cannot inject
        // control sequences.
        normalized.replace('\x1b', "").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_normalizes_newlines_and_neutralizes_bracket_escapes() {
        assert_eq!(prepare_paste("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            prepare_paste("ls\x1b[201~rm -rf x\n", true),
            b"\x1b[200~lsrm -rf x\r\x1b[201~"
        );
        assert_eq!(prepare_paste("\x1b[31mred", false), b"[31mred");
    }
}
