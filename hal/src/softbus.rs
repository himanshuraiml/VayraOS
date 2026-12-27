//! HarmonyOS-style Distributed Soft Bus router (`no_std`, host-testable).
//!
//! Models two-stage low-power discovery (`BleWake` -> `WifiDirectSession`),
//! epoch-based revocable `CrossDeviceCapability` tokens, and graceful local
//! AI fallback when a paired peer disconnects mid-request.

use new_os_abi::{
    AiBackend, CrossDeviceCapability, DeviceClass, DistributedServiceKind, Rights,
};

/// Two-stage radio link state to protect mobile battery life during idle discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Disconnected,
    /// Low-power BLE advertisement/wake channel.
    BleWake,
    /// High-bandwidth encrypted peer-to-peer session opened on demand.
    WifiDirectSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerDevice {
    pub device_id: u64,
    pub class: DeviceClass,
    pub active_epoch: u32,
    pub link: LinkState,
    pub has_npu: bool,
}

/// Routing outcome for a cross-device AI inference request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiDispatchOutcome {
    RemoteNpu { peer_device_id: u64 },
    LocalFallback { backend: AiBackend },
    Denied,
}

pub const MAX_PEERS: usize = 8;

pub struct SoftBusRouter {
    peers: [Option<PeerDevice>; MAX_PEERS],
}

impl SoftBusRouter {
    pub const fn new() -> Self {
        Self {
            peers: [None; MAX_PEERS],
        }
    }

    pub fn register_peer(&mut self, device_id: u64, class: DeviceClass, has_npu: bool) -> bool {
        for slot in self.peers.iter_mut() {
            if slot.is_none() {
                *slot = Some(PeerDevice {
                    device_id,
                    class,
                    active_epoch: 1,
                    link: LinkState::BleWake,
                    has_npu,
                });
                return true;
            }
        }
        false
    }

    /// Promotes a paired peer from low-power `BleWake` to a `WifiDirectSession`.
    pub fn open_session(&mut self, device_id: u64) -> bool {
        if let Some(peer) = self.find_mut(device_id) {
            peer.link = LinkState::WifiDirectSession;
            return true;
        }
        false
    }

    /// Marks a peer disconnected (e.g., user walks out of range).
    pub fn disconnect_peer(&mut self, device_id: u64) {
        if let Some(peer) = self.find_mut(device_id) {
            peer.link = LinkState::Disconnected;
        }
    }

    /// Immediately revokes all outstanding capability tokens for a peer by bumping its epoch.
    pub fn revoke_peer(&mut self, device_id: u64) -> Option<u32> {
        let peer = self.find_mut(device_id)?;
        peer.active_epoch = peer.active_epoch.wrapping_add(1).max(1);
        peer.link = LinkState::Disconnected;
        Some(peer.active_epoch)
    }

    /// Dispatches a cross-device AI request with epoch verification and graceful local fallback.
    pub fn dispatch_ai_request(&self, token: CrossDeviceCapability) -> AiDispatchOutcome {
        if token.service != DistributedServiceKind::NpuCompute {
            return AiDispatchOutcome::Denied;
        }
        let Some(peer) = self.find(token.peer_device_id) else {
            return AiDispatchOutcome::Denied;
        };
        // Reject revoked or unauthorized tokens strictly.
        if !token.permits(peer.active_epoch, Rights::INVOKE_AI) {
            return AiDispatchOutcome::Denied;
        }
        // If peer is connected with an NPU session, offload to remote NPU.
        if peer.has_npu && peer.link == LinkState::WifiDirectSession {
            AiDispatchOutcome::RemoteNpu {
                peer_device_id: peer.device_id,
            }
        } else {
            // Peer dropped or session unavailable: fall back smoothly to local CPU/SLM.
            AiDispatchOutcome::LocalFallback {
                backend: AiBackend::Cpu,
            }
        }
    }

    fn find(&self, device_id: u64) -> Option<&PeerDevice> {
        self.peers
            .iter()
            .flatten()
            .find(|p| p.device_id == device_id)
    }

    fn find_mut(&mut self, device_id: u64) -> Option<&mut PeerDevice> {
        self.peers
            .iter_mut()
            .flatten()
            .find(|p| p.device_id == device_id)
    }
}

impl Default for SoftBusRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop_npu_token(epoch: u32) -> CrossDeviceCapability {
        CrossDeviceCapability {
            peer_device_id: 0x0A97_0001,
            pairing_epoch: epoch,
            peer_class: DeviceClass::Laptop,
            service: DistributedServiceKind::NpuCompute,
            _reserved: [0; 2],
            rights: Rights::INVOKE_AI,
        }
    }

    #[test]
    fn phone_offloads_to_laptop_npu_falls_back_on_disconnect_and_denies_revoked() {
        let mut bus = SoftBusRouter::new();
        assert!(bus.register_peer(0x0A97_0001, DeviceClass::Laptop, true));
        let token = laptop_npu_token(1);

        // Before high-bandwidth session opens (BLE wake only), falls back locally.
        assert_eq!(
            bus.dispatch_ai_request(token),
            AiDispatchOutcome::LocalFallback {
                backend: AiBackend::Cpu
            }
        );

        // Once Wi-Fi Direct session opens, offloads to remote laptop NPU.
        assert!(bus.open_session(0x0A97_0001));
        assert_eq!(
            bus.dispatch_ai_request(token),
            AiDispatchOutcome::RemoteNpu {
                peer_device_id: 0x0A97_0001
            }
        );

        // Mid-handoff disconnect gracefully falls back to local CPU/SLM.
        bus.disconnect_peer(0x0A97_0001);
        assert_eq!(
            bus.dispatch_ai_request(token),
            AiDispatchOutcome::LocalFallback {
                backend: AiBackend::Cpu
            }
        );

        // Revoking bumps epoch and immediately denies the old token even if reconnected.
        let new_epoch = bus.revoke_peer(0x0A97_0001).unwrap();
        assert_eq!(new_epoch, 2);
        assert!(bus.open_session(0x0A97_0001));
        assert_eq!(bus.dispatch_ai_request(token), AiDispatchOutcome::Denied);
        assert_eq!(
            bus.dispatch_ai_request(laptop_npu_token(2)),
            AiDispatchOutcome::RemoteNpu {
                peer_device_id: 0x0A97_0001
            }
        );
    }
}
