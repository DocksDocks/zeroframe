//! PCI devices and Message-Signaled Interrupts (MSI) via `cfgmgr32.dll` and `advapi32.dll`.
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsPciDevices.cs`.
//! Microsoft reserves the `Enum` registry tree for Windows, so each device's MSI setting is
//! reached strictly through its hardware key (`CM_Open_DevNode_Key`).

use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Open_DevNode_Key, CM_REGISTRY_HARDWARE, CR_NO_SUCH_REGISTRY_KEY,
    RegDisposition_OpenExisting, ResType_IRQ,
};
use windows::Win32::Foundation::{
    DEVPROPKEY, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, FILETIME, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_VALUE_TYPE, RegCloseKey,
    RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryInfoKeyW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::core::{GUID, PCWSTR};

use zeroframe_core::model::{MsiKeys, UtcTime};
use zeroframe_core::platform::{
    MsiSetting, PciDevice, PciDevices, PciInterruptSupport, PlatformError, PlatformResult,
};

use crate::devnodes::{self, to_wide_z};

const INTERRUPT_MANAGEMENT: &str = "Interrupt Management";
const MSI_PROPERTIES_SUBKEY: &str = "MessageSignaledInterruptProperties";
const MSI_PROPERTIES: &str = r"Interrupt Management\MessageSignaledInterruptProperties";
const MSI_SUPPORTED: &str = "MSISupported";

// Property keys from `devpkey.h` and `pciprop.h`.
const PCI_PROPERTIES: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const INSTALL_PROPERTIES: GUID = GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29);

const INSTALL_DATE: DEVPROPKEY = DEVPROPKEY {
    fmtid: INSTALL_PROPERTIES,
    pid: 100,
};
const BASE_CLASS: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_PROPERTIES,
    pid: 3,
};
const SUB_CLASS: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_PROPERTIES,
    pid: 4,
};
const INTERRUPT_SUPPORT: DEVPROPKEY = DEVPROPKEY {
    fmtid: PCI_PROPERTIES,
    pid: 14,
};

/// `IRQ_DES_64` with processor groups (`cfgmgr32.h` packs its structs to 1 byte; 24 bytes total).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IrqDes64 {
    _count: u32,
    _kind: u32,
    _flags: u16,
    _group: u16,
    alloc_num: u32,
    _affinity: u64,
}

const _: () = {
    assert!(size_of::<IrqDes64>() == 24);
};

struct OwnedHKey(HKEY);

impl OwnedHKey {
    fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for OwnedHKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an exclusively owned registry key handle.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
            self.0 = HKEY::default();
        }
    }
}

struct ClearCacheGuard<'a>(&'a Mutex<Option<Vec<PciDevice>>>);

impl Drop for ClearCacheGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = None;
        }
    }
}

/// Windows Configuration Manager implementation of [`PciDevices`].
#[derive(Debug, Default)]
pub struct WindowsPciDevices {
    devices: Mutex<Option<Vec<PciDevice>>>,
}

impl WindowsPciDevices {
    pub fn new() -> Self {
        Self {
            devices: Mutex::new(None),
        }
    }

    fn require(instance_id: &str) -> PlatformResult<u32> {
        devnodes::locate(instance_id, true)?
            .ok_or_else(|| PlatformError::other(format!("Device {instance_id} isn't installed.")))
    }

    /// Opens the device's hardware key (`Device Parameters`), or `None` when it has none.
    /// Never creates the hardware key itself: the PnP manager owns it.
    fn open_hardware_key(node: u32, writable: bool) -> PlatformResult<Option<OwnedHKey>> {
        let sam = if writable {
            (KEY_READ | KEY_WRITE).0
        } else {
            KEY_READ.0
        };
        let mut hkey = HKEY::default();
        // SAFETY: `node` is a valid devnode and `hkey` is a valid writable out-pointer.
        let cr = unsafe {
            CM_Open_DevNode_Key(
                node,
                sam,
                0,
                RegDisposition_OpenExisting,
                &mut hkey,
                CM_REGISTRY_HARDWARE,
            )
        };
        if cr == CR_NO_SUCH_REGISTRY_KEY {
            return Ok(None);
        }
        devnodes::check(
            cr,
            if writable {
                "change a device's settings"
            } else {
                "read a device's settings"
            },
        )?;
        Ok(Some(OwnedHKey(hkey)))
    }

    fn open_subkey(
        parent: HKEY,
        subkey: &str,
        writable: bool,
    ) -> PlatformResult<Option<OwnedHKey>> {
        let wide = to_wide_z(subkey);
        let sam = if writable {
            KEY_READ | KEY_WRITE
        } else {
            KEY_READ
        };
        let mut out = HKEY::default();
        // SAFETY: `parent` is a live `HKEY`, `wide` is NUL-terminated UTF-16, and `out` receives the key.
        let status = unsafe { RegOpenKeyExW(parent, PCWSTR(wide.as_ptr()), None, sam, &mut out) };
        match status {
            ERROR_SUCCESS => Ok(Some(OwnedHKey(out))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            ERROR_ACCESS_DENIED => Err(PlatformError::permission_denied(if writable {
                "Windows refused to change a device's settings: that needs admin."
            } else {
                "Windows refused to read a device's settings: that needs admin."
            })),
            other => Err(PlatformError::other(format!(
                "Couldn't open device registry subkey '{subkey}' (error {}).",
                other.0
            ))),
        }
    }

    /// Reads `(MSISupported value, MsiKeys depth, last-write UtcTime)` for a devnode.
    fn read_msi(node: u32) -> PlatformResult<(Option<u32>, MsiKeys, Option<UtcTime>)> {
        let Some(key) = Self::open_hardware_key(node, false)? else {
            return Ok((None, MsiKeys::None, None));
        };
        let Some(management) = Self::open_subkey(key.raw(), INTERRUPT_MANAGEMENT, false)? else {
            return Ok((None, MsiKeys::HardwareKey, None));
        };
        let Some(properties) = Self::open_subkey(management.raw(), MSI_PROPERTIES_SUBKEY, false)?
        else {
            return Ok((None, MsiKeys::InterruptManagement, None));
        };

        let value = Self::read_msi_dword(properties.raw())?;

        let mut last_write = FILETIME::default();
        // SAFETY: `properties.raw()` is a valid `HKEY` and `last_write` is a valid out-pointer.
        let status = unsafe {
            RegQueryInfoKeyW(
                properties.raw(),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&mut last_write),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::other(format!(
                "Couldn't read when a device's MSI setting was written (error {}).",
                status.0
            )));
        }
        let ticks = ((last_write.dwHighDateTime as u64) << 32) | (last_write.dwLowDateTime as u64);
        Ok((
            value,
            MsiKeys::Properties,
            Some(UtcTime::from_filetime(ticks)),
        ))
    }

    fn read_msi_dword(properties: HKEY) -> PlatformResult<Option<u32>> {
        let wide = to_wide_z(MSI_SUPPORTED);
        let mut kind = REG_VALUE_TYPE(0);
        let mut buf = [0u8; 4];
        let mut len = buf.len() as u32;
        // SAFETY: `properties` is a valid `HKEY`, `wide` is NUL-terminated UTF-16, and `buf` holds 4 bytes.
        let status = unsafe {
            RegQueryValueExW(
                properties,
                PCWSTR(wide.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND => Ok(None),
            ERROR_SUCCESS => {
                // Windows reads a DWORD; any other type stored there does not enable MSI so it
                // counts as 0 and is never overwritten.
                if kind == REG_DWORD && len == 4 {
                    Ok(Some(u32::from_le_bytes(buf)))
                } else {
                    Ok(Some(0))
                }
            }
            WIN32_ERROR(234) => {
                // ERROR_MORE_DATA: value exists but is larger than a DWORD (e.g. string/binary).
                Ok(Some(0))
            }
            ERROR_ACCESS_DENIED => Err(PlatformError::permission_denied(
                "Windows refused to read a device's settings: that needs admin.",
            )),
            other => Err(PlatformError::other(format!(
                "Couldn't read MSISupported (error {}).",
                other.0
            ))),
        }
    }

    /// Driver INF and version (e.g. `"hdaudbus.inf 10.0.26100.9711"`), or `None` without a driver.
    fn driver(node: u32) -> PlatformResult<Option<String>> {
        let Some(inf) = devnodes::read_string(node, &devnodes::DRIVER_INF_PATH)? else {
            return Ok(None);
        };
        let combined = match devnodes::read_string(node, &devnodes::DRIVER_VERSION)? {
            Some(ver) => format!("{inf} {ver}"),
            None => inf,
        };
        Ok(Some(combined.trim_end().to_string()))
    }

    /// Interrupts assigned to `node`: message-signaled IRQs (`alloc_num > i32::MAX as u32`, shown
    /// as negative numbers in Device Manager) and line-based IRQs.
    fn interrupts(node: u32) -> PlatformResult<(i32, Vec<u32>)> {
        let mut messages: i32 = 0;
        let mut lines = Vec::new();
        for data in devnodes::resources(node, ResType_IRQ, "read a device's interrupts")? {
            if data.len() < size_of::<IrqDes64>() {
                return Err(PlatformError::other(format!(
                    "An interrupt descriptor of {} bytes is shorter than IRQ_DES.",
                    data.len()
                )));
            }
            // SAFETY: `data.len() >= size_of::<IrqDes64>()` and `read_unaligned` copies the packed
            // descriptor by value without ever creating a reference to an unaligned field.
            let desc = unsafe { ptr::read_unaligned(data.as_ptr().cast::<IrqDes64>()) };
            let irq = desc.alloc_num;
            if irq > i32::MAX as u32 {
                messages += 1;
            } else {
                lines.push(irq);
            }
        }
        Ok((messages, lines))
    }
}

impl PciDevices for WindowsPciDevices {
    fn list(&self) -> PlatformResult<Vec<PciDevice>> {
        if let Ok(guard) = self.devices.lock()
            && let Some(cached) = guard.as_ref()
        {
            return Ok(cached.clone());
        }

        let mut devices = Vec::new();
        for id in devnodes::present_devices("PCI")? {
            // Device removed since enumeration.
            let Some(node) = devnodes::locate(&id, false)? else {
                continue;
            };
            let (msi_supported, keys, _) = Self::read_msi(node)?;
            let (messages, lines) = Self::interrupts(node)?;
            let name = devnodes::read_string(node, &devnodes::NAME)?.unwrap_or_else(|| id.clone());
            let class_code = match (
                devnodes::read_u32(node, &BASE_CLASS)?,
                devnodes::read_u32(node, &SUB_CLASS)?,
            ) {
                (Some(base), Some(sub)) => Some((((base & 0xFF) << 8) | (sub & 0xFF)) as u16),
                _ => None,
            };
            let supports =
                PciInterruptSupport(devnodes::read_u32(node, &INTERRUPT_SUPPORT)?.unwrap_or(0));
            let driver = Self::driver(node)?;
            let problem = devnodes::problem(node);

            devices.push(PciDevice {
                instance_id: id,
                name,
                class_code,
                supports,
                driver,
                msi_supported,
                keys,
                messages,
                lines,
                problem,
            });
        }

        if let Ok(mut guard) = self.devices.lock() {
            *guard = Some(devices.clone());
        }
        Ok(devices)
    }

    fn get_msi_supported(&self, instance_id: &str) -> PlatformResult<Option<MsiSetting>> {
        let Some(node) = devnodes::locate(instance_id, true)? else {
            return Ok(None);
        };
        let (Some(value), _, Some(written)) = Self::read_msi(node)? else {
            return Ok(None);
        };
        let installed = devnodes::read_filetime(node, &INSTALL_DATE)?;
        Ok(Some(MsiSetting {
            value,
            written,
            installed,
        }))
    }

    fn get_msi_keys(&self, instance_id: &str) -> PlatformResult<MsiKeys> {
        let Some(node) = devnodes::locate(instance_id, true)? else {
            return Ok(MsiKeys::None);
        };
        Ok(Self::read_msi(node)?.1)
    }

    fn set_msi_supported(&self, instance_id: &str, value: Option<u32>) -> PlatformResult<()> {
        let _clear = ClearCacheGuard(&self.devices);
        let node = Self::require(instance_id)?;
        let key = Self::open_hardware_key(node, true)?
            .ok_or_else(|| PlatformError::other(format!("{instance_id} has no hardware key.")))?;

        let value_name = to_wide_z(MSI_SUPPORTED);
        if let Some(v) = value {
            let subkey_w = to_wide_z(MSI_PROPERTIES);
            let mut props = HKEY::default();
            // SAFETY: `key.raw()` is a live writable `HKEY` and `subkey_w` is NUL-terminated UTF-16.
            let status = unsafe {
                RegCreateKeyExW(
                    key.raw(),
                    PCWSTR(subkey_w.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_READ | KEY_WRITE,
                    None,
                    &mut props,
                    None,
                )
            };
            if status == ERROR_ACCESS_DENIED {
                return Err(PlatformError::permission_denied(
                    "Windows refused to change a device's settings: that needs admin.",
                ));
            }
            if status != ERROR_SUCCESS {
                return Err(PlatformError::other(format!(
                    "Couldn't create MSI properties key for {instance_id} (error {}).",
                    status.0
                )));
            }
            let props = OwnedHKey(props);
            let bytes = v.to_le_bytes();
            // SAFETY: `props.raw()` is a valid writable `HKEY` and `bytes` is a 4-byte DWORD.
            let status = unsafe {
                RegSetValueExW(
                    props.raw(),
                    PCWSTR(value_name.as_ptr()),
                    None,
                    REG_DWORD,
                    Some(&bytes),
                )
            };
            if status == ERROR_ACCESS_DENIED {
                return Err(PlatformError::permission_denied(
                    "Windows refused to change a device's settings: that needs admin.",
                ));
            }
            if status != ERROR_SUCCESS {
                return Err(PlatformError::other(format!(
                    "Couldn't write MSISupported for {instance_id} (error {}).",
                    status.0
                )));
            }
        } else if let Some(props) = Self::open_subkey(key.raw(), MSI_PROPERTIES, true)? {
            // SAFETY: `props.raw()` is a valid writable `HKEY` and `value_name` is NUL-terminated UTF-16.
            let status = unsafe { RegDeleteValueW(props.raw(), PCWSTR(value_name.as_ptr())) };
            if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
                if status == ERROR_ACCESS_DENIED {
                    return Err(PlatformError::permission_denied(
                        "Windows refused to change a device's settings: that needs admin.",
                    ));
                }
                return Err(PlatformError::other(format!(
                    "Couldn't delete MSISupported for {instance_id} (error {}).",
                    status.0
                )));
            }
        }
        Ok(())
    }

    fn delete_empty_keys(&self, instance_id: &str, keep: MsiKeys) -> PlatformResult<()> {
        let _clear = ClearCacheGuard(&self.devices);
        let Some(node) = devnodes::locate(instance_id, true)? else {
            return Ok(());
        };
        let Some(key) = Self::open_hardware_key(node, true)? else {
            return Ok(());
        };

        for (path, level) in [
            (MSI_PROPERTIES, MsiKeys::Properties),
            (INTERRUPT_MANAGEMENT, MsiKeys::InterruptManagement),
        ] {
            if level <= keep {
                return Ok(());
            }
            let Some(subkey) = Self::open_subkey(key.raw(), path, false)? else {
                continue;
            };
            let mut sub_count: u32 = 0;
            let mut val_count: u32 = 0;
            // SAFETY: `subkey.raw()` is a live `HKEY` and count pointers are valid.
            let status = unsafe {
                RegQueryInfoKeyW(
                    subkey.raw(),
                    None,
                    None,
                    None,
                    Some(&mut sub_count),
                    None,
                    None,
                    Some(&mut val_count),
                    None,
                    None,
                    None,
                    None,
                )
            };
            drop(subkey);
            if status != ERROR_SUCCESS {
                return Err(PlatformError::other(format!(
                    "Couldn't inspect MSI registry key '{path}' (error {}).",
                    status.0
                )));
            }
            if sub_count > 0 || val_count > 0 {
                return Ok(());
            }

            let path_w = to_wide_z(path);
            // SAFETY: `key.raw()` is a live writable `HKEY` and `path_w` is NUL-terminated UTF-16.
            let status = unsafe { RegDeleteKeyW(key.raw(), PCWSTR(path_w.as_ptr())) };
            if status != ERROR_SUCCESS && status != ERROR_FILE_NOT_FOUND {
                if status == ERROR_ACCESS_DENIED {
                    return Err(PlatformError::permission_denied(
                        "Windows refused to change a device's settings: that needs admin.",
                    ));
                }
                return Err(PlatformError::other(format!(
                    "Couldn't delete empty MSI key '{path}' (error {}).",
                    status.0
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irq_des_64_size_and_unaligned_read() {
        assert_eq!(size_of::<IrqDes64>(), 24);
        let mut raw = [0u8; 25];
        // Write alloc_num at offset 12 inside raw[1..25] (unaligned slice).
        raw[1 + 12..1 + 16].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        // SAFETY: `raw[1..]` has 24 bytes == `size_of::<IrqDes64>()`.
        let desc = unsafe { ptr::read_unaligned(raw[1..].as_ptr().cast::<IrqDes64>()) };
        let irq = desc.alloc_num;
        assert_eq!(irq, 0xFFFF_FFFE);
        assert!(irq > i32::MAX as u32);
    }

    #[test]
    fn list_pci_devices_readonly() {
        let pci = WindowsPciDevices::new();
        let list = pci.list().expect("listing PCI devices should succeed");
        assert!(!list.is_empty(), "expected at least one PCI device");
        // Verify phantom lookup for nonexistent instance ID returns None without error.
        assert_eq!(
            pci.get_msi_supported(r"PCI\VEN_0000&DEV_0000\NONEXISTENT")
                .unwrap(),
            None
        );
        assert_eq!(
            pci.get_msi_keys(r"PCI\VEN_0000&DEV_0000\NONEXISTENT")
                .unwrap(),
            MsiKeys::None
        );
    }
}
