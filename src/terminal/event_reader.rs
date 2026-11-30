//! Zero-wakeup OS-blocking background terminal event reader.
//!
//! Blocks on native OS wait primitives (`WaitForMultipleObjects` on Windows, `poll` +
//! self-pipe on Unix) so idle TUI applications consume 0.0% CPU with zero periodic polling,
//! while supporting race-free [`EventReader::pause`] / [`EventReader::resume`] handoff to
//! external processes (such as `$EDITOR`) and immediate, hang-free shutdown on [`Drop`].
//!
//! All `unsafe` FFI calls for OS event/pipe management are strictly confined to this module
//! (alongside `src/terminal/win_console.rs`).

use std::fmt;
use std::io;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event};

/// Interruptible backoff when the OS reports stdin ready but crossterm filters out all
/// pending records (e.g., unhandled Windows focus/menu console records or partial escape
/// sequences), preventing any possibility of a hot busy-spin.
const EMPTY_READ_BACKOFF_MS: u32 = 2;

#[derive(Debug, Default)]
struct SharedState {
    paused: bool,
    parked: bool,
    stop: bool,
    exited: bool,
}

struct Shared {
    state: Mutex<SharedState>,
    cvar: Condvar,
    waker: OsWaker,
}

impl Shared {
    fn should_yield(&self) -> bool {
        let st = lock_unpoison(&self.state);
        st.stop || st.paused
    }
}

fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait_unpoison<'a, T>(cvar: &Condvar, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    cvar.wait(guard).unwrap_or_else(PoisonError::into_inner)
}

struct ExitGuard<'a>(&'a Shared);

impl Drop for ExitGuard<'_> {
    fn drop(&mut self) {
        let mut st = lock_unpoison(&self.0.state);
        st.exited = true;
        self.0.cvar.notify_all();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitOutcome {
    Wake,
    InputReady,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainStatus {
    Drained,
    Empty,
    Yielded,
    Stop,
}

/// Zero-wakeup OS-blocking background terminal event reader.
///
/// Works identically for synchronous TUI loops (via [`EventReader::spawn_channel`]) and
/// asynchronous runtimes (via [`EventReader::spawn`], forwarding into any channel sender
/// without pulling in `tokio`).
///
/// Dropping [`EventReader`] immediately wakes the background thread via the OS wakeup
/// handle and joins it cleanly with zero hang.
pub struct EventReader {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for EventReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = lock_unpoison(&self.shared.state);
        f.debug_struct("EventReader")
            .field("paused", &st.paused)
            .field("parked", &st.parked)
            .field("exited", &st.exited)
            .finish()
    }
}

impl EventReader {
    /// Spawns a background OS-blocking terminal event reader thread invoking `on_event` for
    /// each decoded [`Event`].
    ///
    /// The reader stops cleanly when `on_event` returns `false`, when stdin closes, or when
    /// the returned [`EventReader`] is dropped.
    pub fn spawn<F>(on_event: F) -> io::Result<Self>
    where
        F: FnMut(Event) -> bool + Send + 'static,
    {
        let waker = OsWaker::new()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(SharedState::default()),
            cvar: Condvar::new(),
            waker,
        });

        let thread_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("bf-event-reader".to_string())
            .spawn(move || reader_loop(&thread_shared, on_event))?;

        Ok(Self {
            shared,
            thread: Some(handle),
        })
    }

    /// Convenience constructor spawning an [`EventReader`] backed by a standard library
    /// [`std::sync::mpsc::Receiver<Event>`] for synchronous TUI event loops.
    ///
    /// Dropping the returned [`Receiver`] causes the reader thread to exit cleanly on the
    /// next event (or immediately when [`EventReader`] is dropped).
    pub fn spawn_channel() -> io::Result<(Self, Receiver<Event>)> {
        let (tx, rx) = mpsc::channel();
        let reader = Self::spawn(move |ev| tx.send(ev).is_ok())?;
        Ok((reader, rx))
    }

    /// Pauses stdin reading and blocks until the background reader thread confirms it has
    /// parked off the OS wait call.
    ///
    /// Once `pause()` returns, the caller has exclusive ownership of stdin (e.g. to hand off
    /// to an external `$EDITOR` subprocess) with zero polling delay and zero stdin race.
    pub fn pause(&self) {
        let mut st = lock_unpoison(&self.shared.state);
        st.paused = true;
        self.shared.waker.wake();
        while !st.parked && !st.exited {
            st = wait_unpoison(&self.shared.cvar, st);
        }
    }

    /// Resumes background OS-blocking terminal event reading after a prior [`EventReader::pause`].
    pub fn resume(&self) {
        let mut st = lock_unpoison(&self.shared.state);
        st.paused = false;
        self.shared.cvar.notify_all();
    }

    /// Returns `true` if the reader is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        lock_unpoison(&self.shared.state).paused
    }
}

