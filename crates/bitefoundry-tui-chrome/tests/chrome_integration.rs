//! Integration tests exercising all public crate-root re-exports of `bitefoundry-tui-chrome`.

use std::time::{Duration, Instant};

use bitefoundry_theme::{editorial_dark, editorial_light, SemanticStyles, TerminalColorTier};
use bitefoundry_tui_chrome::{
    centered_modal_rect, clear_box_area, coalesce_pushed_event, draw_rounded_frame,
    draw_synchronized, earliest_deadline, format_thousands, is_actionable_key,
    is_safe_terminal_area, lines_to_ansi_string, middle_truncate, normalize_ime_char,
    normalize_ime_key, paint_vertical_divider, printable_text_char, render_confirm_modal,
    render_help_modal, render_responsive_keycap_hints, render_responsive_keycap_hints_with_ascii,
    render_section_header, render_which_key_for_leader, render_which_key_popup,
    resolve_external_editor_from, selection_offset, truncate_width, wrap_plain_text,
    write_lines_ansi, ActionDescriptor, ActionRegistry, ConfirmFriction, ConfirmOutcome,
    ConfirmSpec, EventReader, FrameHeader, FrameHint, FramePacer, FrameStyles, FrameTab,
    HelpModalConfig, IconSet, LeaderState, PasteBurstDetector, SyncGuard, WhichKeyEntry,
    ASCII_BORDER_SET, ASCII_ICONS, BATCH_EVENT_CAP, BATCH_TIME_CAP, FRAME_MIN_INTERVAL,
    UNICODE_ICONS, WHICH_KEY_TIMEOUT,
};
use bitefoundry_tui_mouse::HitMap;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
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
fn ascii_chrome_paints_only_ascii_glyphs() {
    let area = Rect::new(0, 0, 60, 9);
    let mut buf = Buffer::empty(area);
    let semantic = SemanticStyles::new(editorial_light());
    let styles = FrameStyles {
        ascii: true,
        ..FrameStyles::from_semantic(&semantic)
    };
    let tabs = [
        FrameTab {
            index: 0,
            label: "Overview".into(),
            active: true,
        },
        FrameTab {
            index: 1,
            label: "Comments".into(),
            active: false,
        },
    ];
    let header: FrameHeader<'_, usize> = FrameHeader {
        title_prefix: "A workspace title long enough to require truncation",
        mode_badge: None,
        tabs: &tabs,
        hints: &[],
    };
    let inner = draw_rounded_frame(
        &mut buf,
        area,
        &header,
        &styles,
        None,
        &mut HitMap::new(),
        |i| i,
        |i| i,
    );
    assert_eq!(buf[(0, 0)].symbol(), ASCII_BORDER_SET.top_left);
    assert_eq!(buf[(0, 1)].symbol(), "|");
    assert_eq!(buf[(1, 8)].symbol(), "-");
    let row_text =
        |buf: &Buffer, y| -> String { (0..area.width).map(|x| buf[(x, y)].symbol()).collect() };
    assert!(row_text(&buf, 0).contains("... | Overview | Comments"));

    render_section_header(
        &mut buf,
        Rect::new(1, 1, 12, 1),
        "Long section title",
        true,
        &styles,
    );
    assert!(row_text(&buf, 1).contains("= Long ..."));
    paint_vertical_divider(&mut buf, 16, inner.y, inner.height, false, &styles);
    assert_eq!(buf[(16, 2)].symbol(), "|");
    render_responsive_keycap_hints_with_ascii(
        &mut buf,
        inner.right(),
        7,
        inner.width,
        &[&[("q", "Quit"), ("?", "Help")]],
        styles.keycap,
        styles.muted,
        styles.rule,
        styles.ascii,
    );
    assert!(row_text(&buf, 7).contains("q Quit | ? Help"));
    assert!(buf.content.iter().all(|cell| cell.symbol().is_ascii()));

    let modal_area = Rect::new(0, 0, 22, 9);
    let mut modal = Buffer::empty(modal_area);
    let registry = ActionRegistry::<u8, ()>::new(&[]);
    let cfg = HelpModalConfig {
        ascii: true,
        ..Default::default()
    };
    let rect = render_help_modal(&mut modal, modal_area, &registry, &cfg, &semantic);
    assert_eq!(modal[(rect.x, rect.y)].symbol(), "+");
    assert_eq!(modal[(rect.x, rect.y + 1)].symbol(), "|");
    let modal_title: String = (rect.x..rect.right())
        .map(|x| modal[(x, rect.y)].symbol())
        .collect();
    assert!(modal_title.contains("Keyboard Shor..."));
    assert!(modal.content.iter().all(|cell| cell.symbol().is_ascii()));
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

