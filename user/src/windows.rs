//! Messages between apps and the window server.
//!
//! A message is an operation byte, a fixed number of `i32` numbers, and text.

use alloc::string::String;
use alloc::vec::Vec;

use crate::gfx::Icon;
use crate::settings::{Access, FileAccess};
use crate::{env, read_shared, share, SysError, MAX_MAP};

/// From an app to the server.
pub mod request {
    /// Preferred width and height; name of the app, zero byte, title. Attached: where to
    /// send events. The first event is a `RESIZE`.
    pub const OPEN: u8 = 1;
    /// Width and height; attached: shared memory with the drawn content.
    pub const CONTENT: u8 = 2;
    /// Rows of the content changed: the first one, and how many.
    pub const REDRAWN: u8 = 3;
    /// New title.
    pub const TITLE: u8 = 4;
    /// Name of an app and its arguments, separated by zero bytes.
    pub const LAUNCH: u8 = 5;
    /// Number of the theme to use everywhere.
    pub const THEME: u8 = 6;
    /// Length in bytes; attached: shared memory with the text for the clipboard.
    pub const COPY: u8 = 7;
    /// Attached: where to send the clipboard, as length and shared memory.
    pub const PASTE: u8 = 8;
    /// The app has seen `CLOSE`. Once more with 1 if it stays, because it has a question.
    pub const CLOSING: u8 = 9;
    /// Pid of a program to end. Only works for those started from the desktop.
    pub const END: u8 = 10;
    /// Minutes from UTC.
    pub const ZONE: u8 = 11;
    /// Lock the screen, if there is a password. From Settings.
    pub const LOCK: u8 = 12;
    /// Answer to `CONTINUE`. Length in bytes; attached: shared memory with what the app is
    /// doing.
    pub const STATE: u8 = 13;
    /// 0 to 100. From Settings.
    pub const VOLUME: u8 = 14;
    /// Answer to `SLEEP`: the program ends now. Length in bytes; attached: shared memory with
    /// what it needs to go on later.
    pub const SLEEPING: u8 = 15;
    /// Text to show to the user, also later. Attached: closed once this was handled. Not shown if the user looks at the app.
    pub const NOTIFY: u8 = 16;
    /// Which cursor to show where: for each part of the window x, y, width, height and a
    /// number of `Cursor::ALL`. The last one that fits counts.
    pub const CURSORS: u8 = 17;
    /// The wallpaper was changed. From Settings.
    pub const WALLPAPER: u8 = 18;
    /// The user is to choose a file, in Files. The answer is `CHOSEN`, if they do.
    pub const CHOOSE: u8 = 19;
    /// From Files, if it was started for that: the path of the file.
    pub const CHOSEN: u8 = 20;
    /// Another keyboard, or second one, was chosen. From Settings and Setup.
    pub const KEYBOARD: u8 = 21;
    /// This device has another name. From Settings and Setup.
    pub const DEVICE: u8 = 22;
    /// Close everything and start the computer anew. From Setup.
    pub const RESTART: u8 = 23;
    /// What this app (its number in [`super::APPS`]) may use has changed. From Settings.
    pub const ACCESS: u8 = 24;
    /// 1 if what is typed now goes into a text, 0 if not any more: whether a keyboard on the
    /// screen is of use.
    pub const TYPING: u8 = 25;
    /// 1 if the app wants to know where the mouse is over its window, 0 if not any more.
    pub const FOLLOW: u8 = 26;
    /// 1 to cover the whole screen, 0 to be a window again.
    pub const FULL: u8 = 27;
    /// Screen brightness in percent (30 to 100). From Settings.
    pub const BRIGHTNESS: u8 = 28;
    /// 1 for Night light on, 0 for off. From Settings.
    pub const NIGHT_LIGHT: u8 = 29;
    /// 1 for Focus mode on, 0 for off. From Settings.
    pub const FOCUS: u8 = 30;
    /// Asks the desktop to relay `netd`'s `STATUS` reply. Attached: where to reply. From Settings.
    pub const NET_STATUS: u8 = 31;
    /// Registers a reply endpoint for live display, focus and sound changes. From Settings.
    pub const WATCH_PREFS: u8 = 32;
}

