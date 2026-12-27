//! `get`: downloads a file. It appears under its name only once it is complete.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use vayra_user::files::{self, full_path, join, Kind};
use vayra_user::http::{self, Url};
use vayra_user::trees::say;
use vayra_user::*;

entry!(main);

const USAGE: &str = "usage: get [-c CERTIFICATE] URL [FILE]   (FILE - shows the content)";

fn main(_: u64) -> u32 {
    match run() {
        Ok(()) => !env::finish_output() as u32,
        Err(e) => {
            eprintln!("get: {e}");
            1
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().iter().skip(1).peekable();
    let mut authority = None;
    if args.next_if(|a| *a == "-c").is_some() {
        let path = full_path(args.next().ok_or(USAGE)?);
        authority = Some(say(&path, files::read_all(&path))?);
    }
    let (Some(address), to, None) = (args.next(), args.next(), args.next()) else {
        return Err(USAGE.into());
    };
    let url = Url::parse(address).ok_or_else(|| format!("{address}: not a valid address"))?;
    let mut download = http::get(&url, authority.as_deref(), false)?;
    if !download.url.secure {
        eprintln!("Not encrypted: others could have read or changed this.");
    }
    if to.is_some_and(|t| t == "-") {
        while let Some(part) = download.next()? {
            env::output(&part);
        }
        return Ok(());
    }

    // Not from `download.url`: a server could choose that with a redirect.
    let name = url.file_name();
    let mut path = full_path(to.map_or(".", |t| t));
    if files::stat(&path).is_ok_and(|s| s.kind == Kind::Dir) {
        path = join(&path, &name);
        // Only a file that the user named may be replaced.
        if files::stat(&path).is_ok() {
            return Err(format!("{path}: already exists (give this name after the address to replace it)"));
        }
    }
    let partial = format!("{path}.part~");
    say(&partial, files::create(&partial))?;
    let mut size = 0;
    let mut save = || {
        while let Some(part) = download.next()? {
            say(&partial, files::write(&partial, size, &part))?;
            size += part.len() as u64;
        }
        say(&path, files::rename(&partial, &path))?;
        say(&path, files::sync())
    };
    save().inspect_err(|_| {
        let _ = files::remove(&partial);
    })?;
    println!("Saved {path} ({})", ui::size(size));
    Ok(())
}