#[test]
fn event_reader_frame_pacer_and_batching_reexports_work_end_to_end() {
    assert_eq!(FRAME_MIN_INTERVAL, Duration::from_millis(10));
    assert_eq!(BATCH_TIME_CAP, Duration::from_millis(16));
    assert_eq!(BATCH_EVENT_CAP, 4096);

    let mut pacer = FramePacer::default();
    let now = Instant::now();
    assert_eq!(pacer.next_render_delay(now), None);
    pacer.mark_rendered(now);
    let render_deadline = pacer.next_render_deadline(now);
    assert_eq!(render_deadline, Some(now + FRAME_MIN_INTERVAL));
    let ui_deadline = Some(now + Duration::from_millis(4));
    assert_eq!(earliest_deadline(ui_deadline, render_deadline), ui_deadline);

    let mut batch = Vec::new();
    coalesce_pushed_event(
        &mut batch,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }),
    );
    coalesce_pushed_event(
        &mut batch,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row: 20,
            modifiers: KeyModifiers::NONE,
        }),
    );
    coalesce_pushed_event(&mut batch, Event::Resize(120, 40));
    assert_eq!(batch.len(), 2);

    let start = Instant::now();
    let (reader, _rx) = EventReader::spawn_channel().unwrap();
    reader.pause();
    reader.resume();
    reader.pause();
    drop(reader);
    assert!(start.elapsed() < Duration::from_millis(100));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoAction {
    GoDocs,
    YankLink,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoScope {
    Main,
}

const DEMO_ACTIONS: &[ActionDescriptor<DemoAction, DemoScope>] = &[
    ActionDescriptor {
        id: DemoAction::GoDocs,
        keys: &["g", "d"],
        leader: Some('g'),
        chord: Some('d'),
        label: "Go to Docs",
        group: "Navigation",
        scopes: &[],
        priority: 1,
        hint_label: Some("Docs"),
    },
    ActionDescriptor {
        id: DemoAction::YankLink,
        keys: &["y", "l"],
        leader: Some('y'),
        chord: Some('l'),
        label: "Copy link",
        group: "Actions",
        scopes: &[DemoScope::Main],
        priority: 2,
        hint_label: None,
    },
    ActionDescriptor {
        id: DemoAction::Quit,
        keys: &["q"],
        leader: None,
        chord: None,
        label: "Quit",
        group: "General",
        scopes: &[],
        priority: 10,
        hint_label: Some("Quit"),
    },
];

#[test]
fn v0_3_ux_primitives_confirm_registry_ansi_icons_and_editor_work_end_to_end() {
    // Shifted Korean 2-beolsik IME -> uppercase ASCII
    let shifted_y = normalize_ime_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT));
    assert_eq!(shifted_y.code, KeyCode::Char('Y'));

    // Destructive confirm accepts Shift+ㅛ and rejects Enter / lowercase y
    let spec = ConfirmSpec::destructive("Force Overwrite", "Overwrite remote document?")
        .with_blast_radius("Document", "Q4 Plan");
    assert_eq!(spec.friction, ConfirmFriction::DestructiveUppercaseY);
    assert_eq!(
        spec.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        ConfirmOutcome::Ignored
    );
    assert_eq!(
        spec.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT)),
        ConfirmOutcome::Confirmed
    );

    let semantic = SemanticStyles::new(editorial_light());
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    let confirm_rect = render_confirm_modal(&mut buf, area, &spec, &semantic);
    assert!(!confirm_rect.is_empty());

    // ActionRegistry + LeaderState + which-key popup
    let registry = ActionRegistry::new(DEMO_ACTIONS);
    assert!(registry.is_leader('g', DemoScope::Main));
    assert_eq!(
        registry.resolve_leader_chord('g', 'd', DemoScope::Main),
        Some(DemoAction::GoDocs)
    );
    assert_eq!(
        registry.hint_items(DemoScope::Main),
        vec![("g d".to_string(), "Docs"), ("q".to_string(), "Quit")]
    );
    let now = Instant::now();
    let leader = LeaderState::new('g', now);
    assert!(!leader.is_expired(now, WHICH_KEY_TIMEOUT));
    let wk_rect = render_which_key_for_leader(
        &mut buf,
        area,
        &registry,
        'g',
        DemoScope::Main,
        "g · Go",
        &semantic,
    )
    .unwrap();
    assert!(!wk_rect.is_empty());
    let direct_rect = render_which_key_popup(
        &mut buf,
        area,
        "y · Yank",
        &[WhichKeyEntry {
            key: "l",
            label: "Copy link",
        }],
        &semantic,
    );
    assert!(!direct_rect.is_empty());

    // ANSI serializer across NoColor & TrueColor
    let lines = vec![Line::from(Span::styled(
        "Title",
        Style::default()
            .fg(Color::Rgb(26, 115, 232))
            .add_modifier(Modifier::BOLD),
    ))];
    let plain = lines_to_ansi_string(&lines, TerminalColorTier::NoColor);
    assert_eq!(plain, "Title\n");
    assert!(!plain.contains('\x1b'));

    let mut raw = Vec::new();
    write_lines_ansi(&mut raw, &lines, TerminalColorTier::TrueColor).unwrap();
    let colored = String::from_utf8(raw).unwrap();
    assert!(colored.contains("38;2;26;115;232"));

    // IconSet Unicode vs ASCII
    assert!(ASCII_ICONS.is_ascii());
    assert!(!UNICODE_ICONS.is_ascii());
    assert_eq!(
        IconSet::resolve_with_env(false, Some("1"), None),
        ASCII_ICONS
    );
    assert_eq!(IconSet::resolve_with_env(false, None, None), UNICODE_ICONS);

    // External editor resolver
    assert_eq!(
        resolve_external_editor_from(Some("code --wait"), Some("vi")),
        "code --wait"
    );
}

