//! ARM64 Generic Timer (`CNTVCT_EL0` / `CNTV_CVAL_EL0`) tickless driver.
//!
//! Implements `new_os_hal::TicklessTimer` so the kernel only wakes the CPU
//! when a scheduled deadline actually arrives, keeping idle cores in deep `WFI`.

use new_os_hal::TicklessTimer;

pub struct ArmGenericTimer {
    freq_hz: u64,
}

impl ArmGenericTimer {
    /// Reads the hardware timer frequency (`CNTFRQ_EL0`) and initializes the driver.
    pub fn init() -> Self {
        let freq_hz: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq_hz, options(nomem, nostack));
        }
        Self {
            freq_hz: freq_hz.max(1),
        }
    }

    pub fn freq_hz(&self) -> u64 {
        self.freq_hz
    }

    #[inline]
    pub fn counter(&self) -> u64 {
        let cnt: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntvct_el0", out(reg) cnt, options(nomem, nostack));
        }
        cnt
    }
}

/// Masks and disables the timer so no further interrupt fires until it is re-armed.
pub fn disarm() {
    unsafe {
        core::arch::asm!(
            "msr cntv_ctl_el0, {}",
            "isb",
            in(reg) 2u64,
            options(nostack, preserves_flags)
        );
    }
}

impl TicklessTimer for ArmGenericTimer {
    fn now_ns(&self) -> u64 {
        let ticks = self.counter() as u128;
        ((ticks * 1_000_000_000u128) / self.freq_hz as u128) as u64
    }

    fn set_next_deadline_ns(&mut self, deadline_ns: Option<u64>) {
        match deadline_ns {
            Some(ns) => {
                let target_ticks = ((ns as u128 * self.freq_hz as u128) / 1_000_000_000u128) as u64;
                unsafe {
                    core::arch::asm!(
                        "msr cntv_cval_el0, {cval}",
                        // ENABLE=1, IMASK=0
                        "msr cntv_ctl_el0, {ctl}",
                        "isb",
                        cval = in(reg) target_ticks,
                        ctl = in(reg) 1u64,
                        options(nostack, preserves_flags)
                    );
                }
            }
            None => disarm(),
        }
    }
}

pub fn set_deadline(deadline_ns: Option<u64>) {
    ArmGenericTimer::init().set_next_deadline_ns(deadline_ns);
}

/// Nanoseconds since the counter started.
pub fn now_ns() -> u64 {
    ArmGenericTimer::init().now_ns()
}

/// Seconds since 1970 from the PL031 clock chip, in the time zone the machine was set to.
pub fn unix_seconds() -> u64 {
    const PL031_DATA: usize = 0x0901_0000;
    unsafe { core::ptr::read_volatile(PL031_DATA as *const u32) as u64 }
}
