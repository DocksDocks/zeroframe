//! Display configuration (CCD) and GDI refresh-rate switching adapter.
//! Faithful Rust port of `WindowsDisplays.cs`, `WindowsDisplayModes.cs`, and the display
//! topology/refresh helpers in `WindowsChecklistSources.cs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem::size_of;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
    DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_PATH_SOURCE_INFO, DISPLAYCONFIG_PATH_TARGET_INFO,
    DISPLAYCONFIG_ROTATION_ROTATE90, DISPLAYCONFIG_ROTATION_ROTATE270,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_SOURCE_MODE, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_PREFERRED_MODE, DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY,
    DISPLAYCONFIG_VIDEO_SIGNAL_INFO, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QDC_VIRTUAL_MODE_AWARE, QUERY_DISPLAY_CONFIG_FLAGS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::Graphics::Gdi::{
    CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DEVMODEW_1,
    DISP_CHANGE, DISP_CHANGE_BADMODE, DISP_CHANGE_FAILED, DISP_CHANGE_NOTUPDATED,
    DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFLAGS,
    DM_DISPLAYFREQUENCY, DM_INTERLACED, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsExW,
};
use windows_core::PCWSTR;
use zeroframe_core::platform::{
    ActiveDisplay, ChecklistDisplay, DisplayInfo, DisplayRefreshRates, Displays, PlatformError,
    PlatformResult,
};

const DISPLAY_PATH_ACTIVE: u32 = 0x0000_0001;
const DISPLAY_PATH_SUPPORTS_VIRTUAL_MODE: u32 = 0x0000_0008;
const MODE_IDX_INVALID: u32 = 0xFFFF_FFFF;

/// Display mode summary from `DEVMODEW`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u32,
    pub hz: u32,
    pub flags: u32,
}