/// From the server to an app.
pub mod event {
    /// New width and height of the content, number of the theme, 1 if it covers the screen.
    pub const RESIZE: u8 = 1;
    /// evdev code, character or 0, modifiers.
    pub const KEY: u8 = 2;
    /// Kind (see below), x, y, number of quick clicks at this place, modifiers.
    pub const MOUSE: u8 = 3;
    /// The user wants to close the window.
    pub const CLOSE: u8 = 4;
    /// 1 if the window now gets the keyboard, 0 if not any more; after how many seconds
    /// something that nobody sees should sleep.
    pub const FOCUS: u8 = 5;
    /// Number of the theme.
    pub const THEME: u8 = 6;
    /// The user wants to go on with this on another device.
    pub const CONTINUE: u8 = 7;
    /// Nobody has seen the window for a while: end if you can go on later.
    pub const SLEEP: u8 = 8;
    /// The path of a file that the user has chosen. Attached: a filesystem with only that,
    /// to read.
    pub const CHOSEN: u8 = 9;

    pub const MOUSE_DOWN: i32 = 0;
    pub const MOUSE_UP: i32 = 1;
    /// Only while the button is held.
    pub const MOUSE_DRAG: i32 = 2;
    /// `y` is the number of steps, positive towards the end.
    pub const MOUSE_WHEEL: i32 = 3;
    /// Without a button, for those who asked with `FOLLOW`. -1, -1: it has left.
    pub const MOUSE_MOVE: i32 = 4;
}

pub const SHIFT: i32 = 1;
pub const CTRL: i32 = 2;
pub const ALT: i32 = 4;

pub struct AppInfo {
    pub name: &'static str,
    pub title: &'static str,
    pub icon: Icon,
    /// Until the user decides otherwise.
    pub access: Access,
    /// Whether another device can go on with what it is doing (see `App::state`).
    pub continues: bool,
    /// Whether it has a folder of its own, which no other app can use.
    pub keeps_data: bool,
}

impl AppInfo {
    pub fn own_folder(&self) -> String {
        alloc::format!("{}/{}", new_os_hal::access::PRIVATE, self.name)
    }
}

const fn access(files: FileAccess, internet: bool) -> Access {
    Access { files, internet }
}

/// Where the Browser puts what it downloads. It may always use this folder.
pub const DOWNLOADS: &str = "/Documents/Downloads";
/// Files is started with this when the user is to choose a file.
pub const CHOOSE: &str = "--choose";

/// Maximum number of [`APPS`] shown in the dock and launcher.
pub const DOCK_APPS: usize = 20;

/// Pages of Settings that can be opened by argument (e.g. `settings link`) and searched
/// from the launcher: `(argument, title, icon, colors, keywords)`.
pub const SETTINGS_PAGES: [(&str, &str, &str, (u32, u32), &str); 15] = [
    ("link", "Sutra Link", "phone-link", (0x22_D3EE, 0x08_91B2), "devices phone laptop pair code clipboard"),
    ("network", "Network", "ethernet", (0x60_A5FA, 0x25_63EB), "ethernet cable ip address router dns internet"),
    ("wifi", "Wi-Fi", "wifi-off", (0x94_A3B8, 0x47_5569), "wireless wlan internet network"),
    ("bluetooth", "Bluetooth", "bluetooth", (0x60_A5FA, 0x25_63EB), "wireless headphones speaker pair"),
    ("appearance", "Appearance", "appearance", (0x81_8CF8, 0x4F_46E5), "look theme dark light color"),
    ("wallpaper", "Wallpaper", "wallpaper", (0x38_BDF8, 0x1D_4ED8), "background picture desktop"),
    ("display", "Display", "display", (0x60_A5FA, 0x25_63EB), "screen brightness night light resolution size"),
    ("sound", "Sound", "audio", (0xF4_72B6, 0xDB_2777), "volume loud quiet mute speaker"),
    ("focus", "Focus", "moon", (0x81_8CF8, 0x4F_46E5), "quiet notifications bell do not disturb"),
    ("password", "Password", "lock", (0x34_D399, 0x05_9669), "lock login encryption security"),
    ("apps", "App Permissions", "capabilities", (0x60_A5FA, 0x25_63EB), "apps access files internet privacy"),
    ("time", "Date & Time", "clock", (0xFB_923C, 0xEA_580C), "zone clock hour keyboard language layout"),
    ("storage", "Storage", "storage", (0x94_A3B8, 0x47_5569), "disk space free"),
    ("update", "Software Update", "softbus", (0x38_BDF8, 0x25_63EB), "update software upgrade version download install restart"),
    ("about", "About", "info", (0x94_A3B8, 0x47_5569), "version memory processor system name device"),
];