impl Drop for EventReader {
    fn drop(&mut self) {
        {
            let mut st = lock_unpoison(&self.shared.state);
            st.stop = true;
            st.paused = false;
            self.shared.waker.wake();
            self.shared.cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

fn reader_loop<F>(shared: &Shared, mut on_event: F)
where
    F: FnMut(Event) -> bool,
{
    let _exit_guard = ExitGuard(shared);

    loop {
        {
            let mut st = lock_unpoison(&shared.state);
            if st.stop {
                break;
            }
            if st.paused {
                st.parked = true;
                shared.cvar.notify_all();
                while st.paused && !st.stop {
                    st = wait_unpoison(&shared.cvar, st);
                }
                st.parked = false;
                if st.stop {
                    break;
                }
            }
            // Clear any prior wakeup signal while still holding the state mutex so a
            // concurrent pause()/Drop cannot lose its wakeup before we enter the OS wait.
            shared.waker.clear();
        }

        match shared.waker.wait_for_input_or_wake() {
            WaitOutcome::Wake => continue,
            WaitOutcome::Closed => break,
            WaitOutcome::InputReady => match drain_crossterm_events(shared, &mut on_event) {
                DrainStatus::Drained | DrainStatus::Yielded => continue,
                DrainStatus::Empty => shared.waker.wait_timeout_ms(EMPTY_READ_BACKOFF_MS),
                DrainStatus::Stop => break,
            },
        }
    }
}

fn drain_crossterm_events<F>(shared: &Shared, on_event: &mut F) -> DrainStatus
where
    F: FnMut(Event) -> bool,
{
    let mut drained_any = false;
    loop {
        if shared.should_yield() {
            return DrainStatus::Yielded;
        }
        match event::poll(Duration::ZERO) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    drained_any = true;
                    if !on_event(ev) {
                        return DrainStatus::Stop;
                    }
                }
                Err(_) => return DrainStatus::Stop,
            },
            Ok(false) => {
                return if drained_any {
                    DrainStatus::Drained
                } else {
                    DrainStatus::Empty
                };
            }
            Err(_) => return DrainStatus::Stop,
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE};
    use windows_sys::Win32::System::Threading::{
        CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
    };

    use super::WaitOutcome;

    pub(super) struct OsWaker {
        wake_event: HANDLE,
    }

    // SAFETY: Win32 Event kernel handles are safe to signal/wait across threads; the handle
    // is closed exactly once in `Drop` after the last `Arc<Shared>` reference is released.
    unsafe impl Send for OsWaker {}
    unsafe impl Sync for OsWaker {}

    impl OsWaker {
        pub(super) fn new() -> io::Result<Self> {
            // SAFETY: Creates an unnamed manual-reset Win32 Event in the non-signaled state.
            let wake_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if wake_event.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { wake_event })
        }

        pub(super) fn wake(&self) {
            // SAFETY: `self.wake_event` is a valid Event handle owned for the lifetime of `self`.
            let _ = unsafe { SetEvent(self.wake_event) };
        }

        pub(super) fn clear(&self) {
            // SAFETY: `self.wake_event` is a valid Event handle owned for the lifetime of `self`.
            let _ = unsafe { ResetEvent(self.wake_event) };
        }

        pub(super) fn wait_timeout_ms(&self, ms: u32) {
            // SAFETY: `self.wake_event` is a valid Event handle owned for the lifetime of `self`.
            let _ = unsafe { WaitForSingleObject(self.wake_event, ms) };
        }

        pub(super) fn wait_for_input_or_wake(&self) -> WaitOutcome {
            if let Some(h_stdin) = console_stdin_handle() {
                let handles = [h_stdin, self.wake_event];
                // SAFETY: `h_stdin` is a valid console input handle verified by `GetConsoleMode`,
                // and `self.wake_event` is a valid Event handle owned by `self`.
                let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if res == WAIT_OBJECT_0 {
                    return WaitOutcome::InputReady;
                }
                if res == WAIT_OBJECT_0 + 1 {
                    return WaitOutcome::Wake;
                }
                // Fall back to waiting on the wake event alone if the console handle failed.
            }

            // SAFETY: `self.wake_event` is a valid Event handle owned for the lifetime of `self`.
            let res = unsafe { WaitForSingleObject(self.wake_event, INFINITE) };
            if res == WAIT_OBJECT_0 {
                WaitOutcome::Wake
            } else {
                WaitOutcome::Closed
            }
        }
    }

