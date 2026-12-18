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

#[cfg(any(windows, test))]
const KEY_EVENT: u16 = 0x0001;

#[cfg(any(windows, test))]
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

#[cfg(any(windows, test))]
#[repr(C)]
#[derive(Clone, Copy)]
union InputEventUnion {
    key_event: KeyEventRecord,
    _pad: [u32; 4],
}

#[cfg(any(windows, test))]
#[repr(C)]
#[derive(Clone, Copy)]
struct InputRecord {
    event_type: u16,
    _padding: u16,
    event: InputEventUnion,
}

#[cfg(any(windows, test))]
fn ascii_key(record: &InputRecord) -> Option<u8> {
    if record.event_type != KEY_EVENT {
        return None;
    }
    // SAFETY: KEY_EVENT selects the key_event member of INPUT_RECORD.
    let key = unsafe { record.event.key_event };
    (key.b_key_down != 0 && (1..=0x7f).contains(&key.u_char)).then_some(key.u_char as u8)
}

#[cfg(any(windows, test))]
#[derive(Clone, Default)]
struct ProbeInput {
    out: Vec<u8>,
    frame: Vec<u8>,
    pending: Vec<InputRecord>,
}

#[cfg(any(windows, test))]
fn partition_probe_records(
    records: &[InputRecord],
    probe: &mut ProbeInput,
    is_complete: impl Fn(&[u8]) -> bool,
) -> (usize, Vec<InputRecord>) {
    let mut put_back = Vec::new();
    for (i, record) in records.iter().enumerate() {
        let byte = ascii_key(record);
        if probe.frame.is_empty() && byte != Some(0x1b) {
            put_back.push(*record);
            continue;
        }
        if byte == Some(0x1b)
            && !probe.frame.starts_with(b"\x1b_G")
            && !probe.frame.starts_with(b"\x1bP>|")
        {
            put_back.append(&mut probe.pending);
            probe.frame.clear();
        }
        // Keep the original records until we can distinguish a reply from e.g. an arrow key.
        probe.pending.push(*record);
        let Some(byte) = byte else { continue };
        probe.frame.push(byte);
        let frame = probe.frame.as_slice();
        let reply = match frame {
            b"\x1b" | b"\x1b[" | b"\x1b_" | b"\x1bP" | b"\x1bP>" => continue,
            [0x1b, b'[', b'?' | b'4' | b'6', ..] => match byte {
                b'0'..=b'9' | b';' | b'?' => continue,
                b'c' | b't' => true,
                _ => false,
            },
            [0x1b, b'_', b'G', ..] | [0x1b, b'P', b'>', b'|', ..] => {
                if byte != 7 && !frame.ends_with(b"\x1b\\") {
                    continue;
                }
                true
            }
            _ => false,
        };
        if reply {
            probe.out.extend_from_slice(frame);
            probe.pending.retain(|r| ascii_key(r).is_none());
        }
        put_back.append(&mut probe.pending);
        probe.frame.clear();
        if reply && is_complete(&probe.out) {
            return (i + 1, put_back);
        }
    }
    (records.len(), put_back)
}

use crossterm::event::Event;