/// What the mouse can look like. The names are those of the brand kit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Default,
    Text,
    Pointer,
    Grab,
    Move,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    Wait,
    Crosshair,
    NotAllowed,
    /// Nothing is seen of it.
    Hidden,
}

impl Cursor {
    pub const ALL: [(Self, &'static str); 13] = [
        (Self::Default, "default"),
        (Self::Text, "text"),
        (Self::Pointer, "pointer"),
        (Self::Grab, "grab"),
        (Self::Move, "move"),
        (Self::EwResize, "ew-resize"),
        (Self::NsResize, "ns-resize"),
        (Self::NeswResize, "nesw-resize"),
        (Self::NwseResize, "nwse-resize"),
        (Self::Wait, "wait"),
        (Self::Crosshair, "crosshair"),
        (Self::NotAllowed, "not-allowed"),
        (Self::Hidden, "hidden"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    /// The pixel that points.
    pub fn tip(self) -> (i32, i32) {
        match self {
            Self::Default => (4, 4),
            Self::Pointer => (10, 4),
            _ => (16, 16),
        }
    }
}

/// Most parts of a window with a cursor of their own.
pub const MAX_CURSORS: usize = 100;

/// Programs with windows.
pub const APPS: [AppInfo; 12] = [
    AppInfo {
        name: "files",
        title: "Files",
        icon: Icon::Files,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::All, false),
    },
    AppInfo {
        name: "edit",
        title: "Editor",
        icon: Icon::Editor,
        continues: true,
        keeps_data: false,
        access: access(FileAccess::Documents, false),
    },
    AppInfo {
        name: "term",
        title: "Terminal",
        icon: Icon::Terminal,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::All, true),
    },
    AppInfo {
        name: "calc",
        title: "Calculator",
        icon: Icon::Calculator,
        continues: true,
        keeps_data: false,
        access: access(FileAccess::Opened, false),
    },
    AppInfo {
        name: "activity",
        title: "Activity",
        icon: Icon::Activity,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Opened, false),
    },
    AppInfo {
        name: "settings",
        title: "Settings",
        icon: Icon::Settings,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Settings, false),
    },
    AppInfo {
        name: "browser",
        title: "Browser",
        icon: Icon::Browser,
        continues: true,
        keeps_data: true,
        access: access(FileAccess::Opened, true),
    },
    AppInfo {
        name: "music",
        title: "Music",
        icon: Icon::Music,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Documents, false),
    },
    AppInfo {
        name: "video",
        title: "Videos",
        icon: Icon::Videos,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Documents, false),
    },
    AppInfo {
        name: "view",
        title: "Pictures",
        icon: Icon::Pictures,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Documents, false),
    },
    AppInfo {
        name: "archive",
        title: "Archive",
        icon: Icon::Archive,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Documents, false),
    },
    AppInfo {
        name: "pdf",
        title: "PDF",
        icon: Icon::Pdf,
        continues: false,
        keeps_data: false,
        access: access(FileAccess::Opened, false),
    },
];

