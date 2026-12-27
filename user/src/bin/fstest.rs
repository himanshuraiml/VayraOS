//! Test helper for `scripts/boot_test.py`: writes files until the power is cut, and
//! checks afterwards what is left.
#![no_std]
#![no_main]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::files::{self, FileError};
use vayra_user::*;

entry!(main);

const SLOTS: u64 = 12;

fn main(_: u64) -> u32 {
    let args = env::args();
    let number = |i: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(0);
    let result = match args.get(1).map(String::as_str) {
        Some("write") => write_until(number(2)),
        Some("verify") => verify(number(2)),
        _ => {
            eprintln!("usage: fstest write ROUNDS | verify LAST_SYNCED_ROUND");
            return 2;
        }
    };
    match result {
        Ok(true) => println!("fstest: OK"),
        Ok(false) => println!("fstest: WRONG"),
        Err(e) => println!("fstest: FAILED: {e}"),
    }
    (result != Ok(true)) as u32
}

/// The round number, then bytes that depend on it. The length also depends on it.
fn content(round: u64) -> Vec<u8> {
    let len = 8 + (round * 7919) % 30_000;
    let mut data = Vec::from(round.to_le_bytes());
    data.extend((8..len).map(|i| (i * 31 + round * 17) as u8));
    data
}

fn path(slot: u64) -> String {
    format!("/fstest/{slot}")
}

/// Replaces files one after the other, each by writing a new one and renaming it.
fn write_until(rounds: u64) -> Result<bool, FileError> {
    if files::stat("/fstest").is_err() {
        files::make_folder("/fstest")?;
    }
    for round in 1..=rounds {
        let new = "/fstest/new";
        files::create(new)?;
        files::write(new, 0, &content(round))?;
        files::rename(new, &path(round % SLOTS))?;
        if round % 3 == 0 {
            files::sync()?;
            println!("synced {round}");
        }
    }
    Ok(true)
}

/// Every file must be complete, and at least as new as the last sync reported.
fn verify(synced: u64) -> Result<bool, FileError> {
    let mut ok = true;
    for slot in 0..SLOTS {
        let data = match files::read_all(&path(slot)) {
            Ok(data) => data,
            Err(FileError::Fs(files::FsError::NotFound)) => Vec::new(),
            Err(e) => return Err(e),
        };
        let round = data.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().expect("8")));
        let expected = (1..=synced).rev().find(|r| r % SLOTS == slot).unwrap_or(0);
        let whole = data.is_empty() || (data == content(round) && round % SLOTS == slot);
        if round < expected || !whole {
            println!("slot {slot}: round {round}, expected {expected}, whole: {whole}");
            ok = false;
        }
    }
    files::check()?;
    Ok(ok)
}
