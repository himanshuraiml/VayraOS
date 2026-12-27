//! ARM PSCI (Power State Coordination Interface) constants & DVFS selector (`no_std`).
//!
//! Provides standard SMC64/HVC64 function IDs for real ARM64 silicon power
//! transitions (`CPU_SUSPEND`, `SYSTEM_OFF`, `SYSTEM_RESET`, `CPU_ON`) and
//! thermal-aware DVFS operating point selection.

use new_os_abi::PowerProfile;

pub const PSCI_CPU_SUSPEND_64: u64 = 0xC400_0001;
pub const PSCI_CPU_ON_64: u64 = 0xC400_0003;
pub const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
pub const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvfsLevel {
    UltraLow,
    Balanced,
    Turbo,
}

/// Selects safe DVFS operating point from `PowerProfile` and thermal percentage (0–100).
pub const fn select_dvfs(profile: PowerProfile, thermal_percent: u8) -> DvfsLevel {
    if thermal_percent >= 80 || matches!(profile, PowerProfile::BatterySaver) {
        DvfsLevel::UltraLow
    } else if matches!(profile, PowerProfile::Performance) && thermal_percent < 68 {
        DvfsLevel::Turbo
    } else {
        DvfsLevel::Balanced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_limit_forces_ultra_low_dvfs_even_on_performance_profile() {
        assert_eq!(select_dvfs(PowerProfile::Performance, 40), DvfsLevel::Turbo);
        assert_eq!(
            select_dvfs(PowerProfile::Performance, 85),
            DvfsLevel::UltraLow
        );
        assert_eq!(
            select_dvfs(PowerProfile::BatterySaver, 30),
            DvfsLevel::UltraLow
        );
    }
}
