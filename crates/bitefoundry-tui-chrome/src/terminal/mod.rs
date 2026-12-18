//! Panic-safe DEC Mode 2026 synchronized rendering, RAII terminal lifecycle guard,
//! resilient DSR-safe Ratatui backend adapter, zero-wakeup OS-blocking terminal event
//! reader, frame pacing / event batching helpers, and Windows ConPTY paste-burst
//! coalescing.

#[forbid(unsafe_code)]
mod editor;
mod event_reader;
#[forbid(unsafe_code)]
mod pacer;
#[forbid(unsafe_code)]
mod safe_backend;
#[cfg(unix)]
mod sigint;
#[cfg(windows)]
mod win_console;

/// Outside Unix there is no SIGINT disposition to swap around a suspended TUI.
#[cfg(not(unix))]
mod sigint {
    pub(super) struct SuspendSigintGuard;

    impl SuspendSigintGuard {
        pub(super) fn install() -> Self {
            Self
        }
    }
}

pub(crate) use editor::split_command_line;
pub use editor::{
    edit_text_in_external_editor, resolve_external_editor, resolve_external_editor_from,
    run_with_suspended_tui,
};
pub use event_reader::EventReader;
pub use pacer::{
    coalesce_pushed_event, coalesce_pushed_event_interactive, earliest_deadline,
    event_invalidates_hitmap, next_loop_deadline, FramePacer, TermEventBacklog, BATCH_EVENT_CAP,
    BATCH_TIME_CAP, FRAME_MIN_INTERVAL,
};
pub use safe_backend::{open_resilient_stdout, open_resilient_terminal, SafeCursorBackend};

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use bitefoundry_tui_mouse::{write_disable_mouse, write_enable_mouse_any};
use ratatui::backend::Backend;
use ratatui::crossterm::cursor;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, KeyCode, KeyEvent, KeyModifiers,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, BeginSynchronizedUpdate,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::Rect;
use ratatui::{Frame, Terminal};

use crate::guard::is_safe_terminal_area;
use crate::ime::{is_actionable_key, printable_text_char};

static SYNC_DEPTH: AtomicU8 = AtomicU8::new(0);
static PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static FOCUS_CHANGE_ACTIVE: AtomicBool = AtomicBool::new(false);
static KEYBOARD_ENHANCEMENT_ACTIVE: AtomicBool = AtomicBool::new(false);
type PanicCleanupRegistry = Mutex<Vec<fn()>>;

static PANIC_CLEANUP_HOOKS: OnceLock<PanicCleanupRegistry> = OnceLock::new();

/// Registers a zero-allocation cleanup callback invoked during [`restore_terminal_best_effort`]
/// (including panics).
///
/// Intended for decoupled extension crates (such as Kitty graphics deletion in `bitefoundry-media`)
/// to clean up terminal state on panic without creating a dependency cycle. Duplicate registrations
/// of the same function pointer are ignored.
pub fn register_panic_cleanup(hook: fn()) {
    let lock = PANIC_CLEANUP_HOOKS.get_or_init(|| Mutex::new(Vec::new()));
    let mut hooks = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if !hooks
        .iter()
        .any(|&existing| std::ptr::fn_addr_eq(existing, hook))
    {
        hooks.push(hook);
    }
}

fn run_registered_panic_cleanups() {
    let Some(lock) = PANIC_CLEANUP_HOOKS.get() else {
        return;
    };
    let hooks: Vec<fn()> = {
        let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        guard.clone()
    };
    for hook in hooks {
        hook();
    }
}

fn checked_inc_depth(counter: &AtomicU8) -> Option<u8> {
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        let next = cur.checked_add(1)?;
        match counter.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(cur),
            Err(observed) => cur = observed,
        }
    }
}

fn saturating_dec_depth(counter: &AtomicU8) -> u8 {
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        let next = cur.saturating_sub(1);
        match counter.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return cur,
            Err(observed) => cur = observed,
        }
    }
}

fn begin_sync_with_counter<W: Write>(writer: &mut W, counter: &AtomicU8) -> io::Result<bool> {
    let prev = checked_inc_depth(counter)
        .ok_or_else(|| io::Error::other("synchronized update nesting depth overflow"))?;
    if prev == 0 {
        if let Err(err) = execute!(writer, BeginSynchronizedUpdate) {
            let _ = saturating_dec_depth(counter);
            return Err(err);
        }
        Ok(true)
    } else {
        Ok(false)
    }
}

