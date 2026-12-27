//! The first program: starts the filesystem server, prepares a new disk, then keeps a
//! shell on the serial port and the desktop running.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;

use new_os_hal::access::PRIVATE;
use new_os_hal::legacy;
use vayra_user::env::Command;
use vayra_user::trees::{self, say, Outcome};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    // Each server gets only what it is given here, not what other programs may use.
    env::set_files(start_files());
    let network = start_network();
    env::set_network(network.map(|(outgoing, _)| outgoing));
    let sound = start_sound();
    env::set_sound(sound.map(|(player, _)| player));
    // Not if it is locked: then it was in use before.
    let settings = files::stat("/System/settings");
    if settings.err() == Some(files::FileError::Fs(files::FsError::NotFound)) {
        if let Err(e) = prepare_disk() {
            eprintln!("init: cannot prepare the disk: {e}");
        }
    }
    env::set_link(start_link(network.map(|(_, all)| all)));
    match keep_running(sound.map(|(_, all)| all)) {
        Ok(never) => never,
        Err(e) => {
            eprintln!("init: {e:?}");
            1
        }
    }
}

/// `sound`: what the desktop gets, to set the volume.
fn keep_running(sound: Option<Cap>) -> Result<u32, SysError> {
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
                sound: if is_desktop { sound } else { env::sound() },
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
    let [server] = start_server(Command {
        disk: Some(disk),
        files: None,
        network: None,
        ..Command::new("fsd", &[])
    });
    let _ = disk.close();
    server
}

/// Returns the endpoint for ordinary programs, and the one that also allows to be reached.
fn start_network() -> Option<(Cap, Cap)> {
    let device = env::network_device()?;
    let [outgoing, all] = start_server(Command {
        network_device: Some(device),
        files: None,
        network: None,
        ..Command::new("netd", &[])
    });
    let _ = device.close();
    outgoing.zip(all)
}

/// Returns the endpoint for ordinary programs, and the one that also sets the volume.
fn start_sound() -> Option<(Cap, Cap)> {
    let device = env::sound_device()?;
    let [player, all] = start_server(Command {
        sound_device: Some(device),
        files: None,
        network: None,
        ..Command::new("soundd", &[])
    });
    let _ = device.close();
    player.zip(all)
}

fn start_link(network: Option<Cap>) -> Option<Cap> {
    let grant = |path: &str| files::Grant { path: path.into(), write: true };
    let files = files::lasting_grant(&[grant(PRIVATE), grant("/Documents")]).ok();
    let [server] = start_server(Command {
        files,
        network,
        ..Command::new("linkd", &[])
    });
    for cap in [files, network].into_iter().flatten() {
        let _ = cap.close();
    }
    server
}

/// Starts a server and waits until it says where it takes requests: `N` endpoints.
fn start_server<const N: usize>(command: Command) -> [Option<Cap>; N] {
    try_start(command).unwrap_or([None; N])
}

fn try_start<const N: usize>(command: Command) -> Result<[Option<Cap>; N], SysError> {
    let ready = endpoint()?;
    let theirs = ready.restrict(Rights::WRITE)?;
    let started = Command {
        ready: Some(theirs),
        ..command
    }
    .start();
    let listen = ready.restrict(Rights::READ)?;
    // Only the server can answer now, so its end is noticed.
    for cap in [theirs, ready] {
        let _ = cap.close();
    }
    if let Err(e) = started {
        eprintln!("init: cannot start a server: {e:?}");
    }
    let servers = [(); N].map(|_| listen.receive(&mut [0; 8]).ok().and_then(|r| r.cap));
    let _ = listen.close();
    Ok(servers)
}