    impl Drop for OsWaker {
        fn drop(&mut self) {
            // SAFETY: `self.wake_event` is exclusively owned by `OsWaker` and closed once here.
            let _ = unsafe { CloseHandle(self.wake_event) };
        }
    }

    fn console_stdin_handle() -> Option<HANDLE> {
        // SAFETY: `GetStdHandle` queries the process's standard input handle without transferring ownership.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut mode = 0u32;
        // SAFETY: `handle` is non-null and not `INVALID_HANDLE_VALUE`; `mode` is a valid out-pointer.
        let is_console = unsafe { GetConsoleMode(handle, &mut mode) } != 0;
        if is_console {
            Some(handle)
        } else {
            None
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::c_void;
    use std::io;

    use super::WaitOutcome;

    pub(super) struct OsWaker {
        read_fd: libc::c_int,
        write_fd: libc::c_int,
    }

    impl OsWaker {
        pub(super) fn new() -> io::Result<Self> {
            let mut fds: [libc::c_int; 2] = [-1, -1];
            // SAFETY: `fds` is a valid 2-element `c_int` array for `pipe(2)`.
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let (read_fd, write_fd) = (fds[0], fds[1]);
            if let Err(err) = configure_pipe_fd(read_fd).and_then(|()| configure_pipe_fd(write_fd))
            {
                // SAFETY: Both descriptors were opened by `pipe(2)` above and are not exposed yet.
                unsafe {
                    let _ = libc::close(read_fd);
                    let _ = libc::close(write_fd);
                }
                return Err(err);
            }
            Ok(Self { read_fd, write_fd })
        }

        pub(super) fn wake(&self) {
            let byte: u8 = 1;
            loop {
                // SAFETY: `self.write_fd` is a valid non-blocking pipe write descriptor and
                // `from_ref(&byte)` points to 1 valid readable byte.
                let n = unsafe {
                    libc::write(self.write_fd, std::ptr::from_ref(&byte).cast::<c_void>(), 1)
                };
                if n >= 0 {
                    break;
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                // EAGAIN/EWOULDBLOCK means the pipe already contains unread wakeup bytes.
                break;
            }
        }

        pub(super) fn clear(&self) {
            let mut buf = [0u8; 64];
            loop {
                // SAFETY: `self.read_fd` is a valid non-blocking pipe read descriptor and
                // `buf` has length `buf.len()`.
                let n = unsafe {
                    libc::read(self.read_fd, buf.as_mut_ptr().cast::<c_void>(), buf.len())
                };
                if n > 0 {
                    continue;
                }
                if n == 0 {
                    break;
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                // EAGAIN/EWOULDBLOCK means the wakeup pipe is now empty.
                break;
            }
        }

        pub(super) fn wait_timeout_ms(&self, ms: u32) {
            let timeout = libc::c_int::try_from(ms).unwrap_or(libc::c_int::MAX);
            let mut pfd = libc::pollfd {
                fd: self.read_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to 1 valid `pollfd` struct with a valid descriptor.
            let _ = unsafe { libc::poll(&mut pfd, libc::nfds_t::from(1u8), timeout) };
        }

        pub(super) fn wait_for_input_or_wake(&self) -> WaitOutcome {
            // SAFETY: `isatty` is safe to invoke on `STDIN_FILENO`.
            let is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
            if is_tty {
                let mut fds = [
                    libc::pollfd {
                        fd: libc::STDIN_FILENO,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: self.read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                loop {
                    // SAFETY: `fds` is a valid 2-element `pollfd` array; timeout `-1` blocks
                    // until input arrives, wakeup byte is written, or a signal interrupts poll.
                    let rc = unsafe { libc::poll(fds.as_mut_ptr(), libc::nfds_t::from(2u8), -1) };
                    if rc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            // Returning InputReady lets SIGWINCH resize events queued inside
                            // crossterm drain immediately while still checking paused/stop first.
                            return WaitOutcome::InputReady;
                        }
                        return WaitOutcome::Closed;
                    }
                    if fds[1].revents != 0 {
                        return WaitOutcome::Wake;
                    }
                    if (fds[0].revents & libc::POLLIN) != 0 {
                        return WaitOutcome::InputReady;
                    }
                    if (fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                        return WaitOutcome::Closed;
                    }
                }
            } else {
                let mut pfd = libc::pollfd {
                    fd: self.read_fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                loop {
                    // SAFETY: `pfd` is a valid single `pollfd` entry for our owned pipe descriptor.
                    let rc = unsafe { libc::poll(&mut pfd, libc::nfds_t::from(1u8), -1) };
                    if rc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            return WaitOutcome::Wake;
                        }
                        return WaitOutcome::Closed;
                    }
                    if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                        return WaitOutcome::Closed;
                    }
                    if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
                        return WaitOutcome::Wake;
                    }
                }
            }
        }
    }

    impl Drop for OsWaker {
        fn drop(&mut self) {
            // SAFETY: Both descriptors are exclusively owned by `OsWaker` and closed once here.
            unsafe {
                let _ = libc::close(self.read_fd);
                let _ = libc::close(self.write_fd);
            }
        }
    }

    fn configure_pipe_fd(fd: libc::c_int) -> io::Result<()> {
        // SAFETY: `fd` is a valid descriptor freshly created by `pipe(2)`.
        unsafe {
            let fd_flags = libc::fcntl(fd, libc::F_GETFD);
            if fd_flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            let status_flags = libc::fcntl(fd, libc::F_GETFL);
            if status_flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFL, status_flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use std::io;
    use std::time::Duration;

    use super::WaitOutcome;

    pub(super) struct OsWaker;

    impl OsWaker {
        pub(super) fn new() -> io::Result<Self> {
            Ok(Self)
        }

        pub(super) fn wake(&self) {}

        pub(super) fn clear(&self) {}

        pub(super) fn wait_timeout_ms(&self, ms: u32) {
            std::thread::sleep(Duration::from_millis(u64::from(ms)));
        }

        pub(super) fn wait_for_input_or_wake(&self) -> WaitOutcome {
            WaitOutcome::Closed
        }
    }
}

use platform::OsWaker;

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn event_reader_pause_resume_pause_and_drop_complete_fast_without_deadlock() {
        let start = Instant::now();
        let reader = EventReader::spawn(|_ev| true).unwrap();
        assert!(!reader.is_paused());

        reader.pause();
        assert!(reader.is_paused());

        // Idempotent second pause while already parked must not deadlock.
        reader.pause();
        assert!(reader.is_paused());

        reader.resume();
        assert!(!reader.is_paused());

        reader.pause();
        assert!(reader.is_paused());

        drop(reader);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "EventReader lifecycle took {:?} (expected < 100ms)",
            start.elapsed()
        );
    }

    #[test]
    fn event_reader_spawn_channel_and_immediate_drop_are_clean() {
        let start = Instant::now();
        let (reader, rx) = EventReader::spawn_channel().unwrap();
        reader.pause();
        reader.resume();
        drop(rx);
        drop(reader);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "spawn_channel lifecycle took {:?} (expected < 100ms)",
            start.elapsed()
        );
    }

    #[test]
    fn event_reader_rapid_pause_resume_cycles_never_deadlock() {
        let start = Instant::now();
        let reader = EventReader::spawn(|_ev| true).unwrap();
        for _ in 0..10 {
            reader.pause();
            reader.resume();
        }
        drop(reader);
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "rapid pause/resume took {:?} (expected < 100ms)",
            start.elapsed()
        );
    }
}
