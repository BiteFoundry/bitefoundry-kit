use bitefoundry_tui_mouse::{
    auto_scroll_delta, classify_vertical_drop, render_drag_drop_overlay, render_drag_ghost,
    render_drop_indicator, DragDropOutcome, DragDropState, DragStep, DropFeedback, DropPosition,
    VerticalZone, DRAG_DROP_THRESHOLD,
};
use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

fn row_text(buf: &Buffer, y: u16) -> String {
    let mut out = String::new();
    let mut x = buf.area.x;
    while x < buf.area.right() {
        let sym = buf[(x, y)].symbol();
        if !sym.is_empty() {
            out.push_str(sym);
            let w = u16::try_from(UnicodeWidthStr::width(sym))
                .unwrap_or(1)
                .max(1);
            x = x.saturating_add(w);
        } else {
            x = x.saturating_add(1);
        }
    }
    out
}

#[test]
fn drop_position_and_feedback_helpers() {
    let before = DropPosition::Before(10_usize);
    assert_eq!(before.target(), &10);
    assert!(before.is_before());
    assert!(!before.is_into());
    assert!(!before.is_after());

    let into = DropPosition::Into("inbox");
    assert_eq!(into.target(), &"inbox");
    assert!(into.is_into());
    assert!(!into.is_before());
    assert!(!into.is_after());

    let after = DropPosition::After(42_u32);
    assert_eq!(after.target(), &42);
    assert!(after.is_after());
    assert!(!after.is_before());
    assert!(!after.is_into());

    let rect = Rect::new(0, 2, 20, 1);
    let ok = DropFeedback::valid(DropPosition::Into("Archive"), rect, "Archive");
    assert!(ok.valid);
    assert_eq!(ok.target_rect, rect);
    assert_eq!(ok.label, "Archive");

    let bad = DropFeedback::invalid(DropPosition::Into("Self"), rect, "Cannot drop into itself");
    assert!(!bad.valid);
    assert_eq!(bad.label, "Cannot drop into itself");
}

#[test]
fn state_machine_idle_pending_click_without_drag() {
    assert_eq!(DRAG_DROP_THRESHOLD, 2);

    let mut state = DragDropState::<String, String>::default();
    assert!(state.is_idle());
    assert!(!state.is_pending());
    assert!(!state.is_active());
    assert!(!state.is_engaged());
    assert_eq!(state.active_payload(), None);
    assert_eq!(state.pending_or_active_payload(), None);
    assert_eq!(state.active_label(), None);
    assert_eq!(state.active_cursor(), None);
    assert_eq!(state.active_feedback(), None);
    assert_eq!(state.on_drag(Position::new(5, 5)), DragStep::NotEngaged);
    assert_eq!(state.on_up(Position::new(5, 5)), DragDropOutcome::Ignored);
    assert!(!state.cancel());

    // Begin pending press; 1-cell jitter stays Pending and resolves as ClickedWithoutDrag.
    state.begin_pending("note-1".to_owned(), "Meeting Notes", Position::new(10, 4));
    assert!(state.is_pending());
    assert!(state.is_engaged());
    assert!(!state.is_active());
    assert_eq!(state.active_payload(), None);
    assert_eq!(
        state.pending_or_active_payload().map(String::as_str),
        Some("note-1")
    );
    assert_eq!(state.active_label(), None);
    assert_eq!(state.active_cursor(), None);

    // set_feedback is a no-op while Pending.
    state.set_feedback(Some(DropFeedback::valid(
        DropPosition::Into("folder-a".to_owned()),
        Rect::new(0, 0, 20, 1),
        "Folder A",
    )));
    assert_eq!(state.active_feedback(), None);

    assert_eq!(state.on_drag(Position::new(11, 4)), DragStep::StillPending);
    assert_eq!(state.on_drag(Position::new(10, 5)), DragStep::StillPending);
    assert!(state.is_pending());

    assert_eq!(
        state.on_up(Position::new(10, 5)),
        DragDropOutcome::ClickedWithoutDrag("note-1".to_owned())
    );
    assert!(state.is_idle());
}

