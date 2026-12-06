//! CJK border-corruption clear guard, centered modal layout, Ratatui diff force-repaint
//! guard, and terminal buffer overflow guard.

use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;

/// Clears `rect` in `buf` before painting a floating modal or dropdown, guarding
/// against CJK/emoji wide-character border corruption along both vertical edges.
///
/// Delegates to [`bitefoundry_theme::clear_cjk_safe_area`].
pub fn clear_box_area(buf: &mut Buffer, rect: Rect) {
    bitefoundry_theme::clear_cjk_safe_area(buf, rect);
}

/// Forces Ratatui 0.30's diff engine to repaint every cell inside `rects` on the current pass
/// by marking each cell with [`CellDiffOption::AlwaysUpdate`].
///
/// Expands each clipped rect 1 column left (when `clipped.x > buf.area.x`) for CJK wide-glyph
/// edge safety, replacing full `terminal.clear()` + double redraw flicker when dismissing pixel
/// graphics or floating overlays.
///
/// Callers erasing terminal pixel graphics (Sixel, Kitty, iTerm2) must use
/// `bitefoundry_media::pixel_layer::mark_always_update_rects` instead: it covers the `+2/+2`
/// Sixel erase extent and preserves `CellDiffOption::Skip` cells.
pub fn mark_always_update_rects(buf: &mut Buffer, rects: &[Rect]) {
    let area = buf.area;
    for rect in rects {
        let mut clipped = rect.intersection(area);
        if clipped.width == 0 || clipped.height == 0 {
            continue;
        }
        if clipped.x > area.x {
            clipped.x -= 1;
            clipped.width = clipped
                .width
                .saturating_add(1)
                .min(area.right() - clipped.x);
        }
        for y in clipped.top()..clipped.bottom() {
            for x in clipped.left()..clipped.right() {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                }
            }
        }
    }
}

/// Computes a centered floating modal [`Rect`] inside `area`, clamped to `max_w x max_h`
/// with comfortable outer breathing margins (`4` cols horizontal, `2` rows vertical).
///
/// Never panics even when `area`, `max_w`, or `max_h` is tiny or zero.
#[must_use]
pub fn centered_modal_rect(area: Rect, max_w: u16, max_h: u16) -> Rect {
    if area.width == 0 || area.height == 0 || max_w == 0 || max_h == 0 {
        return Rect::ZERO;
    }
    let cap_w = max_w.min(area.width);
    let cap_h = max_h.min(area.height);
    let min_w = 24.min(cap_w);
    let min_h = 8.min(cap_h);

    let w = area.width.saturating_sub(4).clamp(min_w, cap_w);
    let h = area.height.saturating_sub(2).clamp(min_h, cap_h);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

/// Returns `true` when `area` has non-zero dimensions whose total cell count fits in `u16::MAX`.
///
/// Ratatui's `Buffer::empty` panics when `width * height > u16::MAX` (for example on
/// ultra-wide 400x200 terminals). Checking this predicate before drawing prevents panics.
#[must_use]
pub const fn is_safe_terminal_area(area: Rect) -> bool {
    area.width > 0 && area.height > 0 && area.width.checked_mul(area.height).is_some()
}

#[cfg(test)]
mod tests {
    use ratatui::style::Style;

    use super::*;

    #[test]
    fn clear_box_area_guards_straddling_cjk_on_left_and_right_edges() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 4));
        // "한글테스트문서" occupies cols 0..14 (each char = 2 cells):
        // '한' at 0..2, '글' at 2..4, '테' at 4..6, '스' at 6..8, '트' at 8..10, '문' at 10..12.
        buf.set_string(0, 1, "한글테스트문서", Style::default());

        // Modal starts at x = 3 (middle of '글') and ends at right = 11 (middle of '문').
        clear_box_area(&mut buf, Rect::new(3, 1, 8, 2));

        assert_eq!(buf[(0, 1)].symbol(), "한");
        assert_eq!(buf[(2, 1)].symbol(), " ");
        assert_eq!(buf[(3, 1)].symbol(), " ");
        assert_eq!(buf[(11, 1)].symbol(), " ");
    }

    #[test]
    fn centered_modal_rect_clamps_gracefully_across_sizes() {
        let full = Rect::new(0, 0, 120, 40);
        let modal = centered_modal_rect(full, 68, 18);
        assert_eq!(modal, Rect::new(26, 11, 68, 18));

        // Respects non-zero origin offset.
        let offset_area = Rect::new(10, 5, 80, 24);
        let offset_modal = centered_modal_rect(offset_area, 60, 16);
        assert_eq!(offset_modal, Rect::new(20, 9, 60, 16));

        // Small max dimensions below 24x8 never panic.
        let tiny_max = centered_modal_rect(full, 10, 4);
        assert_eq!(tiny_max, Rect::new(55, 18, 10, 4));

        // Tiny terminal area stays within bounds.
        let tiny_area = Rect::new(0, 0, 12, 5);
        let fitted = centered_modal_rect(tiny_area, 68, 18);
        assert!(fitted.width <= tiny_area.width);
        assert!(fitted.height <= tiny_area.height);

        // Zero-sized inputs yield Rect::ZERO.
        assert_eq!(centered_modal_rect(Rect::ZERO, 40, 10), Rect::ZERO);
        assert_eq!(centered_modal_rect(full, 0, 10), Rect::ZERO);
    }

    #[test]
    fn is_safe_terminal_area_guards_zero_and_u16_overflow() {
        assert!(!is_safe_terminal_area(Rect::new(0, 0, 0, 24)));
        assert!(!is_safe_terminal_area(Rect::new(0, 0, 80, 0)));
        assert!(is_safe_terminal_area(Rect::new(0, 0, 80, 24)));
        assert!(is_safe_terminal_area(Rect::new(0, 0, 255, 255)));
        assert!(is_safe_terminal_area(Rect::new(0, 0, 65535, 1)));
        // 256 * 256 = 65536 > u16::MAX (65535)
        assert!(!is_safe_terminal_area(Rect::new(0, 0, 256, 256)));
        assert!(!is_safe_terminal_area(Rect::new(0, 0, 400, 200)));
    }

    #[test]
    fn mark_always_update_rects_expands_one_col_left_and_forces_diff_updates() {
        let area = Rect::new(0, 0, 12, 5);
        let prev = Buffer::empty(area);
        let mut next = Buffer::empty(area);

        // Rect at x=4..7, y=1..3 expands left to x=3..7 for CJK edge safety.
        mark_always_update_rects(&mut next, &[Rect::new(4, 1, 3, 2), Rect::new(99, 99, 5, 5)]);

        let diff_coords: Vec<(u16, u16)> = prev
            .diff(&next)
            .into_iter()
            .map(|(x, y, _)| (x, y))
            .collect();
        for y in 1..3 {
            for x in 3..7 {
                assert!(
                    diff_coords.contains(&(x, y)),
                    "expected ({x}, {y}) in forced diff: {diff_coords:?}"
                );
            }
            assert!(!diff_coords.contains(&(2, y)));
            assert!(!diff_coords.contains(&(7, y)));
        }

        // Rect at left boundary x=0 clamps safely without underflow.
        let mut edge = Buffer::empty(area);
        mark_always_update_rects(&mut edge, &[Rect::new(0, 0, 2, 1)]);
        let edge_diff: Vec<(u16, u16)> = prev
            .diff(&edge)
            .into_iter()
            .map(|(x, y, _)| (x, y))
            .collect();
        assert_eq!(edge_diff, vec![(0, 0), (1, 0)]);
    }
}
