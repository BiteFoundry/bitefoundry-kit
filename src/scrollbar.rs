//! Scrollbar geometry, track click classification, thumb drag offset mapping, and rendering.

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::Rect;
use ratatui_core::style::Style;

/// Visual rendering mode for [`render_scrollbar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarStyle {
    /// Paints only the thumb using a hairline bar (`│`) and leaves the remaining track transparent.
    BareHairline,
    /// Paints the full track using a hairline bar (`│`) and the thumb using a bold bar (`┃`).
    TrackAndThumb,
}

/// Semantic result of clicking a scrollbar track or thumb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarAction {
    /// Pointer landed on the thumb at `grab_offset` rows below `thumb_top`.
    ThumbGrab {
        /// Row offset within the thumb so dragging does not jump.
        grab_offset: u16,
    },
    /// Pointer landed on the track above the thumb (scroll up one page).
    PageUp,
    /// Pointer landed on the track below the thumb (scroll down one page).
    PageDown,
    /// Direct jump to an exact scroll offset.
    JumpTo(usize),
}

/// Calculated geometry of a vertical scrollbar track and thumb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarGeom {
    /// Full scrollbar track area in terminal coordinates.
    pub track: Rect,
    /// Total number of logical content items / rows.
    pub content_len: usize,
    /// Number of visible items / rows in the viewport.
    pub viewport_len: usize,
    /// Current scroll offset, clamped to `0..=max_scroll()`.
    pub scroll_offset: usize,
    /// Absolute terminal row where the thumb starts.
    pub thumb_top: u16,
    /// Thumb height in terminal rows.
    pub thumb_len: u16,
}

impl ScrollbarGeom {
    /// Computes thumb position and height from track dimensions and scroll state.
    #[must_use]
    pub fn new(track: Rect, content_len: usize, viewport_len: usize, scroll_offset: usize) -> Self {
        let track_h = usize::from(track.height);
        let max_scroll = content_len.saturating_sub(viewport_len);
        let clamped_offset = scroll_offset.min(max_scroll);

        if track_h == 0 {
            return Self {
                track,
                content_len,
                viewport_len,
                scroll_offset: clamped_offset,
                thumb_top: track.y,
                thumb_len: 0,
            };
        }

        if max_scroll == 0 || content_len == 0 {
            return Self {
                track,
                content_len,
                viewport_len,
                scroll_offset: 0,
                thumb_top: track.y,
                thumb_len: track.height,
            };
        }

        let numer = u128::from(viewport_len.max(1) as u64) * u128::from(track_h as u64);
        let thumb_h =
            (numer / u128::from(content_len as u64)).clamp(1, u128::from(track_h as u64)) as usize;
        let travel = track_h.saturating_sub(thumb_h);

        let thumb_rel = if travel == 0 {
            0
        } else {
            let num = u128::from(clamped_offset as u64) * u128::from(travel as u64)
                + u128::from((max_scroll / 2) as u64);
            ((num / u128::from(max_scroll as u64)) as usize).min(travel)
        };

        let thumb_top = track
            .y
            .saturating_add(u16::try_from(thumb_rel).unwrap_or(u16::MAX));
        let thumb_len = u16::try_from(thumb_h).unwrap_or(track.height);

        Self {
            track,
            content_len,
            viewport_len,
            scroll_offset: clamped_offset,
            thumb_top,
            thumb_len,
        }
    }

    /// Maximum valid scroll offset (`content_len.saturating_sub(viewport_len)`).
    #[must_use]
    pub const fn max_scroll(&self) -> usize {
        self.content_len.saturating_sub(self.viewport_len)
    }

    /// Returns `true` if the content overflows the viewport and the track has non-zero height.
    #[must_use]
    pub const fn is_scrollable(&self) -> bool {
        self.max_scroll() > 0 && self.track.height > 0
    }

    /// Returns the thumb's bounding rectangle in terminal coordinates.
    #[must_use]
    pub const fn thumb_rect(&self) -> Rect {
        Rect::new(
            self.track.x,
            self.thumb_top,
            self.track.width,
            self.thumb_len,
        )
    }

