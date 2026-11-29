//! Windows ConPTY console input mode management and VT probe RAII restore guard.

/// Win32 `ENABLE_QUICK_EDIT_MODE` console input flag (`0x0040`).
pub const WIN_ENABLE_QUICK_EDIT_MODE: u32 = 0x0040;

/// Win32 `ENABLE_EXTENDED_FLAGS` console input flag (`0x0080`).
pub const WIN_ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

/// Win32 `ENABLE_VIRTUAL_TERMINAL_INPUT` console input flag (`0x0200`).
pub const WIN_ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;

/// Restores Windows console input mode while always setting `ENABLE_EXTENDED_FLAGS` (`0x0080`)
/// and clearing `ENABLE_QUICK_EDIT_MODE` (`0x0040`) so mouse capture is never clobbered by QuickEdit.
pub fn restore_windows_console_mode_flags(prev_mode: u32) -> u32 {
    (prev_mode | WIN_ENABLE_EXTENDED_FLAGS) & !WIN_ENABLE_QUICK_EDIT_MODE
}

/// Core Windows probe lifecycle: enables `ENABLE_VIRTUAL_TERMINAL_INPUT` via RAII guard BEFORE
/// writing/flushing `query`, reads the reply, and deterministically restores console mode on drop.
#[cfg(any(windows, test))]
pub(crate) fn execute_windows_probe_with_hooks<W, SetMode, ReadReply>(
    prev_mode: u32,
    query: &str,
    writer: &mut W,
    mut set_mode: SetMode,
    read_reply: ReadReply,
) -> String
where
    W: std::io::Write,
    SetMode: FnMut(u32),
    ReadReply: FnOnce() -> Vec<u8>,
{
    struct ModeRestore<'a, F: FnMut(u32)> {
        prev_mode: u32,
        set_mode: &'a mut F,
    }
    impl<F: FnMut(u32)> Drop for ModeRestore<'_, F> {
        fn drop(&mut self) {
            (self.set_mode)(restore_windows_console_mode_flags(self.prev_mode));
        }
    }

    let probe_mode =
        restore_windows_console_mode_flags(prev_mode) | WIN_ENABLE_VIRTUAL_TERMINAL_INPUT;
    let restored_mode = restore_windows_console_mode_flags(prev_mode);
    let _restore = if prev_mode != probe_mode || prev_mode != restored_mode {
        set_mode(probe_mode);
        Some(ModeRestore {
            prev_mode,
            set_mode: &mut set_mode,
        })
    } else {
        None
    };

    if writer.write_all(query.as_bytes()).is_err() || writer.flush().is_err() {
        return String::new();
    }

    let bytes = read_reply();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes `query` to stdout and reads ConPTY VT reply `KEY_EVENT` bytes until `is_complete`