impl DisplayMode {
    /// Same resolution, colour depth, and scan type (interlaced bit), at any refresh rate.
    pub const fn same_except_rate(self, other: Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.bits_per_pixel == other.bits_per_pixel
            && (self.flags & DM_INTERLACED.0) == (other.flags & DM_INTERLACED.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Screen {
    device: String,
    name: Option<String>,
    path: String,
    connection: &'static str,
}

/// Refresh-rate switching and independent screen listing via CCD + GDI (`ChangeDisplaySettingsExW`).
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsDisplays;

/// Alias matching the C# `WindowsDisplayModes` type name.
pub type WindowsDisplayModes = WindowsDisplays;

impl WindowsDisplays {
    pub const fn new() -> Self {
        Self
    }
}

impl Displays for WindowsDisplays {
    fn list(&self) -> PlatformResult<Vec<ActiveDisplay>> {
        let mut displays = Vec::new();
        for screen in independent_screens()? {
            let Some(current) = current_mode(&screen.device) else {
                continue;
            };
            // 0 and 1 stand for the hardware's default rate in DEVMODE, not selectable rates.
            let mut rates = BTreeSet::new();
            for mode in enum_modes(&screen.device) {
                if mode.same_except_rate(current) && mode.hz > 1 {
                    rates.insert(mode.hz);
                }
            }
            displays.push(ActiveDisplay {
                id: screen.path,
                device: screen.device.clone(),
                name: screen.name.unwrap_or(screen.device),
                r#virtual: DisplayInfo::is_virtual_connection(screen.connection),
                width: current.width,
                height: current.height,
                hz: current.hz,
                rates: rates.into_iter().collect(),
            });
        }
        Ok(displays)
    }

    fn set_refresh_rate(&self, display: &ActiveDisplay, hz: u32) -> PlatformResult<()> {
        let device = &display.device;
        let same_monitor = || -> bool {
            independent_screens().is_ok_and(|screens| {
                screens.into_iter().any(|screen| {
                    screen.path.eq_ignore_ascii_case(&display.id)
                        && screen.device.eq_ignore_ascii_case(device)
                        && !DisplayInfo::is_virtual_connection(screen.connection)
                })
            })
        };

        let before = current_mode(device);
        let Some(mode) = before else {
            return Err(PlatformError::other(format!(
                "{}'s display mode changed before Zeroframe could switch its rate.",
                display.name
            )));
        };
        if !same_monitor()
            || mode.width != display.width
            || mode.height != display.height
            || mode.hz != display.hz
        {
            return Err(PlatformError::other(format!(
                "{}'s display mode changed before Zeroframe could switch its rate.",
                display.name
            )));
        }

        if !enum_modes(device)
            .into_iter()
            .any(|m| m.same_except_rate(mode) && m.hz == hz)
        {
            return Err(PlatformError::other(format!(
                "{} doesn't offer {hz} Hz at {}x{}.",
                display.name, mode.width, mode.height
            )));
        }

        switch_mode(
            &display.name,
            mode,
            hz,
            |next, flags| change_mode(device, next, flags),
            || current_mode(device),
            same_monitor,
        )
    }
}

/// Reads all active displays with signal refresh rate, max offered rate, and native preferred mode.
/// Used by `scan_sources.rs` (`ScanSources::displays`).
pub fn read_scan_displays() -> PlatformResult<Vec<DisplayInfo>> {
    let (paths, modes) = query_display_config(QDC_ONLY_ACTIVE_PATHS)?;
    let mut displays = Vec::new();
    for path in &paths {
        let device = source_name(&path.sourceInfo)?;
        let Some(current) = current_mode(&device) else {
            continue;
        };
        let target = &path.targetInfo;
        // SAFETY: Without `QDC_VIRTUAL_MODE_AWARE`, `Anonymous.modeInfoIdx` is the active union field.
        let source_idx = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
        // SAFETY: Without `QDC_VIRTUAL_MODE_AWARE`, `Anonymous.modeInfoIdx` is the active union field.
        let target_idx = unsafe { target.Anonymous.modeInfoIdx };

        let source = lookup_source_mode(&modes, source_idx);
        let signal = lookup_target_signal(&modes, target_idx);
        let hz = rate(signal, current);
        let max = enum_modes(&device)
            .into_iter()
            .filter(|m| m.same_except_rate(current))
            .map(|m| m.hz)
            .max()
            .unwrap_or(current.hz);
        let (native_width, native_height) = desktop_preferred_mode(target);
        let name = target_name(target)
            .0
            .unwrap_or_else(|| format!("Display {}", displays.len() + 1));
        let (width, height, primary) = match source {
            Some(s) => (s.width, s.height, s.position.x == 0 && s.position.y == 0),
            None => (current.width, current.height, false),
        };
        displays.push(DisplayInfo {
            name,
            device,
            connection: connection(target.outputTechnology).to_string(),
            width: width as i32,
            height: height as i32,
            refresh_hz: hz,
            max_refresh_hz: max as i32,
            native_width: native_width as i32,
            native_height: native_height as i32,
            primary,
        });
    }
    Ok(displays)
}

/// Reads all active displays for `checklist_sources.rs` (`ChecklistSources::displays`).
pub fn read_checklist_displays() -> PlatformResult<Vec<DisplayInfo>> {
    read_scan_displays()
}

/// Reads the single independent primary desktop monitor for `checklist_sources.rs`
/// (`ChecklistSources::desktop_display`).
pub fn read_desktop_display() -> PlatformResult<Option<ChecklistDisplay>> {
    let (paths, modes) = query_display_config(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE)?;
    for path in refresh_candidates(&paths, &modes) {
        let Some(source) = lookup_source_mode(&modes, source_mode_index(path)) else {
            continue;
        };
        if source.position.x == 0 && source.position.y == 0 {
            return read_checklist_target(path, &source);
        }
    }
    Ok(None)
}

/// Reads the current and maximum offered refresh rate for the validated desktop display
/// (`ChecklistSources::display_refresh`).
pub fn read_display_refresh(display: &ChecklistDisplay) -> Option<DisplayRefreshRates> {
    let current = try_read_refresh_mode(&display.device, ENUM_CURRENT_SETTINGS)?;
    if current.dmPelsWidth != display.width || current.dmPelsHeight != display.height {
        return None;
    }
    let modes = enumerate_refresh_modes(&display.device);
    compare_refresh_rates(&current, &modes)
}

/// Convenience variant reading refresh rates by device name (against its current mode).
pub fn read_display_refresh_for_device(device: &str) -> Option<DisplayRefreshRates> {
    let current = try_read_refresh_mode(device, ENUM_CURRENT_SETTINGS)?;
    let modes = enumerate_refresh_modes(device);
    compare_refresh_rates(&current, &modes)
}

fn read_checklist_target(
    path: &DISPLAYCONFIG_PATH_INFO,
    source: &DISPLAYCONFIG_SOURCE_MODE,
) -> PlatformResult<Option<ChecklistDisplay>> {
    let target = &path.targetInfo;
    let conn = connection(target.outputTechnology);
    if DisplayInfo::is_virtual_connection(conn) {
        return Ok(None);
    }
    let (name, monitor_path) = target_name(target);
    if monitor_path.is_none() {
        return Ok(None);
    }
    let device = source_name(&path.sourceInfo)?;
    if device.trim().is_empty() {
        return Ok(None);
    }
    let (native_width, native_height) = desktop_preferred_mode(target);
    Ok(Some(ChecklistDisplay {
        device,
        name,
        connection: conn.to_string(),
        width: source.width,
        height: source.height,
        native_width,
        native_height,
    }))
}

fn refresh_candidates<'a>(
    paths: &'a [DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Vec<&'a DISPLAYCONFIG_PATH_INFO> {
    let mut sources: HashMap<(u32, i32, u32), usize> = HashMap::new();
    let mut targets: HashMap<(u32, i32, u32), usize> = HashMap::new();
    let mut positions: HashMap<(i32, i32), usize> = HashMap::new();

    for path in paths {
        if (path.flags & DISPLAY_PATH_ACTIVE) == 0 {
            continue;
        }
        let source = &path.sourceInfo;
        let target = &path.targetInfo;
        let source_key = (
            source.adapterId.LowPart,
            source.adapterId.HighPart,
            source.id,
        );
        let target_key = (
            target.adapterId.LowPart,
            target.adapterId.HighPart,
            target.id,
        );
        *sources.entry(source_key).or_default() += 1;
        *targets.entry(target_key).or_default() += 1;

        let Some(mode_info) = lookup_mode(
            modes,
            source_mode_index(path),
            DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
        ) else {
            return Vec::new();
        };
        let mode_key = (
            mode_info.adapterId.LowPart,
            mode_info.adapterId.HighPart,
            mode_info.id,
        );
        if mode_key != source_key {
            return Vec::new();
        }
        // SAFETY: `lookup_mode` verified `mode_info.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE`.
        let src_mode = unsafe { mode_info.Anonymous.sourceMode };
        *positions
            .entry((src_mode.position.x, src_mode.position.y))
            .or_default() += 1;
    }

    let mut out = Vec::new();
    for path in paths {
        if (path.flags & DISPLAY_PATH_ACTIVE) == 0 || !path.targetInfo.targetAvailable.as_bool() {
            continue;
        }
        let source = &path.sourceInfo;
        let target = &path.targetInfo;
        let source_key = (
            source.adapterId.LowPart,
            source.adapterId.HighPart,
            source.id,
        );
        let target_key = (
            target.adapterId.LowPart,
            target.adapterId.HighPart,
            target.id,
        );
        let Some(src_mode) = lookup_source_mode(modes, source_mode_index(path)) else {
            continue;
        };
        if sources.get(&source_key).copied() == Some(1)
            && targets.get(&target_key).copied() == Some(1)
            && positions
                .get(&(src_mode.position.x, src_mode.position.y))
                .copied()
                == Some(1)
        {
            out.push(path);
        }
    }
    out
}

fn source_mode_index(path: &DISPLAYCONFIG_PATH_INFO) -> u32 {
    // SAFETY: `modeInfoIdx` shares the same 32-bit storage as the virtual-mode bitfields.
    let raw = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
    if (path.flags & DISPLAY_PATH_SUPPORTS_VIRTUAL_MODE) == 0 {
        return raw;
    }
    let idx = raw >> 16;
    if idx == u16::MAX as u32 {
        MODE_IDX_INVALID
    } else {
        idx
    }
}

fn independent_screens() -> PlatformResult<Vec<Screen>> {
    let (paths, _) = query_display_config(QDC_ONLY_ACTIVE_PATHS)?;
    let mut by_device: BTreeMap<String, (String, Vec<DISPLAYCONFIG_PATH_TARGET_INFO>)> =
        BTreeMap::new();
    for path in paths {
        let device = source_name(&path.sourceInfo)?;
        if device.trim().is_empty() {
            continue;
        }
        let key = device.to_ascii_uppercase();
        by_device
            .entry(key)
            .or_insert_with(|| (device, Vec::new()))
            .1
            .push(path.targetInfo);
    }

    let mut screens = Vec::new();
    for (_, (device, targets)) in by_device {
        if targets.len() != 1 {
            continue;
        }
        let target = &targets[0];
        let (name, monitor) = target_name(target);
        if let Some(monitor_path) = monitor {
            screens.push(Screen {
                device,
                name,
                path: monitor_path,
                connection: connection(target.outputTechnology),
            });
        }
    }
    Ok(screens)
}

fn query_display_config(
    flags: QUERY_DISPLAY_CONFIG_FLAGS,
) -> PlatformResult<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    loop {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        // SAFETY: `path_count` and `mode_count` are valid out-pointers.
        let err = unsafe { GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count) };
        if err != ERROR_SUCCESS {
            return Err(PlatformError::other(format!(
                "Can't read the display configuration (error {}).",
                err.0
            )));
        }
        if path_count == 0 {
            return Ok((Vec::new(), Vec::new()));
        }

        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: `paths` and `modes` are sized to `path_count` and `mode_count` respectively;
        // `currenttopologyid` is `None` because `QDC_DATABASE_CURRENT` is not set.
        let err = unsafe {
            QueryDisplayConfig(
                flags,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if err == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if err != ERROR_SUCCESS {
            return Err(PlatformError::other(format!(
                "Can't read the display configuration (error {}).",
                err.0
            )));
        }
        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        return Ok((paths, modes));
    }
}

fn lookup_mode(
    modes: &[DISPLAYCONFIG_MODE_INFO],
    index: u32,
    expected_type: DISPLAYCONFIG_MODE_INFO_TYPE,
) -> Option<&DISPLAYCONFIG_MODE_INFO> {
    if index == MODE_IDX_INVALID {
        return None;
    }
    let mode = modes.get(index as usize)?;
    (mode.infoType == expected_type).then_some(mode)
}

fn lookup_source_mode(
    modes: &[DISPLAYCONFIG_MODE_INFO],
    index: u32,
) -> Option<DISPLAYCONFIG_SOURCE_MODE> {
    let mode = lookup_mode(modes, index, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)?;
    // SAFETY: `lookup_mode` verified `infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE`.
    Some(unsafe { mode.Anonymous.sourceMode })
}

fn lookup_target_signal(
    modes: &[DISPLAYCONFIG_MODE_INFO],
    index: u32,
) -> Option<DISPLAYCONFIG_VIDEO_SIGNAL_INFO> {
    let mode = lookup_mode(modes, index, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET)?;
    // SAFETY: `lookup_mode` verified `infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET`.
    Some(unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo })
}

fn source_name(source: &DISPLAYCONFIG_PATH_SOURCE_INFO) -> PlatformResult<String> {
    let mut request = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
            adapterId: source.adapterId,
            id: source.id,
        },
        ..Default::default()
    };
    // SAFETY: `DISPLAYCONFIG_SOURCE_DEVICE_NAME` is `#[repr(C)]` starting with `header`, and
    // deriving the pointer from `&raw mut request` preserves provenance over the entire struct.
    let err = unsafe {
        DisplayConfigGetDeviceInfo((&raw mut request).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>())
    };
    if err != 0 {
        return Err(PlatformError::other(format!(
            "Can't read a screen's name (error {err})."
        )));
    }
    Ok(wide_z_to_string(&request.viewGdiDeviceName))
}