/// Installs VayraOS, and asks the questions of the first start. It covers the whole screen,
/// and only the window server starts it.
pub const SETUP: AppInfo = AppInfo {
    name: "setup",
    title: "Setup",
    icon: Icon::Settings,
    continues: false,
    keeps_data: false,
    access: access(FileAccess::Settings, false),
};

/// Sends one PDF file to a network printer. It is not in [`APPS`]: only the focused app may
/// launch it with a single file to read.
pub const PRINT: AppInfo = AppInfo {
    name: "print",
    title: "Print",
    icon: Icon::Pdf,
    continues: false,
    keeps_data: true,
    access: access(FileAccess::Opened, true),
};

/// Opens the Print window for a single file.
pub fn print(path: &str) -> bool {
    path.starts_with('/') && launch(PRINT.name, &[path]).is_ok()
}

pub fn app(name: &str) -> Option<&'static AppInfo> {
    APPS.iter().find(|a| a.name == name)
}

pub fn encode(op: u8, numbers: &[i32], text: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(1 + 4 * numbers.len() + text.len());
    m.push(op);
    numbers.iter().for_each(|n| m.extend_from_slice(&n.to_le_bytes()));
    m.extend_from_slice(text);
    m
}

/// Splits a message into operation, `N` numbers and text. Missing numbers are 0.
pub fn decode<const N: usize>(m: &[u8]) -> ([i32; N], &[u8]) {
    let mut numbers = [0; N];
    let mut rest = m.get(1..).unwrap_or(&[]);
    for n in &mut numbers {
        let Some((first, after)) = rest.split_first_chunk::<4>() else { return (numbers, &[]) };
        *n = i32::from_le_bytes(*first);
        rest = after;
    }
    (numbers, rest)
}

/// Asks the window server to start an app.
pub fn launch(name: &str, args: &[&str]) -> Result<(), SysError> {
    let to = env::windows().ok_or(SysError::Closed)?;
    let mut text = Vec::from(name.as_bytes());
    for a in args {
        text.push(0);
        text.extend_from_slice(a.as_bytes());
    }
    to.send(&encode(request::LAUNCH, &[], &text))
}

/// Tells the user something, unless they are looking at this app.
pub fn notify(text: &str) -> Result<(), SysError> {
    let to = env::windows().ok_or(SysError::Closed)?;
    // The server closes the capability. Until then this program must not end, or nobody
    // would know who said it.
    match env::request_cap(to, &encode(request::NOTIFY, &[], text.as_bytes()), &mut [0]) {
        Ok(_) | Err(SysError::Closed) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Lets the user choose a file. The app gets it later (see `ui::App::chosen`).
pub fn choose() -> Result<(), SysError> {
    env::windows().ok_or(SysError::Closed)?.send(&[request::CHOOSE])
}

/// Puts text on the clipboard. `false` if it is too long or memory is short.
pub fn copy(text: &str) -> bool {
    let copy = || {
        let to = env::windows().ok_or(SysError::Closed)?;
        if text.len() as u64 > MAX_MAP {
            return Err(SysError::NoMemory);
        }
        let theirs = share(text.as_bytes())?;
        let sent = to.send_with(&encode(request::COPY, &[text.len() as i32], &[]), theirs);
        theirs.close()?;
        sent
    };
    copy().is_ok()
}

pub fn paste() -> Option<String> {
    let to = env::windows()?;
    let mut answer = [0; 8];
    let r = env::request_cap(to, &encode(request::PASTE, &[], &[]), &mut answer).ok()?;
    let memory = r.cap?;
    let ([len], _) = decode::<1>(&answer[..r.len]);
    let text = read_shared(memory, len as usize);
    let _ = memory.close();
    text.map(|t| String::from_utf8_lossy(&t).into_owned())
}