fn end_sync_with_counter<W: Write>(writer: &mut W, counter: &AtomicU8) -> io::Result<bool> {
    let prev = saturating_dec_depth(counter);
    if prev == 1 {
        execute!(writer, EndSynchronizedUpdate)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Nesting-safe DEC Mode 2026 (`?2026h` / `?2026l`) synchronized update RAII guard.
///
/// Tracks global nesting depth with an [`AtomicU8`]: emits [`BeginSynchronizedUpdate`]
/// only on the `0 -> 1` transition and [`EndSynchronizedUpdate`] only on the `1 -> 0`
/// transition in [`SyncGuard::finish`] or [`Drop`].
#[derive(Debug)]
pub struct SyncGuard {
    active: bool,
}

impl SyncGuard {
    /// Begins a synchronized update frame (emitting `\x1b[?2026h` on the `0 -> 1` transition).
    pub fn begin() -> io::Result<Self> {
        let mut stdout = io::stdout();
        let _ = begin_sync_with_counter(&mut stdout, &SYNC_DEPTH)?;
        Ok(Self { active: true })
    }

    /// Returns the current global synchronized update nesting depth.
    #[must_use]
    pub fn depth() -> u8 {
        SYNC_DEPTH.load(Ordering::Acquire)
    }

    /// Ends this synchronized update scope explicitly, propagating any I/O error on `1 -> 0`.
    pub fn finish(mut self) -> io::Result<()> {
        if self.active {
            self.active = false;
            let mut stdout = io::stdout();
            let _ = end_sync_with_counter(&mut stdout, &SYNC_DEPTH)?;
        }
        Ok(())
    }
}

impl Drop for SyncGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let mut stdout = io::stdout();
            let _ = end_sync_with_counter(&mut stdout, &SYNC_DEPTH);
        }
    }
}

/// Safely draws a Ratatui frame wrapped in a DEC Mode 2026 [`SyncGuard`].
///
/// Checks [`is_safe_terminal_area`] against `terminal.size()?` first: if the terminal is
/// zero-sized or `width * height > u16::MAX` (which would panic inside Ratatui's buffer
/// allocator), returns `Ok(false)` without invoking `f`. Returns `Ok(true)` when a frame
/// was drawn.
pub fn draw_synchronized<B: Backend>(
    terminal: &mut Terminal<B>,
    f: impl FnOnce(&mut Frame),
) -> io::Result<bool> {
    let size = terminal
        .size()
        .map_err(|err| io::Error::other(err.to_string()))?;
    let area = Rect::new(0, 0, size.width, size.height);
    if !is_safe_terminal_area(area) {
        return Ok(false);
    }

    let guard = SyncGuard::begin()?;
    terminal
        .draw(f)
        .map_err(|err| io::Error::other(err.to_string()))?;
    guard.finish()?;
    Ok(true)
}

/// Best-effort terminal restoration safe to invoke inside `std::panic::set_hook` even
/// under `panic = "abort"`.
///
/// Emits each teardown step independently so an unsupported or failing sequence never
/// prevents subsequent cleanup:
/// 1. Invokes any cleanup callbacks registered via [`register_panic_cleanup`].
/// 2. Pops Kitty keyboard enhancement flags and disables focus change reporting if active.
/// 3. Resets [`SyncGuard`] depth and writes `EndSynchronizedUpdate` (`\x1b[?2026l`).
/// 4. Restores cursor visibility (`Show`).
/// 5. Disables VT SGR/any-event mouse reporting (`write_disable_mouse`) and `DisableMouseCapture`.
/// 6. Disables bracketed paste (`DisableBracketedPaste`).
/// 7. Leaves the alternate screen (`LeaveAlternateScreen`) and flushes stdout.
/// 8. Leaves raw mode (`disable_raw_mode()`).
/// 9. Restores snapshotted Windows ConPTY console input mode flags (on `#[cfg(windows)]`).
pub fn restore_terminal_best_effort() {
    run_registered_panic_cleanups();
    SYNC_DEPTH.store(0, Ordering::Release);

    let mut stdout = io::stdout();
    if KEYBOARD_ENHANCEMENT_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    if FOCUS_CHANGE_ACTIVE.swap(false, Ordering::AcqRel) {
        let _ = execute!(stdout, DisableFocusChange);
    }
    let _ = execute!(stdout, EndSynchronizedUpdate);
    let _ = execute!(stdout, cursor::Show);
    let _ = write_disable_mouse(&mut stdout);
    let _ = execute!(stdout, DisableMouseCapture);
    let _ = execute!(stdout, DisableBracketedPaste);
    let _ = execute!(stdout, LeaveAlternateScreen);
    let _ = stdout.flush();
    let _ = disable_raw_mode();

    #[cfg(windows)]
    win_console::restore_saved_console_mode();
}

