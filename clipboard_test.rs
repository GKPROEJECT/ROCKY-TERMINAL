use arboard::Clipboard;
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let mut clipboard = Clipboard::new()?;
    let original = clipboard.get_text().unwrap_or_default();
    let test_text = "ROCKY CLIPBOARD ROUND-TRIP";

    clipboard.set_text(test_text)?;
    let result = clipboard.get_text();
    let restore = clipboard.set_text(&original);
    let result = result?;
    restore?;

    if result != test_text {
        return Err(format!("clipboard round-trip mismatch: {result:?}").into());
    }
    println!("arboard clipboard round-trip succeeded; previous text restored.");
    Ok(())
}