fn desktop_preferred_mode(target: &DISPLAYCONFIG_PATH_TARGET_INFO) -> (u32, u32) {
    let mut request = DISPLAYCONFIG_TARGET_PREFERRED_MODE {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
            size: size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    // SAFETY: `DISPLAYCONFIG_TARGET_PREFERRED_MODE` is `#[repr(C)]` starting with `header`, and
    // deriving the pointer from `&raw mut request` preserves provenance over the entire struct.
    if unsafe {
        DisplayConfigGetDeviceInfo((&raw mut request).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>())
    } != 0
    {
        return (0, 0);
    }
    if target.rotation == DISPLAYCONFIG_ROTATION_ROTATE90
        || target.rotation == DISPLAYCONFIG_ROTATION_ROTATE270
    {
        (request.height, request.width)
    } else {
        (request.width, request.height)
    }
}

fn target_name(target: &DISPLAYCONFIG_PATH_TARGET_INFO) -> (Option<String>, Option<String>) {
    let mut request = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: target.adapterId,
            id: target.id,
        },
        ..Default::default()
    };
    // SAFETY: `DISPLAYCONFIG_TARGET_DEVICE_NAME` is `#[repr(C)]` starting with `header`, and
    // deriving the pointer from `&raw mut request` preserves provenance over the entire struct.
    if unsafe {
        DisplayConfigGetDeviceInfo((&raw mut request).cast::<DISPLAYCONFIG_DEVICE_INFO_HEADER>())
    } != 0
    {
        return (None, None);
    }
    let name = wide_z_to_string(&request.monitorFriendlyDeviceName);
    let path = wide_z_to_string(&request.monitorDevicePath);
    (
        (!name.is_empty()).then_some(name),
        (!path.is_empty()).then_some(path),
    )
}