/// Installs an idempotent process panic hook that calls [`restore_terminal_best_effort`]
/// before chaining to the previously registered panic hook.
pub fn install_panic_hook() {
    if PANIC_HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_best_effort();
        prev(info);
    }));
}

fn enable_bracketed_paste_graceful<W: Write>(writer: &mut W) -> io::Result<bool> {
    match execute!(writer, EnableBracketedPaste) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => Ok(false),
        Err(err) => Err(err),
    }
}

fn enable_focus_change_graceful<W: Write>(writer: &mut W) -> io::Result<bool> {
    match execute!(writer, EnableFocusChange) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => Ok(false),
        Err(err) => Err(err),
    }
}

pub(crate) fn is_dumb_term_value(term: Option<&str>) -> bool {
    term.is_some_and(|t| t.trim().eq_ignore_ascii_case("dumb"))
}

pub(crate) fn is_dumb_term() -> bool {
    is_dumb_term_value(std::env::var("TERM").ok().as_deref())
}

fn enable_keyboard_enhancement_with<W, F>(writer: &mut W, term: Option<&str>, probe: F) -> bool
where
    W: Write,
    F: FnOnce() -> io::Result<bool>,
{
    if is_dumb_term_value(term) {
        return false;
    }
    if !probe().unwrap_or(false) {
        return false;
    }
    execute!(
        writer,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        )
    )
    .is_ok()
}

fn enable_keyboard_enhancement_graceful<W: Write>(writer: &mut W) -> bool {
    let term = std::env::var("TERM").ok();
    enable_keyboard_enhancement_with(writer, term.as_deref(), supports_keyboard_enhancement)
}

/// Configuration options for entering an interactive [`TerminalGuard`] session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalOptions {
    /// Enable SGR + any-event (`?1003h`) mouse reporting and Windows QuickEdit suppression.
    pub mouse: bool,
    /// Request bracketed paste (`?2004h`), degrading gracefully if unsupported.
    pub bracketed_paste: bool,
    /// Request terminal window focus-change events (`?1004h`), degrading gracefully if unsupported.
    pub focus_change: bool,
    /// Request Kitty keyboard enhancement protocol flags (`DISAMBIGUATE_ESCAPE_CODES | REPORT_ALTERNATE_KEYS`)
    /// when reported as supported by the host terminal.
    pub keyboard_enhancement: bool,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            mouse: true,
            bracketed_paste: cfg!(not(windows)),
            focus_change: false,
            keyboard_enhancement: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct EnteredModes {
    bracketed_paste_enabled: bool,
    focus_change_enabled: bool,
    keyboard_enhancement_enabled: bool,
}

/// RAII terminal session guard managing raw mode, alternate screen, hidden cursor,
/// optional mouse capture (`?1003h` + Windows ConPTY QuickEdit suppression), optional
/// bracketed paste, optional focus-change reporting, and optional Kitty keyboard
/// enhancement with graceful degradation.
///
/// Restores the terminal on [`Drop`].
#[derive(Debug)]
pub struct TerminalGuard {
    mouse_enabled: AtomicBool,
    bracketed_paste_enabled: bool,
    focus_change_enabled: bool,
    keyboard_enhancement_enabled: bool,
    want_bracketed_paste: bool,
    want_focus_change: bool,
    want_keyboard_enhancement: bool,
    suspended: bool,
    #[cfg(windows)]
    orig_conin_mode: Option<u32>,
}

impl TerminalGuard {
    /// Enters an interactive TUI terminal session with explicit mouse and bracketed-paste flags.
    ///
    /// On partial setup failure, rolls back via [`restore_terminal_best_effort`] before
    /// returning the error so the user's shell is never left in raw mode.
    pub fn enter(enable_mouse: bool, enable_bracketed_paste: bool) -> io::Result<Self> {
        Self::enter_with_options(TerminalOptions {
            mouse: enable_mouse,
            bracketed_paste: enable_bracketed_paste,
            focus_change: false,
            keyboard_enhancement: false,
        })
    }