#[test]
fn state_machine_activation_thresholds_and_drop_outcomes() {
    // Verify Manhattan distance == 2 activates horizontally, vertically, and diagonally.
    for delta in [(2_u16, 0_u16), (0, 2), (1, 1)] {
        let mut state = DragDropState::<u32, u32>::new();
        let anchor = Position::new(5, 5);
        state.begin_pending(7, "Item 7", anchor);
        let target_pos = Position::new(anchor.x + delta.0, anchor.y + delta.1);
        assert_eq!(state.on_drag(target_pos), DragStep::Activated);
        assert!(state.is_active());
        assert_eq!(state.active_payload(), Some(&7));
        assert_eq!(state.pending_or_active_payload(), Some(&7));
        assert_eq!(state.active_label(), Some("Item 7"));
        assert_eq!(state.active_cursor(), Some(target_pos));

        let next_pos = Position::new(target_pos.x + 3, target_pos.y + 1);
        assert_eq!(state.on_drag(next_pos), DragStep::Moved);
        assert_eq!(state.active_cursor(), Some(next_pos));

        let fb = DropFeedback::valid(DropPosition::Before(99), Rect::new(0, 6, 20, 1), "Row 99");
        state.set_feedback(Some(fb.clone()));
        assert_eq!(state.active_feedback(), Some(&fb));

        assert_eq!(
            state.on_up(next_pos),
            DragDropOutcome::Dropped {
                payload: 7,
                target: DropPosition::Before(99),
            }
        );
        assert!(state.is_idle());
    }

    // Active with no feedback -> Cancelled.
    let mut state = DragDropState::<u32, u32>::new();
    state.begin_pending(1, "One", Position::new(2, 2));
    assert_eq!(state.on_drag(Position::new(4, 2)), DragStep::Activated);
    assert_eq!(state.on_up(Position::new(4, 2)), DragDropOutcome::Cancelled);
    assert!(state.is_idle());

    // Active with invalid feedback -> Cancelled.
    state.begin_pending(2, "Two", Position::new(2, 2));
    assert_eq!(state.on_drag(Position::new(2, 4)), DragStep::Activated);
    state.set_feedback(Some(DropFeedback::invalid(
        DropPosition::Into(2),
        Rect::new(0, 4, 20, 1),
        "Same folder",
    )));
    assert_eq!(state.on_up(Position::new(2, 4)), DragDropOutcome::Cancelled);
    assert!(state.is_idle());

    // cancel() works from both Pending and Active.
    state.begin_pending(3, "Three", Position::new(1, 1));
    assert!(state.cancel());
    assert!(state.is_idle());
    assert!(!state.cancel());

    state.begin_pending(4, "Four", Position::new(1, 1));
    assert_eq!(state.on_drag(Position::new(3, 1)), DragStep::Activated);
    assert!(state.cancel());
    assert!(state.is_idle());
}

#[test]
fn non_clone_non_default_payload_and_target_supported() {
    #[derive(Debug, PartialEq, Eq)]
    struct UniqueItem(u64);
    #[derive(Debug, PartialEq, Eq)]
    struct UniqueTarget(u64);

    let mut state: DragDropState<UniqueItem, UniqueTarget> = DragDropState::default();
    state.begin_pending(UniqueItem(1), "Unique", Position::new(0, 0));
    assert_eq!(state.on_drag(Position::new(2, 0)), DragStep::Activated);
    state.set_feedback(Some(DropFeedback::valid(
        DropPosition::After(UniqueTarget(2)),
        Rect::new(0, 1, 10, 1),
        "Target 2",
    )));
    assert_eq!(
        state.on_up(Position::new(2, 1)),
        DragDropOutcome::Dropped {
            payload: UniqueItem(1),
            target: DropPosition::After(UniqueTarget(2)),
        }
    );
}

