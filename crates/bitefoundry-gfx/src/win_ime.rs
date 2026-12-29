//! Windows IME conversion-mode preservation across focus loss/gain (#11).
//!
//! Windows 11 `ctfmon`/TSF asynchronously closes a plain `winit` IMM32 window's `HIMC`
//! (`open: true, conv: 1 -> open: false`) via `WM_IME_NOTIFY` after `Alt+Tab` focus return.
//! This observes `WM_IME_NOTIFY` / `WM_IME_SETCONTEXT` (passing every OS message untouched to
//! `DefSubclassProc`; zero text extraction, zero `WM_IME_COMPOSITION` / `WM_CHAR` handling)
//! and posts a coalesced `WM_APP` message to restore the saved native/alphanumeric state once
//! `ctfmon`'s focus-sync burst settles.

use std::cell::RefCell;
use std::rc::Rc;

use winit::keyboard::{Key, NamedKey};
use winit::window::Window;

const IME_CMODE_NATIVE: u32 = 1;
const MAX_FOCUS_RESTORES: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeMode {
    pub open: bool,
    pub conversion: u32,
    pub sentence: u32,
}

impl ImeMode {
    /// True when the IME is actively in native (Hangul) conversion mode rather than Alphanumeric.
    pub const fn is_native(self) -> bool {
        self.open && (self.conversion & IME_CMODE_NATIVE) != 0
    }
}

#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct FocusImeCore {
    saved: Option<ImeMode>,
    focused: bool,
    pending_restore: bool,
    restore_posted: bool,
    restores_left: u8,
    restoring: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl FocusImeCore {
    fn record(&mut self, mode: ImeMode, explicit_toggle: bool) -> bool {
        if self.pending_restore && !explicit_toggle {
            return false;
        }
        self.pending_restore = false;
        self.restore_posted = false;
        self.restores_left = 0;
        let changed = self.saved.is_none_or(|s| s.is_native() != mode.is_native());
        self.saved = Some(mode);
        changed
    }

    fn on_blur(&mut self) {
        self.focused = false;
        self.pending_restore = false;
        self.restore_posted = false;
        self.restores_left = 0;
    }

    fn on_focus(&mut self) -> Option<ImeMode> {
        self.focused = true;
        self.pending_restore = self.saved.is_some();
        self.restore_posted = false;
        self.restores_left = if self.saved.is_some() {
            MAX_FOCUS_RESTORES
        } else {
            0
        };
        self.saved
    }

    fn take_pending_restore(&mut self) -> Option<ImeMode> {
        std::mem::take(&mut self.pending_restore)
            .then_some(self.saved)
            .flatten()
    }

    /// Only triggers when effective native/alphanumeric state differs (ignoring transient TSF
    /// conversion flags like `9` or `4027` while `open` and `IME_CMODE_NATIVE` stay set).
    fn should_restore(&self, live: ImeMode) -> Option<ImeMode> {
        let target = self.saved?;
        (self.focused
            && !self.restoring
            && self.restores_left > 0
            && live.is_native() != target.is_native())
        .then_some(target)
    }
}

pub struct FocusIme {
    core: Rc<RefCell<FocusImeCore>>,
    #[cfg(windows)]
    attached_hwnd: Option<windows_sys::Win32::Foundation::HWND>,
}

impl Default for FocusIme {
    fn default() -> Self {
        Self {
            core: Rc::new(RefCell::new(FocusImeCore::default())),
            #[cfg(windows)]
            attached_hwnd: None,
        }
    }
}

impl FocusIme {
    pub fn attach(&mut self, window: &Window) {
        #[cfg(windows)]
        {
            self.attached_hwnd = win32::attach_subclass(window, &self.core);
        }
        #[cfg(not(windows))]
        let _ = window;
    }

    pub fn should_capture_key(key: &Key, synthetic: bool, focused: bool) -> bool {
        focused
            && !synthetic
            && !matches!(
                key,
                Key::Named(NamedKey::Alt | NamedKey::Tab | NamedKey::Super)
            )
    }

    pub fn capture(&mut self, window: &Window, explicit_toggle: bool) {
        if self.core.borrow().pending_restore && !explicit_toggle {
            return;
        }
        if let Some(mode) = read_mode(window) {
            self.core.borrow_mut().record(mode, explicit_toggle);
        }
    }

    pub fn on_blur(&mut self) {
        self.core.borrow_mut().on_blur();
    }

    pub fn on_focus(&mut self, window: &Window) {
        let target = self.core.borrow_mut().on_focus();
        if let Some(mode) = target {
            apply_mode_guarded(window, &self.core, mode);
        }
    }

    pub fn flush_pending_restore(&mut self, window: &Window) {
        let target = self.core.borrow_mut().take_pending_restore();
        if let Some(mode) = target {
            apply_mode_guarded(window, &self.core, mode);
        }
    }
}

#[cfg(windows)]
impl Drop for FocusIme {
    fn drop(&mut self) {
        if let Some(hwnd) = self.attached_hwnd.take() {
            win32::detach_subclass(hwnd, &self.core);
        }
    }
}

