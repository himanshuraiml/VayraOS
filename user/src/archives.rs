//! Archives (`zip`, `7z`, `rar`, `tar`, `tar.gz`) on the disk: looking into them, unpacking and
//! making them. The formats themselves are in `vayra_archive`, and `rar` in a program of its own.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use vayra_archive::{self as archive, Output, Sink, Source, Writer};
pub use vayra_archive::{is_about_password, stem, Entry, Format, NEEDS_PASSWORD};

use crate::files::{self, file_name, join, FileError, FsError, Kind};
use crate::trees::{self, say, Outcome};
use crate::{unix_time, unrar};

/// How far something is that runs in another thread.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    /// 0 while it is not known.
    pub total: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    fn check(&self) -> Outcome {
        match self.cancel.load(Ordering::Relaxed) {
            true => Err("Cancelled".into()),
            false => Ok(()),
        }
    }

    /// From 0 to 100.
    pub fn percent(&self) -> u64 {
        let total = self.total.load(Ordering::Relaxed).max(1);
        (self.done.load(Ordering::Relaxed) * 100 / total).min(100)
    }
}

struct Disk<'a> {
    /// The files that it is in, one after the other, with their sizes.
    parts: Vec<(String, u64)>,
    progress: &'a Progress,
}

impl Disk<'_> {
    fn add(&mut self, path: String) -> Outcome {
        let stat = say(&path, files::stat(&path))?;
        if stat.kind == Kind::Dir {
            return Err(format!("{path}: is a folder"));
        }
        self.parts.push((path, stat.size));
        Ok(())
    }

    /// Adds the other files of a `rar` archive.
    fn add_parts(&mut self) -> Outcome {
        let first = self.parts[0].0.clone();
        while let Some(next) = archive::next_part(&first, self.parts.len()).filter(|n| files::stat(n).is_ok()) {
            self.add(next)?;
        }
        Ok(())
    }
}

impl Source for Disk<'_> {
    fn size(&self) -> u64 {
        self.parts.iter().fold(0, |sum, p| sum.saturating_add(p.1))
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        self.progress.check()?;
        let mut within = at;
        for (path, size) in &self.parts {
            if within >= *size {
                within -= size;
                continue;
            }
            let mut part = say(path, files::read(path, within))?;
            // It may have grown meanwhile.
            part.truncate((size - within).min(part.len() as u64) as usize);
            self.progress.done.fetch_max(at.saturating_add(part.len() as u64), Ordering::Relaxed);
            return Ok(part);
        }
        Ok(Vec::new())
    }
}

fn read(path: &str, password: &str, sink: &mut dyn Sink, progress: &Progress) -> Outcome {
    let format = Format::of(path).ok_or_else(|| format!("{path}: only zip, 7z, rar, tar and tar.gz are supported"))?;
    let mut disk = Disk { parts: Vec::new(), progress };
    if format == Format::Rar {
        // Any of the parts can be opened.
        disk.add(archive::first_part(path))?;
        disk.add_parts()?;
    } else {
        disk.add(path.into())?;
    }
    progress.total.store(disk.size(), Ordering::Relaxed);
    let result = match format {
        Format::Rar => unrar::read(&mut disk, sink, &|| progress.check()),
        _ => archive::read(format, &mut disk, password, sink),
    };
    result.map_err(|e| if e.starts_with('/') || e == "Cancelled" { e } else { format!("{path}: {e}") })
}

/// Names of what is inside. `password`: empty if none is known.
pub fn list(path: &str, password: &str, progress: &Progress) -> Result<Vec<Entry>, String> {
    struct Names(Vec<Entry>);
    impl Sink for Names {
        fn begin(&mut self, entry: &Entry) -> Result<bool, String> {
            const MOST: usize = 100_000;
            if self.0.len() == MOST {
                return Err("there are too many files in it".into());
            }
            self.0.push(entry.clone());
            Ok(false)
        }
        fn data(&mut self, _: &[u8]) -> Outcome {
            Ok(())
        }
        fn end(&mut self) -> Outcome {
            Ok(())
        }
    }
    let mut names = Names(Vec::new());
    read(path, password, &mut names, progress)?;
    Ok(names.0)
}

/// Whether `name` is one of `wanted` or in one of them. All are if there are none.
pub fn is_wanted(name: &str, wanted: &[String]) -> bool {
    let inside = |w: &String| name.strip_prefix(w.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/'));
    wanted.is_empty() || wanted.iter().any(inside)
}

struct Unpack<'a> {
    folder: &'a str,
    wanted: &'a [String],
    replace: bool,
    /// The file that is being written, and how much of it.
    open: Option<(String, u64)>,
    count: usize,
}