    /// Recommended step size for [`ScrollbarAction::PageUp`] / [`ScrollbarAction::PageDown`].
    #[must_use]
    pub fn page_step(&self) -> usize {
        self.viewport_len.saturating_sub(1).max(1)
    }

    /// Classifies a click at `click_row` into a thumb grab, page-up, or page-down action.
    #[must_use]
    pub fn click_action(&self, click_row: u16) -> ScrollbarAction {
        if !self.is_scrollable() {
            return ScrollbarAction::JumpTo(0);
        }
        let thumb_bottom = self.thumb_top.saturating_add(self.thumb_len);
        if click_row >= self.thumb_top && click_row < thumb_bottom {
            ScrollbarAction::ThumbGrab {
                grab_offset: click_row.saturating_sub(self.thumb_top),
            }
        } else if click_row < self.thumb_top {
            ScrollbarAction::PageUp
        } else {
            ScrollbarAction::PageDown
        }
    }

    /// Computes a direct [`ScrollbarAction::JumpTo`] action centering the thumb on `click_row`.
    #[must_use]
    pub fn jump_action(&self, click_row: u16) -> ScrollbarAction {
        ScrollbarAction::JumpTo(self.row_to_offset(click_row, self.thumb_len / 2))
    }

    /// Maps a pointer `drag_row` (adjusted by `grab_offset`) to an exact clamped scroll offset
    /// in `0..=max_scroll()`.
    #[must_use]
    pub fn row_to_offset(&self, drag_row: u16, grab_offset: u16) -> usize {
        let max_scroll = self.max_scroll();
        if max_scroll == 0 || self.track.height == 0 {
            return 0;
        }
        let travel = self.track.height.saturating_sub(self.thumb_len);
        if travel == 0 {
            return 0;
        }
        let desired_top = drag_row.saturating_sub(grab_offset);
        let rel = desired_top.saturating_sub(self.track.y).min(travel);
        let num = u128::from(rel) * u128::from(max_scroll as u64) + u128::from(travel / 2);
        let offset = (num / u128::from(travel)) as usize;
        offset.min(max_scroll)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveThumbDrag<Id> {
    id: Id,
    geom: ScrollbarGeom,
    grab_offset: u16,
}

/// Tracks an active scrollbar thumb drag and maps pointer rows to exact scroll offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarDrag<Id = u8> {
    active: Option<ActiveThumbDrag<Id>>,
}

impl<Id> Default for ScrollbarDrag<Id> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id> ScrollbarDrag<Id> {
    /// Creates an idle scrollbar drag state.
    #[must_use]
    pub const fn new() -> Self {
        Self { active: None }
    }

    /// Begins dragging the thumb for scrollbar `id`.
    pub fn start(&mut self, id: Id, geom: ScrollbarGeom, grab_offset: u16) {
        self.active = Some(ActiveThumbDrag {
            id,
            geom,
            grab_offset,
        });
    }

    /// Maps `drag_row` to the corresponding clamped scroll offset in `0..=max_scroll()`.
    #[must_use]
    pub fn update(&self, drag_row: u16) -> Option<usize> {
        let active = self.active.as_ref()?;
        Some(active.geom.row_to_offset(drag_row, active.grab_offset))
    }

    /// Ends the thumb drag and returns its identifier if one was active.
    pub fn end(&mut self) -> Option<Id> {
        self.active.take().map(|a| a.id)
    }

    /// Cancels any active thumb drag.
    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Returns `true` while dragging a scrollbar thumb.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.active.is_some()
    }
}

impl<Id: Copy + Eq> ScrollbarDrag<Id> {
    /// Returns the identifier of the scrollbar currently being dragged.
    #[must_use]
    pub fn active_id(&self) -> Option<Id> {
        self.active.map(|a| a.id)
    }
}

