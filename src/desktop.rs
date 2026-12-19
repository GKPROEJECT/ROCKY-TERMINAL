//! Desktop integration: notifications and the file chooser.
//!
//! The background-image chooser runs the desktop's own dialog program
//! (zenity, qarma, yad or kdialog), so Rocky does not link a toolkit.
//!
//! Notifications go through `notify-send` (libnotify), present on nearly
//! every Linux desktop; Rocky does not link a D-Bus library for them. When
//! `notify-send` is missing, notifications are skipped and the window only
//! asks for attention.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| {
            std::fs::metadata(directory.join(program)).is_ok_and(|metadata| metadata.is_file())
        })
    })
}

/// Whether `notify-send` is installed.
pub fn notifications_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| on_path("notify-send"))
}

/// Dialog programs Rocky can use as a file chooser, best first for the
/// desktop in use (kdialog first on KDE).
const CHOOSERS: [&str; 4] = ["zenity", "qarma", "yad", "kdialog"];

const CHOOSER_TITLE: &str = "Rocky: choose a background image";

fn chooser_order(desktop: &str) -> Vec<&'static str> {
    let mut order = CHOOSERS.to_vec();
    if desktop.to_ascii_uppercase().contains("KDE") {
        order.retain(|program| *program != "kdialog");
        order.insert(0, "kdialog");
    }
    order
}

/// Arguments that make `program` ask for one PNG, JPEG or WebP file.
fn chooser_arguments(program: &str, start: Option<&Path>) -> Vec<String> {
    let start = start.map(|directory| {
        let mut text = directory.to_string_lossy().into_owned();
        if !text.ends_with('/') {
            text.push('/');
        }
        text
    });
    let patterns = "*.png *.PNG *.jpg *.JPG *.jpeg *.JPEG *.webp *.WEBP";
    match program {
        "kdialog" => vec![
            "--title".into(),
            CHOOSER_TITLE.into(),
            "--getopenfilename".into(),
            start.unwrap_or_else(|| ".".into()),
            format!("Images ({patterns})"),
        ],
        "yad" => {
            let mut arguments = vec![
                "--file".into(),
                format!("--title={CHOOSER_TITLE}"),
                format!("--file-filter=Images | {patterns}"),
                "--file-filter=All files | *".into(),
                "--width=900".into(),
                "--height=600".into(),
            ];
            if let Some(start) = start {
                arguments.push(format!("--filename={start}"));
            }
            arguments
        }
        _ => {
            let mut arguments = vec![
                "--file-selection".into(),
                format!("--title={CHOOSER_TITLE}"),
                format!("--file-filter=Images | {patterns}"),
                "--file-filter=All files | *".into(),
            ];
            if let Some(start) = start {
                arguments.push(format!("--filename={start}"));
            }
            arguments
        }
    }
}

/// Reads a chooser's answer: the path, `None` when cancelled.
fn chooser_result(
    program: &str,
    code: Option<i32>,
    stdout: &[u8],
) -> Result<Option<String>, String> {
    let path = String::from_utf8_lossy(stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    match code {
        Some(0) if !path.is_empty() => Ok(Some(path)),
        Some(0 | 1 | 252) => Ok(None),
        Some(code) => Err(format!("{program} failed (exit status {code})")),
        None => Err(format!("{program} was stopped")),
    }
}

/// Shows the desktop's file chooser and waits for it (call it from a
/// thread). `Ok(None)` when the person cancels.
pub fn choose_image(start: Option<&Path>) -> Result<Option<String>, String> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let Some(program) = chooser_order(&desktop)
        .into_iter()
        .find(|program| on_path(program))
    else {
        return Err(
            "No file chooser found (install zenity or kdialog); type the image path in \"Image file\" instead."
                .to_owned(),
        );
    };
    let start = start
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
    let output = Command::new(program)
        .args(chooser_arguments(program, start.as_deref()))
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    chooser_result(program, output.status.code(), &output.stdout)
}

/// Shows a desktop notification without waiting for it.
pub fn notify(title: &str, body: &str) {
    if !notifications_available() {
        return;
    }
    let title = clean(title, 120);
    let body = clean(body, 400);
    let mut command = Command::new("notify-send");
    command
        .arg("--app-name=Rocky")
        .arg("--icon=rocky")
        .arg("--")
        .arg(if title.is_empty() { "Rocky" } else { &title })
        .arg(body)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::app::spawn_detached(command, "notify-send");
}

/// Removes control characters and limits the length of notification text
/// (it comes from programs).
fn clean(text: &str, limit: usize) -> String {
    let mut cleaned = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(limit)
        .collect::<String>();
    if text.chars().count() > limit {
        cleaned.push('…');
    }
    cleaned.trim().to_owned()
}

/// "4 s", "2 min 5 s", "1 h 3 min".
pub fn format_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_chooser_arguments_filter_images_and_start_in_the_folder() {
        let zenity = chooser_arguments("zenity", Some(Path::new("/home/a/Pictures")));
        assert_eq!(zenity[0], "--file-selection");
        assert!(
            zenity
                .iter()
                .any(|a| a.contains("*.webp") && a.contains("*.jpeg"))
        );
        assert!(zenity.contains(&"--filename=/home/a/Pictures/".to_owned()));
        let kdialog = chooser_arguments("kdialog", None);
        assert_eq!(kdialog[2], "--getopenfilename");
        assert!(kdialog[4].starts_with("Images ("));
        assert_eq!(chooser_order("KDE")[0], "kdialog");
        assert_eq!(chooser_order("Hyprland")[0], "zenity");
        assert_eq!(chooser_order("KDE").len(), CHOOSERS.len());
    }

    #[test]
    fn file_chooser_answers_are_read() {
        assert_eq!(
            chooser_result("zenity", Some(0), b"/tmp/sea view.png\n"),
            Ok(Some("/tmp/sea view.png".to_owned()))
        );
        assert_eq!(chooser_result("zenity", Some(1), b""), Ok(None));
        assert_eq!(chooser_result("yad", Some(252), b""), Ok(None));
        assert!(chooser_result("zenity", Some(5), b"").is_err());
        assert!(chooser_result("zenity", None, b"").is_err());
    }

    use super::*;
    use std::time::Duration;

    #[test]
    fn notification_text_is_cleaned_and_durations_are_readable() {
        assert_eq!(clean("a\x1b[31mb\n", 50), "a [31mb");
        assert_eq!(clean("abcdef", 3), "abc…");
        assert_eq!(format_duration(Duration::from_secs(4)), "4 s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2 min 5 s");
        assert_eq!(format_duration(Duration::from_secs(3780)), "1 h 3 min");
    }
}
