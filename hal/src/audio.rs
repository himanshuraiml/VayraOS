//! Low-power audio pipeline descriptor (`audiod`, `no_std`).
//!
//! Routes screen-off music playback through a DSP offload path so the main
//! CPU and display compositor can remain asleep in `WFI`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPath {
    CpuMixer,
    LowPowerDspOffload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSession {
    pub sample_rate_hz: u32,
    pub channels: u8,
    pub screen_on: bool,
    pub playing: bool,
}

impl AudioSession {
    /// Selects DSP offload whenever playing with screen off to maximize battery life.
    pub const fn active_path(self) -> Option<AudioPath> {
        if !self.playing {
            return None;
        }
        if !self.screen_on {
            Some(AudioPath::LowPowerDspOffload)
        } else {
            Some(AudioPath::CpuMixer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_off_playback_uses_dsp_offload() {
        let s = AudioSession {
            sample_rate_hz: 48_000,
            channels: 2,
            screen_on: false,
            playing: true,
        };
        assert_eq!(s.active_path(), Some(AudioPath::LowPowerDspOffload));
    }
}
