//! Resilient Ratatui [`Backend`] wrapper that gracefully handles terminals and PTYs
//! that do not answer ANSI Device Status Report (`CSI 6 n` / `\x1b[6n`) cursor-position
//! queries.
//!
//! When Crossterm cannot read a DSR response within its timeout (~2s), it returns
//! `"The cursor position could not be read within a normal duration"`, which otherwise
//! crashes TUI startup or rendering. [`SafeCursorBackend`] catches that failure, latches
//! `cursor_query_unsupported`, and serves the last locally tracked cursor [`Position`]
//! instantaneously on all subsequent calls — and skips DSR altogether when `TERM=dumb`.

use std::io::{self, Write};

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use ratatui::Terminal;

use super::is_dumb_term;

/// Ratatui [`Backend`] adapter that falls back to locally tracked cursor coordinates when
/// the underlying terminal does not respond to cursor-position queries (`\x1b[6n`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeCursorBackend<B> {
    inner: B,
    last_cursor: Position,
    cursor_query_unsupported: bool,
}

impl<B> SafeCursorBackend<B> {
    /// Wraps `inner` with [`Position::ORIGIN`] as the initial fallback cursor position.
    ///
    /// Immediately disables live cursor-position queries when `TERM=dumb` so dumb or
    /// headless PTYs never stall waiting for an ANSI DSR response.
    #[must_use]
    pub fn new(inner: B) -> Self {
        Self::new_with_fallback(inner, Position::ORIGIN, is_dumb_term())
    }

    /// Wraps `inner` with an explicit fallback `initial_cursor` and `disable_cursor_query`
    /// flag.
    #[must_use]
    pub const fn new_with_fallback(
        inner: B,
        initial_cursor: Position,
        disable_cursor_query: bool,
    ) -> Self {
        Self {
            inner,
            last_cursor: initial_cursor,
            cursor_query_unsupported: disable_cursor_query,
        }
    }

    /// Returns a shared reference to the wrapped backend.
    #[must_use]
    pub const fn inner(&self) -> &B {
        &self.inner
    }

    /// Returns a mutable reference to the wrapped backend.
    #[must_use]
    pub const fn inner_mut(&mut self) -> &mut B {
        &mut self.inner
    }

    /// Consumes this wrapper and returns the inner backend.
    #[must_use]
    pub fn into_inner(self) -> B {
        self.inner
    }

    /// Returns `true` when live cursor-position queries are disabled (either because
    /// `TERM=dumb`, explicitly configured via [`SafeCursorBackend::new_with_fallback`], or
    /// latched after an inner `get_cursor_position` failure).
    #[must_use]
    pub const fn cursor_query_unsupported(&self) -> bool {
        self.cursor_query_unsupported
    }
}

impl<B: Backend> Backend for SafeCursorBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        if self.cursor_query_unsupported {
            return Ok(self.last_cursor);
        }
        match self.inner.get_cursor_position() {
            Ok(pos) => {
                self.last_cursor = pos;
                Ok(pos)
            }
            Err(_) => {
                self.cursor_query_unsupported = true;
                Ok(self.last_cursor)
            }
        }
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        let pos = position.into();
        self.inner.set_cursor_position(pos)?;
        self.last_cursor = pos;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()?;
        self.last_cursor = Position::ORIGIN;
        Ok(())
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()
    }
}

/// Opens a Ratatui [`Terminal`] backed by [`SafeCursorBackend<CrosstermBackend<W>>`] so
/// startup, clearing, and drawing succeed even in PTYs that do not answer ANSI DSR
/// cursor-position queries.
pub fn open_resilient_terminal<W: Write>(
    writer: W,
) -> io::Result<Terminal<SafeCursorBackend<CrosstermBackend<W>>>> {
    let backend = SafeCursorBackend::new(CrosstermBackend::new(writer));
    Terminal::new(backend)
}

/// [`open_resilient_terminal`] over stdout behind a 64 KiB [`io::BufWriter`].
///
/// Ratatui queues one small write per changed cell and flushes once per frame; raw
/// [`io::Stdout`] is line-buffered at 1 KiB, so a full repaint otherwise becomes hundreds of
/// write syscalls. Anything written straight to `io::stdout()` goes out immediately, so do
/// that only between frames (each `draw` ends with a flush).
pub fn open_resilient_stdout(
) -> io::Result<Terminal<SafeCursorBackend<CrosstermBackend<io::BufWriter<io::Stdout>>>>> {
    open_resilient_terminal(io::BufWriter::with_capacity(64 * 1024, io::stdout()))
}