    /// Enters an interactive TUI terminal session configured by [`TerminalOptions`].
    ///
    /// On partial setup failure, rolls back via [`restore_terminal_best_effort`] before
    /// returning the error so the user's shell is never left in raw mode.
    pub fn enter_with_options(opts: TerminalOptions) -> io::Result<Self> {
        #[cfg(windows)]
        let orig_conin_mode = win_console::snapshot_console_mode();

        let entered = enter_terminal_modes(opts)?;

        Ok(Self {
            mouse_enabled: AtomicBool::new(opts.mouse),
            bracketed_paste_enabled: entered.bracketed_paste_enabled,
            focus_change_enabled: entered.focus_change_enabled,
            keyboard_enhancement_enabled: entered.keyboard_enhancement_enabled,
            want_bracketed_paste: opts.bracketed_paste,
            want_focus_change: opts.focus_change,
            want_keyboard_enhancement: opts.keyboard_enhancement,
            suspended: false,
            #[cfg(windows)]
            orig_conin_mode,
        })
    }

    /// Temporarily leaves the alternate screen, disables mouse/paste/focus/keyboard-enhancement
    /// and raw mode, and restores the original console mode so an external interactive program
    /// (such as `$EDITOR`) can take ownership of the terminal.
    ///
    /// Idempotent when called while already suspended. Call [`TerminalGuard::reenter`] to
    /// resume the TUI session.
    pub fn restore(&mut self) -> io::Result<()> {
        if self.suspended {
            return Ok(());
        }
        SYNC_DEPTH.store(0, Ordering::Release);

        let mut stdout = io::stdout();
        if self.keyboard_enhancement_enabled {
            KEYBOARD_ENHANCEMENT_ACTIVE.store(false, Ordering::Release);
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        if self.focus_change_enabled {
            FOCUS_CHANGE_ACTIVE.store(false, Ordering::Release);
            let _ = execute!(stdout, DisableFocusChange);
        }
        let _ = execute!(stdout, EndSynchronizedUpdate);
        let _ = execute!(stdout, cursor::Show);
        let _ = write_disable_mouse(&mut stdout);
        let _ = execute!(stdout, DisableMouseCapture);
        let _ = execute!(stdout, DisableBracketedPaste);
        let leave_res = execute!(stdout, LeaveAlternateScreen);
        let _ = stdout.flush();
        let raw_res = disable_raw_mode();

        #[cfg(windows)]
        win_console::restore_console_mode(self.orig_conin_mode);

        self.suspended = true;
        leave_res?;
        raw_res
    }

    /// Re-enters raw mode, alternate screen, hidden cursor, and the guard's active mouse
    /// capture, bracketed-paste, focus-change, and keyboard-enhancement settings after
    /// [`TerminalGuard::restore`].
    ///
    /// Idempotent when called while not suspended. Rolls back via
    /// [`restore_terminal_best_effort`] on partial setup failure.
    pub fn reenter(&mut self) -> io::Result<()> {
        if !self.suspended {
            return Ok(());
        }
        let opts = TerminalOptions {
            mouse: self.mouse_capture_enabled(),
            bracketed_paste: self.want_bracketed_paste,
            focus_change: self.want_focus_change,
            keyboard_enhancement: self.want_keyboard_enhancement,
        };
        let entered = enter_terminal_modes(opts)?;
        self.bracketed_paste_enabled = entered.bracketed_paste_enabled;
        self.focus_change_enabled = entered.focus_change_enabled;
        self.keyboard_enhancement_enabled = entered.keyboard_enhancement_enabled;
        self.suspended = false;
        Ok(())
    }

    /// Toggles mouse capture live (e.g. `Alt+M`), suppressing or restoring Windows ConPTY
    /// QuickEdit mode alongside VT `?1003h` / `?1003l` sequences.
    pub fn set_mouse_capture(&self, enabled: bool) -> io::Result<()> {
        if !enabled && !self.mouse_enabled.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut stdout = io::stdout();
        if enabled {
            execute!(stdout, EnableMouseCapture)?;
            #[cfg(windows)]
            win_console::enforce_windows_mouse_capture();
            write_enable_mouse_any(&mut stdout)?;
        } else {
            write_disable_mouse(&mut stdout)?;
            execute!(stdout, DisableMouseCapture)?;
            #[cfg(windows)]
            win_console::release_windows_mouse_capture(self.orig_conin_mode);
        }
        self.mouse_enabled.store(enabled, Ordering::Release);
        Ok(())
    }

    /// Returns whether mouse capture is currently enabled on this guard.
    #[must_use]
    pub fn mouse_capture_enabled(&self) -> bool {
        self.mouse_enabled.load(Ordering::Acquire)
    }

    /// Returns whether bracketed paste was successfully enabled when entering the session.
    #[must_use]
    pub const fn bracketed_paste_enabled(&self) -> bool {
        self.bracketed_paste_enabled
    }

    /// Returns whether focus-change reporting was successfully enabled when entering the session.
    #[must_use]
    pub const fn focus_change_enabled(&self) -> bool {
        self.focus_change_enabled
    }

    /// Returns whether Kitty keyboard enhancement flags were enabled when entering the session.
    #[must_use]
    pub const fn keyboard_enhancement_enabled(&self) -> bool {
        self.keyboard_enhancement_enabled
    }

    /// Returns `true` when the terminal session is currently suspended via [`TerminalGuard::restore`].
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        self.suspended
    }
}

