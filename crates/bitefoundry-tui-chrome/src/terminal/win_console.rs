//! Windows ConPTY console input mode management (QuickEdit suppression and restore).
//!
//! All `unsafe` FFI calls in `bitefoundry-tui-chrome` are strictly confined to this
//! module, `src/terminal/event_reader.rs` and (Unix) `src/terminal/sigint.rs`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_EXTENDED_FLAGS, ENABLE_MOUSE_INPUT,
    ENABLE_QUICK_EDIT_MODE, ENABLE_WINDOW_INPUT, STD_INPUT_HANDLE,
};

/// Raw-mode + ConPTY mouse capture console input mode (`0x0098`):
/// enables `ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS`,
/// explicitly clearing `ENABLE_QUICK_EDIT_MODE`, `ENABLE_VIRTUAL_TERMINAL_INPUT`,
/// `ENABLE_LINE_INPUT`, `ENABLE_ECHO_INPUT`, and `ENABLE_PROCESSED_INPUT`.
pub(crate) const TUI_MOUSE_CAPTURE_MODE: u32 =
    ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS;

static HAS_SAVED_MODE: AtomicBool = AtomicBool::new(false);
static SAVED_MODE: AtomicU32 = AtomicU32::new(0);

/// Raw-mode console input mode when mouse capture is toggled off (`Alt+M`):
/// keeps raw keyboard + window resize events active while restoring QuickEdit selection.
pub(crate) fn mouse_released_mode(orig_mode: Option<u32>) -> u32 {
    let quick_edit = orig_mode.map_or(ENABLE_QUICK_EDIT_MODE, |m| m & ENABLE_QUICK_EDIT_MODE);
    ENABLE_WINDOW_INPUT | ENABLE_EXTENDED_FLAGS | quick_edit
}

/// Computes the restored console input mode flags from the snapshotted original mode,
/// always setting `ENABLE_EXTENDED_FLAGS` so `SetConsoleMode` honors QuickEdit bits.
pub(crate) const fn restore_console_mode_flags(orig_mode: u32) -> u32 {
    orig_mode | ENABLE_EXTENDED_FLAGS
}

fn std_input_handle() -> Option<HANDLE> {
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(handle)
    }
}

/// Snapshots the current Windows console input mode flags from `STD_INPUT_HANDLE` and
/// records the first snapshot globally for panic-safe restoration.
pub(crate) fn snapshot_console_mode() -> Option<u32> {
    let handle = std_input_handle()?;
    let mut mode = 0u32;
    let ok = unsafe { GetConsoleMode(handle, &mut mode) };
    if ok != 0 {
        if !HAS_SAVED_MODE.swap(true, Ordering::AcqRel) {
            SAVED_MODE.store(mode, Ordering::Release);
        }
        Some(mode)
    } else {
        None
    }
}

/// Suppresses QuickEdit and enforces ConPTY mouse + window input mode.
pub(crate) fn enforce_windows_mouse_capture() {
    if let Some(handle) = std_input_handle() {
        let _ = unsafe { SetConsoleMode(handle, TUI_MOUSE_CAPTURE_MODE) };
    }
}

/// Releases mouse capture while preserving raw keyboard input and restoring QuickEdit.
pub(crate) fn release_windows_mouse_capture(orig_mode: Option<u32>) {
    if let Some(handle) = std_input_handle() {
        let mode = mouse_released_mode(orig_mode);
        let _ = unsafe { SetConsoleMode(handle, mode) };
    }
}

/// Restores `orig_mode` (or the globally snapshotted mode if `orig_mode` is `None`).
pub(crate) fn restore_console_mode(orig_mode: Option<u32>) {
    let mode = orig_mode.or_else(|| {
        if HAS_SAVED_MODE.load(Ordering::Acquire) {
            Some(SAVED_MODE.load(Ordering::Acquire))
        } else {
            None
        }
    });
    if let (Some(handle), Some(mode)) = (std_input_handle(), mode) {
        let _ = unsafe { SetConsoleMode(handle, restore_console_mode_flags(mode)) };
    }
}

/// Restores the globally snapshotted console mode if one was captured.
///
/// Safe to invoke inside `std::panic::set_hook` even under `panic = "abort"`.
pub(crate) fn restore_saved_console_mode() {
    restore_console_mode(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_mouse_capture_and_release_mode_bits_are_accurate() {
        // 0x0098 = ENABLE_WINDOW_INPUT (0x0008) | ENABLE_MOUSE_INPUT (0x0010) | ENABLE_EXTENDED_FLAGS (0x0080)
        assert_eq!(TUI_MOUSE_CAPTURE_MODE, 0x0098);
        assert_eq!(TUI_MOUSE_CAPTURE_MODE & ENABLE_QUICK_EDIT_MODE, 0);
        assert_eq!(TUI_MOUSE_CAPTURE_MODE & 0x0200, 0); // ENABLE_VIRTUAL_TERMINAL_INPUT cleared

        let released = mouse_released_mode(Some(0x00F7));
        assert_eq!(released & ENABLE_MOUSE_INPUT, 0);
        assert_ne!(released & ENABLE_QUICK_EDIT_MODE, 0);
        assert_ne!(released & ENABLE_EXTENDED_FLAGS, 0);
        assert_eq!(released & 0x0002, 0); // ENABLE_LINE_INPUT stays cleared

        let restored = restore_console_mode_flags(0x0040);
        assert_eq!(restored, ENABLE_QUICK_EDIT_MODE | ENABLE_EXTENDED_FLAGS);
    }
}