#[cfg(windows)]
mod win32 {
    use std::cell::RefCell;
    use std::rc::Rc;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Globalization::HIMC;
    use windows_sys::Win32::UI::Input::Ime::{
        ImmGetContext, ImmGetConversionStatus, ImmGetOpenStatus, ImmReleaseContext,
        ImmSetConversionStatus, ImmSetOpenStatus,
    };
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, WM_APP, WM_IME_NOTIFY, WM_IME_SETCONTEXT, WM_NCDESTROY,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    use super::{FocusImeCore, ImeMode};

    const SUBCLASS_ID: usize = 0x5342_0011;
    const WM_APP_RESTORE_IME: u32 = WM_APP + 0x42;

    struct Himc {
        hwnd: HWND,
        himc: HIMC,
    }

    impl Himc {
        fn acquire_hwnd(hwnd: HWND) -> Option<Self> {
            // SAFETY: `hwnd` is a live window handle on this UI thread; `Drop` pairs every
            // non-zero `ImmGetContext` with `ImmReleaseContext`.
            let himc = unsafe { ImmGetContext(hwnd) };
            (himc != 0).then(|| Self { hwnd, himc })
        }

        fn read(&self) -> Option<ImeMode> {
            let (mut conversion, mut sentence) = (0u32, 0u32);
            // SAFETY: `self.himc` is a live context handle for `self.hwnd`.
            if unsafe { ImmGetConversionStatus(self.himc, &mut conversion, &mut sentence) } == 0 {
                return None;
            }
            let open = unsafe { ImmGetOpenStatus(self.himc) } != 0;
            Some(ImeMode {
                open,
                conversion,
                sentence,
            })
        }

        fn apply(&self, current: Option<ImeMode>, target: ImeMode) {
            if current.is_some_and(|c| c.is_native() == target.is_native()) {
                return;
            }
            // SAFETY: `self.himc` is a live context handle for `self.hwnd`.
            unsafe {
                if target.open {
                    if current.is_none_or(|c| !c.open) {
                        ImmSetOpenStatus(self.himc, 1);
                    }
                    ImmSetConversionStatus(self.himc, target.conversion, target.sentence);
                } else {
                    ImmSetConversionStatus(self.himc, target.conversion, target.sentence);
                    if current.is_none_or(|c| c.open) {
                        ImmSetOpenStatus(self.himc, 0);
                    }
                }
            }
        }
    }

    impl Drop for Himc {
        fn drop(&mut self) {
            // SAFETY: `self.himc` was obtained from `ImmGetContext(self.hwnd)`.
            unsafe { ImmReleaseContext(self.hwnd, self.himc) };
        }
    }

    fn hwnd_of(window: &Window) -> Option<HWND> {
        let RawWindowHandle::Win32(h) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        Some(h.hwnd.get() as HWND)
    }

    pub fn read_mode(window: &Window) -> Option<ImeMode> {
        Himc::acquire_hwnd(hwnd_of(window)?)?.read()
    }

    pub fn apply_mode_guarded(window: &Window, core: &RefCell<FocusImeCore>, target: ImeMode) {
        let Some(hwnd) = hwnd_of(window) else {
            return;
        };
        let Some(guard) = Himc::acquire_hwnd(hwnd) else {
            return;
        };
        let current = guard.read();
        if current.is_some_and(|c| c.is_native() == target.is_native()) {
            return;
        }
        core.borrow_mut().restoring = true;
        guard.apply(current, target);
        core.borrow_mut().restoring = false;
    }

    pub fn attach_subclass(window: &Window, core: &Rc<RefCell<FocusImeCore>>) -> Option<HWND> {
        let hwnd = hwnd_of(window)?;
        let raw = Rc::into_raw(Rc::clone(core)) as usize;
        // SAFETY: `hwnd` belongs to the current UI thread; `raw` stays alive until either
        // `WM_NCDESTROY` or `detach_subclass` removes the subclass and reclaims the `Rc`.
        let ok = unsafe { SetWindowSubclass(hwnd, Some(ime_notify_proc), SUBCLASS_ID, raw) };
        if ok == 0 {
            unsafe { drop(Rc::from_raw(raw as *const RefCell<FocusImeCore>)) };
            return None;
        }
        Some(hwnd)
    }

    pub fn detach_subclass(hwnd: HWND, core: &Rc<RefCell<FocusImeCore>>) {
        // SAFETY: `RemoveWindowSubclass` returns non-zero only if the subclass was still
        // installed, guaranteeing the `Rc` clone handed to `SetWindowSubclass` is dropped once.
        let removed = unsafe { RemoveWindowSubclass(hwnd, Some(ime_notify_proc), SUBCLASS_ID) };
        if removed != 0 {
            let ptr = Rc::as_ptr(core);
            unsafe { drop(Rc::from_raw(ptr)) };
        }
    }

