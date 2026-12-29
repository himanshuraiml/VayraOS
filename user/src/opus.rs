//! Opus sound, decoded by the program `decoder` with large code from elsewhere. It can do
//! nothing else.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use vayra_media::{Opus, Pair};

use crate::movie::Decoder;
use crate::scripts::{read_bytes, send_bytes};
use crate::MAX_MESSAGE;

/// To the program.
pub mod order {
    /// A packet. The answer is what is in it: two numbers of 16 bits for each pair.
    pub const PACKET: u8 = 1;
    /// The next packet does not follow on the last one.
    pub const RESTART: u8 = 2;
}

/// A packet has no more pairs than this.
const MAX_PAIRS: usize = 5760;
/// It takes far less than a millisecond.
const PATIENCE_MS: u64 = 5000;
const STOPPED: &str = "the decoder has stopped";

struct Remote(Decoder);

/// `head`: what the file says about its sound.
pub fn start(head: &[u8]) -> Result<Box<dyn Opus>, String> {
    let head: String = head.iter().take(100).map(|b| alloc::format!("{b:02x}")).collect();
    let decoder = Decoder::start("opus", Some(head), None).map_err(|e| alloc::format!("cannot start the decoder: {e:?}"))?;
    Ok(Box::new(Remote(decoder)))
}

impl Opus for Remote {
    fn read(&mut self, packet: &[u8], out: &mut Vec<Pair>) -> Result<(), String> {
        send_bytes(self.0.orders, order::PACKET, packet, true).map_err(|_| STOPPED)?;
        let mut buf = [0; MAX_MESSAGE];
        let received = self.0.reports.receive_within(&mut buf, PATIENCE_MS).map_err(|_| STOPPED)?;
        let sound = read_bytes(&buf[..received.len], received.cap);
        if let Some(cap) = received.cap {
            let _ = cap.close();
        }
        let (_, sound) = sound.filter(|s| s.1.len() <= MAX_PAIRS * 4).ok_or(STOPPED)?;
        out.extend(sound.chunks_exact(4).map(|p| [i16::from_le_bytes([p[0], p[1]]), i16::from_le_bytes([p[2], p[3]])]));
        Ok(())
    }

    fn restart(&mut self) -> Result<(), String> {
        send_bytes(self.0.orders, order::RESTART, &[], true).map_err(|_| STOPPED.into())
    }
}
