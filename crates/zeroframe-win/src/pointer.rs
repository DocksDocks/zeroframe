//! Windows pointer acceleration and speed adapter (`SystemParametersInfoW`).
//! Faithful Rust port of `WindowsPointer` in `Zeroframe.Core/Platform/Windows/WindowsUserSettings.cs`.

use std::ffi::c_void;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETMOUSE, SPI_GETMOUSESPEED, SPI_SETMOUSE, SPI_SETMOUSESPEED, SPIF_SENDCHANGE,
    SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use zeroframe_core::platform::{PlatformError, PlatformResult, Pointer, PointerState};

/// Pointer settings through `SystemParametersInfoW`. Writes go to the user profile
/// (`SPIF_UPDATEINIFILE`) and are broadcast (`SPIF_SENDCHANGE`), so they take effect at once.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsPointer;

impl WindowsPointer {
    pub const fn new() -> Self {
        Self
    }
}

impl Pointer for WindowsPointer {
    fn get(&self) -> PlatformResult<PointerState> {
        let mut mouse = [0i32; 3];
        let mut speed = 0u32;

        // SAFETY: `SPI_GETMOUSE` writes three `i32` values (threshold1, threshold2, acceleration)
        // into the caller-supplied `[i32; 3]` buffer.
        unsafe {
            SystemParametersInfoW(
                SPI_GETMOUSE,
                0,
                Some(mouse.as_mut_ptr().cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .map_err(|e| PlatformError::other(format!("Couldn't read mouse acceleration: {e}")))?;

        // SAFETY: `SPI_GETMOUSESPEED` writes a single `u32` (1..=20) into `&mut speed`.
        unsafe {
            SystemParametersInfoW(
                SPI_GETMOUSESPEED,
                0,
                Some((&mut speed as *mut u32).cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .map_err(|e| PlatformError::other(format!("Couldn't read pointer speed: {e}")))?;

        Ok(PointerState { mouse, speed })
    }

    fn set(&self, state: &PointerState) -> PlatformResult<()> {
        if !(1..=20).contains(&state.speed) {
            return Err(PlatformError::invalid_data("Pointer speed must be 1-20."));
        }

        let flags = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
        let mut mouse = state.mouse;

        // SAFETY: `SPI_SETMOUSE` reads three `i32` values from the `[i32; 3]` buffer.
        unsafe {
            SystemParametersInfoW(
                SPI_SETMOUSE,
                0,
                Some(mouse.as_mut_ptr().cast::<c_void>()),
                flags,
            )
        }
        .map_err(|e| PlatformError::other(format!("Couldn't set mouse acceleration: {e}")))?;

        // SAFETY: Per Win32 documentation, `SPI_SETMOUSESPEED` takes the integer speed value
        // itself cast to `pvParam`, not a pointer to it.
        unsafe {
            SystemParametersInfoW(
                SPI_SETMOUSESPEED,
                0,
                Some(state.speed as usize as *mut c_void),
                flags,
            )
        }
        .map_err(|e| PlatformError::other(format!("Couldn't set pointer speed: {e}")))?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_out_of_range_speed_without_calling_win32() {
        let pointer = WindowsPointer::new();
        let low = PointerState {
            mouse: [0, 0, 0],
            speed: 0,
        };
        let high = PointerState {
            mouse: [0, 0, 0],
            speed: 21,
        };
        assert!(matches!(
            pointer.set(&low),
            Err(PlatformError::InvalidData(_))
        ));
        assert!(matches!(
            pointer.set(&high),
            Err(PlatformError::InvalidData(_))
        ));
    }

    #[test]
    fn get_returns_valid_pointer_speed_read_only() {
        let state = WindowsPointer::new().get().unwrap();
        assert!((1..=20).contains(&state.speed));
    }
}
