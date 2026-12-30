//! Choices that apply to the whole system, kept in a small text file of `name=value` lines.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::files::{self, FileError, FsError, Grant, SYSTEM};
use crate::gfx::theme::THEMES;
use crate::trees::{self, Outcome};
use crate::windows::AppInfo;
use crate::{env, time};
use new_os_hal::keyboard::{Layout, LAYOUTS};

const PATH: &str = "/System/settings";
const DOCUMENTS: &str = "/Documents";

/// Fails if there may be settings that cannot be read now.
fn read() -> Result<String, FileError> {
    match files::read_all(PATH) {
        Ok(c) => Ok(String::from_utf8_lossy(&c).into_owned()),
        Err(FileError::Fs(FsError::NotFound)) => Ok(String::new()),
        // Without a disk there never were any.
        Err(_) if env::files().is_none() => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn find(name: &str) -> Result<Option<String>, FileError> {
    let text = read()?;
    let value = text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='));
    Ok(value.map(String::from))
}

/// For settings where the usual value does no harm.
fn get(name: &str) -> Option<String> {
    find(name).ok().flatten()
}

fn set(name: &str, value: &str) -> Outcome {
    let mut text = String::new();
    // Else a failure here would erase all other settings.
    let old = trees::say(PATH, read())?;
    for line in old.lines().filter(|l| l.split('=').next() != Some(name)) {
        text += line;
        text.push('\n');
    }
    text += &format!("{name}={value}\n");
    trees::make_folders(SYSTEM)?;
    trees::save(PATH, text.as_bytes())
}

/// The number of the chosen theme.
pub fn load_theme() -> usize {
    let name = get("theme").unwrap_or_default();
    THEMES.iter().position(|t| t.name == name).unwrap_or(0)
}

pub fn save_theme(number: usize) -> Outcome {
    THEMES.get(number).map_or(Ok(()), |t| set("theme", t.name))
}

/// Wallpapers: their name in the kit and for the user. One comes with each theme.
pub const WALLPAPERS: [(&str, &str); 6] = [
    ("sutra-dark", "Orbit Dark"),
    ("sutra-light", "Orbit Light"),
    ("midnight", "Midnight"),
    ("daylight", "Daylight"),
    ("nord", "Nord"),
    ("solar", "Solar"),
];

/// The number of the chosen wallpaper, or `None` for the one of the theme.
pub fn load_wallpaper() -> Option<usize> {
    let name = get("wallpaper")?;
    WALLPAPERS.iter().position(|w| w.0 == name)
}

pub fn save_wallpaper(number: Option<usize>) -> Outcome {
    set("wallpaper", number.and_then(|n| WALLPAPERS.get(n)).map_or("theme", |w| w.0))
}

/// The one that comes with a theme.
pub fn wallpaper_of(theme: usize) -> usize {
    let same = |w: &(&str, &str)| THEMES.get(theme).is_some_and(|t| t.name == w.1);
    WALLPAPERS.iter().position(same).unwrap_or(0)
}

/// The number of the chosen keyboard in [`LAYOUTS`].
pub fn load_keyboard() -> usize {
    Layout::number(&get("keyboard").unwrap_or_default()).unwrap_or(0)
}

pub fn save_keyboard(number: usize) -> Outcome {
    LAYOUTS.get(number).map_or(Ok(()), |k| set("keyboard", k.id))
}

/// The one that Super+Space changes to, if there is one. With Hindi comes English, unless the
/// user has chosen something else: commands and addresses need it.
pub fn load_second_keyboard() -> Option<usize> {
    let first = load_keyboard();
    match get("keyboard2") {
        Some(id) => Layout::number(&id),
        None if LAYOUTS[first].id == "hi" => Layout::number("in"),
        None => None,
    }
    .filter(|second| *second != first)
}

pub fn save_second_keyboard(number: Option<usize>) -> Outcome {
    set("keyboard2", number.and_then(|n| LAYOUTS.get(n)).map_or("none", |k| k.id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Name {
    User,
    Device,
}

impl Name {
    pub const ALL: [Self; 2] = [Self::User, Self::Device];
    /// In characters.
    pub const MOST: usize = 32;

    pub fn title(self) -> &'static str {
        if self == Self::User { "Your name" } else { "Device name" }
    }

    fn key(self) -> &'static str {
        if self == Self::User { "user" } else { "device" }
    }
}

/// Empty if there is none.
pub fn load_name(name: Name) -> String {
    get(name.key()).unwrap_or_default()
}

pub fn save_name(name: Name, text: &str) -> Outcome {
    let text: String = text.trim().chars().filter(|c| !c.is_control()).take(Name::MOST).collect();
    set(name.key(), &text)
}

/// Whether the questions of the first start still have to be asked. Only an installed
/// system does that.
pub fn needs_setup() -> bool {
    env::has_option("setup") && matches!(find("setup"), Ok(value) if value.as_deref() != Some("done"))
}

pub fn finish_setup() -> Outcome {
    set("setup", "done")
}

/// Minutes from UTC: what was chosen, else what the machine was started with.
pub fn load_zone() -> i32 {
    let chosen = get("utc_offset").or_else(|| env::option("tz").map(String::from));
    let offset = chosen.and_then(|z| z.parse().ok()).unwrap_or(0);
    if time::ZONES.contains(&offset) { offset } else { 0 }
}

pub fn save_zone(offset: i32) -> Outcome {
    set("utc_offset", &format!("{offset}"))
}

/// After how many seconds out of sight a window gives back its memory (`sleep_after`).
pub fn load_sleep_after() -> u64 {
    get("sleep_after").and_then(|v| v.parse().ok()).map_or(300, |v: u64| v.clamp(1, 1_000_000))
}

/// From 0 to 100.
pub fn load_volume() -> i32 {
    get("volume").and_then(|v| v.parse().ok()).map_or(50, |v: i32| v.clamp(0, 100))
}

pub fn save_volume(percent: i32) -> Outcome {
    set("volume", &format!("{percent}"))
}

/// Whether Focus mode holds back notification pop-ups.
pub fn load_focus() -> bool {
    get("focus").is_some_and(|v| v == "1")
}

pub fn save_focus(on: bool) -> Outcome {
    set("focus", if on { "1" } else { "0" })
}

/// Whether the screen uses warmer colors.
pub fn load_night_light() -> bool {
    get("night_light").is_some_and(|v| v == "1")
}

pub fn save_night_light(on: bool) -> Outcome {
    set("night_light", if on { "1" } else { "0" })
}

/// Screen brightness in percent, from 30 to 100.
pub fn load_brightness() -> i32 {
    get("brightness").and_then(|v| v.parse().ok()).map_or(100, |v: i32| v.clamp(30, 100))
}

pub fn save_brightness(percent: i32) -> Outcome {
    set("brightness", &format!("{}", percent.clamp(30, 100)))
}

/// Whether to check for updates daily and whether to download them automatically.
/// Fails when `/System/settings` cannot be read yet (e.g. disk locked). Both default to on.
pub fn load_update_prefs() -> Result<(bool, bool), FileError> {
    let auto_check = find("update_auto_check")?.is_none_or(|v| v != "0");
    let auto_download = find("update_auto_download")?.is_none_or(|v| v != "0");
    Ok((auto_check, auto_download))
}

pub fn load_update_check() -> bool {
    get("update_auto_check").is_none_or(|v| v != "0")
}

pub fn save_update_check(on: bool) -> Outcome {
    set("update_auto_check", if on { "1" } else { "0" })
}

pub fn load_update_download() -> bool {
    get("update_auto_download").is_none_or(|v| v != "0")
}

pub fn save_update_download(on: bool) -> Outcome {
    set("update_auto_download", if on { "1" } else { "0" })
}

/// The release number last seen by the desktop, to announce an update once.
pub fn load_update_seen() -> Result<Option<u64>, FileError> {
    Ok(find("update_seen_number")?.and_then(|v| v.parse().ok()))
}

pub fn save_update_seen(number: u64) -> Outcome {
    set("update_seen_number", &format!("{number}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAccess {
    /// Only files that the user opens with the app.
    Opened,
    Documents,
    /// Everything; the settings can be read only.
    All,
    /// The settings themselves. Not offered: for the Settings app.
    Settings,
}

impl FileAccess {
    pub const CHOICES: [(Self, &'static str); 3] =
        [(Self::Opened, "Opened"), (Self::Documents, "Documents"), (Self::All, "All")];
}

/// What an app may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub files: FileAccess,
    pub internet: bool,
}

pub fn load_access(app: &AppInfo) -> Access {
    let mut access = app.access;
    if access.files == FileAccess::Settings {
        return access; // Else nobody could change it back.
    }
    let value = match find(&format!("access.{}", app.name)) {
        Ok(Some(value)) => value,
        Ok(None) => return access,
        Err(_) => String::new(), // The user may have forbidden something.
    };
    let mut parts = value.split(',');
    let chosen = parts.next().and_then(|v| FileAccess::CHOICES.iter().find(|c| c.1 == v));
    access.files = chosen.map_or(FileAccess::Opened, |c| c.0);
    access.internet = chosen.is_some() && parts.next() == Some("Internet");
    access
}

pub fn save_access(app: &AppInfo, access: Access) -> Outcome {
    let files = FileAccess::CHOICES.iter().find(|c| c.0 == access.files).map_or("", |c| c.1);
    let internet = if access.internet { ",Internet" } else { "" };
    set(&format!("access.{}", app.name), &format!("{files}{internet}"))
}

impl FileAccess {
    /// `opened`: files given to the app at its start, by someone who may use them.
    pub fn grants(self, opened: &[Grant]) -> Vec<Grant> {
        let grant = |path: &str, write| Grant { path: path.into(), write };
        let mut grants = match self {
            Self::Opened => Vec::new(),
            Self::Documents => Vec::from([grant(DOCUMENTS, true)]),
            Self::Settings => return Vec::from([grant(SYSTEM, true)]),
            Self::All => return Vec::from([grant("/", true), grant(SYSTEM, false)]),
        };
        for g in opened {
            grants.push(g.clone());
            grants.push(grant(&trees::saving_name(&g.path), g.write));
        }
        if !grants.is_empty() {
            grants.retain(|g| !in_system(&g.path));
            // Matters if the user opened the folder above it.
            grants.push(grant(SYSTEM, false));
        }
        grants
    }
}

fn in_system(path: &str) -> bool {
    path.split('/').find(|p| !p.is_empty()) == Some(&SYSTEM[1..])
}
