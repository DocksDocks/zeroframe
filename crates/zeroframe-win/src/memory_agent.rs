//! Windows Memory Management Agent (`Get-MMAgent` / `Enable-MMAgent` / `Disable-MMAgent`) and
//! Vanguard-safe memory compression store size via `ntdll!NtQuerySystemInformation`.
//!
//! NEVER calls `OpenProcess`: reads `SYSTEM_PROCESS_INFORMATION.WorkingSetSize` directly from
//! `NtQuerySystemInformation(SystemProcessInformation = 5)`.
//! Faithful Rust port of `WindowsMemoryAgent` in `Zeroframe.Core/Platform/Windows/WindowsUserSettings.cs`.

use crate::powershell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use zeroframe_core::platform::{MemoryAgent, PlatformError, PlatformResult};

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const COMPRESSION_PROCESS_NAME: &str = "Memory Compression";

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// Exact Windows ABI layout of `SYSTEM_PROCESS_INFORMATION` (`winternl.h` / `ntexapi.h`).
#[repr(C)]
#[derive(Clone, Copy)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

windows_core::link!(
    "ntdll.dll" "system" fn NtQuerySystemInformation(
        system_information_class: u32,
        system_information: *mut c_void,
        system_information_length: u32,
        return_length: *mut u32
    ) -> i32
);

/// Controls Windows Memory Compression and reads the kernel compression store's working set
/// without opening any process handles.
#[derive(Default)]
pub struct WindowsMemoryAgent {
    memory_compression: Mutex<Option<bool>>,
}

impl WindowsMemoryAgent {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.memory_compression.lock() {
            *guard = None;
        }
    }
}

impl MemoryAgent for WindowsMemoryAgent {
    fn get_memory_compression(&self) -> PlatformResult<bool> {
        let mut guard = self
            .memory_compression
            .lock()
            .map_err(|_| PlatformError::other("MemoryAgent cache lock poisoned."))?;
        if let Some(cached) = *guard {
            return Ok(cached);
        }
        let raw = powershell::run("[bool](Get-MMAgent).MemoryCompression", None)?;
        let enabled = raw.trim().eq_ignore_ascii_case("true");
        *guard = Some(enabled);
        Ok(enabled)
    }

    fn set_memory_compression(&self, enabled: bool) -> PlatformResult<()> {
        let script = if enabled {
            "Enable-MMAgent -MemoryCompression"
        } else {
            "Disable-MMAgent -MemoryCompression"
        };
        let result = powershell::run_ok(script, None);
        self.clear_cache();
        result
    }

    fn compressed_bytes(&self) -> PlatformResult<Option<u64>> {
        let mut found = false;
        let mut total = 0u64;
        for_each_process_info(|name, _pid, working_set| {
            if name.eq_ignore_ascii_case(COMPRESSION_PROCESS_NAME) {
                found = true;
                total = total.saturating_add(working_set as u64);
            }
        })?;
        Ok(found.then_some(total))
    }
}

