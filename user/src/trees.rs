//! Copying and deleting files and whole folders. Errors are ready to be shown.

use alloc::format;
use alloc::string::String;

use crate::files::{self, file_name, join, FileError, FsError, Kind};

pub type Outcome = Result<(), String>;

pub fn say<T>(path: &str, result: Result<T, FileError>) -> Result<T, String> {
    result.map_err(|e| format!("{path}: {e}"))
}

/// Copies a file, or a folder with everything in it. An existing file is replaced.
pub fn copy(from: &str, to: &str) -> Outcome {
    if to == from || to.starts_with(&join(from, "")) {
        return Err(format!("{from}: cannot copy into itself"));
    }
    if say(from, files::stat(from))?.kind == Kind::Dir {
        make_folders(to)?;
        for e in say(from, files::list(from))? {
            copy(&join(from, &e.name), &join(to, &e.name))?;
        }
        return Ok(());
    }
    say(to, files::create(to))?;
    let mut at = 0;
    loop {
        let part = say(from, files::read(from, at))?;
        if part.is_empty() {
            return Ok(());
        }
        say(to, files::write(to, at, &part))?;
        at += part.len() as u64;
    }
}

pub fn remove(path: &str) -> Outcome {
    if say(path, files::stat(path))?.kind == Kind::Dir {
        for e in say(path, files::list(path))? {
            remove(&join(path, &e.name))?;
        }
        if path == "/" {
            return Ok(());
        }
    }
    say(path, files::remove(path))
}

/// Creates a folder and those above it, as far as they are missing.
pub fn make_folders(path: &str) -> Outcome {
    let ends = path.match_indices('/').map(|(i, _)| i).skip(1).chain([path.len()]);
    for end in ends {
        let part = &path[..end];
        match files::make_folder(part) {
            Err(FileError::Fs(FsError::Exists)) => match files::stat(part) {
                Ok(s) if s.kind == Kind::Dir => {}
                _ => return Err(format!("{part}: is a file")),
            },
            result => say(part, result)?,
        }
    }
    Ok(())
}

/// The name [`save`] uses until the file is complete.
pub fn saving_name(path: &str) -> String {
    format!("{path}.saving~")
}

/// Replaces a file so that a power cut leaves either the old or the new content.
pub fn save(path: &str, content: &[u8]) -> Outcome {
    let new = saving_name(path);
    let written = files::create(&new)
        .and_then(|_| files::write(&new, 0, content))
        .and_then(|_| files::rename(&new, path))
        .and_then(|_| files::sync());
    if written.is_err() {
        let _ = files::remove(&new);
    }
    say(path, written)
}

/// A name for a new folder in `folder`: `a`, then `a 2`, `a 3`.
pub fn free_folder(folder: &str, name: &str) -> String {
    let names = (1..).map(|n| join(folder, &if n == 1 { name.into() } else { format!("{name} {n}") }));
    names.into_iter().find(|p| files::stat(p).is_err()).expect("endless")
}

/// The place for a copy of `from` in `folder`: `a.txt`, then `a copy.txt`, `a copy 2.txt`.
pub fn free_name(from: &str, folder: &str) -> String {
    let name = file_name(from);
    let (stem, ending) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    (0..)
        .map(|n| match n {
            0 => join(folder, name),
            1 => join(folder, &format!("{stem} copy{ending}")),
            n => join(folder, &format!("{stem} copy {n}{ending}")),
        })
        .find(|p| files::stat(p).is_err())
        .expect("endless")
}
