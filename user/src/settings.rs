//! Choices that apply to the whole system, kept in a small text file of `name=value` lines.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::files::{self, Grant, SYSTEM};
use crate::gfx::theme::THEMES;
use crate::trees::{self, Outcome};
use crate::windows::AppInfo;
use crate::{env, time};

const PATH: &str = "/System/settings";
const DOCUMENTS: &str = "/Documents";

fn read() -> String {
    files::read_all(PATH).map_or_else(|_| String::new(), |c| String::from_utf8_lossy(&c).into_owned())
}

fn get(name: &str) -> Option<String> {
    let text = read();
    let value = text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='))?;
    Some(value.into())
}

fn set(name: &str, value: &str) -> Outcome {
    let mut text = String::new();
    for line in read().lines().filter(|l| l.split('=').next() != Some(name)) {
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

/// Minutes from UTC: what was chosen, else what the machine was started with.
pub fn load_zone() -> i32 {
    let chosen = get("utc_offset").or_else(|| env::option("tz").map(String::from));
    let offset = chosen.and_then(|z| z.parse().ok()).unwrap_or(0);
    if time::ZONES.contains(&offset) { offset } else { 0 }
}

pub fn save_zone(offset: i32) -> Outcome {
    set("utc_offset", &format!("{offset}"))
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
    let value = get(&format!("access.{}", app.name)).unwrap_or_default();
    let mut parts = value.split(',');
    let chosen = parts.next().and_then(|v| FileAccess::CHOICES.iter().find(|c| c.1 == v));
    if let Some((files, _)) = chosen {
        access.files = *files;
        access.internet = parts.next() == Some("Internet");
    }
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
