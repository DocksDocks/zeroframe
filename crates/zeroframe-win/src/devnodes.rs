//! Read-only device node helpers over the Windows Configuration Manager (`cfgmgr32.dll`).
//!
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/DevNodes.cs`.

use std::ffi::c_void;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    ALLOC_LOG_CONF, CM_DEVNODE_STATUS_FLAGS, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle,
    CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
    CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status, CM_Get_Device_ID_List_SizeW,
    CM_Get_Device_ID_ListW, CM_Get_First_Log_Conf, CM_Get_Next_Res_Des, CM_Get_Res_Des_Data,
    CM_Get_Res_Des_Data_Size, CM_LOCATE_DEVNODE_NORMAL, CM_LOCATE_DEVNODE_PHANTOM,
    CM_Locate_DevNodeW, CM_PROB, CM_RESTYPE, CONFIGRET, CR_ACCESS_DENIED, CR_BUFFER_SMALL,
    CR_NO_MORE_LOG_CONF, CR_NO_MORE_RES_DES, CR_NO_SUCH_DEVNODE, CR_NO_SUCH_VALUE, CR_SUCCESS,
    DN_HAS_PROBLEM,
};
use windows::Win32::Devices::Properties::{
    DEVPROP_TYPE_FILETIME, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32,
    DEVPROP_TYPEMOD_LIST, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, PCWSTR};

use zeroframe_core::model::{Guid, UtcTime};
use zeroframe_core::platform::{PlatformError, PlatformResult};

// Property key groups from `devpkey.h`.
const NAME_PROPERTIES: GUID = GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac);
const DRIVER_PROPERTIES: GUID = GUID::from_u128(0xa8b865dd_2e3d_4094_ad97_e593a70c75d6);
const DEVICE_PROPERTIES: GUID = GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0);

/// `DEVPKEY_NAME` (human-readable device name).
pub const NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: NAME_PROPERTIES,
    pid: 10,
};

/// `DEVPKEY_Device_DriverDate`: a `FILETIME` at midnight UTC of the INF's `DriverVer` date.
pub const DRIVER_DATE: DEVPROPKEY = DEVPROPKEY {
    fmtid: DRIVER_PROPERTIES,
    pid: 2,
};

/// `DEVPKEY_Device_DriverVersion`.
pub const DRIVER_VERSION: DEVPROPKEY = DEVPROPKEY {
    fmtid: DRIVER_PROPERTIES,
    pid: 3,
};

/// `DEVPKEY_Device_DriverInfPath`: the published INF filename (e.g. `oem16.inf` or `hdaudbus.inf`).
pub const DRIVER_INF_PATH: DEVPROPKEY = DEVPROPKEY {
    fmtid: DRIVER_PROPERTIES,
    pid: 5,
};

/// `DEVPKEY_Device_DriverProvider`: the `Provider` directive of the driver's INF.
pub const DRIVER_PROVIDER: DEVPROPKEY = DEVPROPKEY {
    fmtid: DRIVER_PROPERTIES,
    pid: 9,
};

/// `DEVPKEY_Device_HardwareIds`.
pub const HARDWARE_IDS: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVICE_PROPERTIES,
    pid: 3,
};

/// `DEVPKEY_Device_CompatibleIds`.
pub const COMPATIBLE_IDS: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVICE_PROPERTIES,
    pid: 4,
};

/// `DEVPKEY_Device_Class`: the setup class name named by the driver's INF.
pub const CLASS: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVICE_PROPERTIES,
    pid: 9,
};

/// `DEVPKEY_Device_ClassGuid`: the setup class GUID named by the driver's INF.
pub const CLASS_GUID: DEVPROPKEY = DEVPROPKEY {
    fmtid: DEVICE_PROPERTIES,
    pid: 10,
};

const DEVPROP_TYPE_STRING_LIST: DEVPROPTYPE =
    DEVPROPTYPE(DEVPROP_TYPE_STRING.0 | DEVPROP_TYPEMOD_LIST.0);

pub(crate) fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Instance IDs of the present devices listed by one enumerator (`"PCI"`, `"USB"`, `"ACPI"`).
pub fn present_devices(enumerator: &str) -> PlatformResult<Vec<String>> {
    present_devices_filtered(
        enumerator,
        CM_GETIDLIST_FILTER_ENUMERATOR,
        &format!("list {enumerator} devices"),
    )
}

/// Instance IDs of the present devices belonging to one setup class GUID.
pub fn present_devices_by_class(class_guid: Guid) -> PlatformResult<Vec<String>> {
    let braced = class_guid.to_braced_string();
    present_devices_filtered(
        &braced,
        CM_GETIDLIST_FILTER_CLASS,
        &format!("list the devices of class {braced}"),
    )
}

fn present_devices_filtered(filter: &str, by: u32, action: &str) -> PlatformResult<Vec<String>> {
    let flags = by | CM_GETIDLIST_FILTER_PRESENT;
    let wide_filter = to_wide_z(filter);

    loop {
        let mut length: u32 = 0;
        // SAFETY: `wide_filter` is NUL-terminated UTF-16 and `length` is a valid out-pointer.
        let cr = unsafe {
            CM_Get_Device_ID_List_SizeW(&mut length, PCWSTR(wide_filter.as_ptr()), flags)
        };
        check(cr, action)?;
        if length == 0 {
            return Ok(Vec::new());
        }

        let mut buffer = vec![0u16; length as usize];
        // SAFETY: `wide_filter` is NUL-terminated UTF-16 and `buffer` has `length` UTF-16 slots.
        let cr =
            unsafe { CM_Get_Device_ID_ListW(PCWSTR(wide_filter.as_ptr()), &mut buffer, flags) };
        // A device arrived between the size query and list read.
        if cr == CR_BUFFER_SMALL {
            continue;
        }
        check(cr, action)?;
        return Ok(split_utf16_multi_sz(&buffer));
    }
}

/// Locates a device node by instance ID; with `unplugged == true`, also locates phantom
/// (installed but currently absent) device nodes via `CM_LOCATE_DEVNODE_PHANTOM`.
pub fn locate(instance_id: &str, unplugged: bool) -> PlatformResult<Option<u32>> {
    let wide = to_wide_z(instance_id);
    let flags = if unplugged {
        CM_LOCATE_DEVNODE_PHANTOM
    } else {
        CM_LOCATE_DEVNODE_NORMAL
    };
    let mut node: u32 = 0;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `node` is a valid out-pointer.
    let cr = unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(wide.as_ptr()), flags) };
    match cr {
        CR_SUCCESS => Ok(Some(node)),
        CR_NO_SUCH_DEVNODE => Ok(None),
        other => Err(failure(other, &format!("find {instance_id}"))),
    }
}

/// Reads a `DEVPROP_TYPE_STRING` device property, returning `None` when absent or empty.
pub fn read_string(node: u32, key: &DEVPROPKEY) -> PlatformResult<Option<String>> {
    let Some(data) = property(node, key, DEVPROP_TYPE_STRING)? else {
        return Ok(None);
    };
    let units = bytes_to_u16_vec(&data);
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    if end == 0 {
        return Ok(None);
    }
    let text = String::from_utf16_lossy(&units[..end]);
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

/// Reads a `DEVPROP_TYPE_STRING_LIST` (`REG_MULTI_SZ`-style) property; empty when absent.
pub fn read_strings(node: u32, key: &DEVPROPKEY) -> PlatformResult<Vec<String>> {
    let Some(data) = property(node, key, DEVPROP_TYPE_STRING_LIST)? else {
        return Ok(Vec::new());
    };
    let units = bytes_to_u16_vec(&data);
    Ok(split_utf16_multi_sz(&units))
}

/// Reads a `DEVPROP_TYPE_UINT32` device property.
pub fn read_u32(node: u32, key: &DEVPROPKEY) -> PlatformResult<Option<u32>> {
    let Some(data) = property(node, key, DEVPROP_TYPE_UINT32)? else {
        return Ok(None);
    };
    if data.len() < 4 {
        return Ok(None);
    }
    Ok(Some(u32::from_le_bytes([
        data[0], data[1], data[2], data[3],
    ])))
}

/// Reads a `DEVPROP_TYPE_FILETIME` device property as a UTC timestamp.
pub fn read_filetime(node: u32, key: &DEVPROPKEY) -> PlatformResult<Option<UtcTime>> {
    let Some(data) = property(node, key, DEVPROP_TYPE_FILETIME)? else {
        return Ok(None);
    };
    if data.len() < 8 {
        return Ok(None);
    }
    let ticks = i64::from_le_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ]);
    if ticks < 0 {
        return Ok(None);
    }
    Ok(Some(UtcTime::from_filetime(ticks as u64)))
}

/// Reads a `DEVPROP_TYPE_GUID` device property, decoding Win32 little-endian GUID fields.
pub fn read_guid(node: u32, key: &DEVPROPKEY) -> PlatformResult<Option<Guid>> {
    let Some(data) = property(node, key, DEVPROP_TYPE_GUID)? else {
        return Ok(None);
    };
    if data.len() < 16 {
        return Ok(None);
    }
    let d1 = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let d2 = u16::from_le_bytes([data[4], data[5]]);
    let d3 = u16::from_le_bytes([data[6], data[7]]);
    let d4 = [
        data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
    ];
    Ok(Some(Guid::from_windows_fields(d1, d2, d3, d4)))
}

/// Device Manager's problem code (`CM_PROB_*`), or `None` when working (or not present).
pub fn problem(node: u32) -> Option<u32> {
    let mut status = CM_DEVNODE_STATUS_FLAGS(0);
    let mut prob = CM_PROB(0);
    // SAFETY: `status` and `prob` are valid writable out-pointers for `CM_Get_DevNode_Status`.
    let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut prob, node, 0) };
    if cr == CR_SUCCESS && (status.0 & DN_HAS_PROBLEM.0) != 0 {
        Some(prob.0)
    } else {
        None
    }
}

/// Reads the raw bytes of a device property, or `None` when absent or of a different `DEVPROPTYPE`.
pub fn property(
    node: u32,
    key: &DEVPROPKEY,
    expected_type: DEVPROPTYPE,
) -> PlatformResult<Option<Vec<u8>>> {
    let mut prop_type = DEVPROPTYPE(0);
    let mut size: u32 = 0;
    // SAFETY: Sizing query passes `None` buffer and valid pointers for `prop_type` and `size`.
    let cr = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut prop_type, None, &mut size, 0) };
    // CR_SUCCESS with no buffer indicates an empty value.
    if cr == CR_NO_SUCH_VALUE || cr == CR_NO_SUCH_DEVNODE || cr == CR_SUCCESS {
        return Ok(None);
    }
    if cr != CR_BUFFER_SMALL {
        return Err(failure(cr, "read a device property"));
    }

    let mut data = vec![0u8; size as usize];
    let mut actual_type = DEVPROPTYPE(0);
    // SAFETY: `data` has capacity `size` bytes and `actual_type`/`size` are valid out-pointers.
    let cr = unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            key,
            &mut actual_type,
            Some(data.as_mut_ptr()),
            &mut size,
            0,
        )
    };
    if cr == CR_NO_SUCH_VALUE || cr == CR_NO_SUCH_DEVNODE {
        return Ok(None);
    }
    check(cr, "read a device property")?;
    data.truncate(size as usize);
    if actual_type == expected_type {
        Ok(Some(data))
    } else {
        Ok(None)
    }
}

struct LogConfGuard(usize);

impl Drop for LogConfGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is a live `LOG_CONF` handle obtained from `CM_Get_First_Log_Conf`.
            unsafe {
                let _ = CM_Free_Log_Conf_Handle(self.0);
            }
            self.0 = 0;
        }
    }
}

struct ResDesGuard(usize);

impl Drop for ResDesGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is a live `RES_DES` handle obtained from `CM_Get_Next_Res_Des`.
            unsafe {
                let _ = CM_Free_Res_Des_Handle(self.0);
            }
            self.0 = 0;
        }
    }
}

/// Returns the raw resource descriptor blobs of `resource_type` (`ResType_*`) assigned to `node`
/// in its allocated logical configuration; empty when none are assigned.
pub fn resources(
    node: u32,
    resource_type: CM_RESTYPE,
    action: &str,
) -> PlatformResult<Vec<Vec<u8>>> {
    let mut config: usize = 0;
    // SAFETY: `config` is a valid out-pointer for `CM_Get_First_Log_Conf`.
    let cr = unsafe { CM_Get_First_Log_Conf(Some(&mut config), node, ALLOC_LOG_CONF) };
    if cr == CR_NO_MORE_LOG_CONF || cr == CR_NO_SUCH_DEVNODE {
        return Ok(Vec::new());
    }
    check(cr, action)?;
    let log_conf = LogConfGuard(config);

    let mut out = Vec::new();
    let mut current_res: Option<ResDesGuard> = None;

    loop {
        let cursor = current_res.as_ref().map_or(log_conf.0, |g| g.0);
        let mut next: usize = 0;
        // SAFETY: `cursor` is a valid `LOG_CONF` or `RES_DES` handle and `next` is a valid out-pointer.
        let cr = unsafe { CM_Get_Next_Res_Des(&mut next, cursor, resource_type, None, 0) };
        if cr == CR_NO_MORE_RES_DES {
            break;
        }
        check(cr, action)?;
        current_res = Some(ResDesGuard(next));

        let mut size: u32 = 0;
        // SAFETY: `next` is a live `RES_DES` handle and `size` is a valid out-pointer.
        let cr = unsafe { CM_Get_Res_Des_Data_Size(&mut size, next, 0) };
        check(cr, action)?;

        let mut data = vec![0u8; size as usize];
        if size > 0 {
            // SAFETY: `next` is a live `RES_DES` handle and `data` has `size` writable bytes.
            let cr =
                unsafe { CM_Get_Res_Des_Data(next, data.as_mut_ptr().cast::<c_void>(), size, 0) };
            check(cr, action)?;
        }
        out.push(data);
    }

    Ok(out)
}

/// Maps a non-success `CONFIGRET` into a [`PlatformError`].
pub fn check(cr: CONFIGRET, action: &str) -> PlatformResult<()> {
    if cr == CR_SUCCESS {
        Ok(())
    } else {
        Err(failure(cr, action))
    }
}

/// Converts a `CONFIGRET` into a typed [`PlatformError`].
pub fn failure(cr: CONFIGRET, action: &str) -> PlatformError {
    if cr == CR_ACCESS_DENIED {
        PlatformError::permission_denied(format!("Windows refused to {action}: that needs admin."))
    } else {
        PlatformError::other(format!("Couldn't {action} (CONFIGRET 0x{:02X}).", cr.0))
    }
}

fn bytes_to_u16_vec(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .collect()
}

fn split_utf16_multi_sz(units: &[u16]) -> Vec<String> {
    units
        .split(|&c| c == 0)
        .filter(|segment| !segment.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devpropkey_constants_match_devpkey_h() {
        assert_eq!(NAME.pid, 10);
        assert_eq!(DRIVER_DATE.pid, 2);
        assert_eq!(DRIVER_VERSION.pid, 3);
        assert_eq!(DRIVER_INF_PATH.pid, 5);
        assert_eq!(DRIVER_PROVIDER.pid, 9);
        assert_eq!(HARDWARE_IDS.pid, 3);
        assert_eq!(COMPATIBLE_IDS.pid, 4);
        assert_eq!(CLASS.pid, 9);
        assert_eq!(CLASS_GUID.pid, 10);
    }

    #[test]
    fn present_pci_devices_enumerate_readonly() {
        let devices = present_devices("PCI").expect("enumerating PCI devices should succeed");
        assert!(
            !devices.is_empty(),
            "expected at least one present PCI device on Windows"
        );
        let first = &devices[0];
        let node = locate(first, false)
            .expect("locate should succeed")
            .expect("first present device should resolve");
        let hw_ids = read_strings(node, &HARDWARE_IDS).expect("read hardware IDs");
        assert!(!hw_ids.is_empty());
    }

    #[test]
    fn failure_maps_access_denied_to_permission_denied() {
        let err = failure(CR_ACCESS_DENIED, "change a device");
        assert!(matches!(err, PlatformError::PermissionDenied(_)));
        let other = failure(CR_NO_SUCH_DEVNODE, "find dev");
        assert!(matches!(other, PlatformError::Other(msg) if msg.contains("0x0D")));
    }
}
