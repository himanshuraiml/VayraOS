//! Unified Push Daemon & Battery/AC multitasking policy (`no_std`).
//!
//! - On **Battery**: apps stay suspended in zRAM; a single coalesced push daemon
//!   wakes them only on batch windows or urgent real-time events (calls/alarms).
//! - On **AC / Docked**: switches smoothly to full persistent multitasking.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Battery,
    AcPluggedIn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushUrgency {
    /// Batched into the next shared radio/CPU wakeup window.
    Coalesced,
    /// Bypasses batching immediately (incoming voice call, alarm, emergency).
    RealTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushEvent {
    pub target_app_id: u32,
    pub urgency: PushUrgency,
}

pub const MAX_PENDING_PUSH: usize = 16;

pub struct UnifiedPushDaemon {
    source: PowerSource,
    pending: [Option<PushEvent>; MAX_PENDING_PUSH],
    coalesced_batches: u32,
    realtime_wakeups: u32,
}

impl UnifiedPushDaemon {
    pub const fn new(source: PowerSource) -> Self {
        Self {
            source,
            pending: [None; MAX_PENDING_PUSH],
            coalesced_batches: 0,
            realtime_wakeups: 0,
        }
    }

    pub fn set_power_source(&mut self, source: PowerSource) {
        self.source = source;
    }

    /// Returns `true` when apps should remain persistently active (AC power).
    pub const fn allow_persistent_multitasking(&self) -> bool {
        matches!(self.source, PowerSource::AcPluggedIn)
    }

    /// Queues a push event. Returns `true` if the CPU/app must wake immediately.
    pub fn enqueue(&mut self, event: PushEvent) -> bool {
        if event.urgency == PushUrgency::RealTime || self.allow_persistent_multitasking() {
            self.realtime_wakeups += 1;
            return true;
        }
        for slot in self.pending.iter_mut() {
            if slot.is_none() {
                *slot = Some(event);
                return false;
            }
        }
        false
    }

    /// Flushes all coalesced notifications in a single radio/CPU wakeup window.
    pub fn flush_batch(&mut self) -> usize {
        let mut flushed = 0usize;
        for slot in self.pending.iter_mut() {
            if slot.take().is_some() {
                flushed += 1;
            }
        }
        if flushed > 0 {
            self.coalesced_batches += 1;
        }
        flushed
    }

    pub fn stats(&self) -> (u32, u32) {
        (self.coalesced_batches, self.realtime_wakeups)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_background_push_on_battery_and_wakes_immediately_for_calls() {
        let mut push = UnifiedPushDaemon::new(PowerSource::Battery);
        assert!(!push.allow_persistent_multitasking());

        // Three background notifications queue silently without waking the CPU.
        assert!(!push.enqueue(PushEvent {
            target_app_id: 1,
            urgency: PushUrgency::Coalesced
        }));
        assert!(!push.enqueue(PushEvent {
            target_app_id: 2,
            urgency: PushUrgency::Coalesced
        }));
        assert!(!push.enqueue(PushEvent {
            target_app_id: 3,
            urgency: PushUrgency::Coalesced
        }));

        // Incoming voice call wakes immediately.
        assert!(push.enqueue(PushEvent {
            target_app_id: 99,
            urgency: PushUrgency::RealTime
        }));

        // Single batch wakeup delivers all three queued notifications at once.
        assert_eq!(push.flush_batch(), 3);
        assert_eq!(push.stats(), (1, 1));

        // On AC power, multitasking stays live and delivers immediately.
        push.set_power_source(PowerSource::AcPluggedIn);
        assert!(push.allow_persistent_multitasking());
        assert!(push.enqueue(PushEvent {
            target_app_id: 4,
            urgency: PushUrgency::Coalesced
        }));
    }
}
