//! An app that misbehaves in the way its argument says, to test the window server.
#![no_std]
#![no_main]

extern crate alloc;

use vayra_user::windows::{encode, event, request};
use vayra_user::*;

entry!(main);

fn main(_: u64) -> u32 {
    let how = env::args().get(1).map_or("", |a| a.as_str());
    match run(how) {
        Ok(()) => 0,
        Err(e) => {
            println!("badapp: {e:?}");
            1
        }
    }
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
