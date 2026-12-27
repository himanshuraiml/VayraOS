//! `play FILE...`: plays sound files, one after the other.
#![no_std]
#![no_main]

use vayra_user::files::full_path;
use vayra_user::sound::Player;
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    let files = env::args().get(1..).unwrap_or(&[]);
    if files.is_empty() {
        eprintln!("usage: play FILE... (MP3 or WAV)");
        return 1;
    }
    let mut failed = 0;
    for file in files {
        if let Err(e) = play(&full_path(file)) {
            eprintln!("play: {e}");
            failed = 1;
        }
    }
    failed
}

fn play(path: &str) -> Result<(), alloc::string::String> {
    let mut player = Player::open(path)?;
    player.play(true)?;
    while player.fill()? {
        sleep_ms(100);
    }
    Ok(())
}
