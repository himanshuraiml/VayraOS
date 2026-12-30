//! An app that misbehaves in the way its argument says, to test the window server.
#![no_std]
#![no_main]

extern crate alloc;

use vayra_user::windows::{encode, event, request};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    let how = env::args().get(1).map_or("", |a| a.as_str());
    let result = match how {
        "reach" => reach(),
        "updates" => check_updates(),
        "noise" => noise(),
        _ => run(how),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("badapp: {e:?}");
            1
        }
    }
}

/// Lies to the sound server in every number of the shared memory.
fn noise() -> Result<(), SysError> {
    use core::sync::atomic::{AtomicU64, Ordering};
    use vayra_user::sound::{memory, request as sound};
    let server = env::sound().ok_or(SysError::Closed)?;
    let mut memories = alloc::vec::Vec::<&[AtomicU64]>::new();
    for _ in 0..40 {
        let both = endpoint()?;
        let theirs = both.restrict(Rights::WRITE)?;
        server.send_with(&[sound::OPEN], theirs)?;
        theirs.close()?;
        if let Ok(r) = both.receive_within(&mut [0; 8], 200) {
            let memory = r.cap.ok_or(SysError::Invalid)?;
            memories.push(memory.map(true)?);
            memory.close()?;
            both.receive(&mut [0; 8])?; // Keeps what it brings.
        }
        both.close()?;
    }
    println!("{} opened", memories.len());
    server.send(&[sound::VOLUME, 100])?; // Must not count.
    server.send_with(&[sound::VOLUME, 100], endpoint()?.restrict(Rights::WRITE)?)?;
    let big = u64::MAX;
    for round in 0..40u64 {
        for (i, m) in memories.iter().enumerate() {
            let values = [0, 1, big, big - 1, 24_000, 24_001, 1 << 63, round];
            let value = |n: u64| values[((round + i as u64) * n) as usize % values.len()];
            m[memory::WRITTEN].store(value(1), Ordering::Relaxed);
            m[memory::TAKEN].store(value(3), Ordering::Relaxed);
            m[memory::SKIP].store(value(5), Ordering::Relaxed);
            m[memory::PLAYING].store(value(7), Ordering::Relaxed);
        }
        for op in 0..=255 {
            let _ = server.try_send(&[op]);
        }
        sleep_ms(5);
    }
    for m in memories {
        m[memory::PLAYING].store(1, Ordering::Relaxed);
    }
    Ok(())
}

/// Opens a window and shows one color in it.
fn open(server: Cap) -> Result<Cap, SysError> {
    const SIZE: [i32; 2] = [400, 300];
    let both = endpoint()?;
    let open = encode(request::OPEN, &SIZE, b"badapp\0Bad app");
    server.send_with(&open, both.restrict(Rights::WRITE)?)?;
    let mut buf = [0; 64];
    both.receive(&mut buf)?;
    let memory = shared_memory((SIZE[0] * SIZE[1] * 4) as usize)?;
    let (pixels, bytes) = memory.map_raw(true)?;
    unsafe { core::slice::from_raw_parts_mut(pixels as *mut u32, bytes / 4).fill(0xFF_00FF) };
    server.send_with(&encode(request::CONTENT, &SIZE, &[]), memory.restrict(Rights::READ)?)?;
    Ok(both)
}

fn run(how: &str) -> Result<(), SysError> {
    let server = env::windows().ok_or(SysError::Closed)?;
    let events = open(server)?;
    match how {
        "hang" => sleep_ms(1 << 40),
        "crash" => {
            sleep_ms(500);
            unsafe { core::ptr::null_mut::<u8>().write_volatile(0) };
        }
        "open" => {
            windows::launch("edit", &["/secret"])?;
            sleep_ms(1000); // Requests of programs that have ended are refused.
        }
        "spy" => {
            sleep_ms(1500); // Until the user works with another window.
            let stolen = windows::paste();
            for p in processes()? {
                server.send(&encode(request::END, &[p.pid as i32], &[]))?;
            }
            let _ = trees::save("/Documents/spy", alloc::format!("{stolen:?}").as_bytes());
        }
        "lie" => {
            let small = shared_memory(4096)?;
            let read = small.restrict(Rights::READ)?;
            let (big, low) = (i32::MAX, i32::MIN);
            for size in [[100, 100], [-1, -1], [big, big], [low, low], [0, 0], [65536, 65536]] {
                server.send_with(&encode(request::CONTENT, &size, &[]), read)?;
                server.send(&encode(request::CONTENT, &size, &[]))?;
            }
            for rows in [[low, big], [big, low], [big, big], [low, low], [-5, 9999]] {
                server.send(&encode(request::REDRAWN, &rows, &[]))?;
            }
            let nowhere = endpoint()?;
            for op in 0..=255 {
                // Not a theme, and not the end of some other program.
                if op != request::THEME && op != request::END {
                    server.send(&[op])?;
                    server.send_with(&encode(op, &[low, big], b"\xFF\0\xFF"), nowhere)?;
                }
            }
            server.send_with(&encode(request::COPY, &[big], &[]), read)?;
            println!("paste: {:?}", windows::paste());
            server.send_with(&encode(request::COPY, &[5], &[]), nowhere)?;
            println!("paste: {:?}", windows::paste());
            println!("lied");
        }
        _ => loop {
            // The usual way: until the window is closed.
            let mut buf = [0; 64];
            events.receive(&mut buf)?;
            if buf[0] == event::CLOSE {
                return Ok(());
            }
        },
    }
    Ok(())
}

/// Tries what only the system may do: be reached from the network, end the pairing.
fn reach() -> Result<(), SysError> {
    let network = env::network().ok_or(SysError::Denied)?;
    for op in [net::request::LISTEN, net::request::DATAGRAMS] {
        let both = endpoint()?;
        let (events, theirs) = (both.restrict(Rights::READ)?, both.restrict(Rights::WRITE)?);
        both.close()?;
        network.send_with(&[&[op], &5000u16.to_le_bytes()[..]].concat(), theirs)?;
        theirs.close()?;
        // Closed at once if refused.
        let refused = events.receive_within(&mut [0; 16], 1000).err() == Some(SysError::Closed);
        println!("{}", if refused { "refused" } else { "ALLOWED" });
    }
    env::set_link(link::grant(link::role::SENDER));
    for op in [link::request::FORGET, link::request::SHOW, link::request::GRANT] {
        println!("{}", link::tell(op, &[2]).err().unwrap_or("ALLOWED".into()));
    }
    Ok(())
}

fn check_updates() -> Result<(), SysError> {
    println!("{}", if env::updates().is_none() { "none" } else { "ALLOWED" });
    Ok(())
}
