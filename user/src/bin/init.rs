//! The first program: starts the filesystem server, prepares a new disk, then keeps a
//! shell on the serial port and the desktop running.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;

use new_os_hal::legacy;
use vayra_user::env::Command;
use vayra_user::trees::{self, say, Outcome};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    env::set_files(start_files());
    env::set_network(start_network());
    // Not if it is locked: then it was in use before.
    let settings = files::stat("/System/settings");
    if settings.err() == Some(files::FileError::Fs(files::FsError::NotFound)) {
        if let Err(e) = prepare_disk() {
            eprintln!("init: cannot prepare the disk: {e}");
        }
    }
    match keep_running() {
        Ok(never) => never,
        Err(e) => {
            eprintln!("init: {e:?}");
            1
        }
    }
}

fn keep_running() -> Result<u32, SysError> {
    let ends = endpoint()?;
    watch_children(ends)?;
    let programs = ["sh", "wm"];
    let login = [String::from("login")];
    let mut pids = [None; 2];
    loop {
        for (name, pid) in programs.iter().zip(&mut pids) {
            let is_desktop = *name == "wm";
            if pid.is_some() || is_desktop && env::screen().is_none() {
                continue;
            }
            // The serial port is a way in like the desktop.
            let args: &[_] = if is_desktop { &[] } else { &login };
            let command = Command {
                screen: env::screen().filter(|_| is_desktop),
                ..Command::new(name, args)
            };
            match command.start() {
                Ok(p) => *pid = Some(p),
                Err(e) => eprintln!("init: cannot start {name}: {e:?}"),
            }
        }
        let mut buf = [0; MAX_MESSAGE];
        let r = ends.receive(&mut buf)?;
        if let Some((ended, _)) = ended_child(r.sender, &buf[..r.len]) {
            if let Some(pid) = pids.iter_mut().find(|p| **p == Some(ended)) {
                *pid = None;
                sleep_ms(500); // Do not spin if it keeps failing.
            }
        }
    }
}

/// Creates the usual folders and takes over what the first version of VayraOS saved on
/// its own disk, which stays as it is. The settings come last: they mark the end.
fn prepare_disk() -> Outcome {
    const NOTES: &str = "/Documents/Notes.txt";
    trees::make_folders("/Documents")?;
    let mut theme = 0;
    if let Ok(sector) = env::old_state().try_into() {
        let (old_theme, note) = legacy::decode(sector);
        theme = old_theme as usize;
        if !note.is_empty() && files::stat(NOTES).is_err() {
            say(NOTES, files::create(NOTES))?;
            say(NOTES, files::write(NOTES, 0, note))?;
            println!("Your note from the old desktop is now in {NOTES}.");
        }
    }
    settings::save_theme(if theme < gfx::theme::THEMES.len() { theme } else { 0 })
}

/// Runs the filesystem server and returns the endpoint it answers on.
fn start_files() -> Option<Cap> {
    let Some(disk) = env::disk() else {
        eprintln!("No disk for files: nothing you save will be kept.");
        return None;
    };
    let server = start_server(Command {
        disk: Some(disk),
        ..Command::new("fsd", &[])
    });
    let _ = disk.close();
    server
}

fn start_network() -> Option<Cap> {
    let device = env::network_device()?;
    let server = start_server(Command {
        network_device: Some(device),
        ..Command::new("netd", &[])
    });
    let _ = device.close();
    server
}

/// Starts a server and waits until it says where it takes requests.
fn start_server(command: Command) -> Option<Cap> {
    let ready = endpoint().ok()?;
    let theirs = ready.restrict(Rights::WRITE).ok()?;
    let started = Command {
        ready: Some(theirs),
        ..command
    }
    .start();
    let listen = ready.restrict(Rights::READ).ok()?;
    // Only the server can answer now, so its end is noticed.
    for cap in [theirs, ready] {
        let _ = cap.close();
    }
    if let Err(e) = started {
        eprintln!("init: cannot start a server: {e:?}");
    }
    let server = listen.receive(&mut [0; 8]).ok().and_then(|r| r.cap);
    let _ = listen.close();
    server
}