/// Renders a vertical scrollbar described by `geom` directly into `buf`.
///
/// - Hides completely (leaving `buf` untouched) when `!geom.is_scrollable()`.
/// - Safely clips rendering to `geom.track.intersection(buf.area)`.
/// - In [`ScrollbarStyle::BareHairline`], paints `"│"` with `thumb_style` on thumb cells only.
/// - In [`ScrollbarStyle::TrackAndThumb`], paints `"│"` with `track_style` on non-thumb track
///   cells and `"┃"` with `thumb_style` on thumb cells.
pub fn render_scrollbar(
    buf: &mut Buffer,
    geom: ScrollbarGeom,
    thumb_style: Style,
    track_style: Style,
    mode: ScrollbarStyle,
) {
    if !geom.is_scrollable() {
        return;
    }
    let clipped = geom.track.intersection(buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return;
    }

    let thumb_bottom = geom.thumb_top.saturating_add(geom.thumb_len);
    for row in clipped.y..clipped.bottom() {
        let is_thumb = row >= geom.thumb_top && row < thumb_bottom;
        for col in clipped.x..clipped.right() {
            match mode {
                ScrollbarStyle::BareHairline => {
                    if is_thumb {
                        buf[(col, row)].set_symbol("│").set_style(thumb_style);
                    }
                }
                ScrollbarStyle::TrackAndThumb => {
                    if is_thumb {
                        buf[(col, row)].set_symbol("┃").set_style(thumb_style);
                    } else {
                        buf[(col, row)].set_symbol("│").set_style(track_style);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui_core::style::Color;

    use super::*;

    #[test]
    fn thumb_geometry_and_click_classification() {
        // Track rows 2..22 (height 20), 100 items, viewport 20 -> max_scroll = 80, thumb_len = 4.
        let track = Rect::new(79, 2, 1, 20);
        let geom = ScrollbarGeom::new(track, 100, 20, 40);
        assert!(geom.is_scrollable());
        assert_eq!(geom.max_scroll(), 80);
        assert_eq!(geom.thumb_len, 4);
        assert_eq!(geom.thumb_top, 10); // travel = 16, halfway = 8 -> 2 + 8 = 10

        assert_eq!(geom.click_action(5), ScrollbarAction::PageUp);
        assert_eq!(
            geom.click_action(10),
            ScrollbarAction::ThumbGrab { grab_offset: 0 }
        );
        assert_eq!(
            geom.click_action(12),
            ScrollbarAction::ThumbGrab { grab_offset: 2 }
        );
        assert_eq!(geom.click_action(15), ScrollbarAction::PageDown);
    }

    #[test]
    fn thumb_drag_hits_exact_endpoints() {
        let track = Rect::new(79, 2, 1, 20);
        let geom = ScrollbarGeom::new(track, 100, 20, 0);
        let mut drag = ScrollbarDrag::default();
        drag.start(0_u8, geom, 1);

        // Dragging above track clamps to 0.
        assert_eq!(drag.update(0), Some(0));
        assert_eq!(drag.update(3), Some(0));
        // Halfway down travel (16 / 2 = 8 -> top 10, drag_row 11 with grab_offset 1).
        assert_eq!(drag.update(11), Some(40));
        // Dragging to or past bottom reaches exact max_scroll (80).
        assert_eq!(drag.update(19), Some(80));
        assert_eq!(drag.update(200), Some(80));
        assert_eq!(drag.end(), Some(0));
        assert_eq!(drag.update(10), None);
    }

    #[test]
    fn non_scrollable_and_empty_track() {
        let track = Rect::new(10, 0, 1, 10);
        let fit = ScrollbarGeom::new(track, 5, 10, 99);
        assert!(!fit.is_scrollable());
        assert_eq!(fit.thumb_len, 10);
        assert_eq!(fit.click_action(3), ScrollbarAction::JumpTo(0));
        assert_eq!(fit.row_to_offset(5, 0), 0);

        let empty = ScrollbarGeom::new(Rect::new(10, 0, 1, 0), 100, 10, 5);
        assert!(!empty.is_scrollable());
        assert_eq!(empty.thumb_len, 0);
    }

    #[test]
    fn render_scrollbar_hides_when_not_scrollable() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 6));
        for row in 0..6 {
            buf[(3, row)].set_symbol("x");
        }
        let geom = ScrollbarGeom::new(Rect::new(3, 0, 1, 6), 4, 6, 0);
        assert!(!geom.is_scrollable());

        let thumb = Style::default().fg(Color::Cyan);
        let track = Style::default().fg(Color::DarkGray);
        render_scrollbar(&mut buf, geom, thumb, track, ScrollbarStyle::BareHairline);
        render_scrollbar(&mut buf, geom, thumb, track, ScrollbarStyle::TrackAndThumb);

        for row in 0..6 {
            assert_eq!(buf[(3, row)].symbol(), "x");
            assert_eq!(buf[(3, row)].fg, Color::Reset);
        }
    }

    #[test]
    fn render_scrollbar_bare_hairline_vs_track_and_thumb() {
        let thumb_style = Style::default().fg(Color::Cyan);
        let track_style = Style::default().fg(Color::DarkGray);
        // Track rows 1..11 (height 10), 50 items, viewport 10 -> thumb_len = 2, scroll = 20 (half) -> thumb_top = 5 (rows 5..7).
        let geom = ScrollbarGeom::new(Rect::new(4, 1, 1, 10), 50, 10, 20);
        assert_eq!(geom.thumb_top, 5);
        assert_eq!(geom.thumb_len, 2);

        // BareHairline: only thumb rows 5..7 are painted with "│" + thumb_style; track rows untouched.
        let mut bare = Buffer::empty(Rect::new(0, 0, 6, 12));
        for row in 0..12 {
            bare[(4, row)].set_symbol(".");
        }
        render_scrollbar(
            &mut bare,
            geom,
            thumb_style,
            track_style,
            ScrollbarStyle::BareHairline,
        );
        for row in 1..11 {
            if (5..7).contains(&row) {
                assert_eq!(bare[(4, row)].symbol(), "│");
                assert_eq!(bare[(4, row)].fg, Color::Cyan);
            } else {
                assert_eq!(bare[(4, row)].symbol(), ".");
                assert_eq!(bare[(4, row)].fg, Color::Reset);
            }
        }

        // TrackAndThumb: thumb rows 5..7 get "┃" + thumb_style; other track rows get "│" + track_style.
        let mut full = Buffer::empty(Rect::new(0, 0, 6, 12));
        render_scrollbar(
            &mut full,
            geom,
            thumb_style,
            track_style,
            ScrollbarStyle::TrackAndThumb,
        );
        for row in 1..11 {
            if (5..7).contains(&row) {
                assert_eq!(full[(4, row)].symbol(), "┃");
                assert_eq!(full[(4, row)].fg, Color::Cyan);
            } else {
                assert_eq!(full[(4, row)].symbol(), "│");
                assert_eq!(full[(4, row)].fg, Color::DarkGray);
            }
        }
        // Outside track rows (0 and 11) stay untouched.
        assert_eq!(full[(4, 0)].symbol(), " ");
        assert_eq!(full[(4, 11)].symbol(), " ");
    }

    #[test]
    fn render_scrollbar_bounds_safety() {
        let thumb_style = Style::default().fg(Color::Yellow);
        let track_style = Style::default().fg(Color::Gray);
        let mut buf = Buffer::empty(Rect::new(0, 0, 5, 5));

        // Completely outside buffer never panics.
        let outside = ScrollbarGeom::new(Rect::new(10, 10, 1, 10), 100, 10, 0);
        render_scrollbar(
            &mut buf,
            outside,
            thumb_style,
            track_style,
            ScrollbarStyle::TrackAndThumb,
        );

        // Zero-width track never panics.
        let zero_w = ScrollbarGeom::new(Rect::new(2, 0, 0, 5), 100, 10, 0);
        render_scrollbar(
            &mut buf,
            zero_w,
            thumb_style,
            track_style,
            ScrollbarStyle::TrackAndThumb,
        );

        // Partially overlapping track clips cleanly to buf.area (rows 2..5 at col 4).
        let partial = ScrollbarGeom::new(Rect::new(4, 2, 2, 10), 100, 20, 0);
        // thumb_len = 2 -> thumb rows 2..4; row 4 is track; rows 5..12 & col 5 are clipped out.
        render_scrollbar(
            &mut buf,
            partial,
            thumb_style,
            track_style,
            ScrollbarStyle::TrackAndThumb,
        );
        assert_eq!(buf[(4, 1)].symbol(), " ");
        assert_eq!(buf[(4, 2)].symbol(), "┃");
        assert_eq!(buf[(4, 3)].symbol(), "┃");
        assert_eq!(buf[(4, 4)].symbol(), "│");
    }
}