thread_local! {
    static BUFFERED: std::cell::RefCell<Vec<Event>> = const { std::cell::RefCell::new(Vec::new()) };
    static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opt in around a startup probe on the calling thread. EventReader drains these
/// events at spawn. Direct poll loops should call take_buffered_events first.
#[must_use]
pub fn register_event_consumer() -> impl Drop {
    struct Registration(bool, std::marker::PhantomData<*mut ()>);
    impl Drop for Registration {
        fn drop(&mut self) {
            REGISTERED.set(self.0);
        }
    }
    Registration(REGISTERED.replace(true), std::marker::PhantomData)
}

pub fn take_buffered_events() -> Vec<Event> {
    BUFFERED.take()
}

#[cfg(any(windows, test))]
fn buffer_input(records: &[InputRecord]) -> bool {
    use crossterm::event::{
        KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers as M, MouseButton as MB, MouseEvent,
        MouseEventKind as MK,
    };
    if !REGISTERED.get() {
        return false;
    }
    let modifiers = |bits: u32| {
        let mut m = M::empty();
        m.set(M::SHIFT, bits & 16 != 0);
        m.set(M::CONTROL, bits & 12 != 0);
        m.set(M::ALT, bits & 3 != 0);
        m
    };
    let mut high = None;
    let mut pressed = 0;
    BUFFERED.with_borrow_mut(|events| {
        for record in records {
            // SAFETY: the event type selects the initialized fields of the console union.
            let event = match record.event_type {
                KEY_EVENT => {
                    let key = unsafe { record.event.key_event };
                    let mods = modifiers(key.dw_control_key_state);
                    let code = match key.w_virtual_key_code {
                        8 => K::Backspace,
                        9 if mods.contains(M::SHIFT) => K::BackTab,
                        9 => K::Tab,
                        13 => K::Enter,
                        27 => K::Esc,
                        33 => K::PageUp,
                        34 => K::PageDown,
                        35 => K::End,
                        36 => K::Home,
                        37 => K::Left,
                        38 => K::Up,
                        39 => K::Right,
                        40 => K::Down,
                        45 => K::Insert,
                        46 => K::Delete,
                        v @ 112..=135 => K::F((v - 111) as u8),
                        v @ 65..=90 if mods.contains(M::CONTROL) && key.u_char < 32 => {
                            K::Char((v as u8).to_ascii_lowercase() as char)
                        }
                        _ => match key.u_char {
                            0 => continue,
                            8 => K::Backspace,
                            9 => K::Tab,
                            13 => K::Enter,
                            27 => K::Esc,
                            u @ 0xd800..=0xdbff => {
                                high = Some(u);
                                continue;
                            }
                            u => K::Char(
                                char::decode_utf16(high.take().into_iter().chain([u]))
                                    .next()
                                    .expect("one unit")
                                    .unwrap_or(char::REPLACEMENT_CHARACTER),
                            ),
                        },
                    };
                    let kind = if key.b_key_down != 0 {
                        KeyEventKind::Press
                    } else {
                        KeyEventKind::Release
                    };
                    let ev = Event::Key(KeyEvent::new_with_kind(code, mods, kind));
                    events.extend(std::iter::repeat_n(
                        ev,
                        usize::from(key.w_repeat_count.max(1)),
                    ));
                    continue;
                }
                2 => {
                    let [xy, buttons, ctrl, flags] = unsafe { record.event._pad };
                    let mask = buttons & 7;
                    let button = match (mask ^ pressed) | mask {
                        1 => MB::Left,
                        2 => MB::Right,
                        _ => MB::Middle,
                    };
                    let kind = match flags {
                        4 if buttons as i32 > 0 => MK::ScrollUp,
                        4 => MK::ScrollDown,
                        8 if buttons as i32 > 0 => MK::ScrollRight,
                        8 => MK::ScrollLeft,
                        1 if mask == 0 => MK::Moved,
                        1 => MK::Drag(button),
                        _ if mask == 0 => MK::Up(button),
                        _ => MK::Down(button),
                    };
                    pressed = mask;
                    Event::Mouse(MouseEvent {
                        kind,
                        column: xy as u16,
                        row: (xy >> 16) as u16,
                        modifiers: modifiers(ctrl),
                    })
                }
                4 => {
                    let xy = unsafe { record.event._pad[0] };
                    Event::Resize(xy as u16, (xy >> 16) as u16)
                }
                16 => {
                    if unsafe { record.event._pad[0] } != 0 {
                        Event::FocusGained
                    } else {
                        Event::FocusLost
                    }
                }
                _ => continue,
            };
            events.push(event);
        }
    });
    true
}

/// Reads only through the final reply record and restores console mode via RAII.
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
        fn WriteConsoleInputW(
            h_console_input: isize,
            lp_buffer: *const InputRecord,
            n_length: u32,
            lp_number_of_events_written: *mut u32,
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
    let mut put_back = Vec::new();
    let reply = execute_windows_probe_with_hooks(
        prev_mode,
        query,
        &mut stdout,
        |mode| {
            let _ = unsafe { SetConsoleMode(handle, mode) };
        },
        || {
            let deadline = Instant::now() + timeout;
            let mut probe = ProbeInput::default();
            let mut records = [InputRecord {
                event_type: 0,
                _padding: 0,
                event: InputEventUnion { _pad: [0; 4] },
            }; 64];

            while probe.out.len() + probe.frame.len() < 4096 {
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
                let to_peek = (avail as usize).min(records.len()) as u32;
                let mut peeked = 0;
                if unsafe { PeekConsoleInputW(handle, records.as_mut_ptr(), to_peek, &mut peeked) }
                    == 0
                    || peeked == 0
                {
                    break;
                }
                let mut next = probe.clone();
                let (count, saved) =
                    partition_probe_records(&records[..peeked as usize], &mut next, &is_complete);
                let mut read = 0;
                if unsafe {
                    ReadConsoleInputW(handle, records.as_mut_ptr(), count as u32, &mut read)
                } == 0
                    || read == 0
                {
                    break;
                }
                // Commit only records actually removed from the queue.
                if read as usize == count {
                    probe = next;
                    put_back.extend(saved);
                } else {
                    put_back.extend(
                        partition_probe_records(
                            &records[..read as usize],
                            &mut probe,
                            &is_complete,
                        )
                        .1,
                    );
                }
                if is_complete(&probe.out) {
                    break;
                }
            }
            put_back.append(&mut probe.pending);
            probe.out
        },
    );
    if buffer_input(&put_back) {
        return reply;
    }
    let mut remaining = put_back.as_slice();
    while !remaining.is_empty() {
        let mut written = 0;
        if unsafe {
            WriteConsoleInputW(
                handle,
                remaining.as_ptr(),
                remaining.len() as u32,
                &mut written,
            )
        } == 0
            || written == 0
        {
            break;
        }
        remaining = &remaining[written as usize..];
    }
    reply
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::probe::{da1_reply_complete, parse_csi_cell_size_reply, parse_kitty_query_ok};

    fn keys(text: &str) -> Vec<InputRecord> {
        text.encode_utf16()
            .map(|u_char| InputRecord {
                event_type: KEY_EVENT,
                _padding: 0,
                event: InputEventUnion {
                    key_event: KeyEventRecord {
                        b_key_down: 1,
                        w_repeat_count: 1,
                        w_virtual_key_code: 0,
                        w_virtual_scan_code: 0,
                        u_char,
                        dw_control_key_state: 0,
                    },
                },
            })
            .collect()
    }

    #[test]
    fn buffered_keys_are_utf16_fifo_and_registration_is_scoped() {
        let input = keys("1가😀q");
        assert!(!buffer_input(&input));
        let guard = register_event_consumer();
        assert!(buffer_input(&input));
        let chars: String = take_buffered_events()
            .into_iter()
            .map(|e| e.as_key_event().unwrap().code.as_char().unwrap())
            .collect();
        assert_eq!(chars, "1가😀q");
        assert!(take_buffered_events().is_empty());
        drop(guard);
        assert!(!buffer_input(&input));
    }

    fn key_text(records: &[InputRecord]) -> String {
        let units: Vec<_> = records
            .iter()
            .map(|r| {
                assert_eq!(r.event_type, KEY_EVENT);
                unsafe { r.event.key_event.u_char }
            })
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn da1_leaves_ascii_hangul_and_paste_untouched() {
        let reply = "\x1b[?1;4c";
        let suffix = "1가hello\n";
        for prefix in ["", "가1", "1가"] {
            let records = keys(&format!("{prefix}{reply}{suffix}"));
            let mut probe = ProbeInput::default();
            let (count, saved) = partition_probe_records(&records, &mut probe, da1_reply_complete);
            assert_eq!(count, prefix.encode_utf16().count() + reply.len());
            assert_eq!(probe.out, reply.as_bytes());
            assert!(probe.pending.is_empty());
            assert_eq!(key_text(&saved), prefix);
            assert_eq!(key_text(&records[count..]), suffix);
        }
    }

    #[test]
    fn preserves_input_before_and_between_split_replies_once_in_order() {
        let prefix = "가1\x1b[A\x1b[200~hello\n\x1b[201~\x1b";
        let cell = "\x1b[6;20;10t";
        let version = "\x1bP>|kitty(1.0)\x1b\\";
        let records = keys(&format!("{prefix}{cell}{version}2\x1b[?1;가4c3"));
        let mut saved = Vec::new();
        let mut probe = ProbeInput::default();
        for record in &records[..records.len() - 1] {
            let (count, user) = partition_probe_records(
                std::slice::from_ref(record),
                &mut probe,
                da1_reply_complete,
            );
            assert_eq!(count, 1);
            saved.extend(user);
        }
        assert_eq!(probe.out, format!("{cell}{version}\x1b[?1;4c").as_bytes());
        assert!(probe.pending.is_empty());
        assert_eq!(key_text(&saved), format!("{prefix}2가"));
    }

    #[test]
    fn preserves_non_key_records_and_stops_at_cell_or_kitty_terminator() {
        let cell = "\x1b[6;20;10t";
        let kitty = "\x1b_Gi=31;OK\x1b\\";
        let mut records = keys(&format!("xy{cell}{kitty}1"));
        records[0].event_type = 2; // MOUSE_EVENT
        records[1].event_type = 4; // WINDOW_BUFFER_SIZE_EVENT
        let mut probe = ProbeInput::default();
        let (count, saved) = partition_probe_records(&records, &mut probe, |buf| {
            parse_csi_cell_size_reply(buf).is_some()
        });
        assert_eq!(count, 2 + cell.len());
        assert_eq!(
            saved.iter().map(|r| r.event_type).collect::<Vec<_>>(),
            [2, 4]
        );
        let (n, saved) =
            partition_probe_records(&records[count..], &mut probe, parse_kitty_query_ok);
        assert_eq!(n, kitty.len());
        assert!(saved.is_empty() && probe.pending.is_empty());
        assert_eq!(key_text(&records[count + n..]), "1");
    }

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
