use std::time::{Duration, Instant};

use bitefoundry_tui_mouse::{
    divider_hit_rect, encode_osc52, encode_osc52_auto, encode_osc52_tmux, encode_osc52_with_tmux,
    extract_selection_text, normalize_range, render_scrollbar, render_selection_highlight,
    visual_col_to_byte_offset, visual_row_count, wrapped_click_to_byte_offset, ClickKind,
    ClickTracker, DragSelectionState, HitMap, HoverState, LinkHitMap, PaneDividerDrag,
    ScrollbarAction, ScrollbarDrag, ScrollbarGeom, ScrollbarStyle, VT_DISABLE_MOUSE,
    VT_ENABLE_MOUSE_ANY, VT_ENABLE_MOUSE_SGR,
};
use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};

#[test]
fn end_to_end_drag_selection_highlight_and_osc52_with_cjk() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 30, 4));
    buf.set_string(0, 0, "NAV│회의록: 프로젝트 A    ", Style::default());
    buf.set_string(0, 1, "NAV│상태: 진행중 🚀       ", Style::default());
    buf.set_string(0, 2, "NAV│다음 단계: QA 완료    ", Style::default());

    let content_pane = Rect::new(4, 0, 26, 3);
    let mut sel = DragSelectionState::default();

    // Drag backward from row 1 to row 0, overshooting into sidebar (col 1).
    sel.on_down(content_pane, Position::new(18, 1));
    assert!(sel.on_drag(Position::new(1, 0)));
    let (pane, anchor, cursor) = sel.active_range().expect("active range");
    assert_eq!(pane, content_pane);
    assert_eq!(cursor, Position::new(4, 0));

    let (start, end) = normalize_range(anchor, cursor);
    assert_eq!(start, Position::new(4, 0));
    assert_eq!(end, Position::new(18, 1));

    render_selection_highlight(&mut buf, pane, anchor, cursor, Style::default());
    // Sidebar cell stays untouched; content cell gets REVERSED.
    assert!(!buf[(3, 0)].modifier.contains(Modifier::REVERSED));
    assert!(buf[(4, 0)].modifier.contains(Modifier::REVERSED));
    assert!(buf[(18, 1)].modifier.contains(Modifier::REVERSED));
    assert!(!buf[(19, 1)].modifier.contains(Modifier::REVERSED));

    let completed = sel.on_up(Position::new(1, 0)).expect("completed range");
    assert!(!sel.is_active());
    let text = extract_selection_text(&buf, completed.0, completed.1, completed.2);
    assert_eq!(text, "회의록: 프로젝트 A\n상태: 진행중 🚀");

    let osc = encode_osc52(&text);
    assert!(osc.starts_with("\x1b]52;c;"));
    assert!(osc.ends_with('\x07'));
    assert_eq!(encode_osc52_with_tmux(&text, false), osc);
    let tmux = encode_osc52_tmux(&text);
    assert!(tmux.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
    assert!(tmux.ends_with("\x07\x1b\\"));
    assert_eq!(encode_osc52_with_tmux(&text, true), tmux);
    let auto = encode_osc52_auto(&text);
    assert!(auto == osc || auto == tmux);
}

#[test]
fn empty_and_out_of_bounds_buffer_selection_never_panics() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 10, 3));
    let outside = Rect::new(20, 20, 5, 5);
    assert_eq!(
        extract_selection_text(&buf, outside, Position::new(21, 21), Position::new(24, 24)),
        ""
    );
    render_selection_highlight(
        &mut buf,
        outside,
        Position::new(21, 21),
        Position::new(24, 24),
        Style::default().bg(Color::Yellow),
    );

    let mut sel = DragSelectionState::default();
    sel.on_down(Rect::new(0, 0, 0, 5), Position::new(0, 0));
    assert_eq!(sel, DragSelectionState::Idle);
}

#[test]
fn selection_handles_empty_continuation_cells() {
    let mut buf = Buffer::empty(Rect::new(0, 0, 10, 1));
    buf[(0, 0)].set_symbol("한");
    buf[(1, 0)].set_symbol("");
    buf[(2, 0)].set_symbol("a");
    buf[(3, 0)].set_symbol("b");

    let text = extract_selection_text(
        &buf,
        Rect::new(0, 0, 10, 1),
        Position::new(0, 0),
        Position::new(3, 0),
    );
    assert_eq!(text, "한ab");
}

