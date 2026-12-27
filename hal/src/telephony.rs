//! Radio & telephony priority state machine (`radiod`, `no_std`).
//!
//! Ensures voice calls, SMS, and emergency events always bypass `BatterySaver`
//! freezing while keeping Wi-Fi/BLE/cellular radios asleep when idle.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioMode {
    DeepSleep,
    BleAdvertising,
    WifiPowerSave,
    CellularActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelephonyEvent {
    IncomingVoiceCall,
    EmergencyAlert,
    SmsReceived,
    BackgroundSync,
}

impl TelephonyEvent {
    /// Returns `true` when this event must preempt `BatterySaver` freezing immediately.
    pub const fn bypasses_battery_freeze(self) -> bool {
        matches!(
            self,
            Self::IncomingVoiceCall | Self::EmergencyAlert | Self::SmsReceived
        )
    }

    pub const fn target_radio(self) -> RadioMode {
        match self {
            Self::IncomingVoiceCall | Self::EmergencyAlert | Self::SmsReceived => {
                RadioMode::CellularActive
            }
            Self::BackgroundSync => RadioMode::WifiPowerSave,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urgent_calls_and_sms_bypass_battery_freeze() {
        assert!(TelephonyEvent::IncomingVoiceCall.bypasses_battery_freeze());
        assert!(TelephonyEvent::EmergencyAlert.bypasses_battery_freeze());
        assert!(TelephonyEvent::SmsReceived.bypasses_battery_freeze());
        assert!(!TelephonyEvent::BackgroundSync.bypasses_battery_freeze());
        assert_eq!(
            TelephonyEvent::IncomingVoiceCall.target_radio(),
            RadioMode::CellularActive
        );
    }
}