fn enter_terminal_modes(opts: TerminalOptions) -> io::Result<EnteredModes> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(err) = execute!(stdout, EnterAlternateScreen, cursor::Hide) {
        restore_terminal_best_effort();
        return Err(err);
    }

    let bracketed_paste_enabled = if opts.bracketed_paste {
        match enable_bracketed_paste_graceful(&mut stdout) {
            Ok(enabled) => enabled,
            Err(err) => {
                restore_terminal_best_effort();
                return Err(err);
            }
        }
    } else {
        false
    };

    if opts.mouse {
        if let Err(err) = execute!(stdout, EnableMouseCapture) {
            restore_terminal_best_effort();
            return Err(err);
        }
        #[cfg(windows)]
        win_console::enforce_windows_mouse_capture();
        if let Err(err) = write_enable_mouse_any(&mut stdout) {
            restore_terminal_best_effort();
            return Err(err);
        }
    }

    let focus_change_enabled = if opts.focus_change {
        match enable_focus_change_graceful(&mut stdout) {
            Ok(enabled) => {
                if enabled {
                    FOCUS_CHANGE_ACTIVE.store(true, Ordering::Release);
                }
                enabled
            }
            Err(err) => {
                restore_terminal_best_effort();
                return Err(err);
            }
        }
    } else {
        false
    };

    let keyboard_enhancement_enabled = if opts.keyboard_enhancement {
        let enabled = enable_keyboard_enhancement_graceful(&mut stdout);
        if enabled {
            KEYBOARD_ENHANCEMENT_ACTIVE.store(true, Ordering::Release);
        }
        enabled
    } else {
        false
    };

    Ok(EnteredModes {
        bracketed_paste_enabled,
        focus_change_enabled,
        keyboard_enhancement_enabled,
    })
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self.suspended {
            restore_terminal_best_effort();
            #[cfg(windows)]
            win_console::restore_console_mode(self.orig_conin_mode);
        }
    }
}

/// Pauses `events` (if provided) around a terminal cell-pixel-size probe, then re-enforces
/// mouse capture on `guard` (if it was active) and resumes `events` even if `probe` unwinds.
///
/// Prevents stdin race conditions with [`EventReader`] when querying `CSI 16 t` or Win32
/// console dimensions on terminal resize.
pub fn refresh_cell_px_paused<T, F: FnOnce() -> T>(
    events: Option<&EventReader>,
    guard: &TerminalGuard,
    probe: F,
) -> T {
    struct ResumeGuard<'a> {
        events: Option<&'a EventReader>,
        guard: &'a TerminalGuard,
        restore_mouse: bool,
    }
    impl Drop for ResumeGuard<'_> {
        fn drop(&mut self) {
            if self.restore_mouse {
                let _ = self.guard.set_mouse_capture(true);
            }
            if let Some(reader) = self.events {
                #[cfg(windows)]
                reader.inject(bitefoundry_media::take_buffered_events());
                reader.resume();
            }
        }
    }

    let restore_mouse = guard.mouse_capture_enabled();
    if let Some(reader) = events {
        reader.pause();
    }
    #[cfg(windows)]
    let _consumer = events.map(|_| bitefoundry_media::register_event_consumer());
    let _resume = ResumeGuard {
        events,
        guard,
        restore_mouse,
    };
    probe()
}

/// Coalesces rapid multi-line keystroke bursts emitted by Windows ConPTY when bracketed
/// paste is unavailable or disabled.
///
/// A burst containing at least two candidate keys, at least one plain `Enter`, and at
/// least one printable character is coalesced into `Ok(String)` with `\n` line breaks.
/// Plain typing, lone `Enter`, or enter-only sequences are returned unchanged as
/// `Err(Vec<KeyEvent>)`.
#[derive(Debug, Default, Clone)]
pub struct PasteBurstDetector {
    keys: Vec<KeyEvent>,
}

impl PasteBurstDetector {
    /// Creates an empty paste-burst detector.
    #[must_use]
    pub const fn new() -> Self {
        Self { keys: Vec::new() }
    }

