//! Local-first userspace AI Daemon lifecycle (`no_std`, host-testable).
//!
//! Enforces sleep-on-idle to preserve mobile battery life, evicts idle weights
//! first under memory pressure, and steps down compute backends when thermals climb.

use new_os_abi::{AiBackend, AiInferenceRequest, MemoryPressure, PowerProfile, ThermalAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiDaemonState {
    Sleeping,
    Loaded { model_id: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiExecutionReport {
    pub backend: AiBackend,
    pub thermal_action: ThermalAction,
    pub model_loaded: bool,
}

pub struct AiDaemon {
    state: AiDaemonState,
    idle_ms: u32,
}

impl AiDaemon {
    pub const fn new() -> Self {
        Self {
            state: AiDaemonState::Sleeping,
            idle_ms: 0,
        }
    }

    pub fn state(&self) -> AiDaemonState {
        self.state
    }

    /// Maps normalized SoC temperature (0–100%) to a thermal step-down action.
    pub const fn thermal_policy(thermal_percent: u8) -> ThermalAction {
        if thermal_percent >= 92 {
            ThermalAction::PauseBackgroundAi
        } else if thermal_percent >= 80 {
            ThermalAction::FallbackToEfficiencyCores
        } else if thermal_percent >= 68 {
            ThermalAction::ThrottleNpu
        } else {
            ThermalAction::None
        }
    }

    /// Executes an inference request with battery/thermal-aware backend selection.
    pub fn handle_request(
        &mut self,
        req: &AiInferenceRequest,
        power: PowerProfile,
        thermal_percent: u8,
    ) -> AiExecutionReport {
        self.state = AiDaemonState::Loaded {
            model_id: req.model_id,
        };
        self.idle_ms = 0;

        let thermal_action = Self::thermal_policy(thermal_percent);
        let backend = match thermal_action {
            ThermalAction::FallbackToEfficiencyCores | ThermalAction::PauseBackgroundAi => {
                AiBackend::Cpu
            }
            ThermalAction::ThrottleNpu => AiBackend::Gpu,
            ThermalAction::None => match req.backend {
                AiBackend::Auto => {
                    if power == PowerProfile::BatterySaver {
                        AiBackend::Npu
                    } else {
                        AiBackend::Npu
                    }
                }
                explicit => explicit,
            },
        };

        AiExecutionReport {
            backend,
            thermal_action,
            model_loaded: true,
        }
    }

    /// Advances idle accounting and unloads model weights cleanly to save battery/RAM.
    pub fn on_idle_tick(
        &mut self,
        elapsed_ms: u32,
        idle_timeout_ms: u32,
        power: PowerProfile,
        pressure: MemoryPressure,
    ) -> bool {
        if self.state == AiDaemonState::Sleeping {
            return false;
        }
        // Under memory pressure, evict idle AI weights immediately before touching user apps.
        if matches!(
            pressure,
            MemoryPressure::Elevated | MemoryPressure::Critical
        ) {
            self.state = AiDaemonState::Sleeping;
            self.idle_ms = 0;
            return true;
        }
        if power.keep_ai_warm_when_idle() {
            return false;
        }
        self.idle_ms = self.idle_ms.saturating_add(elapsed_ms);
        if self.idle_ms >= idle_timeout_ms {
            self.state = AiDaemonState::Sleeping;
            self.idle_ms = 0;
            return true;
        }
        false
    }
}

impl Default for AiDaemon {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_req() -> AiInferenceRequest {
        AiInferenceRequest {
            model_id: 7,
            backend: AiBackend::Auto,
            allow_cloud_fallback: false,
            _reserved: [0; 2],
            input_offset: 0x4000,
            input_len: 128,
            max_output_tokens: 64,
        }
    }

    #[test]
    fn sleeps_on_idle_and_evicts_on_memory_pressure() {
        let mut daemon = AiDaemon::new();
        assert_eq!(daemon.state(), AiDaemonState::Sleeping);

        let report = daemon.handle_request(&sample_req(), PowerProfile::Balanced, 45);
        assert_eq!(report.backend, AiBackend::Npu);
        assert_eq!(daemon.state(), AiDaemonState::Loaded { model_id: 7 });

        // Stays warm on Performance profile while memory is normal.
        assert!(!daemon.on_idle_tick(10_000, 5_000, PowerProfile::Performance, MemoryPressure::Normal));
        assert_eq!(daemon.state(), AiDaemonState::Loaded { model_id: 7 });

        // Sleeps after idle timeout in Balanced mode.
        assert!(daemon.on_idle_tick(5_000, 5_000, PowerProfile::Balanced, MemoryPressure::Normal));
        assert_eq!(daemon.state(), AiDaemonState::Sleeping);

        // Reload and verify elevated memory pressure evicts weights immediately.
        let _ = daemon.handle_request(&sample_req(), PowerProfile::Performance, 45);
        assert!(daemon.on_idle_tick(0, 5_000, PowerProfile::Performance, MemoryPressure::Elevated));
        assert_eq!(daemon.state(), AiDaemonState::Sleeping);
    }

    #[test]
    fn thermal_step_down_falls_back_from_npu_to_cpu() {
        let mut daemon = AiDaemon::new();
        let warm = daemon.handle_request(&sample_req(), PowerProfile::Balanced, 72);
        assert_eq!(warm.thermal_action, ThermalAction::ThrottleNpu);
        assert_eq!(warm.backend, AiBackend::Gpu);

        let hot = daemon.handle_request(&sample_req(), PowerProfile::Balanced, 85);
        assert_eq!(hot.thermal_action, ThermalAction::FallbackToEfficiencyCores);
        assert_eq!(hot.backend, AiBackend::Cpu);
    }
}