#[test]
fn divider_and_scrollbar_workflow() {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Pane {
        Sidebar,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ScrollRegion {
        Messages,
    }

    let hit = divider_hit_rect(25, 1, 30, 1);
    assert!(hit.contains(Position::new(24, 10)));
    assert!(hit.contains(Position::new(26, 10)));

    let mut divider = PaneDividerDrag::<Pane>::new();
    divider.start(Pane::Sidebar, 25, 25);
    assert_eq!(divider.update(35, 16, 48), Some(35));
    assert_eq!(divider.end(), Some(35));

    let track = Rect::new(79, 1, 1, 24);
    let geom = ScrollbarGeom::new(track, 240, 24, 0);
    assert_eq!(geom.page_step(), 23);
    assert_eq!(geom.thumb_rect().x, 79);

    let mut sdrag = ScrollbarDrag::<ScrollRegion>::new();
    // Clicking the thumb via handle_click starts an active drag and returns None.
    assert_eq!(
        sdrag.handle_click(ScrollRegion::Messages, geom, geom.thumb_top),
        None
    );
    assert_eq!(sdrag.active_id(), Some(ScrollRegion::Messages));
    assert_eq!(sdrag.update(track.bottom()), Some(geom.max_scroll()));
    assert_eq!(sdrag.end(), Some(ScrollRegion::Messages));

    // Clicking below the thumb via handle_click pages down by geom.page_step().
    assert_eq!(
        sdrag.handle_click(ScrollRegion::Messages, geom, track.bottom() - 1),
        Some(geom.page_step())
    );
    assert!(!sdrag.is_dragging());

    // Direct jump action clamps cleanly inside 0..=max_scroll.
    let ScrollbarAction::JumpTo(mid) = geom.jump_action(track.y + track.height / 2) else {
        panic!("expected JumpTo");
    };
    assert!(mid > 0 && mid < geom.max_scroll());
}

#[test]
fn hover_links_clicks_and_composer_cursor_integration() {
    let mut hover = HoverState::new();
    assert_ne!(VT_ENABLE_MOUSE_SGR, VT_ENABLE_MOUSE_ANY);
    assert_ne!(VT_ENABLE_MOUSE_ANY, VT_DISABLE_MOUSE);

    let mut links = LinkHitMap::new();
    links.add_span(5, 3, 20, "https://github.com/BiteFoundry");
    assert!(hover.set_coords(10, 3));
    assert_eq!(
        links.hovered_url(hover.pos),
        Some("https://github.com/BiteFoundry")
    );

    let mut clicks = ClickTracker::new();
    let t0 = Instant::now();
    assert_eq!(
        clicks.record_at(Position::new(10, 3), t0),
        ClickKind::Single
    );
    assert_eq!(
        clicks.record_at(Position::new(10, 3), t0 + Duration::from_millis(180)),
        ClickKind::Double
    );

    let body = "안녕하세요 world!\n두번째 줄 테스트";
    assert!(visual_row_count(body, 10) >= 3);
    for row in 0..5 {
        for col in 0..14 {
            let off = wrapped_click_to_byte_offset(body, 10, 0, col, row);
            assert!(off <= body.len());
            assert!(body.is_char_boundary(off));
        }
    }
    assert_eq!(visual_col_to_byte_offset("한국어", 3), "한국".len());
}

#[test]
fn edge_cases_across_all_modules() {
    // 1. ClickTracker::record uses wall-clock Instant without panicking.
    let mut clicks = ClickTracker::new();
    assert_eq!(clicks.window(), Duration::from_millis(450));
    assert_eq!(clicks.max_col_delta(), 1);
    assert_eq!(clicks.max_row_delta(), 0);
    assert_eq!(clicks.record(Position::new(1, 1)), ClickKind::Single);

    // 2. DragSelectionState::clear from Active resets to Idle.
    let mut sel = DragSelectionState::default();
    let pane = Rect::new(0, 0, 10, 4);
    sel.on_down(pane, Position::new(1, 1));
    assert!(sel.on_drag(Position::new(5, 1)));
    sel.clear();
    assert!(!sel.is_active());
    assert!(!sel.is_pending());

    // 3. PaneDividerDrag handles inverted bounds (min > max) without panicking.
    let mut div = PaneDividerDrag::new();
    div.start(0_u8, 10, 20);
    assert_eq!(div.update(15, 30, 10), Some(30));

    // 4. ScrollbarGeom with max_scroll == 1 still produces valid thumb & endpoints.
    let geom = ScrollbarGeom::new(Rect::new(0, 0, 1, 10), 11, 10, 1);
    assert!(geom.is_scrollable());
    assert_eq!(geom.max_scroll(), 1);
    assert_eq!(geom.row_to_offset(0, 0), 0);
    assert_eq!(geom.row_to_offset(9, 0), 1);

    // 5. LinkHitMap::entries returns insertion order.
    let mut links = LinkHitMap::new();
    links.add_span(0, 0, 5, "https://a.example");
    links.add_span(0, 1, 5, "https://b.example");
    assert_eq!(links.entries().len(), 2);
    assert_eq!(links.entries()[0].1, "https://a.example");

    // 6. Cursor math handles empty text, zero width, and emoji + variation selector (VS16).
    assert_eq!(wrapped_click_to_byte_offset("", 10, 0, 3, 0), 0);
    assert_eq!(wrapped_click_to_byte_offset("abc", 0, 0, 1, 0), 0);
    let vs = "❤\u{fe0f}x";
    let off = visual_col_to_byte_offset(vs, 1);
    assert!(vs.is_char_boundary(off));

    // 7. Generic HitMap and render_scrollbar end-to-end.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Widget {
        ListRow(usize),
        Scrollbar,
    }
    let mut hitmap = HitMap::<Widget>::default();
    hitmap.add_line(0, 0, 10, Widget::ListRow(0));
    hitmap.push(Rect::new(9, 0, 1, 5), Widget::Scrollbar);
    assert_eq!(hitmap.hit(9, 0), Some(Widget::Scrollbar));
    assert_eq!(hitmap.hit(4, 0), Some(Widget::ListRow(0)));
    assert_eq!(
        hitmap.find_rect(|w| *w == Widget::Scrollbar),
        Some(Rect::new(9, 0, 1, 5))
    );

    let mut sb_buf = Buffer::empty(Rect::new(0, 0, 10, 5));
    let sb_geom = ScrollbarGeom::new(Rect::new(9, 0, 1, 5), 25, 5, 0);
    render_scrollbar(
        &mut sb_buf,
        sb_geom,
        Style::default().fg(Color::White),
        Style::default().fg(Color::DarkGray),
        ScrollbarStyle::TrackAndThumb,
    );
    assert_eq!(sb_buf[(9, 0)].symbol(), "┃");
    assert_eq!(sb_buf[(9, 4)].symbol(), "│");
}