    /// Returns `true` when `key` is a candidate for Windows ConPTY paste-burst coalescing:
    /// an actionable (`Press` or `Repeat`) plain `Enter` or any printable character via
    /// [`printable_text_char`] (preserving Windows European AltGr symbols like `@`, `€`, `{`, `}`).
    #[must_use]
    pub fn is_candidate_key(key: &KeyEvent) -> bool {
        if !is_actionable_key(*key) {
            return false;
        }
        match key.code {
            KeyCode::Enter => key.modifiers == KeyModifiers::NONE,
            KeyCode::Char(_) => printable_text_char(*key).is_some(),
            _ => false,
        }
    }

    /// Appends a candidate key event to the current burst buffer.
    pub fn push(&mut self, key: KeyEvent) {
        self.keys.push(key);
    }

    /// Returns the number of buffered key events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Returns `true` when no key events are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Returns `true` when the buffered burst contains at least one plain `Enter` key.
    #[must_use]
    pub fn has_enter(&self) -> bool {
        self.keys
            .iter()
            .any(|k| k.code == KeyCode::Enter && k.modifiers == KeyModifiers::NONE)
    }

    /// Clears all buffered keys while retaining capacity.
    pub fn clear(&mut self) {
        self.keys.clear();
    }

    /// Returns the buffered key events, oldest first.
    #[must_use]
    pub fn keys(&self) -> &[KeyEvent] {
        &self.keys
    }

    /// Consumes the detector and returns the buffered key events, oldest first.
    #[must_use]
    pub fn into_keys(self) -> Vec<KeyEvent> {
        self.keys
    }

