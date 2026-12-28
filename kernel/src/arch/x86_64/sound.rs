//! Sound on a PC. There is no driver yet, so `Devices::has_sound` is `false`, and programs
//! never get this far.

use new_os_abi::syscall::SOUND_PART;

pub fn play(_sound: &[u8; SOUND_PART]) -> bool {
    false
}

pub fn stop() -> bool {
    true
}
