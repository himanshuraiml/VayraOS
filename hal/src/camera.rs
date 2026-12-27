//! Zero-copy Camera/ISP frame descriptor & Soft Bus virtual camera routing (`no_std`).

use new_os_abi::{CrossDeviceCapability, DistributedServiceKind, Rights};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CameraFrameDesc {
    pub frame_id: u64,
    pub dma_addr: u64,
    pub width: u16,
    pub height: u16,
    pub stride: u32,
}

/// Checks whether a paired laptop is authorized to consume a phone's virtual camera feed.
pub const fn permit_virtual_camera(token: CrossDeviceCapability, active_epoch: u32) -> bool {
    matches!(token.service, DistributedServiceKind::Camera)
        && token.permits(active_epoch, Rights::READ)
}

#[cfg(test)]
mod tests {
    use super::*;
    use new_os_abi::DeviceClass;

    #[test]
    fn virtual_camera_requires_camera_service_and_valid_epoch() {
        let cap = CrossDeviceCapability {
            peer_device_id: 0x0A97_0001,
            pairing_epoch: 1,
            peer_class: DeviceClass::Laptop,
            service: DistributedServiceKind::Camera,
            _reserved: [0; 2],
            rights: Rights::READ,
        };
        assert!(permit_virtual_camera(cap, 1));
        assert!(!permit_virtual_camera(cap, 2));
    }
}