    /// Finalizes the burst into either a coalesced multi-line paste string (`Ok`) or the
    /// original individual [`KeyEvent`] sequence (`Err`).
    pub fn into_paste_or_keys(mut self) -> Result<String, Vec<KeyEvent>> {
        let has_enter = self.has_enter();
        let has_char = self.keys.iter().any(|k| matches!(k.code, KeyCode::Char(_)));
        if self.keys.len() >= 2 && has_enter && has_char {
            let mut out = String::with_capacity(self.keys.len());
            for k in self.keys.drain(..) {
                match k.code {
                    KeyCode::Char(ch) => out.push(ch),
                    KeyCode::Enter => out.push('\n'),
                    _ => {}
                }
            }
            Ok(out)
        } else {
            Err(self.keys)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventKind;
    use ratatui::widgets::Paragraph;

    use super::*;

    static SYNC_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn sync_counter_emits_dec_2026_only_on_zero_to_one_and_one_to_zero() {
        let counter = AtomicU8::new(0);
        let mut wire = Vec::new();

        // 0 -> 1 emits BeginSynchronizedUpdate (?2026h)
        assert!(begin_sync_with_counter(&mut wire, &counter).unwrap());
        assert_eq!(counter.load(Ordering::Acquire), 1);
        assert_eq!(String::from_utf8(wire.clone()).unwrap(), "\x1b[?2026h");

        // 1 -> 2 emits nothing
        wire.clear();
        assert!(!begin_sync_with_counter(&mut wire, &counter).unwrap());
        assert_eq!(counter.load(Ordering::Acquire), 2);
        assert!(wire.is_empty());

        // 2 -> 1 emits nothing
        assert!(!end_sync_with_counter(&mut wire, &counter).unwrap());
        assert_eq!(counter.load(Ordering::Acquire), 1);
        assert!(wire.is_empty());

        // 1 -> 0 emits EndSynchronizedUpdate (?2026l)
        assert!(end_sync_with_counter(&mut wire, &counter).unwrap());
        assert_eq!(counter.load(Ordering::Acquire), 0);
        assert_eq!(String::from_utf8(wire).unwrap(), "\x1b[?2026l");
    }

    #[test]
    fn sync_guard_nesting_finish_and_drop_restore_depth_to_zero() {
        let _lock = SYNC_TEST_LOCK.lock().unwrap();
        let baseline = SyncGuard::depth();
        {
            let outer = SyncGuard::begin().unwrap();
            assert_eq!(SyncGuard::depth(), baseline + 1);
            {
                let inner = SyncGuard::begin().unwrap();
                assert_eq!(SyncGuard::depth(), baseline + 2);
                inner.finish().unwrap();
                assert_eq!(SyncGuard::depth(), baseline + 1);
            }
            // Drop outer cleanly restores baseline.
            drop(outer);
        }
        assert_eq!(SyncGuard::depth(), baseline);
    }

    #[test]
    fn draw_synchronized_draws_safe_area_and_skips_overflow_area() {
        let _lock = SYNC_TEST_LOCK.lock().unwrap();
        let mut safe_term = Terminal::new(TestBackend::new(40, 10)).unwrap();
        let drew = draw_synchronized(&mut safe_term, |f| {
            f.render_widget(Paragraph::new("hello chrome"), f.area());
        })
        .unwrap();
        assert!(drew);
        let row0: String = (0..12)
            .map(|x| safe_term.backend().buffer()[(x, 0)].symbol())
            .collect();
        assert_eq!(row0, "hello chrome");

        // Oversized terminal (400 * 200 = 80_000 > u16::MAX) and zero-sized terminal safely
        // skip drawing without panicking inside Ratatui's buffer allocator.
        struct ResizableMockBackend {
            width: u16,
            height: u16,
        }
        impl Backend for ResizableMockBackend {
            type Error = io::Error;
            fn draw<'a, I>(&mut self, _content: I) -> io::Result<()>
            where
                I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
            {
                Ok(())
            }
            fn hide_cursor(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn show_cursor(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
                Ok(ratatui::layout::Position::ORIGIN)
            }
            fn set_cursor_position<P: Into<ratatui::layout::Position>>(
                &mut self,
                _position: P,
            ) -> io::Result<()> {
                Ok(())
            }
            fn clear(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn clear_region(&mut self, _clear_type: ratatui::backend::ClearType) -> io::Result<()> {
                Ok(())
            }
            fn size(&self) -> io::Result<ratatui::layout::Size> {
                Ok(ratatui::layout::Size::new(self.width, self.height))
            }
            fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
                Ok(ratatui::backend::WindowSize {
                    columns_rows: ratatui::layout::Size::new(self.width, self.height),
                    pixels: ratatui::layout::Size::ZERO,
                })
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut mock_term = Terminal::new(ResizableMockBackend {
            width: 10,
            height: 10,
        })
        .unwrap();
        mock_term.backend_mut().width = 400;
        mock_term.backend_mut().height = 200;
        let mut called = false;
        let drew_overflow = draw_synchronized(&mut mock_term, |_| {
            called = true;
        })
        .unwrap();
        assert!(!drew_overflow);
        assert!(!called);

        mock_term.backend_mut().width = 0;
        mock_term.backend_mut().height = 24;
        assert!(!draw_synchronized(&mut mock_term, |_| {
            called = true;
        })
        .unwrap());
        assert!(!called);
    }

    #[test]
    fn enable_bracketed_paste_graceful_handles_unsupported_error() {
        struct UnsupportedWriter;
        impl Write for UnsupportedWriter {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "bracketed paste unsupported",
                ))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut unsupported = UnsupportedWriter;
        assert!(!enable_bracketed_paste_graceful(&mut unsupported).unwrap());

        let mut ok_buf = Vec::new();
        assert!(enable_bracketed_paste_graceful(&mut ok_buf).unwrap());
        assert_eq!(String::from_utf8(ok_buf).unwrap(), "\x1b[?2004h");
    }

    #[test]
    fn paste_burst_detector_coalesces_multiline_burst_and_preserves_typing() {
        let mut burst = PasteBurstDetector::new();
        assert!(burst.is_empty());
        for ch in ['h', 'i'] {
            let k = press(KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(PasteBurstDetector::is_candidate_key(&k));
            burst.push(k);
        }
        assert!(!burst.has_enter());
        burst.push(press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(burst.has_enter());
        burst.push(press(KeyCode::Char('B'), KeyModifiers::SHIFT));
        assert_eq!(burst.len(), 4);
        assert_eq!(burst.into_paste_or_keys(), Ok("hi\nB".to_string()));

        // Lone Enter stays a key event.
        let mut single_enter = PasteBurstDetector::default();
        single_enter.push(press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(single_enter.into_paste_or_keys().is_err());

        // Plain typing without Enter stays key events.
        let mut plain = PasteBurstDetector::default();
        plain.push(press(KeyCode::Char('a'), KeyModifiers::NONE));
        plain.push(press(KeyCode::Char('b'), KeyModifiers::NONE));
        assert_eq!(plain.into_paste_or_keys().unwrap_err().len(), 2);

        // Multiple Enters without printable chars stay key events.
        let mut enters_only = PasteBurstDetector::default();
        enters_only.push(press(KeyCode::Enter, KeyModifiers::NONE));
        enters_only.push(press(KeyCode::Enter, KeyModifiers::NONE));
        assert!(enters_only.into_paste_or_keys().is_err());

        // Non-candidates rejected.
        assert!(!PasteBurstDetector::is_candidate_key(&press(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert!(!PasteBurstDetector::is_candidate_key(&press(
            KeyCode::Enter,
            KeyModifiers::ALT,
        )));
        assert!(!PasteBurstDetector::is_candidate_key(
            &KeyEvent::new_with_kind(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )
        ));

        // Repeat keys and Windows European AltGr symbols ARE candidates!
        let repeat_a =
            KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, KeyEventKind::Repeat);
        let altgr_at = KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        let altgr_euro = KeyEvent::new(
            KeyCode::Char('€'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert!(PasteBurstDetector::is_candidate_key(&repeat_a));
        assert!(PasteBurstDetector::is_candidate_key(&altgr_at));
        assert!(PasteBurstDetector::is_candidate_key(&altgr_euro));
        // Ctrl+Alt+alphanumeric stays rejected as a shortcut.
        assert!(!PasteBurstDetector::is_candidate_key(&press(
            KeyCode::Char('a'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        )));

        let mut altgr_burst = PasteBurstDetector::new();
        altgr_burst.push(repeat_a);
        altgr_burst.push(altgr_at);
        altgr_burst.push(press(KeyCode::Enter, KeyModifiers::NONE));
        altgr_burst.push(altgr_euro);
        assert_eq!(altgr_burst.into_paste_or_keys(), Ok("a@\n€".to_string()));
    }

    #[test]
    fn paste_burst_detector_exposes_buffered_keys_in_order() {
        let keys = [
            press(KeyCode::Char('a'), KeyModifiers::NONE),
            press(KeyCode::Enter, KeyModifiers::NONE),
            press(KeyCode::Char('b'), KeyModifiers::SHIFT),
        ];
        let mut burst = PasteBurstDetector::new();
        assert!(burst.keys().is_empty());
        for k in keys {
            burst.push(k);
        }
        assert_eq!(burst.keys(), keys);
        assert_eq!(burst.into_keys(), keys.to_vec());
    }

    #[test]
    fn register_panic_cleanup_deduplicates_and_runs_hooks() {
        static CALL_COUNT: AtomicUsize = AtomicUsize::new(0);
        fn sample_cleanup() {
            CALL_COUNT.fetch_add(1, Ordering::Relaxed);
        }

        let before = CALL_COUNT.load(Ordering::Relaxed);
        register_panic_cleanup(sample_cleanup);
        register_panic_cleanup(sample_cleanup);
        run_registered_panic_cleanups();
        assert_eq!(CALL_COUNT.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn focus_change_graceful_and_terminal_options_defaults_work() {
        let opts = TerminalOptions::default();
        assert!(opts.mouse);
        assert_eq!(opts.bracketed_paste, cfg!(not(windows)));
        assert!(!opts.focus_change);
        assert!(!opts.keyboard_enhancement);

        let mut wire = Vec::new();
        assert!(enable_focus_change_graceful(&mut wire).unwrap());
        assert_eq!(String::from_utf8(wire).unwrap(), "\x1b[?1004h");
    }

    #[test]
    fn keyboard_enhancement_skips_probe_on_dumb_term() {
        assert!(is_dumb_term_value(Some("dumb")));
        assert!(is_dumb_term_value(Some(" DUMB ")));
        assert!(!is_dumb_term_value(Some("xterm-256color")));
        assert!(!is_dumb_term_value(None));

        let mut wire = Vec::new();
        let mut probed = false;
        let enabled = enable_keyboard_enhancement_with(&mut wire, Some("dumb"), || {
            probed = true;
            Ok(true)
        });
        assert!(!enabled);
        assert!(
            !probed,
            "TERM=dumb must skip supports_keyboard_enhancement()"
        );
        assert!(wire.is_empty());

        let mut unsupported_wire = Vec::new();
        let enabled_unsupported =
            enable_keyboard_enhancement_with(&mut unsupported_wire, Some("xterm-256color"), || {
                probed = true;
                Ok(false)
            });
        assert!(!enabled_unsupported);
        assert!(probed, "non-dumb TERM must invoke capability probe");
        assert!(unsupported_wire.is_empty());

        #[cfg(unix)]
        {
            let mut ok_wire = Vec::new();
            let enabled_ok =
                enable_keyboard_enhancement_with(&mut ok_wire, Some("xterm-256color"), || Ok(true));
            assert!(enabled_ok);
            assert!(!ok_wire.is_empty());
        }
    }
}