#[test]
fn classify_vertical_drop_all_heights_and_modes() {
    // 1-row item, allow_into = false
    let r1 = Rect::new(0, 5, 20, 1);
    assert_eq!(classify_vertical_drop(r1, 4, false), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r1, 5, false), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r1, 6, false), VerticalZone::After);

    // 2-row item, allow_into = false
    let r2 = Rect::new(0, 5, 20, 2);
    assert_eq!(classify_vertical_drop(r2, 5, false), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r2, 6, false), VerticalZone::After);

    // 4-row item, allow_into = false
    let r4 = Rect::new(0, 10, 20, 4);
    assert_eq!(classify_vertical_drop(r4, 10, false), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r4, 11, false), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r4, 12, false), VerticalZone::After);
    assert_eq!(classify_vertical_drop(r4, 13, false), VerticalZone::After);

    // 1-row and 2-row container, allow_into = true -> always Into
    assert_eq!(classify_vertical_drop(r1, 5, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r2, 5, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r2, 6, true), VerticalZone::Into);

    // 3-row container, allow_into = true -> top Before, middle Into, bottom After
    let r3 = Rect::new(0, 5, 20, 3);
    assert_eq!(classify_vertical_drop(r3, 4, true), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r3, 5, true), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r3, 6, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r3, 7, true), VerticalZone::After);
    assert_eq!(classify_vertical_drop(r3, 8, true), VerticalZone::After);

    // 5-row container, allow_into = true
    let r5 = Rect::new(0, 10, 20, 5);
    assert_eq!(classify_vertical_drop(r5, 10, true), VerticalZone::Before);
    assert_eq!(classify_vertical_drop(r5, 11, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r5, 12, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r5, 13, true), VerticalZone::Into);
    assert_eq!(classify_vertical_drop(r5, 14, true), VerticalZone::After);
}

#[test]
fn auto_scroll_delta_edges_and_small_panes() {
    // Panes shorter than 3 rows never auto-scroll.
    assert_eq!(auto_scroll_delta(Rect::new(0, 5, 20, 0), 5), 0);
    assert_eq!(auto_scroll_delta(Rect::new(0, 5, 20, 1), 5), 0);
    assert_eq!(auto_scroll_delta(Rect::new(0, 5, 20, 2), 5), 0);
    assert_eq!(auto_scroll_delta(Rect::new(0, 5, 20, 2), 6), 0);

    let pane = Rect::new(2, 5, 20, 6); // rows 5..=10
    assert_eq!(auto_scroll_delta(pane, 0), -1);
    assert_eq!(auto_scroll_delta(pane, 5), -1);
    assert_eq!(auto_scroll_delta(pane, 6), 0);
    assert_eq!(auto_scroll_delta(pane, 9), 0);
    assert_eq!(auto_scroll_delta(pane, 10), 1);
    assert_eq!(auto_scroll_delta(pane, 25), 1);
}