fn rate(signal: Option<DISPLAYCONFIG_VIDEO_SIGNAL_INFO>, current: DisplayMode) -> f64 {
    if let Some(sig) = signal {
        let sync = sig.vSyncFreq;
        if sync.Denominator > 0 && sync.Numerator > sync.Denominator {
            return f64::from(sync.Numerator) / f64::from(sync.Denominator);
        }
    }
    f64::from(current.hz)
}

fn current_mode(device: &str) -> Option<DisplayMode> {
    try_read_refresh_mode(device, ENUM_CURRENT_SETTINGS).map(|dm| to_mode(&dm))
}

fn enum_modes(device: &str) -> Vec<DisplayMode> {
    enumerate_refresh_modes(device)
        .iter()
        .map(to_mode)
        .collect()
}

fn try_read_refresh_mode(device: &str, mode_num: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let wide = to_wide_z(device);
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `wide` is NUL-terminated UTF-16 and `dm.dmSize` is initialized to `size_of::<DEVMODEW>()`.
    // Flags = 0 excludes raw/rotated modes (compatible modes in current orientation only).
    let ok = unsafe {
        EnumDisplaySettingsExW(
            PCWSTR(wide.as_ptr()),
            mode_num,
            &mut dm,
            ENUM_DISPLAY_SETTINGS_FLAGS(0),
        )
    };
    ok.as_bool().then_some(dm)
}

