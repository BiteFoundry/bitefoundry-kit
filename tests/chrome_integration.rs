//! Integration tests exercising all public crate-root re-exports of `bitefoundry-tui-chrome`.

use bitefoundry_theme::{editorial_dark, editorial_light, SemanticStyles};
use bitefoundry_tui_chrome::{
    centered_modal_rect, clear_box_area, draw_rounded_frame, draw_synchronized, format_thousands,
    is_actionable_key, is_safe_terminal_area, middle_truncate, normalize_ime_char,
    normalize_ime_key, paint_vertical_divider, printable_text_char, render_responsive_keycap_hints,
    render_section_header, selection_offset, truncate_width, wrap_plain_text, FrameHeader,
    FrameHint, FrameStyles, FrameTab, PasteBurstDetector, SyncGuard,
};
use bitefoundry_tui_mouse::HitMap;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::Terminal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppBtn {
    Theme,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppHit {
    Tab(usize),
    Btn(AppBtn),
}

#[test]
fn full_chrome_frame_modal_divider_and_hints_roundtrip() {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
    let tabs = [
        FrameTab {
            index: 0,
            label: "문서".to_string(),
            active: true,
        },
        FrameTab {
            index: 1,
            label: "댓글".to_string(),
            active: false,
        },
    ];
    let hints = [
        FrameHint {
            key: "^T".to_string(),
            label: "Theme".to_string(),
            button: AppBtn::Theme,
            active: false,
        },
        FrameHint {
            key: "q".to_string(),
            label: "Quit".to_string(),
            button: AppBtn::Quit,
            active: false,
        },
    ];
    let header = FrameHeader {
        title_prefix: "BiteFoundry",
        mode_badge: Some(("LIVE", styles.active_pill)),
        tabs: &tabs,
        hints: &hints,
    };

    let mut hitmap = HitMap::new();
    let mut inner = Rect::ZERO;
    let drew = draw_synchronized(&mut terminal, |frame| {
        let area = frame.area();
        assert!(is_safe_terminal_area(area));
        let buf = frame.buffer_mut();
        inner = draw_rounded_frame(
            buf,
            area,
            &header,
            &styles,
            Some(Position::new(72, 0)),
            &mut hitmap,
            AppHit::Tab,
            AppHit::Btn,
        );

        // Paint left section header, vertical divider, and CJK background text.
        render_section_header(
            buf,
            Rect::new(inner.x, inner.y, 20, 1),
            "목차",
            true,
            &styles,
        );
        paint_vertical_divider(buf, inner.x + 20, inner.y, inner.height, false, &styles);
        buf.set_string(
            inner.x + 22,
            inner.y + 4,
            "한글문서본문테스트영역입니다",
            Style::default(),
        );

        // Clear a centered modal over CJK text safely.
        let modal = centered_modal_rect(area, 40, 10);
        clear_box_area(buf, modal);

        // Paint responsive keycap hints in the bottom inner row.
        let hint_sets: &[&[(&str, &str)]] = &[
            &[("/", "Search"), ("Ctrl+T", "Theme"), ("q", "Quit")],
            &[("q", "Quit")],
        ];
        let left_x = render_responsive_keycap_hints(
            buf,
            inner.right(),
            inner.bottom() - 1,
            inner.width,
            hint_sets,
            styles.keycap,
            styles.muted,
            styles.rule,
        );
        assert!(left_x < inner.right());
    })
    .unwrap();

    assert!(drew);
    assert_eq!(SyncGuard::depth(), 0);
    assert_eq!(inner, Rect::new(1, 1, 78, 22));
    assert!(hitmap.find_rect(|t| *t == AppHit::Tab(0)).is_some());
    assert!(hitmap.find_rect(|t| *t == AppHit::Tab(1)).is_some());
    assert!(hitmap
        .find_rect(|t| *t == AppHit::Btn(AppBtn::Theme))
        .is_some());
    assert!(hitmap
        .find_rect(|t| *t == AppHit::Btn(AppBtn::Quit))
        .is_some());
}

#[test]
fn ime_text_guard_and_paste_burst_end_to_end() {
    // Korean 2-beolsik command normalization + Release filtering + AltGr text typing.
    assert_eq!(normalize_ime_char('ㅊ'), 'c');
    let ctrl_t_kr = KeyEvent::new(KeyCode::Char('ㅅ'), KeyModifiers::CONTROL);
    assert_eq!(normalize_ime_key(ctrl_t_kr).code, KeyCode::Char('t'));

    let release = KeyEvent::new_with_kind(
        KeyCode::Char('q'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert!(!is_actionable_key(release));
    assert_eq!(printable_text_char(release), None);

    let altgr_euro = KeyEvent::new(
        KeyCode::Char('€'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(printable_text_char(altgr_euro), Some('€'));

    // Text helpers + dark theme FrameStyles sanity.
    let dark = FrameStyles::from_semantic(&SemanticStyles::new(editorial_dark()));
    assert_ne!(dark.rule, Style::default());
    assert_eq!(format_thousands(9876543), "9,876,543");
    assert_eq!(truncate_width("가나다라마바사", 7), "가나다…");
    let mid = middle_truncate("very/long/workspace/파일이름.txt", 16);
    assert!(mid.contains('…'));
    assert_eq!(selection_offset(18, 30, 10, 5), 9);
    assert_eq!(
        wrap_plain_text("hello 한글 world", 8),
        vec!["hello 한", "글 world"]
    );

    // PasteBurstDetector coalescing.
    let mut detector = PasteBurstDetector::new();
    detector.push(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    detector.push(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    detector.push(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    assert_eq!(detector.into_paste_or_keys(), Ok("1\n2".to_string()));
}