impl Sink for Unpack<'_> {
    fn begin(&mut self, entry: &Entry) -> Result<bool, String> {
        if !is_wanted(&entry.name, self.wanted) {
            return Ok(false);
        }
        let path = join(self.folder, &entry.name);
        if entry.is_folder {
            trees::make_folders(&path)?;
            return Ok(true);
        }
        if let Some(slash) = path.rfind('/').filter(|s| *s > 0) {
            trees::make_folders(&path[..slash])?;
        }
        match files::stat(&path) {
            Err(FileError::Fs(FsError::NotFound)) => {}
            Ok(s) if s.kind == Kind::File && self.replace => {}
            Ok(_) => return Err(format!("{path}: already exists")),
            Err(e) => return Err(format!("{path}: {e}")),
        }
        // What is there stays until the new one is complete.
        let new = trees::saving_name(&path);
        say(&path, files::create(&new))?;
        self.open = Some((path, 0));
        Ok(true)
    }

    fn data(&mut self, part: &[u8]) -> Outcome {
        let Some((path, at)) = &mut self.open else { return Ok(()) };
        say(path, files::write(&trees::saving_name(path), *at, part))?;
        *at += part.len() as u64;
        Ok(())
    }

    fn end(&mut self) -> Outcome {
        if let Some((path, _)) = &self.open {
            say(path, files::rename(&trees::saving_name(path), path))?;
            self.count += 1;
        }
        self.open = None;
        Ok(())
    }
}

/// Unpacks into a folder, which is made if needed. `wanted`: names inside, or nothing for
/// everything. Returns the number of files.
pub fn extract(
    path: &str,
    password: &str,
    folder: &str,
    wanted: &[String],
    replace: bool,
    progress: &Progress,
) -> Result<usize, String> {
    let is_new = files::stat(folder).is_err();
    trees::make_folders(folder)?;
    let mut to = Unpack { folder, wanted, replace, open: None, count: 0 };
    let result = read(path, password, &mut to, progress);
    // Half a file looks like a whole one.
    if let Some((unfinished, _)) = &to.open {
        let _ = files::remove(&trees::saving_name(unfinished));
    }
    // With only empty folders in it, it is of no use: the next try makes it again.
    if is_new && to.count == 0 && result.is_err() {
        let _ = trees::remove(folder);
    }
    result.and_then(|_| say(folder, files::sync()))?;
    Ok(to.count)
}

struct NewFile {
    path: String,
    at: u64,
    /// Written together: small pieces take as long as large ones.
    waiting: Vec<u8>,
}

impl NewFile {
    fn flush(&mut self) -> Outcome {
        say(&self.path, files::write(&self.path, self.at, &self.waiting))?;
        self.at += self.waiting.len() as u64;
        self.waiting.clear();
        Ok(())
    }
}

impl Output for NewFile {
    fn write(&mut self, part: &[u8]) -> Outcome {
        self.waiting.extend_from_slice(part);
        if self.waiting.len() < 64 * 1024 { Ok(()) } else { self.flush() }
    }
}

/// Packs files and folders. An existing archive is replaced once the new one is complete.
/// This needs the stack of a thread.
pub fn create(path: &str, from: &[String], progress: &Progress) -> Outcome {
    let format = Format::of(path).ok_or_else(|| format!("{path}: the name must end with .zip, .tar or .tar.gz"))?;
    if from.is_empty() {
        return Err("nothing to pack".into());
    }
    let mut total = 0;
    for f in from {
        total += size_of(f)?;
    }
    progress.total.store(total, Ordering::Relaxed);
    let new = trees::saving_name(path);
    say(path, files::create(&new))?;
    let mut out = NewFile { path: new.clone(), at: 0, waiting: Vec::new() };
    let mut pack = || {
        let mut writer = Writer::new(format, &mut out, unix_time())?;
        for f in from {
            add(&mut writer, f, file_name(f), &[path, &new], progress)?;
        }
        writer.finish()?;
        out.flush()
    };
    let result = pack().and_then(|_| say(path, files::rename(&new, path).and_then(|_| files::sync())));
    if result.is_err() {
        let _ = files::remove(&new);
    }
    result
}

fn size_of(path: &str) -> Result<u64, String> {
    let stat = say(path, files::stat(path))?;
    if stat.kind == Kind::File {
        return Ok(stat.size);
    }
    let mut size = 0;
    for e in say(path, files::list(path))? {
        size += size_of(&join(path, &e.name))?;
    }
    Ok(size)
}

/// `without`: the archive itself may be in one of the folders.
fn add(writer: &mut Writer, path: &str, name: &str, without: &[&str], progress: &Progress) -> Outcome {
    if without.contains(&path) {
        return Ok(());
    }
    let stat = say(path, files::stat(path))?;
    let is_folder = stat.kind == Kind::Dir;
    let entry = Entry { name: name.into(), size: if is_folder { 0 } else { stat.size }, is_folder };
    if !name.is_empty() {
        writer.begin(&entry, unix_time())?;
    }
    if is_folder {
        for e in say(path, files::list(path))? {
            let inner = if name.is_empty() { e.name.clone() } else { format!("{name}/{}", e.name) };
            add(writer, &join(path, &e.name), &inner, without, progress)?;
        }
        return Ok(());
    }
    let mut at = 0;
    while at < stat.size {
        progress.check()?;
        let mut part = say(path, files::read(path, at))?;
        // Exactly what was announced, even if somebody changes the file now.
        part.truncate((stat.size - at) as usize);
        if part.is_empty() {
            return Err(format!("{path}: was changed meanwhile"));
        }
        writer.data(&part)?;
        at += part.len() as u64;
        progress.done.fetch_add(part.len() as u64, Ordering::Relaxed);
    }
    writer.end()
}
