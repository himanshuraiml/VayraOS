//! `webvideo`: decodes the pictures of a film for another program (see `vayra_user::movie`). It
//! has no access to files, windows, sound or the network.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use vayra_user::movie::{order, report, Job, PICTURE_LEN};
use vayra_user::scripts::read_bytes;
use vayra_user::*;
use vayra_video::{Codec, Decoder, Picture};

entry!(main);

fn main(_: u64) -> u32 {
    let (Some(to), Some(from)) = (env::console(), env::inbox()) else { return 1 };
    let codec = match env::args().get(1).map(|a| &a[..]) {
        Some("av1") => Codec::Av1,
        Some("vp8") => Codec::Vp8,
        Some("vp9") => Codec::Vp9,
        _ => return 1,
    };
    let Some(mut decoder) = Decoder::new(codec) else { return 1 };
    let mut buf = [0; MAX_MESSAGE];
    let mut pixels = Vec::new();
    while let Ok(received) = from.receive(&mut buf) {
        let message = read_bytes(&buf[..received.len], received.cap);
        if let Some(cap) = received.cap {
            let _ = cap.close();
        }
        let Some((order::PACKET, content)) = message else { continue };
        if let Some((job, packet)) = Job::read(&content) {
            let _ = decoder.put(packet);
            // Damaged ones give nothing.
            while let Ok(Some(picture)) = decoder.next() {
                if !job.hidden && show(&picture, &job, &mut pixels, to).is_err() {
                    return 1;
                }
            }
        }
        if to.send(&[report::DONE]).is_err() {
            return 0;
        }
    }
    0
}

fn show(picture: &Picture, job: &Job, pixels: &mut Vec<u32>, to: Cap) -> Result<(), SysError> {
    pixels.clear();
    let (w, h) = picture.pixels(picture.shrink_for(job.size.0 as usize, job.size.1 as usize), pixels);
    let Ok(memory) = shared_memory(pixels.len() * 4) else { return Ok(()) };
    let (at, _) = memory.map_raw(true)?;
    // Just made, and as large as this.
    let shared = unsafe { core::slice::from_raw_parts_mut(at as *mut u32, pixels.len()) };
    shared.iter_mut().zip(&*pixels).for_each(|(to, p)| *to = *p | 0xFF00_0000);
    unsafe { unmap(at)? };
    let theirs = memory.restrict(Rights::READ)?;
    memory.close()?;
    let mut message = Vec::with_capacity(PICTURE_LEN);
    message.push(report::PICTURE);
    message.extend(job.generation.to_le_bytes());
    message.extend(job.time.to_le_bytes());
    message.extend([w, h].iter().flat_map(|n| (*n as u32).to_le_bytes()));
    let sent = to.send_with(&message, theirs);
    theirs.close()?;
    sent
}
