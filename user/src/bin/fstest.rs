//! Test helper for `scripts/boot_test.py`: writes files until the power is cut, and
//! checks afterwards what is left.
#![no_std]
#![no_main]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use vayra_user::files::{self, FileError, FsError, Grant};
use vayra_user::*;

entry!(main);

const SLOTS: u64 = 12;

fn main(_: u64) -> u32 {
    let args = env::args();
    let number = |i: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(0);
    let result = match args.get(1).map(String::as_str) {
        Some("write") => write_until(number(2)),
        Some("verify") => verify(number(2)),
        Some("grants") => grants(),
        _ => {
            eprintln!("usage: fstest write ROUNDS | verify LAST_SYNCED_ROUND | grants");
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

/// Tries to get out of what a restricted capability allows.
fn grants() -> Result<bool, FileError> {
    const DENIED: Result<(), FileError> = Err(FileError::Fs(FsError::Denied));
    let full = env::files();
    let grant = |path: &str, write| Grant { path: path.into(), write };
    let use_grants = |g: &[Grant]| -> Result<(), FileError> {
        env::set_files(full);
        env::set_files(Some(files::grant(g)?));
        Ok(())
    };
    for path in ["/secret", "/read", "/mine/a"] {
        if let Some(folder) = path.strip_suffix("/a") {
            files::make_folder(folder)?;
        }
        files::create(path)?;
        files::write(path, 0, b"text")?;
    }

    use_grants(&[grant("/mine", true), grant("/read", false)])?;
    let mut ok = files::read_all("/mine/a")? == b"text" && files::read_all("/read")? == b"text";
    files::create("/mine/b")?;
    files::rename("/mine/b", "/mine/c")?;
    files::remove("/mine/c")?;
    ok &= files::usage().is_ok() && files::sync().is_ok();
    for path in ["/", "/secret", "/System/settings", "/mine/../secret", "//secret", "/mine2", ""] {
        ok &= files::stat(path).map(drop) == DENIED && files::list(path).map(drop) == DENIED;
        ok &= files::read(path, 0).map(drop) == DENIED && files::create(path) == DENIED;
        ok &= files::rename("/mine/a", path) == DENIED && files::rename(path, "/mine/x") == DENIED;
        ok &= files::make_folder(path) == DENIED && files::remove(path) == DENIED;
    }
    ok &= files::write("/read", 0, b"x") == DENIED && files::remove("/read") == DENIED;
    ok &= files::rename("/read", "/mine/x") == DENIED && files::rename("/mine/a", "/read") == DENIED;
    // Nor can it get more, or touch the password.
    ok &= files::grant(&[grant("/", true)]).map(drop) == DENIED && files::check().is_err();
    ok &= files::unlock("x") == DENIED && files::set_password("", "mine now") == DENIED;

    use_grants(&[grant("/", true), grant("/System", false)])?;
    ok &= files::read_all("/secret")? == b"text" && files::stat("/System/settings").is_ok();
    ok &= files::remove("/System/settings") == DENIED && files::set_password("", "x") == DENIED;
    ok &= files::rename("/System", "/old") == DENIED && files::rename("/secret", "/System/x") == DENIED;

    // What one app has can change, and all of them can be ended.
    env::set_files(full);
    let (app, label) = files::grant_for_app(&[grant("/mine", true)])?;
    let as_app = |path: &str| {
        env::set_files(Some(app));
        let result = files::stat(path).map(drop);
        let refused = files::change_grant(label, &[grant("/", true)]) == DENIED && files::end_app_grants() == DENIED;
        env::set_files(full);
        // It must not be able to change this itself.
        if refused { result } else { Err(FileError::NoFiles) }
    };
    ok &= [as_app("/mine/a"), as_app("/secret")] == [Ok(()), DENIED];
    files::change_grant(label, &[grant("/secret", false)])?;
    ok &= [as_app("/mine/a"), as_app("/secret")] == [DENIED, Ok(())];
    // Too many to be told: rather none than what it had before.
    let many: Vec<_> = (0..200).map(|i| grant(&format!("/mine/one of many files {i}"), false)).collect();
    ok &= files::grant_changed(label, &many) && as_app("/secret") == DENIED;
    files::change_grant(label, &[grant("/secret", false)])?;
    let chosen = files::grant(&[grant("/mine", false)])?;
    files::end_app_grants()?;
    ok &= as_app("/secret") == DENIED;
    env::set_files(Some(chosen));
    ok &= files::stat("/mine/a").map(drop) == DENIED;
    env::set_files(full);
    if let Some((app, label)) = net::for_app(true) {
        let all = env::network();
        let as_app = || {
            env::set_network(Some(app));
            let refused = !net::allow(label, true) && net::for_app(true).is_none() && !net::end_apps();
            let may = net::status().is_ok();
            env::set_network(all);
            (refused, may)
        };
        ok &= as_app() == (true, true);
        ok &= net::allow(label, false) && as_app() == (true, false);
        ok &= net::allow(label, true) && as_app() == (true, true);
        ok &= net::end_apps() && as_app() == (true, false);
    }

    use_grants(&[])?;
    ok &= files::stat("/mine/a").map(drop) == DENIED;
    let first = env::files();
    // Old capabilities may stop working, but never mean something else.
    env::set_files(full);
    for i in 0..300 {
        files::grant(&[grant(&format!("/secret{i}"), true), grant("/secret", true)])?.close()?;
    }
    env::set_files(first);
    ok &= files::stat("/secret").map(drop) == DENIED;
    env::set_files(full);
    Ok(ok && !files::disk_state()?.has_password)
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
