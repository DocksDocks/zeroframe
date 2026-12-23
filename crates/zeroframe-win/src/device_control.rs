//! Temporary device disable/enable through the Windows Configuration Manager (`cfgmgr32.dll`).
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsDeviceControl.cs`.
//! Never passes `CM_DISABLE_PERSIST` (`0x8`), so disabled devices are automatically re-enabled
//! after a restart.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DISABLE_UI_NOT_OK, CM_Disable_DevNode, CM_Enable_DevNode,
};

use zeroframe_core::model::Guid;
use zeroframe_core::platform::{DeviceControl, DeviceNodeState, PlatformError, PlatformResult};

use crate::devnodes;

/// Turns a device off and on through `cfgmgr32.dll`, never across a restart.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsDeviceControl;

impl WindowsDeviceControl {
    /// Flags passed to every `CM_Disable_DevNode` call: suppress UI (`CM_DISABLE_UI_NOT_OK = 0x4`)
    /// and **NEVER** `CM_DISABLE_PERSIST` (`0x8`), so Windows re-enables the device at next boot.
    pub const DISABLE_FLAGS: u32 = CM_DISABLE_UI_NOT_OK;

    pub const fn new() -> Self {
        Self
    }

    fn require(instance_id: &str) -> PlatformResult<u32> {
        devnodes::locate(instance_id, false)?
            .ok_or_else(|| PlatformError::other(format!("{instance_id} isn't present.")))
    }
}

const _: () = {
    assert!(WindowsDeviceControl::DISABLE_FLAGS == 0x4);
    assert!((WindowsDeviceControl::DISABLE_FLAGS & 0x8) == 0);
};

impl DeviceControl for WindowsDeviceControl {
    fn find(&self, hardware_id: &str, class_guid: Guid) -> PlatformResult<Vec<DeviceNodeState>> {
        let mut found = Vec::new();
        for id in devnodes::present_devices_by_class(class_guid)? {
            // Device disappeared between enumeration and locate.
            let Some(node) = devnodes::locate(&id, false)? else {
                continue;
            };
            let ids = devnodes::read_strings(node, &devnodes::HARDWARE_IDS)?;
            if ids.iter().any(|h| h.eq_ignore_ascii_case(hardware_id)) {
                found.push(DeviceNodeState {
                    instance_id: id,
                    problem: devnodes::problem(node),
                });
            }
        }
        Ok(found)
    }

    fn disable(&self, instance_id: &str) -> PlatformResult<()> {
        let node = Self::require(instance_id)?;
        // SAFETY: `node` is a valid present devnode handle from `CM_Locate_DevNodeW`;
        // `DISABLE_FLAGS` is `CM_DISABLE_UI_NOT_OK` (0x4), never `CM_DISABLE_PERSIST` (0x8).
        let cr = unsafe { CM_Disable_DevNode(node, Self::DISABLE_FLAGS) };
        devnodes::check(cr, &format!("turn off {instance_id}"))
    }

    fn enable(&self, instance_id: &str) -> PlatformResult<()> {
        let node = Self::require(instance_id)?;
        // SAFETY: `node` is a valid present devnode handle and `ulflags` is 0 as required.
        let cr = unsafe { CM_Enable_DevNode(node, 0) };
        devnodes::check(cr, &format!("turn on {instance_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_flags_never_set_persist() {
        assert_eq!(WindowsDeviceControl::DISABLE_FLAGS, 0x4);
        assert_eq!(WindowsDeviceControl::DISABLE_FLAGS & 0x8, 0);
    }

    #[test]
    fn find_nonexistent_hardware_id_returns_empty() {
        let ctl = WindowsDeviceControl::new();
        let net_class = Guid::parse_const("4d36e972-e325-11ce-bfc1-08002be10318");
        let found = ctl
            .find(r"PCI\VEN_0000&DEV_0000_NONEXISTENT", net_class)
            .expect("read-only find should succeed");
        assert!(found.is_empty());
    }
}