fn enumerate_refresh_modes(device: &str) -> Vec<DEVMODEW> {
    let mut out = Vec::new();
    let mut index = 0u32;
    while let Some(dm) = try_read_refresh_mode(device, ENUM_DISPLAY_SETTINGS_MODE(index)) {
        out.push(dm);
        index = index.saturating_add(1);
    }
    out
}

fn to_mode(dm: &DEVMODEW) -> DisplayMode {
    // SAFETY: `EnumDisplaySettingsExW` fills `Anonymous2.dmDisplayFlags` for display devices.
    let display_flags = unsafe { dm.Anonymous2.dmDisplayFlags };
    DisplayMode {
        width: dm.dmPelsWidth,
        height: dm.dmPelsHeight,
        bits_per_pixel: dm.dmBitsPerPel,
        hz: dm.dmDisplayFrequency,
        flags: display_flags,
    }
}

/// Compares `current`'s refresh rate against all enumerated modes matching its shape.
/// Faithful port of `WindowsChecklistSources.CompareRefreshRates`.
pub fn compare_refresh_rates(
    current: &DEVMODEW,
    modes: &[DEVMODEW],
) -> Option<DisplayRefreshRates> {
    let shape_fields = DM_PELSWIDTH.0 | DM_PELSHEIGHT.0 | DM_BITSPERPEL.0 | DM_DISPLAYFLAGS.0;
    if (known_mode_shape(current) & shape_fields) != shape_fields
        || explicit_refresh_rate(current) == 0
    {
        return None;
    }

    // SAFETY: `dmDisplayFlags` is the display union member of `DEVMODEW`.
    let current_flags = unsafe { current.Anonymous2.dmDisplayFlags };
    let mut max_hz = 0u32;
    let mut incomplete_max_hz = 0u32;

    for mode in modes {
        let shape = known_mode_shape(mode);
        // SAFETY: `dmDisplayFlags` is the display union member of `DEVMODEW`.
        let mode_flags = unsafe { mode.Anonymous2.dmDisplayFlags };
        if ((shape & DM_PELSWIDTH.0) != 0 && mode.dmPelsWidth != current.dmPelsWidth)
            || ((shape & DM_PELSHEIGHT.0) != 0 && mode.dmPelsHeight != current.dmPelsHeight)
            || ((shape & DM_BITSPERPEL.0) != 0 && mode.dmBitsPerPel != current.dmBitsPerPel)
            || ((shape & DM_DISPLAYFLAGS.0) != 0
                && ((mode_flags ^ current_flags) & DM_INTERLACED.0) != 0)
        {
            continue;
        }

        let hz = explicit_refresh_rate(mode);
        if hz == 0 {
            return None;
        }
        if (shape & shape_fields) == shape_fields {
            max_hz = max_hz.max(hz);
        } else {
            incomplete_max_hz = incomplete_max_hz.max(hz);
        }
    }

    if max_hz >= current.dmDisplayFrequency && max_hz >= incomplete_max_hz {
        Some(DisplayRefreshRates {
            current_hz: current.dmDisplayFrequency,
            max_hz,
        })
    } else {
        None
    }
}

