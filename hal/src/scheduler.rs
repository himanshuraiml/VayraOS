//! Tickless, energy-aware scheduler policy (`no_std`, host-testable).
//!
//! Enforces:
//! - Safe-point freezing for `Background` tasks in `BatterySaver` (never mid-IPC)
//! - Per-task background wakeup budgets driven by `PowerProfile`
//! - Deterministic UI priority (`Foreground` > `KernelService` > `AiDaemon` > `Background`)
//! - Earliest-deadline calculation for one-shot tickless hardware timers

use crate::CoreKind;
use new_os_abi::PowerProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskClass {
    Foreground,
    KernelService,
    AiDaemon,
    Background,
}

impl TaskClass {
    /// Higher value = higher scheduling priority (deterministic UI responsiveness).
    #[inline]
    pub const fn priority(self) -> u8 {
        match self {
            Self::Foreground => 4,
            Self::KernelService => 3,
            Self::AiDaemon => 2,
            Self::Background => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Ready,
    Running,
    Sleeping { wake_at_ns: u64 },
    /// Waiting for another task; only an explicit `set_state` makes it runnable.
    Blocked,
    Frozen,
}

#[derive(Debug, Clone, Copy)]
pub struct TaskEntry {
    pub id: u32,
    pub class: TaskClass,
    pub state: TaskState,
    pub preferred_core: CoreKind,
    /// Number of in-flight synchronous IPC calls or held shared resources.
    pub in_flight_ipc: u16,
    /// Set when `BatterySaver` wants to freeze this task at its next safe point.
    pub pending_freeze: bool,
    /// Wakeups granted within the current 1-second accounting window.
    pub wakeups_this_sec: u32,
}

pub const MAX_TASKS: usize = 32;

pub struct EnergyScheduler {
    profile: PowerProfile,
    tasks: [Option<TaskEntry>; MAX_TASKS],
    total_wakeups: u64,
    throttled_wakeups: u64,
}

impl EnergyScheduler {
    pub const fn new(profile: PowerProfile) -> Self {
        Self {
            profile,
            tasks: [None; MAX_TASKS],
            total_wakeups: 0,
            throttled_wakeups: 0,
        }
    }

    pub fn profile(&self) -> PowerProfile {
        self.profile
    }

    pub fn total_wakeups(&self) -> u64 {
        self.total_wakeups
    }

    pub fn throttled_wakeups(&self) -> u64 {
        self.throttled_wakeups
    }

    /// Updates the system power profile and performs safe-point freezing for background
    /// work when switching to `BatterySaver` (never freezing mid-IPC to prevent deadlocks).
    pub fn set_profile(&mut self, profile: PowerProfile) {
        self.profile = profile;
        if profile == PowerProfile::BatterySaver {
            for slot in self.tasks.iter_mut().flatten() {
                if slot.class == TaskClass::Background && slot.state == TaskState::Ready {
                    if slot.in_flight_ipc == 0 {
                        slot.state = TaskState::Frozen;
                        slot.pending_freeze = false;
                    } else {
                        slot.pending_freeze = true;
                    }
                }
            }
        } else {
            for slot in self.tasks.iter_mut().flatten() {
                slot.pending_freeze = false;
                if slot.state == TaskState::Frozen {
                    slot.state = TaskState::Ready;
                }
            }
        }
    }

    /// Resets per-second wakeup counters (called on window rollover).
    pub fn reset_wakeup_window(&mut self) {
        for slot in self.tasks.iter_mut().flatten() {
            slot.wakeups_this_sec = 0;
        }
        self.total_wakeups = 0;
        self.throttled_wakeups = 0;
    }

    pub fn spawn(&mut self, id: u32, class: TaskClass) -> bool {
        let preferred_core = match class {
            TaskClass::Background => CoreKind::Efficiency,
            TaskClass::AiDaemon if self.profile == PowerProfile::BatterySaver => {
                CoreKind::Efficiency
            }
            _ => CoreKind::Performance,
        };
        for slot in self.tasks.iter_mut() {
            if slot.is_none() {
                *slot = Some(TaskEntry {
                    id,
                    class,
                    state: TaskState::Ready,
                    preferred_core,
                    in_flight_ipc: 0,
                    pending_freeze: false,
                    wakeups_this_sec: 0,
                });
                return true;
            }
        }
        false
    }

    pub fn task_state(&self, task_id: u32) -> Option<TaskState> {
        self.tasks
            .iter()
            .flatten()
            .find(|t| t.id == task_id)
            .map(|t| t.state)
    }

    /// Marks the start of an in-flight IPC call so safe-point freezing waits for completion.
    pub fn begin_ipc(&mut self, task_id: u32) {
        if let Some(slot) = self.tasks.iter_mut().flatten().find(|t| t.id == task_id) {
            slot.in_flight_ipc = slot.in_flight_ipc.saturating_add(1);
        }
    }

    /// Marks completion of an in-flight IPC call and applies any deferred freeze.
    pub fn complete_ipc(&mut self, task_id: u32) {
        if let Some(slot) = self.tasks.iter_mut().flatten().find(|t| t.id == task_id) {
            slot.in_flight_ipc = slot.in_flight_ipc.saturating_sub(1);
            if slot.in_flight_ipc == 0 && slot.pending_freeze && slot.state == TaskState::Ready {
                slot.state = TaskState::Frozen;
                slot.pending_freeze = false;
            }
        }
    }

    /// Attempts to grant a wakeup for `task_id` under the active `PowerProfile` budget.
    pub fn record_wakeup(&mut self, task_id: u32) -> bool {
        let budget = self.profile.background_wakeups_per_sec();
        if let Some(slot) = self.tasks.iter_mut().flatten().find(|t| t.id == task_id) {
            if slot.state == TaskState::Frozen {
                self.throttled_wakeups += 1;
                return false;
            }
            if slot.class == TaskClass::Background && slot.wakeups_this_sec >= budget {
                self.throttled_wakeups += 1;
                return false;
            }
            slot.wakeups_this_sec += 1;
            self.total_wakeups += 1;
            return true;
        }
        false
    }

    /// Selects the highest-priority runnable task (deterministic UI priority).
    pub fn pick_next_task(&self) -> Option<u32> {
        self.tasks
            .iter()
            .flatten()
            .filter(|t| matches!(t.state, TaskState::Ready | TaskState::Running))
            .max_by_key(|t| t.class.priority())
            .map(|t| t.id)
    }

    pub fn set_state(&mut self, task_id: u32, state: TaskState) -> bool {
        match self.tasks.iter_mut().flatten().find(|t| t.id == task_id) {
            Some(t) => {
                t.state = state;
                true
            }
            None => false,
        }
    }

    pub fn remove(&mut self, task_id: u32) -> bool {
        for slot in self.tasks.iter_mut() {
            if slot.is_some_and(|t| t.id == task_id) {
                *slot = None;
                return true;
            }
        }
        false
    }

    /// Makes every sleeping task whose deadline has passed runnable.
    pub fn wake_expired(&mut self, now_ns: u64) {
        for t in self.tasks.iter_mut().flatten() {
            if matches!(t.state, TaskState::Sleeping { wake_at_ns } if wake_at_ns <= now_ns) {
                t.state = TaskState::Ready;
            }
        }
    }

    /// Tasks waiting for a CPU (not counting those already running on one).
    pub fn ready_count(&self) -> usize {
        self.tasks
            .iter()
            .flatten()
            .filter(|t| t.state == TaskState::Ready)
            .count()
    }

    /// Highest-priority `Ready` task (never one already running on another CPU), rotating fairly among equals: the search
    /// starts just after `current`, which is therefore chosen last.
    pub fn pick_next_after(&self, current: u32) -> Option<u32> {
        let start = self
            .tasks
            .iter()
            .position(|t| t.is_some_and(|t| t.id == current))
            .map_or(0, |i| i + 1);
        let mut best: Option<&TaskEntry> = None;
        for i in 0..MAX_TASKS {
            if let Some(t) = &self.tasks[(start + i) % MAX_TASKS] {
                if t.state == TaskState::Ready
                    && best.map_or(true, |b| t.class.priority() > b.class.priority())
                {
                    best = Some(t);
                }
            }
        }
        best.map(|t| t.id)
    }

    /// Computes the earliest wakeup deadline across non-frozen sleeping tasks.
    /// Returns `None` when no timer interrupt is needed and the CPU can sleep indefinitely.
    pub fn next_timer_deadline_ns(&self) -> Option<u64> {
        let mut earliest: Option<u64> = None;
        for task in self.tasks.iter().flatten() {
            if let TaskState::Sleeping { wake_at_ns } = task.state {
                earliest = match earliest {
                    Some(current) if wake_at_ns >= current => Some(current),
                    _ => Some(wake_at_ns),
                };
            }
        }
        earliest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_point_freezing_waits_for_in_flight_ipc() {
        let mut sched = EnergyScheduler::new(PowerProfile::Balanced);
        assert!(sched.spawn(10, TaskClass::Background));

        sched.begin_ipc(10);
        sched.set_profile(PowerProfile::BatterySaver);
        // Still Ready while IPC is in flight.
        assert_eq!(sched.task_state(10), Some(TaskState::Ready));

        sched.complete_ipc(10);
        // Immediately frozen once safe point is reached.
        assert_eq!(sched.task_state(10), Some(TaskState::Frozen));

        sched.set_profile(PowerProfile::Performance);
        assert_eq!(sched.task_state(10), Some(TaskState::Ready));
    }

    #[test]
    fn battery_saver_throttles_background_wakeups_vs_performance() {
        let mut sched = EnergyScheduler::new(PowerProfile::BatterySaver);
        assert!(sched.spawn(20, TaskClass::Background));
        // Unfreeze for raw wakeup-budget test by testing Balanced/BatterySaver cap directly.
        sched.set_profile(PowerProfile::Balanced);
        // Switch back to BatterySaver while IPC holds it runnable so budget cap is exercised.
        sched.begin_ipc(20);
        sched.set_profile(PowerProfile::BatterySaver);

        let mut battery_granted = 0;
        for _ in 0..20 {
            if sched.record_wakeup(20) {
                battery_granted += 1;
            }
        }
        assert_eq!(battery_granted, 1);
        assert_eq!(sched.throttled_wakeups(), 19);

        sched.complete_ipc(20);
        sched.reset_wakeup_window();
        sched.set_profile(PowerProfile::Performance);

        let mut perf_granted = 0;
        for _ in 0..20 {
            if sched.record_wakeup(20) {
                perf_granted += 1;
            }
        }
        assert_eq!(perf_granted, 20);
        assert_eq!(sched.throttled_wakeups(), 0);
        assert!(battery_granted < perf_granted);
    }

    #[test]
    fn deterministic_ui_priority_picks_foreground_first() {
        let mut sched = EnergyScheduler::new(PowerProfile::Balanced);
        assert!(sched.spawn(1, TaskClass::Background));
        assert!(sched.spawn(2, TaskClass::AiDaemon));
        assert!(sched.spawn(3, TaskClass::KernelService));
        assert!(sched.spawn(4, TaskClass::Foreground));
        assert_eq!(sched.pick_next_task(), Some(4));
    }

    #[test]
    fn rotates_equal_priority_and_skips_blocked() {
        let mut s = EnergyScheduler::new(PowerProfile::Balanced);
        for id in 1..=3 {
            assert!(s.spawn(id, TaskClass::Foreground));
        }
        assert!(s.spawn(4, TaskClass::Background));
        assert_eq!(s.pick_next_after(1), Some(2));
        assert_eq!(s.pick_next_after(3), Some(1));
        s.set_state(2, TaskState::Blocked);
        assert_eq!(s.pick_next_after(1), Some(3));
        s.set_state(3, TaskState::Sleeping { wake_at_ns: 50 });
        assert_eq!(s.pick_next_after(1), Some(1));
        s.wake_expired(49);
        assert_eq!(s.pick_next_after(1), Some(1));
        s.wake_expired(50);
        assert_eq!(s.pick_next_after(1), Some(3));
        assert!(s.remove(1) && s.remove(3) && s.remove(2));
        assert_eq!(s.pick_next_after(1), Some(4));
        assert_eq!(s.ready_count(), 1);
        s.set_state(4, TaskState::Running);
        assert_eq!(s.pick_next_after(0), None);
    }
}
