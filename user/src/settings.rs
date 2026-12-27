//! Choices that apply to the whole system, kept in a small text file.

use alloc::format;
use alloc::string::String;

use crate::files;
use crate::gfx::theme::THEMES;
use crate::trees;

const FOLDER: &str = "/System";
const PATH: &str = "/System/settings";

/// The number of the chosen theme.
pub fn load_theme() -> usize {
    let Ok(content) = files::read_all(PATH) else { return 0 };
    let text = String::from_utf8_lossy(&content);
    let name = text.lines().find_map(|l| l.strip_prefix("theme=")).unwrap_or("");
    THEMES.iter().position(|t| t.name == name).unwrap_or(0)
}

pub fn save_theme(number: usize) -> trees::Outcome {
    let Some(theme) = THEMES.get(number) else { return Ok(()) };
    trees::make_folders(FOLDER)?;
    trees::save(PATH, format!("theme={}\n", theme.name).as_bytes())
}