#[test]
fn render_drop_indicator_into_before_after_valid_and_invalid() {
    let accent = Style::default()
        .fg(Color::Black)
        .bg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let invalid = Style::default().fg(Color::White).bg(Color::Red);

    // 1. Into (valid, width >= 10): preserves left text, highlights rect, shows right badge.
    let mut buf = Buffer::empty(Rect::new(0, 0, 24, 5));
    buf.set_string(0, 1, "Inbox Folder", Style::default());
    let fb_into = DropFeedback::valid(DropPosition::Into("inbox"), Rect::new(0, 1, 24, 1), "Inbox");
    render_drop_indicator(&mut buf, &fb_into, accent, invalid);
    let line1 = row_text(&buf, 1);
    assert!(line1.starts_with("Inbox Folder"), "line1 was: {line1:?}");
    assert!(line1.ends_with(" ↳ Drop "), "line1 was: {line1:?}");
    assert_eq!(buf[(0, 1)].bg, Color::Cyan);
    assert_eq!(buf[(23, 1)].bg, Color::Cyan);

    // 2. Into (invalid, width >= 10): uses invalid style and " ✕ " badge.
    buf.set_string(0, 2, "Locked", Style::default());
    let fb_invalid = DropFeedback::invalid(
        DropPosition::Into("locked"),
        Rect::new(0, 2, 20, 1),
        "Read-only",
    );
    render_drop_indicator(&mut buf, &fb_invalid, accent, invalid);
    let line2 = row_text(&buf, 2);
    assert!(line2.starts_with("Locked"), "line2 was: {line2:?}");
    assert!(line2.contains(" ✕ "), "line2 was: {line2:?}");
    assert_eq!(buf[(0, 2)].bg, Color::Red);

    // 3. Into on narrow rect (width < 10): highlights without writing badge.
    buf.set_string(0, 0, "Narrow", Style::default());
    let fb_narrow = DropFeedback::valid(DropPosition::Into("n"), Rect::new(0, 0, 8, 1), "N");
    render_drop_indicator(&mut buf, &fb_narrow, accent, invalid);
    assert!(row_text(&buf, 0).starts_with("Narrow"));
    assert!(!row_text(&buf, 0).contains("Drop"));
    assert_eq!(buf[(0, 0)].bg, Color::Cyan);

    // 4. Before: horizontal bar with leading "▸" on target_rect.y.
    let fb_before = DropFeedback::valid(
        DropPosition::Before("row3"),
        Rect::new(2, 3, 10, 2),
        "Row 3",
    );
    render_drop_indicator(&mut buf, &fb_before, accent, invalid);
    assert_eq!(buf[(2, 3)].symbol(), "▸");
    assert_eq!(buf[(3, 3)].symbol(), "━");
    assert_eq!(buf[(11, 3)].symbol(), "━");
    assert_eq!(buf[(2, 3)].bg, Color::Cyan);

    // 5. After: horizontal bar on target_rect.bottom() - 1.
    let fb_after =
        DropFeedback::valid(DropPosition::After("row3"), Rect::new(2, 3, 10, 2), "Row 3");
    render_drop_indicator(&mut buf, &fb_after, accent, invalid);
    assert_eq!(buf[(2, 4)].symbol(), "▸");
    assert_eq!(buf[(11, 4)].symbol(), "━");

    // 6. Width == 1 insertion bar draws single "━" without panicking.
    let fb_one = DropFeedback::valid(DropPosition::Before("one"), Rect::new(0, 4, 1, 1), "One");
    render_drop_indicator(&mut buf, &fb_one, accent, invalid);
    assert_eq!(buf[(0, 4)].symbol(), "━");
}

