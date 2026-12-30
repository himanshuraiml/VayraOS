//! `sysupdate`: checks update status or installs a signed system update via `sysd`.
//! Only the serial shell passes the `sysd` capability to this program.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use new_os_hal::update::MAX_MANIFEST_LEN;
use vayra_user::files::{self, full_path, Kind};
use vayra_user::system::{self, Session, State, MAX_PART};
use vayra_user::*;

entry!(main);

const USAGE: &str = "usage: sysupdate [FILE.manifest FILE.image]";

fn main(_: u64) -> u32 {
    let args: Vec<&str> = env::args().iter().skip(1).map(String::as_str).collect();
    match run(&args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("sysupdate: {e}");
            1
        }
    }
}

fn run(args: &[&str]) -> Result<(), String> {
    match args {
        [] => show_status(),
        [manifest, image] => install(&full_path(manifest), &full_path(image)),
        _ => Err(USAGE.into()),
    }
}

fn show_status() -> Result<(), String> {
    let s = system::status()?;
    match (s.running, s.version) {
        (Some(n), Some(v)) => println!("Running: {n} ({v})"),
        (Some(n), None) => println!("Running: {n}"),
        _ => println!("Running: unknown"),
    }
    println!("Last update given up: {}", if s.given_up { "yes" } else { "no" });
    match s.state {
        State::Idle => println!("State: idle"),
        State::Receiving(p) => println!("State: receiving ({p}%)"),
        State::Ready => println!("State: ready to restart"),
        State::Failed(why) => println!("State: failed: {why}"),
    }
    Ok(())
}

fn install(manifest_path: &str, image_path: &str) -> Result<(), String> {
    let m_stat = files::stat(manifest_path).map_err(|e| format!("{manifest_path}: {e}"))?;
    if m_stat.kind != Kind::File {
        return Err(format!("{manifest_path}: not a file"));
    }
    if m_stat.size == 0 || m_stat.size > MAX_MANIFEST_LEN as u64 {
        return Err(format!("{manifest_path}: manifest size is invalid"));
    }
    let i_stat = files::stat(image_path).map_err(|e| format!("{image_path}: {e}"))?;
    if i_stat.kind != Kind::File {
        return Err(format!("{image_path}: not a file"));
    }
    let manifest = files::read_all(manifest_path).map_err(|e| format!("{manifest_path}: {e}"))?;

    let mut session = Session::open()?;
    session.begin(&manifest)?;

    // Stream the image in chunks so neither this program nor sysd holds it in memory.
    let mut chunk = Vec::with_capacity(MAX_PART);
    let mut read_at = 0u64;
    let mut sent = 0u64;
    loop {
        let part = match files::read(image_path, read_at) {
            Ok(p) => p,
            Err(e) => {
                let _ = session.cancel();
                return Err(format!("{image_path}: {e}"));
            }
        };
        if part.is_empty() {
            break;
        }
        read_at += part.len() as u64;
        let mut rest = part.as_slice();
        while !rest.is_empty() {
            let take = (MAX_PART - chunk.len()).min(rest.len());
            chunk.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if chunk.len() == MAX_PART {
                session.part(sent, &chunk)?;
                sent += chunk.len() as u64;
                chunk.clear();
            }
        }
    }
    if !chunk.is_empty() {
        session.part(sent, &chunk)?;
    }
    session.finish()?;
    println!("Update installed. Restart to use it.");
    Ok(())
}
