//! Atomic A/B OTA update state machine with automatic rollback (`no_std`).
//!
//! If a newly installed OS image fails health checks during its trial boots,
//! the bootloader rolls back automatically to the previous healthy slot.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootSlot {
    A,
    B,
}

impl BootSlot {
    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbBootState {
    pub active: BootSlot,
    pub last_good: BootSlot,
    pub remaining_tries: u8,
}

impl AbBootState {
    pub const fn initial() -> Self {
        Self {
            active: BootSlot::A,
            last_good: BootSlot::A,
            remaining_tries: 3,
        }
    }

    /// Stages a verified update on the inactive slot and schedules a trial boot.
    pub fn stage_update(&mut self) {
        self.active = self.last_good.other();
        self.remaining_tries = 3;
    }

    /// Records a boot attempt; rolls back automatically to `last_good` once tries exhaust.
    pub fn on_boot_attempt(&mut self) -> BootSlot {
        if self.active != self.last_good {
            if self.remaining_tries == 0 {
                self.active = self.last_good;
            } else {
                self.remaining_tries -= 1;
            }
        }
        self.active
    }

    /// Marks the currently running slot healthy after passing boot self-checks.
    pub fn mark_healthy(&mut self) {
        self.last_good = self.active;
        self.remaining_tries = 3;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolls_back_to_slot_a_when_slot_b_fails_health_checks() {
        let mut ota = AbBootState::initial();
        ota.stage_update();
        assert_eq!(ota.active, BootSlot::B);

        // Simulate 3 failed boots of Slot B without calling mark_healthy().
        assert_eq!(ota.on_boot_attempt(), BootSlot::B);
        assert_eq!(ota.on_boot_attempt(), BootSlot::B);
        assert_eq!(ota.on_boot_attempt(), BootSlot::B);
        // 4th boot automatically rolls back to healthy Slot A.
        assert_eq!(ota.on_boot_attempt(), BootSlot::A);
    }
}