#[test]
fn render_drag_ghost_normal_cjk_corner_flip_and_tiny_buffer() {
    let ghost = Style::default().fg(Color::Yellow).bg(Color::Blue);
    let invalid = Style::default().fg(Color::White).bg(Color::Red);

    // Normal placement at (cursor.x + 2, cursor.y + 1).
    let mut buf = Buffer::empty(Rect::new(0, 0, 50, 10));
    let fb = DropFeedback::valid(DropPosition::Into("done"), Rect::new(0, 0, 20, 1), "Done");
    render_drag_ghost(
        &mut buf,
        Position::new(5, 2),
        "Card A",
        Some(&fb),
        ghost,
        invalid,
    );
    let line3 = row_text(&buf, 3);
    assert!(line3.contains(" ⠿ Card A → Done "), "line3 was: {line3:?}");
    assert_eq!(buf[(7, 3)].bg, Color::Blue);

    // Valid feedback with empty target label omits the arrow.
    let mut buf_empty_label = Buffer::empty(Rect::new(0, 0, 40, 6));
    let fb_empty = DropFeedback::valid(DropPosition::Before("x"), Rect::new(0, 0, 10, 1), "");
    render_drag_ghost(
        &mut buf_empty_label,
        Position::new(2, 1),
        "Task",
        Some(&fb_empty),
        ghost,
        invalid,
    );
    let row2 = row_text(&buf_empty_label, 2);
    assert!(row2.contains(" ⠿ Task "), "row2 was: {row2:?}");
    assert!(!row2.contains('→'));

    // Invalid feedback renders " ✕ <reason> " with invalid_style.
    let mut buf_bad = Buffer::empty(Rect::new(0, 0, 40, 6));
    let fb_bad = DropFeedback::invalid(
        DropPosition::Into("self"),
        Rect::new(0, 0, 10, 1),
        "Cannot move here",
    );
    render_drag_ghost(
        &mut buf_bad,
        Position::new(2, 1),
        "Folder",
        Some(&fb_bad),
        ghost,
        invalid,
    );
    assert!(row_text(&buf_bad, 2).contains(" ✕ Cannot move here "));
    assert_eq!(buf_bad[(4, 2)].bg, Color::Red);

    // CJK wide-char truncation stays cleanly within bounds and preserves valid UTF-8.
    let mut buf_cjk = Buffer::empty(Rect::new(0, 0, 60, 6));
    let fb_cjk = DropFeedback::valid(
        DropPosition::Into("folder"),
        Rect::new(0, 0, 20, 1),
        "매우긴대상폴더이름테스트입니다용",
    );
    render_drag_ghost(
        &mut buf_cjk,
        Position::new(1, 1),
        "아주긴한글드래그항목이름테스트입니다",
        Some(&fb_cjk),
        ghost,
        invalid,
    );
    let cjk_row = row_text(&buf_cjk, 2);
    assert!(cjk_row.contains('⠿'), "cjk_row was: {cjk_row:?}");
    assert!(cjk_row.contains('→'), "cjk_row was: {cjk_row:?}");
    assert!(cjk_row.contains('…'), "cjk_row was: {cjk_row:?}");

    // Bottom-right corner flips left & above cursor without panicking or clipping.
    let mut buf_corner = Buffer::empty(Rect::new(0, 0, 30, 8));
    render_drag_ghost::<&str>(
        &mut buf_corner,
        Position::new(29, 7),
        "BottomRight",
        None,
        ghost,
        invalid,
    );
    let flipped_row = row_text(&buf_corner, 6);
    assert!(
        flipped_row.contains(" ⠿ BottomRight "),
        "expected ghost flipped to row 6, got: {flipped_row:?}"
    );

    // Tiny 4x2, 2x1, and 0x0 buffers never panic.
    let mut tiny = Buffer::empty(Rect::new(0, 0, 4, 2));
    render_drag_ghost::<&str>(
        &mut tiny,
        Position::new(3, 1),
        "한글테스트",
        None,
        ghost,
        invalid,
    );
    let mut micro = Buffer::empty(Rect::new(0, 0, 2, 1));
    render_drag_ghost::<&str>(
        &mut micro,
        Position::new(1, 0),
        "Test",
        None,
        ghost,
        invalid,
    );
    let mut empty = Buffer::empty(Rect::new(0, 0, 0, 0));
    render_drag_ghost::<&str>(
        &mut empty,
        Position::new(0, 0),
        "Test",
        None,
        ghost,
        invalid,
    );
}

#[test]
fn render_drag_drop_overlay_noops_unless_active() {
    let accent = Style::default().bg(Color::Cyan);
    let ghost = Style::default().bg(Color::Yellow);
    let invalid = Style::default().bg(Color::Red);

    let mut state = DragDropState::<&str, &str>::new();
    let mut buf = Buffer::empty(Rect::new(0, 0, 30, 6));
    let baseline = buf.clone();

    // Idle -> no-op.
    render_drag_drop_overlay(&mut buf, &state, accent, ghost, invalid);
    assert_eq!(buf, baseline);

    // Pending -> no-op.
    state.begin_pending("doc-1", "Spec Doc", Position::new(2, 1));
    render_drag_drop_overlay(&mut buf, &state, accent, ghost, invalid);
    assert_eq!(buf, baseline);

    // Active -> renders both drop indicator and drag ghost.
    assert_eq!(state.on_drag(Position::new(4, 1)), DragStep::Activated);
    state.set_feedback(Some(DropFeedback::valid(
        DropPosition::Before("doc-2"),
        Rect::new(0, 3, 20, 1),
        "Doc 2",
    )));
    render_drag_drop_overlay(&mut buf, &state, accent, ghost, invalid);
    assert_eq!(buf[(0, 3)].symbol(), "▸");
    assert_eq!(buf[(0, 3)].bg, Color::Cyan);
    assert!(row_text(&buf, 2).contains(" ⠿ Spec Doc → Doc 2 "));
    assert_eq!(buf[(6, 2)].bg, Color::Yellow);
}