#[cfg(test)]
mod tests {
    use std::io;

    use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
    use ratatui::buffer::Cell;
    use ratatui::layout::{Position, Size};
    use ratatui::widgets::Paragraph;
    use ratatui::{Terminal, TerminalOptions, Viewport};

    use super::*;

    #[derive(Debug)]
    struct CursorFailingBackend {
        inner: TestBackend,
        fail_cursor_query: bool,
        fail_set_cursor: bool,
        fail_clear: bool,
        cursor_query_calls: usize,
        append_lines_total: u16,
        hide_cursor_calls: usize,
        show_cursor_calls: usize,
        clear_region_calls: usize,
        flush_calls: usize,
    }

    impl CursorFailingBackend {
        fn new(width: u16, height: u16) -> Self {
            Self {
                inner: TestBackend::new(width, height),
                fail_cursor_query: true,
                fail_set_cursor: false,
                fail_clear: false,
                cursor_query_calls: 0,
                append_lines_total: 0,
                hide_cursor_calls: 0,
                show_cursor_calls: 0,
                clear_region_calls: 0,
                flush_calls: 0,
            }
        }
    }

    impl Backend for CursorFailingBackend {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.inner
                .draw(content)
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn append_lines(&mut self, n: u16) -> io::Result<()> {
            self.append_lines_total = self.append_lines_total.saturating_add(n);
            self.inner
                .append_lines(n)
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.hide_cursor_calls += 1;
            self.inner
                .hide_cursor()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.show_cursor_calls += 1;
            self.inner
                .show_cursor()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            self.cursor_query_calls += 1;
            if self.fail_cursor_query {
                Err(io::Error::other(
                    "The cursor position could not be read within a normal duration",
                ))
            } else {
                self.inner
                    .get_cursor_position()
                    .map_err(|err| io::Error::other(err.to_string()))
            }
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            if self.fail_set_cursor {
                return Err(io::Error::other("set_cursor_position failed"));
            }
            self.inner
                .set_cursor_position(position)
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn clear(&mut self) -> io::Result<()> {
            if self.fail_clear {
                return Err(io::Error::other("clear failed"));
            }
            self.inner
                .clear()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
            self.clear_region_calls += 1;
            self.inner
                .clear_region(clear_type)
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn size(&self) -> io::Result<Size> {
            self.inner
                .size()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            self.inner
                .window_size()
                .map_err(|err| io::Error::other(err.to_string()))
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flush_calls += 1;
            self.inner
                .flush()
                .map_err(|err| io::Error::other(err.to_string()))
        }
    }

    #[test]
    fn terminal_new_draw_and_clear_succeed_when_cursor_query_fails() {
        let failing = CursorFailingBackend::new(40, 10);
        let backend = SafeCursorBackend::new_with_fallback(failing, Position::ORIGIN, false);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.clear().unwrap();
        terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("resilient tui"), f.area());
                f.set_cursor_position(Position::new(5, 2));
            })
            .unwrap();

        assert_eq!(terminal.get_cursor_position().unwrap(), Position::new(5, 2));
        assert!(terminal.backend().cursor_query_unsupported());

        let row0: String = (0..13)
            .map(|x| terminal.backend().inner().inner.buffer()[(x, 0)].symbol())
            .collect();
        assert_eq!(row0, "resilient tui");

