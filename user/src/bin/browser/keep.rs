//! What the Browser keeps in its private folder besides cookies: bookmarks, visited pages,
//! passwords and the tabs of the last time. The folder is on the encrypted disk, and no
//! other app can open it.

use alloc::format;
use alloc::string::String;
use new_os_hal::saved::{read_visits, Bookmarks, Passwords, Visited, KEPT_VISITS};
use vayra_user::trees::{self, Outcome};
use vayra_user::*;

use crate::{own_file, started};

const BOOKMARKS: &str = "bookmarks";
const VISITS: &str = "history";
const PASSWORDS: &str = "passwords";
const SESSION: &str = "session";
/// With more, the list of visited pages is shortened.
const MAX_VISITS_SIZE: u64 = 400_000;

fn read(name: &str) -> String {
    files::read_all(&own_file(name)).map_or(String::new(), |t| String::from_utf8_lossy(&t).into_owned())
}

/// Like [`read`], for what is written again as a whole: an error must not erase the rest.
fn read_to_change(name: &str) -> Result<String, String> {
    let path = own_file(name);
    match files::read_all(&path) {
        Ok(t) => Ok(String::from_utf8_lossy(&t).into_owned()),
        Err(files::FileError::Fs(files::FsError::NotFound)) => Ok(String::new()),
        Err(e) => trees::say(&path, Err(e)),
    }
}

pub fn bookmarks() -> Bookmarks {
    Bookmarks::read(&read(BOOKMARKS))
}

/// Other windows may have changed them, so they are read again first.
pub fn change_bookmarks(change: impl FnOnce(&mut Bookmarks) -> bool) -> Outcome {
    let mut all = Bookmarks::read(&read_to_change(BOOKMARKS)?);
    if !change(&mut all) {
        return Err("There are too many bookmarks".into());
    }
    trees::save(&own_file(BOOKMARKS), all.write().as_bytes())
}

pub fn passwords() -> Passwords {
    Passwords::read(&read(PASSWORDS))
}

pub fn change_passwords(change: impl FnOnce(&mut Passwords) -> bool) -> Outcome {
    let mut all = Passwords::read(&read_to_change(PASSWORDS)?);
    if !change(&mut all) {
        return Err("There are too many passwords".into());
    }
    trees::save(&own_file(PASSWORDS), all.write().as_bytes())
}

/// Without encryption, whoever has the disk could read them.
pub fn can_keep_passwords() -> bool {
    files::disk_state().is_ok_and(|s| s.encrypted)
}

pub fn visits() -> alloc::vec::Vec<Visited> {
    read_visits(&read(VISITS))
}

/// Without a disk nothing is kept.
pub fn add_visit(address: &str, title: &str) {
    let path = own_file(VISITS);
    let line = Visited { at: unix_time(), address: address.into(), title: title.into() }.write();
    let size = files::stat(&path).map(|s| s.size);
    if size.is_err() && files::create(&path).is_err() {
        return;
    }
    let size = size.unwrap_or(0);
    let _ = files::write(&path, size, line.as_bytes());
    if size > MAX_VISITS_SIZE {
        let all = visits();
        let text: String = all[all.len().saturating_sub(KEPT_VISITS)..].iter().map(Visited::write).collect();
        let _ = trees::save(&path, text.as_bytes());
    }
}

pub fn forget_visits() -> Outcome {
    trees::save(&own_file(VISITS), b"")
}

/// What a window that had the session is doing.
#[derive(Clone, Copy, PartialEq)]
pub enum Doing {
    Open,
    Asleep,
    Closed,
}

impl Doing {
    const ALL: [(Self, &'static str); 3] = [(Self::Open, "open"), (Self::Asleep, "asleep"), (Self::Closed, "closed")];
}

/// Whether this window keeps its tabs for the next time, and those of the last time. Only
/// one window does so. The last value: the Browser stopped working with them.
pub fn take_session() -> (bool, Option<(String, bool)>) {
    let text = read(SESSION);
    let (first, tabs) = text.split_once('\n').unwrap_or(("", ""));
    let mut parts = first.split(' ');
    let doing = parts.next().and_then(|d| Doing::ALL.iter().find(|a| a.1 == d)).map_or(Doing::Closed, |a| a.0);
    let mut number = || parts.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
    let (owner, start) = (number(), number());
    // Else the computer was started again since.
    let is_now = start.abs_diff(started()) <= 2;
    let runs = |pid: u64| processes().is_ok_and(|all| all.iter().any(|p| p.pid as u64 == pid && p.name.starts_with(b"browser")));
    if is_now && (doing == Doing::Asleep || doing == Doing::Open && owner != pid() && runs(owner)) {
        return (false, None);
    }
    (true, (!tabs.is_empty()).then(|| (tabs.into(), is_now && doing == Doing::Open)))
}

pub fn save_session(doing: Doing, tabs: &str) {
    let name = Doing::ALL[doing as usize].1;
    let _ = trees::save(&own_file(SESSION), format!("{name} {} {}\n{tabs}", pid(), started()).as_bytes());
}
