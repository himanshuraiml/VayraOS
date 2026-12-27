//! The first program: starts the filesystem server, then keeps a shell running.
#![no_std]
#![no_main]

use vayra_user::env::Command;
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    env::set_files(start_files());
    loop {
        match Command::new("sh", &[]).start() {
            Ok(pid) => drop(wait(pid)),
            Err(e) => eprintln!("init: cannot start the shell: {e:?}"),
        }
        sleep_ms(500); // Do not spin if it keeps failing.
    }
}

/// Runs the filesystem server and returns the endpoint it answers on.
fn start_files() -> Option<Cap> {
    let Some(disk) = env::disk() else {
        eprintln!("No disk for files: nothing you save will be kept.");
        return None;
    };
    let ready = endpoint().ok()?;
    let theirs = ready.restrict(Rights::WRITE).ok()?;
    let started = Command {
        disk: Some(disk),
        ready: Some(theirs),
        ..Command::new("fsd", &[])
    }
    .start();
    let listen = ready.restrict(Rights::READ).ok()?;
    // Only the server can answer now, so its end is noticed.
    for cap in [disk, theirs, ready] {
        let _ = cap.close();
    }
    if let Err(e) = started {
        eprintln!("init: cannot start the filesystem: {e:?}");
    }
    let files = listen.receive(&mut [0; 8]).ok().and_then(|r| r.cap);
    let _ = listen.close();
    files
}