        // Inline viewport calls `get_cursor_position()` during `Terminal::with_options`.
        let inline_failing = CursorFailingBackend::new(40, 10);
        let inline_backend =
            SafeCursorBackend::new_with_fallback(inline_failing, Position::new(0, 3), false);
        let mut inline_terminal = Terminal::with_options(
            inline_backend,
            TerminalOptions {
                viewport: Viewport::Inline(4),
            },
        )
        .unwrap();
        assert!(inline_terminal.backend().cursor_query_unsupported());
        assert_eq!(inline_terminal.backend().inner().cursor_query_calls, 1);
        inline_terminal
            .draw(|f| {
                f.render_widget(Paragraph::new("inline ok"), f.area());
            })
            .unwrap();
        assert_eq!(inline_terminal.backend().inner().cursor_query_calls, 1);
    }

    #[test]
    fn cursor_query_failure_latches_and_tracks_set_cursor_and_clear() {
        let failing = CursorFailingBackend::new(80, 24);
        let mut backend = SafeCursorBackend::new_with_fallback(failing, Position::new(2, 4), false);

        assert!(!backend.cursor_query_unsupported());
        // First query hits inner, fails, latches, and falls back to initial cursor.
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(2, 4));
        assert!(backend.cursor_query_unsupported());
        assert_eq!(backend.inner().cursor_query_calls, 1);

        // Subsequent queries NEVER touch inner again.
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(2, 4));
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(2, 4));
        assert_eq!(backend.inner().cursor_query_calls, 1);

        // `set_cursor_position` updates the tracked position.
        backend.set_cursor_position((15, 7)).unwrap();
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(15, 7));
        assert_eq!(backend.inner().cursor_query_calls, 1);

        // Failed `set_cursor_position` does NOT overwrite tracked position.
        backend.inner_mut().fail_set_cursor = true;
        assert!(backend.set_cursor_position((30, 10)).is_err());
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(15, 7));
        backend.inner_mut().fail_set_cursor = false;

        // Failed `clear` does NOT reset tracked position.
        backend.inner_mut().fail_clear = true;
        assert!(backend.clear().is_err());
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(15, 7));
        backend.inner_mut().fail_clear = false;

        // Successful `clear` resets tracked position to ORIGIN.
        backend.clear().unwrap();
        assert_eq!(backend.get_cursor_position().unwrap(), Position::ORIGIN);
        assert_eq!(backend.inner().cursor_query_calls, 1);
    }

    #[test]
    fn disabled_cursor_query_never_invokes_inner_query() {
        let failing = CursorFailingBackend::new(80, 24);
        let mut backend = SafeCursorBackend::new_with_fallback(failing, Position::new(1, 1), true);

        assert!(backend.cursor_query_unsupported());
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(1, 1));
        assert_eq!(backend.inner().cursor_query_calls, 0);

        backend.set_cursor_position(Position::new(9, 3)).unwrap();
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(9, 3));
        assert_eq!(backend.inner().cursor_query_calls, 0);
    }

    #[test]
    fn healthy_backend_updates_cached_cursor_and_delegates_all_methods() {
        let mut healthy = CursorFailingBackend::new(60, 20);
        healthy.fail_cursor_query = false;
        let mut backend = SafeCursorBackend::new_with_fallback(healthy, Position::ORIGIN, false);

        backend.inner_mut().set_cursor_position((4, 6)).unwrap();
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(4, 6));
        assert!(!backend.cursor_query_unsupported());
        assert_eq!(backend.inner().cursor_query_calls, 1);

        // If cursor query starts failing later, it falls back to the last observed live cursor.
        backend.inner_mut().fail_cursor_query = true;
        assert_eq!(backend.get_cursor_position().unwrap(), Position::new(4, 6));
        assert!(backend.cursor_query_unsupported());
        assert_eq!(backend.inner().cursor_query_calls, 2);

        backend.append_lines(3).unwrap();
        backend.hide_cursor().unwrap();
        backend.show_cursor().unwrap();
        backend.clear_region(ClearType::CurrentLine).unwrap();
        backend.flush().unwrap();
        assert_eq!(backend.size().unwrap(), Size::new(60, 20));
        assert_eq!(
            backend.window_size().unwrap().columns_rows,
            Size::new(60, 20)
        );

        let inner = backend.into_inner();
        assert_eq!(inner.append_lines_total, 3);
        assert_eq!(inner.hide_cursor_calls, 1);
        assert_eq!(inner.show_cursor_calls, 1);
        assert_eq!(inner.clear_region_calls, 1);
        assert_eq!(inner.flush_calls, 1);
    }

    #[test]
    fn open_resilient_stdout_returns_a_buffered_stdout_terminal() {
        type BufferedStdoutTerminal =
            Terminal<SafeCursorBackend<CrosstermBackend<io::BufWriter<io::Stdout>>>>;
        let _open: fn() -> io::Result<BufferedStdoutTerminal> = open_resilient_stdout;
    }

    #[test]
    fn new_constructor_wraps_inner_and_exposes_accessors() {
        let failing = CursorFailingBackend::new(20, 5);
        let backend = SafeCursorBackend::new(failing);
        assert_eq!(backend.size().unwrap(), Size::new(20, 5));
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.clear().unwrap();
        terminal
            .draw(|f| f.render_widget(Paragraph::new("ok"), f.area()))
            .unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), Position::ORIGIN);
    }
}