/// returns `true` or `timeout` elapses, draining any trailing reply events and restoring the
/// console input mode via RAII.
#[cfg(windows)]
pub(crate) fn write_and_read_windows_probe<F>(
    query: &str,
    timeout: std::time::Duration,
    is_complete: F,
) -> String
where
    F: Fn(&[u8]) -> bool,
{
    use std::time::Instant;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // -10i32 as u32
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const KEY_EVENT: u16 = 0x0001;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeyEventRecord {
        b_key_down: i32,
        w_repeat_count: u16,
        w_virtual_key_code: u16,
        w_virtual_scan_code: u16,
        u_char: u16,
        dw_control_key_state: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputEventUnion {
        key_event: KeyEventRecord,
        _pad: [u32; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct InputRecord {
        event_type: u16,
        _padding: u16,
        event: InputEventUnion,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut std::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn GetNumberOfConsoleInputEvents(
            h_console_input: isize,
            lpc_number_of_events: *mut u32,
        ) -> i32;
        fn PeekConsoleInputW(
            h_console_input: isize,
            lp_buffer: *mut InputRecord,
            n_length: u32,
            lp_number_of_events_read: *mut u32,
        ) -> i32;
        fn ReadConsoleInputW(
            h_console_input: isize,
            lp_buffer: *mut InputRecord,
            n_length: u32,
            lp_number_of_events_read: *mut u32,
        ) -> i32;
    }

    struct OwnedHandle(Option<isize>);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if let Some(h) = self.0 {
                unsafe {
                    CloseHandle(h);
                }
            }
        }
    }

    const CONIN_WIDE: [u16; 7] = [
        b'C' as u16,
        b'O' as u16,
        b'N' as u16,
        b'I' as u16,
        b'N' as u16,
        b'$' as u16,
        0,
    ];
    let conin = unsafe {
        CreateFileW(
            CONIN_WIDE.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            0,
        )
    };
    let (handle, _owned_handle) = if conin != 0 && conin != INVALID_HANDLE_VALUE {
        (conin, OwnedHandle(Some(conin)))
    } else {
        let std_in = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        (std_in, OwnedHandle(None))
    };
    if handle == 0 || handle == INVALID_HANDLE_VALUE {
        return String::new();
    }

    let mut prev_mode = 0u32;
    if unsafe { GetConsoleMode(handle, &mut prev_mode) } == 0 {
        return String::new();
    }

    let mut stdout = std::io::stdout();
    execute_windows_probe_with_hooks(
        prev_mode,
        query,
        &mut stdout,
        |mode| {
            let _ = unsafe { SetConsoleMode(handle, mode) };
        },
        || {
            let deadline = Instant::now() + timeout;
            let mut out = Vec::with_capacity(256);
            let mut records = [InputRecord {
                event_type: 0,
                _padding: 0,
                event: InputEventUnion { _pad: [0; 4] },
            }; 64];

            while out.len() < 4096 {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let wait_ms = remaining.as_millis().min(u32::MAX as u128) as u32;
                if wait_ms == 0 {
                    break;
                }
                let wait_res = unsafe { WaitForSingleObject(handle, wait_ms) };
                if wait_res != WAIT_OBJECT_0 {
                    break;
                }
                let mut avail = 0u32;
                if unsafe { GetNumberOfConsoleInputEvents(handle, &mut avail) } == 0 || avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(records.len()) as u32;
                let mut read_count = 0u32;
                if unsafe {
                    ReadConsoleInputW(handle, records.as_mut_ptr(), to_read, &mut read_count)
                } == 0
                    || read_count == 0
                {
                    break;
                }
                for rec in &records[..read_count as usize] {
                    if rec.event_type == KEY_EVENT {
                        let ke = unsafe { rec.event.key_event };
                        if ke.b_key_down != 0 && ke.u_char != 0 && ke.u_char <= 0x7f {
                            out.push(ke.u_char as u8);
                        }
                    }
                }
                if is_complete(&out) {
                    break;
                }
            }

            // Non-blocking drain of any trailing KEY_EVENT bytes from the probe burst
            // so nothing leaks into EventStream.
            for _ in 0..8 {
                if unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0 {
                    break;
                }
                let mut avail = 0u32;
                if unsafe { GetNumberOfConsoleInputEvents(handle, &mut avail) } == 0 || avail == 0 {
                    break;
                }
                let to_peek = (avail as usize).min(records.len()) as u32;
                let mut peeked = 0u32;
                if unsafe { PeekConsoleInputW(handle, records.as_mut_ptr(), to_peek, &mut peeked) }
                    == 0
                    || peeked == 0
                {
                    break;
                }
                let key_prefix = records[..peeked as usize]
                    .iter()
                    .take_while(|rec| rec.event_type == KEY_EVENT)
                    .count() as u32;
                if key_prefix == 0 {
                    break;
                }
                let mut read_count = 0u32;
                if unsafe {
                    ReadConsoleInputW(handle, records.as_mut_ptr(), key_prefix, &mut read_count)
                } == 0
                    || read_count == 0
                {
                    break;
                }
                for rec in &records[..read_count as usize] {
                    if rec.event_type == KEY_EVENT {
                        let ke = unsafe { rec.event.key_event };
                        if ke.b_key_down != 0
                            && ke.u_char != 0
                            && ke.u_char <= 0x7f
                            && out.len() < 4096
                        {
                            out.push(ke.u_char as u8);
                        }
                    }
                }
            }

            out
        },
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn test_windows_console_mode_restore_bits_clear_quick_edit_and_set_extended_flags() {
        let restored = restore_windows_console_mode_flags(0x0040 | 0x0018);
        assert_eq!(
            restored & WIN_ENABLE_EXTENDED_FLAGS,
            WIN_ENABLE_EXTENDED_FLAGS
        );
        assert_eq!(restored & WIN_ENABLE_QUICK_EDIT_MODE, 0);
        assert_eq!(restored & 0x0018, 0x0018);

        assert_eq!(
            restore_windows_console_mode_flags(0),
            WIN_ENABLE_EXTENDED_FLAGS
        );
    }

    #[test]
    fn test_probe_vt_mode_enabled_before_query_write_and_restored() {
        struct TraceWriter {
            events: Rc<RefCell<Vec<String>>>,
            written: Vec<u8>,
        }
        impl std::io::Write for TraceWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.events.borrow_mut().push("write_query".to_string());
                self.written.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.events.borrow_mut().push("flush".to_string());
                Ok(())
            }
        }

        let events: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let set_modes: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(Vec::new()));
        let mut writer = TraceWriter {
            events: Rc::clone(&events),
            written: Vec::new(),
        };

        let prev_mode = WIN_ENABLE_QUICK_EDIT_MODE | 0x0018;
        let reply = execute_windows_probe_with_hooks(
            prev_mode,
            "\x1b[16t\x1b[c",
            &mut writer,
            |mode| {
                events.borrow_mut().push(format!("set_mode:0x{mode:04x}"));
                set_modes.borrow_mut().push(mode);
            },
            || {
                events.borrow_mut().push("read_reply".to_string());
                b"\x1b[6;20;10t\x1b[?61;4c".to_vec()
            },
        );

        assert_eq!(reply, "\x1b[6;20;10t\x1b[?61;4c");
        assert_eq!(writer.written, b"\x1b[16t\x1b[c");

        let log = events.borrow();
        assert_eq!(log.len(), 5, "unexpected event order: {log:?}");
        assert!(log[0].starts_with("set_mode:"));
        assert_eq!(log[1], "write_query");
        assert_eq!(log[2], "flush");
        assert_eq!(log[3], "read_reply");
        assert!(log[4].starts_with("set_mode:"));

        let modes = set_modes.borrow();
        assert_eq!(modes.len(), 2);
        assert_ne!(modes[0] & WIN_ENABLE_VIRTUAL_TERMINAL_INPUT, 0);
        assert_ne!(modes[0] & WIN_ENABLE_EXTENDED_FLAGS, 0);
        assert_eq!(modes[0] & WIN_ENABLE_QUICK_EDIT_MODE, 0);
        assert_eq!(modes[1] & WIN_ENABLE_VIRTUAL_TERMINAL_INPUT, 0);
        assert_ne!(modes[1] & WIN_ENABLE_EXTENDED_FLAGS, 0);
        assert_eq!(modes[1] & WIN_ENABLE_QUICK_EDIT_MODE, 0);
    }
}