fn known_mode_shape(mode: &DEVMODEW) -> u32 {
    let mut fields = mode.dmFields.0;
    if mode.dmPelsWidth == 0 {
        fields &= !DM_PELSWIDTH.0;
    }
    if mode.dmPelsHeight == 0 {
        fields &= !DM_PELSHEIGHT.0;
    }
    if mode.dmBitsPerPel == 0 {
        fields &= !DM_BITSPERPEL.0;
    }
    fields
}

fn explicit_refresh_rate(mode: &DEVMODEW) -> u32 {
    if (mode.dmFields.0 & DM_DISPLAYFREQUENCY.0) != 0 && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        0
    }
}

fn change_mode(device: &str, mode: DisplayMode, flags: CDS_TYPE) -> DISP_CHANGE {
    let wide = to_wide_z(device);
    let dm = devmode_of(mode);
    // SAFETY: `wide` is NUL-terminated UTF-16, `dm.dmSize` is `size_of::<DEVMODEW>()`, and
    // `hwnd` / `lparam` are `None` per `ChangeDisplaySettingsExW` docs.
    unsafe { ChangeDisplaySettingsExW(PCWSTR(wide.as_ptr()), Some(&dm), None, flags, None) }
}

fn devmode_of(mode: DisplayMode) -> DEVMODEW {
    DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmFields: DM_BITSPERPEL
            | DM_PELSWIDTH
            | DM_PELSHEIGHT
            | DM_DISPLAYFLAGS
            | DM_DISPLAYFREQUENCY,
        dmBitsPerPel: mode.bits_per_pixel,
        dmPelsWidth: mode.width,
        dmPelsHeight: mode.height,
        Anonymous2: DEVMODEW_1 {
            dmDisplayFlags: mode.flags,
        },
        dmDisplayFrequency: mode.hz,
        ..Default::default()
    }
}

fn switch_mode<FChange, FCurrent, FSame>(
    name: &str,
    before: DisplayMode,
    hz: u32,
    mut change: FChange,
    mut current: FCurrent,
    mut same_monitor: FSame,
) -> PlatformResult<()>
where
    FChange: FnMut(DisplayMode, CDS_TYPE) -> DISP_CHANGE,
    FCurrent: FnMut() -> Option<DisplayMode>,
    FSame: FnMut() -> bool,
{
    let target = DisplayMode { hz, ..before };
    check_disp_change(change(target, CDS_TEST), name, hz)?;
    if !same_monitor() || !matches_mode(current(), before) {
        return Err(PlatformError::other(format!(
            "{name}'s display mode changed before Zeroframe could switch its rate."
        )));
    }

    let failure = match check_disp_change(change(target, CDS_UPDATEREGISTRY), name, hz) {
        Ok(()) => {
            if same_monitor() && matches_mode(current(), target) {
                return Ok(());
            }
            format!("{name} did not switch to {hz} Hz with its previous display mode.")
        }
        Err(err) => err.to_string(),
    };

    let rollback_failure: Option<String> = if !same_monitor() {
        Some("the monitor is no longer on the same independent display output".to_string())
    } else {
        match check_disp_change(change(before, CDS_UPDATEREGISTRY), name, before.hz) {
            Ok(()) => {
                if same_monitor() && matches_mode(current(), before) {
                    None
                } else {
                    Some("Windows did not report the previous mode".to_string())
                }
            }
            Err(err) => Some(err.to_string()),
        }
    };

    match rollback_failure {
        None => Err(PlatformError::other(format!(
            "{failure} Zeroframe verified the previous mode was restored."
        ))),
        Some(reason) => Err(PlatformError::other(format!(
            "{failure} Zeroframe could not verify restoration of the previous mode: {}. Check Windows display settings and retry undo.",
            reason.trim_end_matches('.')
        ))),
    }
}