    unsafe extern "system" fn ime_notify_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid_subclass: usize,
        dw_ref_data: usize,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            let removed = unsafe { RemoveWindowSubclass(hwnd, Some(ime_notify_proc), SUBCLASS_ID) };
            if removed != 0 && dw_ref_data != 0 {
                unsafe { drop(Rc::from_raw(dw_ref_data as *const RefCell<FocusImeCore>)) };
            }
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        if msg == WM_APP_RESTORE_IME && dw_ref_data != 0 {
            let core = unsafe { &*(dw_ref_data as *const RefCell<FocusImeCore>) };
            if let Ok(mut state) = core.try_borrow_mut() {
                state.restore_posted = false;
                if let Some(guard) = Himc::acquire_hwnd(hwnd)
                    && let Some(live) = guard.read()
                    && let Some(target) = state.should_restore(live)
                {
                    state.restoring = true;
                    state.restores_left -= 1;
                    drop(state);
                    guard.apply(Some(live), target);
                    if let Ok(mut state) = core.try_borrow_mut() {
                        state.restoring = false;
                    }
                }
            }
            return 0;
        }
        let res = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        let is_ime_state_msg = msg == WM_IME_NOTIFY || (msg == WM_IME_SETCONTEXT && wparam != 0);
        if !is_ime_state_msg || dw_ref_data == 0 {
            return res;
        }
        let core = unsafe { &*(dw_ref_data as *const RefCell<FocusImeCore>) };
        let Ok(mut state) = core.try_borrow_mut() else {
            return res;
        };
        if state.restore_posted {
            return res;
        }
        let Some(guard) = Himc::acquire_hwnd(hwnd) else {
            return res;
        };
        let Some(live) = guard.read() else {
            return res;
        };
        if state.should_restore(live).is_some() {
            state.restore_posted = true;
            drop(state);
            // Post to our own queue so restoration runs after `ctfmon`'s synchronous notify burst.
            let posted = unsafe { PostMessageW(hwnd, WM_APP_RESTORE_IME, 0, 0) } != 0;
            if !posted && let Ok(mut state) = core.try_borrow_mut() {
                state.restore_posted = false;
            }
        }
        res
    }
}

#[cfg(windows)]
use win32::{apply_mode_guarded, read_mode};

#[cfg(not(windows))]
fn read_mode(_: &Window) -> Option<ImeMode> {
    None
}

#[cfg(not(windows))]
fn apply_mode_guarded(_: &Window, _: &RefCell<FocusImeCore>, _: ImeMode) {}

#[cfg(test)]
mod tests {
    use super::*;

    const HANGUL: ImeMode = ImeMode {
        open: true,
        conversion: 1,
        sentence: 8,
    };
    const TSF_TRANSIENT_9: ImeMode = ImeMode {
        open: true,
        conversion: 9,
        sentence: 8,
    };
    const TSF_TRANSIENT_4027: ImeMode = ImeMode {
        open: true,
        conversion: 4027,
        sentence: 8,
    };
    const TSF_CLOSED: ImeMode = ImeMode {
        open: false,
        conversion: 1,
        sentence: 8,
    };
    const ALPHA: ImeMode = ImeMode {
        open: false,
        conversion: 0,
        sentence: 8,
    };

    #[test]
    fn alt_tab_ignores_transient_flags_and_restores_delayed_tsf_close() {
        let mut st = FocusImeCore::default();
        assert!(st.record(HANGUL, false));
        assert!(!FocusIme::should_capture_key(
            &Key::Named(NamedKey::Alt),
            false,
            true
        ));
        st.on_blur();
        assert_eq!(st.take_pending_restore(), None);
        assert_eq!(st.should_restore(TSF_CLOSED), None);
        assert_eq!(st.on_focus(), Some(HANGUL));
        assert!(!FocusIme::should_capture_key(
            &Key::Named(NamedKey::Tab),
            false,
            true
        ));
        assert!(!FocusIme::should_capture_key(
            &Key::Named(NamedKey::Tab),
            true,
            true
        ));
        // Non-toggle input arriving before `about_to_wait` must not clobber pending restore.
        assert!(!st.record(ALPHA, false));
        assert_eq!(st.take_pending_restore(), Some(HANGUL));
        assert_eq!(st.take_pending_restore(), None);
        // Transient TSF conversion flags while `open == true` & native bit set are ignored.
        assert_eq!(st.should_restore(TSF_TRANSIENT_9), None);
        assert_eq!(st.should_restore(TSF_TRANSIENT_4027), None);
        assert_eq!(st.restores_left, MAX_FOCUS_RESTORES);
        // Delayed `open: false` triggers restore.
        assert_eq!(st.should_restore(TSF_CLOSED), Some(HANGUL));
    }

    #[test]
    fn explicit_toggle_after_focus_cancels_pending_and_notify_restores() {
        let mut st = FocusImeCore::default();
        st.record(HANGUL, false);
        st.on_blur();
        assert_eq!(st.on_focus(), Some(HANGUL));
        assert!(FocusIme::should_capture_key(
            &Key::Named(NamedKey::HangulMode),
            false,
            true
        ));
        assert!(st.record(ALPHA, true));
        assert_eq!(st.take_pending_restore(), None);
        assert_eq!(st.should_restore(TSF_CLOSED), None);
        st.on_blur();
        assert_eq!(st.on_focus(), Some(ALPHA));
    }
}