/// Walks `NtQuerySystemInformation(SystemProcessInformation = 5)` without opening any process
/// handles, invoking `visitor(image_name, pid, working_set_size)` for every entry.
fn for_each_process_info<F>(mut visitor: F) -> PlatformResult<()>
where
    F: FnMut(&str, usize, usize),
{
    // 8-byte aligned buffer (256 KiB initial size), grown on STATUS_INFO_LENGTH_MISMATCH.
    let mut words: Vec<u64> = vec![0u64; 32 * 1024];
    let mut return_len = 0u32;

    for _attempt in 0..16 {
        let byte_len = words.len() * size_of::<u64>();
        let byte_len_u32 = u32::try_from(byte_len)
            .map_err(|_| PlatformError::other("Process table exceeded 4 GiB."))?;
        // SAFETY: `words` is 8-byte aligned with `byte_len_u32` writable bytes;
        // `NtQuerySystemInformation` writes `SystemProcessInformation` records without opening
        // any process handles.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                words.as_mut_ptr().cast::<c_void>(),
                byte_len_u32,
                &mut return_len,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let needed = (return_len as usize)
                .saturating_add(64 * 1024)
                .max(byte_len.saturating_mul(2));
            if needed > 128 * 1024 * 1024 {
                return Err(PlatformError::other(
                    "SystemProcessInformation buffer exceeded safety limit.",
                ));
            }
            words.resize(needed.div_ceil(size_of::<u64>()), 0);
            continue;
        }
        if status < 0 {
            return Err(PlatformError::other(format!(
                "NtQuerySystemInformation(SystemProcessInformation) failed (0x{:08X}).",
                status as u32
            )));
        }

        let base_ptr = words.as_ptr().cast::<u8>();
        let buf_start = base_ptr as usize;
        let used_bytes = if return_len > 0 {
            (return_len as usize).min(byte_len)
        } else {
            byte_len
        };
        let buf_end = buf_start.checked_add(used_bytes).ok_or_else(|| {
            PlatformError::other("SystemProcessInformation buffer address overflow.")
        })?;

        let mut offset = 0usize;
        while offset
            .checked_add(size_of::<SystemProcessInformation>())
            .is_some_and(|end| end <= used_bytes)
        {
            // SAFETY: `offset + size_of::<SystemProcessInformation>() <= used_bytes <= byte_len`,
            // deriving `entry_ptr` from `base_ptr` preserves provenance over `words`, and
            // `read_unaligned` is sound regardless of record alignment.
            let entry = unsafe {
                base_ptr
                    .add(offset)
                    .cast::<SystemProcessInformation>()
                    .read_unaligned()
            };

            let name = read_unicode_string(entry.image_name, buf_start, buf_end);
            visitor(&name, entry.unique_process_id, entry.working_set_size);

            if entry.next_entry_offset == 0 {
                break;
            }
            let Some(next) = offset.checked_add(entry.next_entry_offset as usize) else {
                break;
            };
            if next <= offset {
                break;
            }
            offset = next;
        }
        return Ok(());
    }

    Err(PlatformError::other(
        "NtQuerySystemInformation kept requesting a larger buffer.",
    ))
}

fn read_unicode_string(us: UnicodeString, buf_start: usize, buf_end: usize) -> String {
    if us.buffer.is_null() || us.length == 0 {
        return String::new();
    }
    let byte_len = us.length as usize;
    let ptr_addr = us.buffer as usize;
    // Validate the string buffer lies completely within our NtQuerySystemInformation buffer.
    let Some(str_end) = ptr_addr.checked_add(byte_len) else {
        return String::new();
    };
    if ptr_addr < buf_start || str_end > buf_end || !byte_len.is_multiple_of(2) {
        return String::new();
    }
    let units = byte_len / 2;
    let mut utf16 = Vec::with_capacity(units);
    for i in 0..units {
        // SAFETY: `ptr_addr + i*2 + 2 <= str_end <= buf_end` is inside the live `words` allocation.
        let ch = unsafe { us.buffer.add(i).read_unaligned() };
        utf16.push(ch);
    }
    String::from_utf16_lossy(&utf16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn system_process_information_matches_windows_abi() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(offset_of!(SystemProcessInformation, image_name), 0x38);
            assert_eq!(
                offset_of!(SystemProcessInformation, unique_process_id),
                0x50
            );
            assert_eq!(offset_of!(SystemProcessInformation, working_set_size), 0x90);
            assert_eq!(size_of::<SystemProcessInformation>(), 0x100);
        }
    }

    #[test]
    fn nt_query_system_information_reads_current_process_without_open_process() {
        let my_pid = std::process::id() as usize;
        let mut found_ws = None;
        for_each_process_info(|name, pid, ws| {
            if pid == my_pid {
                assert!(!name.is_empty());
                found_ws = Some(ws);
            }
        })
        .unwrap();
        assert!(found_ws.unwrap_or(0) > 0);
    }

    #[test]
    fn compressed_bytes_runs_read_only_without_error() {
        let agent = WindowsMemoryAgent::new();
        let _bytes = agent.compressed_bytes().unwrap();
    }
}