fn matches_mode(current: Option<DisplayMode>, expected: DisplayMode) -> bool {
    current.is_some_and(|mode| mode.same_except_rate(expected) && mode.hz == expected.hz)
}

fn check_disp_change(result: DISP_CHANGE, device: &str, hz: u32) -> PlatformResult<()> {
    if result == DISP_CHANGE_SUCCESSFUL {
        return Ok(());
    }
    let why = if result == DISP_CHANGE_RESTART {
        "Windows can only switch it after a restart".to_string()
    } else if result == DISP_CHANGE_BADMODE {
        "the mode isn't supported".to_string()
    } else if result == DISP_CHANGE_FAILED {
        "the display driver refused it".to_string()
    } else if result == DISP_CHANGE_NOTUPDATED {
        "Windows couldn't save it to the user profile".to_string()
    } else {
        format!("Windows returned {}", result.0)
    };
    Err(PlatformError::other(format!(
        "Couldn't set {device} to {hz} Hz: {why}."
    )))
}

fn connection(technology: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> &'static str {
    match technology {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => "VGA",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => "DVI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => "HDMI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => "DisplayPort",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL => "Internal",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => "Miracast",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED => "Indirect",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL => "Virtual",
        _ => "Other",
    }
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mode(hz: u32) -> DisplayMode {
        DisplayMode {
            width: 2560,
            height: 1440,
            bits_per_pixel: 32,
            hz,
            flags: 0,
        }
    }

    #[test]
    fn switch_mode_succeeds_after_test_and_live_verification() {
        let before = sample_mode(60);
        let live = std::cell::Cell::new(before);
        let mut calls = Vec::new();
        switch_mode(
            "Monitor 1",
            before,
            240,
            |mode, flags| {
                calls.push((mode.hz, flags));
                if flags == CDS_UPDATEREGISTRY {
                    live.set(mode);
                }
                DISP_CHANGE_SUCCESSFUL
            },
            || Some(live.get()),
            || true,
        )
        .unwrap();
        assert_eq!(calls, vec![(240, CDS_TEST), (240, CDS_UPDATEREGISTRY)]);
    }

    #[test]
    fn switch_mode_rolls_back_when_readback_does_not_match() {
        let before = sample_mode(60);
        let live = std::cell::Cell::new(before);
        let mut calls = Vec::new();
        let err = switch_mode(
            "Monitor 1",
            before,
            240,
            |mode, flags| {
                calls.push((mode.hz, flags));
                if flags == CDS_UPDATEREGISTRY && mode.hz == 240 {
                    live.set(DisplayMode {
                        width: 1920,
                        ..mode
                    });
                } else if flags == CDS_UPDATEREGISTRY && mode.hz == 60 {
                    live.set(before);
                }
                DISP_CHANGE_SUCCESSFUL
            },
            || Some(live.get()),
            || true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("previous mode was restored"));
        assert_eq!(
            calls,
            vec![
                (240, CDS_TEST),
                (240, CDS_UPDATEREGISTRY),
                (60, CDS_UPDATEREGISTRY),
            ]
        );
    }

    #[test]
    fn switch_mode_reports_unverified_rollback_when_rollback_fails() {
        let before = sample_mode(60);
        let err = switch_mode(
            "Monitor 1",
            before,
            240,
            |mode, flags| {
                if flags == CDS_TEST {
                    DISP_CHANGE_SUCCESSFUL
                } else if mode.hz == 240 {
                    DISP_CHANGE_FAILED
                } else {
                    DISP_CHANGE_BADMODE
                }
            },
            || Some(before),
            || true,
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("could not verify restoration of the previous mode")
        );
    }

    #[test]
    fn compare_refresh_rates_picks_max_matching_shape() {
        let current = devmode_of(sample_mode(60));
        let modes = vec![
            devmode_of(sample_mode(60)),
            devmode_of(sample_mode(144)),
            devmode_of(sample_mode(240)),
            devmode_of(DisplayMode {
                width: 1920,
                height: 1080,
                bits_per_pixel: 32,
                hz: 360,
                flags: 0,
            }),
        ];
        assert_eq!(
            compare_refresh_rates(&current, &modes),
            Some(DisplayRefreshRates {
                current_hz: 60,
                max_hz: 240,
            })
        );
    }

    #[test]
    fn read_scan_displays_works_read_only() {
        let _ = read_scan_displays().unwrap();
    }
}
