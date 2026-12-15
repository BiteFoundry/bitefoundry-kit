//! Unix Ctrl+C handling while [`super::run_with_suspended_tui`] hands the terminal to a child.
//!
//! Leaving raw mode turns Ctrl+C back into SIGINT for the whole foreground process group, so a
//! default disposition would end the app along with the child. A caught no-op handler keeps the
//! app alive, and `execve` resets caught handlers to `SIG_DFL`, so the child still stops on
//! Ctrl+C (`SIG_IGN` would be inherited across `execve` and the child would ignore it too).

/// Swaps a default (`SIG_DFL`) SIGINT disposition for a no-op handler until dropped, then
/// restores the previous `sigaction` (handler, flags and mask). An app's own handler or
/// `SIG_IGN` is left untouched.
pub(super) struct SuspendSigintGuard {
    prev: Option<libc::sigaction>,
}

extern "C" fn noop_sigint(_: libc::c_int) {}

impl SuspendSigintGuard {
    pub(super) fn install() -> Self {
        // SAFETY: `sigaction` reads `new` and writes `prev`, both initialized `sigaction`
        // values that outlive each call; `noop_sigint` is async-signal-safe (it does nothing).
        unsafe {
            let mut prev: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGINT, std::ptr::null(), &mut prev) != 0
                || prev.sa_sigaction != libc::SIG_DFL
            {
                return Self { prev: None };
            }
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = noop_sigint as extern "C" fn(libc::c_int) as libc::sighandler_t;
            new.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut new.sa_mask);
            let installed = libc::sigaction(libc::SIGINT, &new, std::ptr::null_mut()) == 0;
            Self {
                prev: installed.then_some(prev),
            }
        }
    }
}

impl Drop for SuspendSigintGuard {
    fn drop(&mut self) {
        if let Some(prev) = &self.prev {
            // SAFETY: `prev` is the disposition `sigaction` reported in `install`.
            unsafe { libc::sigaction(libc::SIGINT, prev, std::ptr::null_mut()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::fd::FromRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::{mem, ptr};

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use super::*;
    use crate::terminal::{run_with_suspended_tui, TerminalGuard};

    fn noop() -> libc::sighandler_t {
        noop_sigint as extern "C" fn(libc::c_int) as libc::sighandler_t
    }

    fn current_sigint() -> libc::sigaction {
        // SAFETY: only reads the SIGINT disposition into a zeroed `sigaction`.
        unsafe {
            let mut act: libc::sigaction = mem::zeroed();
            assert_eq!(libc::sigaction(libc::SIGINT, ptr::null(), &mut act), 0);
            act
        }
    }

    fn set_sigint(handler: libc::sighandler_t, masked: libc::c_int) {
        // SAFETY: the isolated test process owns its SIGINT disposition.
        unsafe {
            let mut act: libc::sigaction = mem::zeroed();
            act.sa_sigaction = handler;
            libc::sigemptyset(&mut act.sa_mask);
            libc::sigaddset(&mut act.sa_mask, masked);
            assert_eq!(libc::sigaction(libc::SIGINT, &act, ptr::null_mut()), 0);
        }
    }

    /// Re-runs `test` in a child copy of this test binary that leads a new session with a fresh
    /// PTY as its controlling terminal (stdin) and a default SIGINT disposition, so a Ctrl+C
    /// written to the PTY master reaches only that process group.
    fn in_isolated_pty(test: &str, run: impl FnOnce(&mut File)) {
        const CHILD: &str = "BITEFOUNDRY_SIGINT_PTY_TEST";
        if std::env::var_os(CHILD).is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{module}::{test}"), "--nocapture"])
                .env(CHILD, "1")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{:?}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let (mut master, mut slave) = (-1, -1);
        // SAFETY: this re-executed child owns the new session and both PTY descriptors.
        let mut master = unsafe {
            assert_ne!(libc::setsid(), -1);
            // null_mut: macOS declares termios/winsize as *mut, Linux as *const (*mut coerces).
            let (name, termios, size) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
            assert_eq!(
                libc::openpty(&mut master, &mut slave, name, termios, size),
                0
            );
            assert_eq!(libc::ioctl(slave, libc::TIOCSCTTY as _, 0), 0);
            assert_eq!(libc::dup2(slave, libc::STDIN_FILENO), libc::STDIN_FILENO);
            libc::close(slave);
            File::from_raw_fd(master)
        };
        set_sigint(libc::SIG_DFL, libc::SIGUSR1);
        run(&mut master);
        // Closing the master would hang up this session (SIGHUP) before the harness reports.
        mem::forget(master);
    }

    #[test]
    fn install_swaps_only_default_sigint_and_drop_restores_it() {
        in_isolated_pty(
            "install_swaps_only_default_sigint_and_drop_restores_it",
            |_| {
                let before = current_sigint();
                {
                    let _guard = SuspendSigintGuard::install();
                    let active = current_sigint();
                    assert_eq!(active.sa_sigaction, noop());
                    assert_ne!(active.sa_flags & libc::SA_RESTART, 0);
                }
                let after = current_sigint();
                assert_eq!(after.sa_sigaction, libc::SIG_DFL);
                assert_eq!(after.sa_flags, before.sa_flags);
                // SAFETY: `after.sa_mask` is an initialized signal set.
                assert_eq!(
                    unsafe { libc::sigismember(&after.sa_mask, libc::SIGUSR1) },
                    1
                );

                extern "C" fn app_handler(_: libc::c_int) {}
                let app = app_handler as extern "C" fn(libc::c_int) as libc::sighandler_t;
                for handler in [app, libc::SIG_IGN] {
                    set_sigint(handler, libc::SIGUSR1);
                    let _guard = SuspendSigintGuard::install();
                    assert_eq!(current_sigint().sa_sigaction, handler);
                }
            },
        );
    }

    #[test]
    fn ctrl_c_stops_the_child_and_the_suspended_tui_survives() {
        in_isolated_pty(
            "ctrl_c_stops_the_child_and_the_suspended_tui_survives",
            |master| {
                let mut terminal = Terminal::new(TestBackend::new(20, 5)).unwrap();
                let mut guard = TerminalGuard::enter(false, false).unwrap();
                let status = run_with_suspended_tui(&mut terminal, &mut guard, None, || {
                    let mut child = Command::new("/bin/sh")
                        .args(["-c", "echo ready; exec sleep 10"])
                        .stdout(Stdio::piped())
                        .spawn()?;
                    let mut ready = String::new();
                    BufReader::new(child.stdout.take().unwrap()).read_line(&mut ready)?;
                    assert_eq!(ready, "ready\n");
                    master.write_all(b"\x03")?; // Ctrl+C on the cooked-mode PTY.
                    child.wait()
                })
                .unwrap();
                assert_eq!(status.signal(), Some(libc::SIGINT), "{status:?}");
                assert_eq!(current_sigint().sa_sigaction, libc::SIG_DFL);

                let failed = run_with_suspended_tui(&mut terminal, &mut guard, None, || {
                    io::Result::<()>::Err(io::Error::other("editor failed"))
                });
                assert!(failed.is_err());
                assert_eq!(current_sigint().sa_sigaction, libc::SIG_DFL);
            },
        );
    }
}
