//! Shared `no_std` ABI definitions for NEW_OS.
//!
//! Defines the contract between the microkernel and unprivileged userspace
//! services (including the AI Daemon and Wasm/WASI app runtime).

#![cfg_attr(not(test), no_std)]

pub mod caps;
pub mod ipc;
pub mod syscall;

/// Opaque handle referencing an entry in a task's capability table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct CapabilityHandle(pub u64);

/// Bitmask of permissions attached to a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct Rights(pub u32);

impl Rights {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXECUTE: Self = Self(1 << 2);
    pub const MAP_SHMEM: Self = Self(1 << 3);
    pub const INVOKE_AI: Self = Self(1 << 4);
    pub const NET_OUT: Self = Self(1 << 5);
    pub const POWER_ADMIN: Self = Self(1 << 6);

    #[inline]
    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Attenuates rights so a derived capability can never exceed its parent.
    #[inline]
    pub const fn attenuate(self, mask: Self) -> Self {
        Self(self.0 & mask.0)
    }
}

/// Adaptive system power profile shared across mobile, tablet, laptop, and desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PowerProfile {
    /// Aggressive background freezing, batched wakeups, AI strictly on-demand.
    BatterySaver = 0,
    /// Dynamic scaling suitable for typical laptop/tablet unplugged use.
    Balanced = 1,
    /// Full performance core boost when plugged in or on desktop.
    Performance = 2,
}

impl PowerProfile {
    /// Maximum background wakeup budget per second for non-foreground apps.
    pub const fn background_wakeups_per_sec(self) -> u32 {
        match self {
            Self::BatterySaver => 1,
            Self::Balanced => 10,
            Self::Performance => 100,
        }
    }

    /// Whether the AI Daemon should stay resident when idle.
    pub const fn keep_ai_warm_when_idle(self) -> bool {
        matches!(self, Self::Performance)
    }
}

/// Target compute backend for the userspace AI Daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AiBackend {
    Auto = 0,
    Npu = 1,
    Gpu = 2,
    Cpu = 3,
}

/// Fixed-size header for zero-copy IPC messages exchanged via shared memory rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct IpcMessageHeader {
    pub tag: u32,
    pub payload_len: u32,
    pub sender_cap: u64,
    pub shmem_offset: u64,
}

/// Request descriptor sent from an app to the userspace AI Daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct AiInferenceRequest {
    pub model_id: u32,
    pub backend: AiBackend,
    pub allow_cloud_fallback: bool,
    pub _reserved: [u8; 2],
    pub input_offset: u64,
    pub input_len: u32,
    pub max_output_tokens: u32,
}

/// Device form factor participating in the HarmonyOS-style Distributed Soft Bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeviceClass {
    Phone = 0,
    Laptop = 1,
    Tablet = 2,
}

/// Hardware or compute capability virtualized across paired devices over Soft Bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DistributedServiceKind {
    Display = 0,
    Camera = 1,
    KeyboardPointer = 2,
    Storage = 3,
    NpuCompute = 4,
    AppHandoff = 5,
}

/// Cross-device capability token bound to a paired peer device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct CrossDeviceCapability {
    pub peer_device_id: u64,
    /// Monotonic pairing epoch; bumping it on unpair/revocation invalidates stale tokens.
    pub pairing_epoch: u32,
    pub peer_class: DeviceClass,
    pub service: DistributedServiceKind,
    pub _reserved: [u8; 2],
    pub rights: Rights,
}

impl CrossDeviceCapability {
    /// Returns `true` when the token matches the active pairing epoch and grants `required`.
    #[inline]
    pub const fn permits(self, active_epoch: u32, required: Rights) -> bool {
        self.pairing_epoch == active_epoch && self.rights.contains(required)
    }
}

/// Tiered memory pressure state driving OOM & AI weight eviction policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MemoryPressure {
    /// Normal operation.
    Normal = 0,
    /// Evict idle AI weights and compress background app memory.
    Elevated = 1,
    /// Hard-kill lowest-priority background task only as a last resort.
    Critical = 2,
}

/// Thermal step-down action taken to prevent runaway heat during AI/heavy load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThermalAction {
    None = 0,
    ThrottleNpu = 1,
    FallbackToEfficiencyCores = 2,
    PauseBackgroundAi = 3,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_attenuation_cannot_escalate_rights() {
        let parent = Rights::READ.union(Rights::INVOKE_AI);
        let child = parent.attenuate(Rights::READ.union(Rights::WRITE));
        assert!(child.contains(Rights::READ));
        assert!(!child.contains(Rights::WRITE));
        assert!(!child.contains(Rights::INVOKE_AI));
    }

    #[test]
    fn power_profile_budgets_match_battery_policy() {
        assert!(
            PowerProfile::BatterySaver.background_wakeups_per_sec()
                < PowerProfile::Balanced.background_wakeups_per_sec()
        );
        assert!(
            PowerProfile::Balanced.background_wakeups_per_sec()
                < PowerProfile::Performance.background_wakeups_per_sec()
        );
        assert!(!PowerProfile::BatterySaver.keep_ai_warm_when_idle());
        assert!(!PowerProfile::Balanced.keep_ai_warm_when_idle());
        assert!(PowerProfile::Performance.keep_ai_warm_when_idle());
    }

    #[test]
    fn cross_device_capability_gates_soft_bus_services_and_revocation() {
        let phone_to_laptop_npu = CrossDeviceCapability {
            peer_device_id: 0xDEAD_BEEF,
            pairing_epoch: 1,
            peer_class: DeviceClass::Laptop,
            service: DistributedServiceKind::NpuCompute,
            _reserved: [0; 2],
            rights: Rights::INVOKE_AI,
        };
        assert!(phone_to_laptop_npu.permits(1, Rights::INVOKE_AI));
        assert!(!phone_to_laptop_npu.permits(1, Rights::POWER_ADMIN));
        // Bumping the peer pairing epoch immediately revokes the stale token.
        assert!(!phone_to_laptop_npu.permits(2, Rights::INVOKE_AI));
    }
}