#[test]
fn v0_4_starter_pack_toast_cache_terminal_and_modals_work_end_to_end() {
    use std::path::PathBuf;
    use std::sync::Arc;

    use bitefoundry_tui_chrome::{
        anchored_popup_rect, event_invalidates_hitmap, expand_path_with_home,
        mark_always_update_rects, next_loop_deadline, render_confirm_modal_with_layout,
        render_context_menu, render_file_picker_modal, render_help_modal, render_list_modal,
        render_palette_modal, render_path_input_modal, ContextMenuItem, ContextMenuOutcome,
        ContextMenuState, DualHasher, FilePickerState, FrameLruCache, HelpModalConfig,
        ListModalItem, ListModalOutcome, ListModalState, PaletteEntry, PaletteOutcome,
        PaletteState, PathInputOutcome, PathInputState, SegmentedLineStream, SmallLru, TaskBoard,
        TermEventBacklog, TerminalOptions, ToastQueue, STALE_TASK_AFTER,
    };

    // ToastQueue + TaskBoard
    let mut toasts = ToastQueue::new();
    toasts.info("hello");
    toasts.warn("careful");
    assert_eq!(toasts.visible().len(), 2);
    let mut tasks = TaskBoard::new();
    let t0 = Instant::now();
    tasks.start_at("sync", "Sync", t0);
    assert!(tasks.has_running());
    assert_eq!(tasks.prune_stale(t0 + STALE_TASK_AFTER), 1);

    // DualHasher + FrameLruCache + SmallLru + SegmentedLineStream
    let mut dh = DualHasher::new(0x42);
    dh.write_str("frame");
    let sig = dh.finish();
    assert_ne!(sig, (0, 0));

    let mut flru = FrameLruCache::new(4);
    let f1 = flru.bump_frame();
    flru.insert("k1", f1, "v1");
    assert_eq!(flru.get(&"k1", f1), Some(&"v1"));

    let mut slru = SmallLru::new(2);
    slru.insert(1u8, "one");
    assert_eq!(slru.get(&1u8), Some(&"one"));

    let mut builder = SegmentedLineStream::builder();
    builder.push_segment("s1", Arc::from(["L0", "L1"]));
    let stream = builder.build();
    assert_eq!(stream.total_lines(), 2);
    let mut count = 0usize;
    stream.for_each_visible_line(0, 2, |_, _, _, _| count += 1);
    assert_eq!(count, 2);

    // Terminal helpers + mark_always_update_rects
    assert!(event_invalidates_hitmap(&Event::Resize(80, 24)));
    let mut backlog = TermEventBacklog::new();
    backlog.push(Event::Resize(80, 24));
    assert_eq!(backlog.drain_batch(16, BATCH_TIME_CAP).len(), 1);
    assert!(next_loop_deadline(
        true,
        Duration::from_millis(120),
        toasts.next_expiry(),
        None,
        None,
        None,
        t0
    )
    .is_some());
    let _opts = TerminalOptions::default();

    let semantic = SemanticStyles::new(editorial_light());
    let area = Rect::new(0, 0, 90, 26);
    let mut buf = Buffer::empty(area);
    mark_always_update_rects(&mut buf, &[Rect::new(2, 2, 4, 2)]);

    // ConfirmModalLayout + render_help_modal
    let spec = ConfirmSpec::standard("Apply", "Save settings?");
    let clayout = render_confirm_modal_with_layout(&mut buf, area, &spec, &semantic);
    assert!(!clayout.ok_button.is_empty());
    assert!(!clayout.cancel_button.is_empty());

    let registry = ActionRegistry::new(DEMO_ACTIONS);
    let hrect = render_help_modal(
        &mut buf,
        area,
        &registry,
        &HelpModalConfig::default(),
        &semantic,
    );
    assert!(!hrect.is_empty());

    // Modals roundtrip
    let fp = FilePickerState::open_dir(std::env::temp_dir());
    assert!(!render_file_picker_modal(&mut buf, area, &fp, &semantic).is_empty());

    let mut pal = PaletteState::new("Cmd", vec![PaletteEntry::new("Open", "o")]);
    assert_eq!(
        pal.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        PaletteOutcome::Selected(0)
    );
    assert!(!render_palette_modal(&mut buf, area, &pal, &semantic).is_empty());

    let mut menu = ContextMenuState::new(
        "Ctx",
        (85, 24),
        vec![ContextMenuItem::new("Copy", Some("y"))],
    );
    assert!(anchored_popup_rect(area, (85, 24), 20, 5).right() <= area.right());
    assert_eq!(
        menu.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        ContextMenuOutcome::Selected(0)
    );
    assert!(!render_context_menu(&mut buf, area, &menu, &semantic).is_empty());

    assert_eq!(expand_path_with_home("a/b"), PathBuf::from("a/b"));
    let mut pi = PathInputState::new("Path").with_require_existing_file(false);
    pi.handle_paste("foo.txt");
    assert_eq!(
        pi.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        PathInputOutcome::Submitted {
            path: PathBuf::from("foo.txt"),
            caption: String::new(),
        }
    );
    assert!(!render_path_input_modal(&mut buf, area, &pi, &semantic).is_empty());

    let mut list = ListModalState::new("Opts", vec![ListModalItem::new("Theme", "Light")]);
    assert_eq!(
        list.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        ListModalOutcome::Activated(0)
    );
    assert!(!render_list_modal(&mut buf, area, &list, &semantic).is_empty());
}
