//! Hardened Modern TUI v2 + Fixed Masthead Desktop Typography prototype (v0.8.0 preview).
//!
//! Reflects every Fable 5.2 review hardening item (F1-F16):
//! - Fixed, non-scrolling masthead slot only (native body scrolls underneath with 0 re-transmits)
//! - Stack-scoped usvg FontResolver + CJK-first stacks (bold Malgun Gothic/Pretendard, never Batang)
//! - Emoji/ZWJ/unsupported-script instant gate -> Ok(None) native fallback (0ms stall, zero tofu)
//! - Bidi override stripping (U+202E etc.) + 512-char input cap
//! - Right-edge surface gradient fade + separate native badge pill (zero text collision)
//! - Strict Sixel gates (real Color::Rgb surface + exact probed cell_px; no Color::Reset guessing)
//! - Background prewarm_fonts() so frame 1 renders instantaneously with zero UI freeze
//! - SyncGuard (DEC 2026) + fixed mark_always_update_rects (+2/+2) for flicker-free erase/restore
//!
//! Run:
//!   cargo run -p bitefoundry-skeleton --example typography_demo

use std::io;
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_media::{
    color_to_rgb, flush_kitty_cleanup_if_used, fonts_ready, mark_always_update_rects,
    prewarm_fonts, probe_terminal_graphics_caps, reconcile_and_emit_pixels, render_typo_slot,
    resolve_cached_pixel_payload, resolve_installed_font_name, ActivePixelGraphic,
    DecodedImageCache, FontRole, ImageProtocolPreference, PixelLayerTracker, TerminalGraphicsCaps,
    TerminalImageProtocol, TypoSlot,
};
use bitefoundry_theme::{
    catppuccin_mocha, editorial_dark, editorial_light, nord, terminal_default, tokyo_night,
    SemanticStyles, ThemeTokens,
};
use bitefoundry_tui_chrome::{
    apply_backdrop_scrim, draw_elevated_card, draw_surface_frame, fill_surface,
    open_resilient_terminal, paint_accent_row, FrameHeader, FrameHint, FrameStyles, FrameTab,
    SyncGuard, TerminalGuard, TerminalOptions,
};
use bitefoundry_tui_mouse::HitMap;
use ratatui::{
    buffer::CellDiffOption,
    crossterm::event::{self, Event, KeyCode, KeyEventKind},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    Tab(usize),
    Hint(u8),
}

struct SampleDoc {
    nav_label: &'static str,
    eyebrow: &'static str,
    title: &'static str,
    pill: &'static str,
    h2: &'static str,
    quote: &'static str,
    body: &'static [&'static str],
}

const DOCS: &[SampleDoc] = &[
    SampleDoc {
        nav_label: "Desktop Masthead",
        eyebrow: "HARDENED V0.8.0 · FIXED MASTHEAD SLOT",
        title: "Modern TUI Typography",
        pill: "Hardened",
        h2: "Fixed Masthead + Native Scrollable Body",
        quote: "Keep body text, H2, quotes, and tables 100% native; elevate only the pinned document masthead.",
        body: &[
            "Notice how scrolling this body with [j]/[k] leaves the desktop-font masthead",
            "pinned cleanly at the top with ZERO pixel erase or retransmission.",
            "",
            "  [Space]  Toggle Desktop Font ON / OFF (F2 fix: rows below stay intact!)",
            "  [f]      Cycle OS font role (Display Sans / Editorial Serif / Geometric / Mono)",
            "  [s]      Toggle 2-row Compact vs 3-row Hero masthead height",
            "  [t]      Cycle themes including `default` (F6: Sixel falls back cleanly on Reset)",
            "  [p]      Cycle protocol (Auto / Sixel / Kitty / iTerm2 / Halfblock)",
            "  [m]      Toggle centered modal over masthead (z-order check)",
            "  [o]      Toggle toast overlapping masthead band (overlap hide/restore check)",
            "  [1-5]    Switch stress-test docs (English, Korean, 93-char Long, Emoji, Bidi)",
            "",
            "  [x] F1: Stack-scoped FontResolver + CJK-first stack (bold Malgun Gothic / Pretendard)",
            "  [x] F2: mark_always_update_rects covers +2 cols / +2 rows erased by Sixel cleanup",
            "  [x] F3/F5/F10: Tiny-cell panic guard, 512-char cap, Bidi override stripping",
            "  [x] F4: Native pill outside pixel rect + right-edge smooth gradient fade",
            "  [x] F6/F13: Sixel requires exact cell_px + real Color::Rgb tonal surface",
            "  [x] F8: Background prewarm_fonts() -> 0ms first-frame stall",
            "  [x] DEC 2026 SyncGuard wraps erase + redraw + emit",
            "",
            "Extra scroll lines to verify zero pixel retransmit while scrolling:",
            "  line 01 · SQLite FTS5 p50 1.1ms / p99 3.8ms",
            "  line 02 · Dedicated typography cache: 1 MiB / 32 entries",
            "  line 03 · Native fallback text stays behind pixels for drag-copy & insta snapshots",
            "  line 04 · End of document.",
        ],
    },
    SampleDoc {
        nav_label: "한글 Bold 확인",
        eyebrow: "F1 FIX · CJK-FIRST STACK (MALGUN GOTHIC / PRETENDARD)",
        title: "터미널에서 데스크톱 폰트 쓰기",
        pill: "한글 Bold",
        h2: "Batang 폴백 제거 — 고딕 Bold 정상 렌더링",
        quote: "이전 프로토타입에서는 usvg 기본 리졸버가 DB 순서로 Batang(명조 Regular)을 골랐지만, 이제는 CSS 스택 순서대로 Pretendard / Malgun Gothic Bold가 선택됩니다.",
        body: &[
            "좌측 하단 Face 항목을 보면 Display Sans에서 Malgun Gothic 또는 Pretendard가",
            "정상 선택되었고, 굵은 고딕체로 선명하게 렌더링되는 것을 확인할 수 있습니다.",
            "",
            "  • [f] 키로 Editorial Serif로 바꾸면 의도대로 명조 계열(Batang/RIDIBatang)로 전환됩니다.",
            "  • [Space]로 ON/OFF를 반복해도 아래 메타 줄과 본문 줄이 절대 지워지지 않습니다(F2 수정).",
            "  • [j]/[k]로 이 본문을 스크롤해도 상단 한글 타이틀 픽셀은 재전송 없이 고정됩니다.",
            "",
            "  [x] F1: usvg select_fallback이 408개 전체 폰트가 아닌 스택 내부 face만 탐색",
            "  [x] F1: 한글 포함 시 CJK 패밀리 우선 배치 -> 1~12ms 내 렌더링",
            "  [x] 본문 한글·2벌식 IME·드래그 복사·스냅샷 테스트 100% 네이티브 유지",
            "",
            "추가 스크롤 테스트 줄:",
            "  01 · Obsidian 노트 타이틀 masthead 파일럿 1순위",
            "  02 · Outlook 메일 읽기 패널 고정 제목 파일럿 2순위",
            "  03 · 문서 끝.",
        ],
    },
    SampleDoc {
        nav_label: "긴 제목 (93자)",
        eyebrow: "F4 FIX · RIGHT-EDGE GRADIENT FADE + SEPARATE NATIVE PILL",
        title: "Zero-Downtime Multi-Region EU Gateway Cutover & Canary Rollout Runbook (Q4 Platform RFC-042)",
        pill: "Approved",
        h2: "긴 제목 오버플로우 처리 & 배지 분리",
        quote: "우측 배지(Approved)는 픽셀 슬롯 밖 네이티브 필로 분리되어 절대 제목과 겹치지 않으며, 넘치는 제목 끝은 배경색 그라디언트로 자연스럽게 페이드됩니다.",
        body: &[
            "창 폭을 좁혀도 제목이 우측 [Approved] 필 위로 겹치지 않습니다.",
            "또한 제목 오른쪽 끝 1.5셀 구간이 masthead 배경색으로 부드럽게 페이드되어",
            "글자가 중간에서 뚝 잘리는 어색함을 제거했습니다.",
            "",
            "  Component         p50      p99     Status",
            "  ──────────────────────────────────────────────",
            "  SQLite FTS5       1.1ms    3.8ms   Verified",
            "  Graph Delta Sync  42ms     118ms   Canary 25%",
            "  Typo Tile Cache   0.02ms   0.08ms  Hit 99.4%",
            "",
            "  [x] 512자 상한(F5): 20만 자 악성 제목이 들어와도 즉시 컷오프",
            "  [x] 배지 충돌 0%: SVG에서 badge 제거, 앱 네이티브 surface pill로 분리",
        ],
    },
    SampleDoc {
        nav_label: "이모지 게이트",
        eyebrow: "F1 FIX · EMOJI / ZWJ INSTANT NATIVE FALLBACK",
        title: "🚀 Launch Plan · 프로젝트 킥오프 👨‍👩‍👧‍👦",
        pill: "Fallback",
        h2: "이모지·ZWJ 포함 제목은 즉시 네이티브 폴백",
        quote: "이모지나 ZWJ 시퀀스가 포함된 제목은 250ms+ 폴백 스캔이나 두부(□) 깨짐 대신 0.001ms 만에 네이티브 터미널 텍스트로 깔끔하게 폴백합니다.",
        body: &[
            "좌측 하단 Status를 보면 `Gate: Native fallback`으로 표시됩니다.",
            "",
            "이전 프로토타입의 문제:",
            "  • 🚀 1개만 들어가도 usvg가 408개 폰트를 전부 뒤져 250ms+ 정지 + 전체 굵기 소실",
            "  • 👨‍👩‍👧‍👦 + 한글 조합은 ZWJ glyph 수 불일치로 이모지와 한글까지 두부(□)로 깨짐",
            "",
            "수정 후 (F1):",
            "  • is_supported_typo_char() 게이트가 즉시 Ok(None) 반환 (0ms)",
            "  • 터미널 네이티브 컬러 이모지 + Bold 한글로 완벽하게 표시됨",
        ],
    },
    SampleDoc {
        nav_label: "Bidi 스푸핑 방어",
        eyebrow: "F10 FIX · BIDI OVERRIDE STRIPPING (U+202E)",
        title: "Invoice \u{202E}fdp.exe — Quarterly Billing",
        pill: "Sanitized",
        h2: "악성 Bidi 제어문자(U+202E) 자동 제거",
        quote: "외부 이메일(Outlook)이나 문서 제목에 숨겨진 U+202E(RLO) 문자는 SVG 생성 전 제거되어 `exe.pdf` 위장 스푸핑을 원천 차단합니다.",
        body: &[
            "원본 문자열: \"Invoice \\u{202E}fdp.exe — Quarterly Billing\"",
            "이전 프로토타입에서는 픽셀 타일에 `Invoice exe.pdf`처럼 위장되어 렌더링됐습니다.",
            "",
            "수정 후 (F10):",
            "  • sanitize_and_escape_xml()이 U+202A..=U+202E, U+2066..=U+2069, U+200E/F, U+061C 제거",
            "  • 픽셀 마스트헤드에 정직하게 `Invoice fdp.exe — Quarterly Billing`으로 출력됨",
        ],
    },
];

const FONT_ROLES: &[FontRole<'static>] = &[
    FontRole::DisplaySans,
    FontRole::EditorialSerif,
    FontRole::GeometricSans,
    FontRole::MonoDisplay,
];

const PROTO_CHOICES: &[(Option<TerminalImageProtocol>, &str)] = &[
    (None, "Auto"),
    (Some(TerminalImageProtocol::Sixel), "Sixel"),
    (Some(TerminalImageProtocol::Kitty), "Kitty"),
    (Some(TerminalImageProtocol::ITerm2), "iTerm2"),
    (Some(TerminalImageProtocol::Halfblock), "Halfblock"),
];

fn theme_by_idx(idx: usize) -> (&'static str, ThemeTokens) {
    match idx % 6 {
        0 => ("editorial-dark", editorial_dark()),
        1 => ("editorial-light", editorial_light()),
        2 => ("tokyo-night", tokyo_night()),
        3 => ("catppuccin-mocha", catppuccin_mocha()),
        4 => ("nord", nord()),
        _ => ("default (Reset)", terminal_default()),
    }
}

struct DemoApp {
    doc_idx: usize,
    font_idx: usize,
    theme_idx: usize,
    proto_idx: usize,
    hero_rows: u16,
    desktop_fonts_on: bool,
    show_modal: bool,
    show_toast: bool,
    scroll: u16,
    detected_caps: TerminalGraphicsCaps,
    cache: DecodedImageCache,
    tracker: PixelLayerTracker,
    last_render_us: u128,
    last_slot_status: &'static str,
}

impl DemoApp {
    fn new(detected_caps: TerminalGraphicsCaps) -> Self {
        Self {
            doc_idx: 0,
            font_idx: 0,
            theme_idx: 0,
            proto_idx: 0,
            hero_rows: 2,
            desktop_fonts_on: true,
            show_modal: false,
            show_toast: false,
            scroll: 0,
            detected_caps,
            // F11: Dedicated small cache for typography tiles (1 MiB, 32 entries)
            cache: DecodedImageCache::with_limits(1024 * 1024, 32),
            tracker: PixelLayerTracker::new(),
            last_render_us: 0,
            last_slot_status: "warming",
        }
    }

    fn effective_caps(&self) -> TerminalGraphicsCaps {
        let mut caps = self.detected_caps;
        if let Some(override_proto) = PROTO_CHOICES[self.proto_idx].0 {
            caps.protocol = override_proto;
        }
        caps
    }

    fn active_font(&self) -> FontRole<'static> {
        FONT_ROLES[self.font_idx % FONT_ROLES.len()]
    }
}

struct ComputedSlots {
    sidebar: Rect,
    header_band: Rect,
    masthead_rect: Rect,
    pill_rect: Rect,
    meta_rect: Rect,
    body_rect: Rect,
    status_row: Rect,
    toast_rect: Rect,
}

fn compute_layout(inner: Rect, hero_rows: u16, pill_len: usize) -> ComputedSlots {
    let body_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let status_row = Rect::new(
        inner.x,
        inner.y.saturating_add(body_area.height),
        inner.width,
        u16::from(inner.height > 0),
    );

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(25), Constraint::Min(32)])
        .split(body_area);
    let sidebar = cols[0];
    let main = cols[1];

    let pad_x = if main.width > 40 { 2 } else { 1 };
    let content = Rect::new(
        main.x + pad_x,
        main.y,
        main.width.saturating_sub(pad_x * 2),
        main.height,
    );

    let h1_h = hero_rows.clamp(2, 3);
    let header_band_h = h1_h + 2; // 1 row eyebrow + h1_h masthead + 1 row bottom breathing room
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_band_h),
            Constraint::Length(1), // meta / engine diagnostics row
            Constraint::Length(1), // breathing spacer
            Constraint::Min(4),    // scrollable native body (H2 + quote + copy)
        ])
        .split(content);

    let header_band = Rect::new(main.x, main.y, main.width, header_band_h.min(main.height));
    // F4: Reserve a dedicated native pill column to the right of the masthead (never overlaps!)
    let pill_w = ((pill_len as u16) + 4).min(content.width / 3);
    let masthead_w = content.width.saturating_sub(pill_w + 1);
    let masthead_y = chunks[0].y.saturating_add(1);
    let masthead_rect = Rect::new(
        content.x,
        masthead_y,
        masthead_w,
        h1_h.min(chunks[0].height.saturating_sub(1)),
    );
    let pill_rect = Rect::new(
        content.x.saturating_add(masthead_w).saturating_add(1),
        masthead_y,
        pill_w,
        1,
    );

    // Optional top-right toast overlapping the masthead header band to verify overlap hide/restore
    let toast_w = 34.min(main.width.saturating_sub(2));
    let toast_rect = Rect::new(
        main.right().saturating_sub(toast_w + 1),
        main.y.saturating_add(1),
        toast_w,
        2,
    );

    ComputedSlots {
        sidebar,
        header_band,
        masthead_rect,
        pill_rect,
        meta_rect: chunks[1],
        body_rect: chunks[3],
        status_row,
        toast_rect,
    }
}

fn mask_rect_skip(buf: &mut ratatui::buffer::Buffer, rect: Rect) {
    let clipped = rect.intersection(buf.area);
    for y in clipped.top()..clipped.bottom() {
        for x in clipped.left()..clipped.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_diff_option(CellDiffOption::Skip);
            }
        }
    }
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.intersection(b).width > 0 && a.intersection(b).height > 0
}

fn prepare_masthead(
    app: &mut DemoApp,
    slots: &ComputedSlots,
    styles: &SemanticStyles,
) -> Vec<ActivePixelGraphic> {
    if !app.desktop_fonts_on {
        app.last_slot_status = "OFF (Native)";
        app.last_render_us = 0;
        return Vec::new();
    }
    if app.show_modal {
        app.last_slot_status = "Hidden (Modal)";
        return Vec::new();
    }
    if app.show_toast && rects_overlap(slots.masthead_rect, slots.toast_rect) {
        app.last_slot_status = "Hidden (Toast)";
        return Vec::new();
    }

    let caps = app.effective_caps();
    let doc = &DOCS[app.doc_idx];
    let tokens = styles.tokens();
    let fg = color_to_rgb(tokens.fg_primary, (238, 240, 246));

    // F6 rule: ONLY pass an opaque bg RGB when the terminal cell surface underneath is a real
    // Color::Rgb! For `default` (Color::Reset), pass None -> Sixel cleanly falls back to native.
    let surface_bg = match styles.bar_surface_bg() {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        _ => None,
    };

    let mut h1 = TypoSlot::heading(doc.title, fg, surface_bg);
    h1.font = app.active_font();
    h1.scale = if app.hero_rows >= 3 { 0.72 } else { 0.68 };

    let t0 = Instant::now();
    let result = render_typo_slot(&h1, slots.masthead_rect, caps, &mut app.cache);
    app.last_render_us = t0.elapsed().as_micros();

    match result {
        Ok(Some(g)) => {
            app.last_slot_status = "Active (Pixel)";
            vec![g]
        }
        Ok(None) => {
            if !fonts_ready() {
                app.last_slot_status = "Warming fontdb...";
            } else if !caps.protocol.is_pixel() {
                app.last_slot_status = "Fallback (Halfblock)";
            } else if caps.protocol == TerminalImageProtocol::Sixel && surface_bg.is_none() {
                app.last_slot_status = "Fallback (Reset bg)";
            } else if caps.protocol == TerminalImageProtocol::Sixel && !caps.cell_px_exact {
                app.last_slot_status = "Fallback (Inexact px)";
            } else {
                app.last_slot_status = "Fallback (Script gate)";
            }
            Vec::new()
        }
        Err(_) => {
            app.last_slot_status = "Fallback (Error)";
            Vec::new()
        }
    }
}

fn draw_ui(
    frame: &mut Frame<'_>,
    app: &DemoApp,
    styles: &SemanticStyles,
    theme_name: &str,
    slots: &ComputedSlots,
    desired: &[ActivePixelGraphic],
    skip_existing_pixels: bool,
) {
    let area = frame.area();
    let tokens = styles.tokens();
    let fs = FrameStyles::from_semantic(styles);
    let caps = app.effective_caps();
    let doc = &DOCS[app.doc_idx];
    let muted_style = Style::default().fg(tokens.fg_muted);

    let mode_badge = if !desired.is_empty() {
        format!("MASTHEAD · {}", caps.protocol.label())
    } else {
        app.last_slot_status.to_string()
    };
    let badge_style = if !desired.is_empty() {
        styles.brand_pill_style(true)
    } else {
        fs.keycap
    };

    let tabs = [
        FrameTab {
            index: 0,
            label: "Reader".into(),
            active: true,
        },
        FrameTab {
            index: 1,
            label: theme_name.into(),
            active: false,
        },
    ];
    let hints = [
        FrameHint {
            key: "Space".into(),
            label: "ON/OFF".into(),
            button: 0u8,
            active: app.desktop_fonts_on,
        },
        FrameHint {
            key: "f".into(),
            label: "Font".into(),
            button: 1u8,
            active: false,
        },
        FrameHint {
            key: "s".into(),
            label: "Size".into(),
            button: 2u8,
            active: app.hero_rows == 3,
        },
        FrameHint {
            key: "t".into(),
            label: "Theme".into(),
            button: 3u8,
            active: false,
        },
        FrameHint {
            key: "m".into(),
            label: "Modal".into(),
            button: 4u8,
            active: app.show_modal,
        },
        FrameHint {
            key: "o".into(),
            label: "Toast".into(),
            button: 5u8,
            active: app.show_toast,
        },
        FrameHint {
            key: "q".into(),
            label: "Quit".into(),
            button: 6u8,
            active: false,
        },
    ];
    let header = FrameHeader {
        title_prefix: "Typography v0.8",
        mode_badge: Some((&mode_badge, badge_style)),
        tabs: &tabs,
        hints: &hints,
    };

    let mut hits = HitMap::new();
    fill_surface(frame.buffer_mut(), area, styles.canvas_style());
    let _inner = draw_surface_frame(
        frame.buffer_mut(),
        area,
        &header,
        &fs,
        None,
        &mut hits,
        HitTarget::Tab,
        HitTarget::Hint,
    );

    // Sidebar tonal surface
    let sidebar_style = Style::default().bg(styles.sidebar_surface_bg());
    fill_surface(frame.buffer_mut(), slots.sidebar, sidebar_style);
    let sb_header = Rect::new(
        slots.sidebar.x + 2,
        slots.sidebar.y + 1,
        slots.sidebar.width.saturating_sub(3),
        1,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            "TEST CASES (1-5)",
            Style::default()
                .fg(tokens.fg_muted)
                .bg(styles.sidebar_surface_bg())
                .add_modifier(Modifier::BOLD),
        )),
        sb_header,
    );

    for (idx, item) in DOCS.iter().enumerate() {
        let row_y = slots.sidebar.y + 3 + idx as u16;
        if row_y >= slots.sidebar.bottom() {
            break;
        }
        let selected = idx == app.doc_idx;
        paint_accent_row(
            frame.buffer_mut(),
            slots.sidebar,
            row_y,
            selected,
            true,
            &fs,
        );
        let text_rect = Rect::new(
            slots.sidebar.x + 2,
            row_y,
            slots.sidebar.width.saturating_sub(3),
            1,
        );
        let st = if selected {
            Style::default()
                .fg(tokens.fg_primary)
                .bg(tokens.bg_selected)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(tokens.fg_muted)
                .bg(styles.sidebar_surface_bg())
        };
        frame.render_widget(
            Paragraph::new(format!("{} {}", idx + 1, item.nav_label)).style(st),
            text_rect,
        );
    }

    // Sidebar diagnostics footer
    let diag_y = slots.sidebar.bottom().saturating_sub(7);
    if diag_y > slots.sidebar.y + 9 {
        let resolved_font = resolve_installed_font_name(app.active_font(), doc.title)
            .unwrap_or_else(|| {
                if fonts_ready() {
                    "system fallback".to_string()
                } else {
                    "warming...".to_string()
                }
            });
        let diag_lines = vec![
            Line::from(Span::styled("MASTHEAD ENGINE", muted_style)),
            Line::from(Span::styled(
                format!("State: {}", app.last_slot_status),
                Style::default().fg(tokens.accent),
            )),
            Line::from(Span::styled(
                format!(
                    "Proto: {} ({})",
                    caps.protocol.label(),
                    if caps.cell_px_exact { "exact" } else { "est" }
                ),
                Style::default().fg(tokens.fg_primary),
            )),
            Line::from(Span::styled(
                format!("Cell:  {}x{}px", caps.cell_px.0, caps.cell_px.1),
                muted_style,
            )),
            Line::from(Span::styled(
                format!("Role:  {}", app.active_font().label()),
                muted_style,
            )),
            Line::from(Span::styled(format!("Face:  {resolved_font}"), muted_style)),
            Line::from(Span::styled(
                format!(
                    "Tile:  {}us (cache:{})",
                    app.last_render_us,
                    app.cache.len()
                ),
                muted_style,
            )),
        ];
        frame.render_widget(
            Paragraph::new(diag_lines).style(sidebar_style),
            Rect::new(
                slots.sidebar.x + 2,
                diag_y,
                slots.sidebar.width.saturating_sub(3),
                7,
            ),
        );
    }

    // Fixed masthead header band (tonal surface on tonal themes, Reset on `default`)
    let bar_style = Style::default().bg(styles.bar_surface_bg());
    fill_surface(frame.buffer_mut(), slots.header_band, bar_style);
    let eyebrow_rect = Rect::new(
        slots.masthead_rect.x,
        slots.header_band.y,
        slots.header_band.width.saturating_sub(2),
        1,
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            doc.eyebrow,
            Style::default()
                .fg(tokens.accent)
                .bg(styles.bar_surface_bg())
                .add_modifier(Modifier::BOLD),
        )),
        eyebrow_rect,
    );

    // Always draw native fallback title underneath the masthead rect (drag-copy + fallback parity)
    frame.render_widget(
        Paragraph::new(doc.title).style(
            Style::default()
                .fg(tokens.fg_primary)
                .bg(styles.bar_surface_bg())
                .add_modifier(Modifier::BOLD),
        ),
        slots.masthead_rect,
    );

    // F4: Separate native pill right beside the masthead (never overlaps desktop font text!)
    if slots.pill_rect.width >= 4 {
        let pill_text = format!(" {} ", doc.pill);
        frame.render_widget(
            Paragraph::new(Span::styled(pill_text, styles.surface_pill_style(false))),
            slots.pill_rect,
        );
    }

    // Meta line right below header band (verifies F2: toggling Space NEVER erases this row!)
    let resolved_font = resolve_installed_font_name(app.active_font(), doc.title)
        .unwrap_or_else(|| "warming...".to_string());
    let meta = format!(
        "Font: {} ({})  ·  Masthead: {}-row  ·  Scroll: +{}  ·  {}",
        app.active_font().label(),
        resolved_font,
        app.hero_rows,
        app.scroll,
        app.last_slot_status
    );
    frame.render_widget(Paragraph::new(meta).style(muted_style), slots.meta_rect);

    // Scrollable 100% native Modern TUI v2 body (H2 + editorial quote + copy)
    let mut all_body: Vec<Line<'static>> = Vec::with_capacity(doc.body.len() + 6);
    all_body.push(Line::from(Span::styled(
        doc.h2,
        Style::default()
            .fg(tokens.accent)
            .add_modifier(Modifier::BOLD),
    )));
    all_body.push(Line::from(""));
    all_body.push(Line::from(vec![
        Span::styled("▎ ", Style::default().fg(tokens.accent)),
        Span::styled(
            doc.quote,
            Style::default()
                .fg(tokens.fg_secondary)
                .add_modifier(Modifier::ITALIC),
        ),
    ]));
    all_body.push(Line::from(""));
    for &line in doc.body {
        if line.trim_start().starts_with("[x]") {
            all_body.push(Line::from(Span::styled(
                line,
                Style::default().fg(tokens.success),
            )));
        } else if line.trim_start().starts_with("[ ]") {
            all_body.push(Line::from(Span::styled(
                line,
                Style::default().fg(tokens.fg_muted),
            )));
        } else {
            all_body.push(Line::from(Span::styled(
                line,
                Style::default().fg(tokens.fg_primary),
            )));
        }
    }
    let visible_body: Vec<Line<'static>> = all_body.into_iter().skip(app.scroll as usize).collect();
    frame.render_widget(Paragraph::new(visible_body), slots.body_rect);

    // Bottom status bar
    if slots.status_row.height > 0 {
        fill_surface(frame.buffer_mut(), slots.status_row, fs.bar);
        let status_text = format!(
            "  [1-5] Cases · [j/k] Scroll body · [Space] Fonts {} · [f] {} · [s] {}-row · [t] {} · [p] {} · [m] Modal · [o] Toast",
            if app.desktop_fonts_on { "ON" } else { "OFF" },
            app.active_font().label(),
            app.hero_rows,
            theme_name,
            PROTO_CHOICES[app.proto_idx].1,
        );
        frame.render_widget(Paragraph::new(status_text).style(fs.bar), slots.status_row);
    }

    // Skip diffing unchanged pixel cells so masthead stays rock-solid while scrolling body!
    if skip_existing_pixels {
        for g in desired {
            mask_rect_skip(frame.buffer_mut(), g.rect);
        }
    }

    // Optional toast overlapping the masthead band (tests clean hide/restore + F2!)
    if app.show_toast && slots.toast_rect.width >= 10 {
        let toast_bg = styles.elevated_surface_bg();
        fill_surface(
            frame.buffer_mut(),
            slots.toast_rect,
            Style::default().bg(toast_bg),
        );
        let toast_lines = vec![
            Line::from(vec![
                Span::styled("▎ ", Style::default().fg(tokens.accent).bg(toast_bg)),
                Span::styled(
                    "Toast overlapping masthead",
                    Style::default()
                        .fg(tokens.fg_primary)
                        .bg(toast_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled("▎ ", Style::default().fg(tokens.accent).bg(toast_bg)),
                Span::styled("Press [o] to dismiss cleanly", muted_style.bg(toast_bg)),
            ]),
        ];
        frame.render_widget(Paragraph::new(toast_lines), slots.toast_rect);
    }

    // Optional floating modal over everything (tests clean z-order hide/restore + F2!)
    if app.show_modal {
        apply_backdrop_scrim(frame.buffer_mut(), area, tokens);
        let modal_w = area.width.min(62);
        let modal_h = area.height.min(13);
        let modal_rect = Rect::new(
            area.x + (area.width.saturating_sub(modal_w)) / 2,
            area.y + (area.height.saturating_sub(modal_h)) / 2,
            modal_w,
            modal_h,
        );
        let inner = draw_elevated_card(
            frame.buffer_mut(),
            modal_rect,
            "Z-Order Check · Press m or Esc to close",
            None,
            &fs,
        );
        let modal_lines = vec![
            Line::from(""),
            Line::from("Desktop font masthead underneath was erased cleanly"),
            Line::from("inside a DEC 2026 SyncGuard frame before painting this card."),
            Line::from(""),
            Line::from("Close this modal (m / Esc) and verify:"),
            Line::from("  1) Masthead restores instantaneously from O(1) cache"),
            Line::from("  2) Meta row & body lines below stay 100% intact (F2 fix)"),
        ];
        frame.render_widget(
            Paragraph::new(modal_lines).style(
                Style::default()
                    .fg(tokens.fg_primary)
                    .bg(styles.elevated_surface_bg()),
            ),
            inner,
        );
    }
}

fn main() -> Result<()> {
    // F8: Warm system fontdb on a background thread immediately -> 0ms first-frame stall!
    prewarm_fonts();

    let _guard = TerminalGuard::enter_with_options(TerminalOptions::default())?;
    let detected_caps = probe_terminal_graphics_caps(ImageProtocolPreference::Auto);
    let mut terminal = open_resilient_terminal(io::stdout())?;
    let mut app = DemoApp::new(detected_caps);

    loop {
        let term_size = terminal.size()?;
        let area = Rect::new(0, 0, term_size.width, term_size.height);
        let inner = Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        );
        let doc = &DOCS[app.doc_idx];
        let slots = compute_layout(inner, app.hero_rows, doc.pill.chars().count());
        let (theme_name, tokens) = theme_by_idx(app.theme_idx);
        let styles = SemanticStyles::from_tokens(&tokens);

        let desired = prepare_masthead(&mut app, &slots, &styles);

        // Wrap erase + Ratatui redraw + pixel emit inside DEC 2026 SyncGuard (zero flicker!)
        {
            let _sync = SyncGuard::begin()?;
            let mut stdout = io::stdout();
            let mut tracker = std::mem::take(&mut app.tracker);
            let cache_ref = &app.cache;
            let app_ref = &app;
            let outcome = reconcile_and_emit_pixels(
                &mut tracker,
                &mut stdout,
                &desired,
                (term_size.width, term_size.height),
                |_w, plan| {
                    if plan.erase_and_redraw {
                        mark_always_update_rects(terminal.current_buffer_mut(), &plan.erase_rects);
                    }
                    let skip_existing = !plan.emit_desired && !plan.erase_and_redraw;
                    terminal.draw(|frame| {
                        draw_ui(
                            frame,
                            app_ref,
                            &styles,
                            theme_name,
                            &slots,
                            &desired,
                            skip_existing,
                        );
                    })?;
                    Ok(())
                },
                |_idx, g| {
                    resolve_cached_pixel_payload(
                        cache_ref,
                        &g.cache_key,
                        g.rect.width,
                        g.rect.height,
                    )
                },
            );
            app.tracker = tracker;
            outcome?;
        }

        // Poll faster (40ms) while background fontdb is warming so masthead upgrades immediately!
        let poll_ms = if !fonts_ready() { 40 } else { 200 };
        if event::poll(Duration::from_millis(poll_ms))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Esc => {
                        if app.show_modal {
                            app.show_modal = false;
                        } else if app.show_toast {
                            app.show_toast = false;
                        } else {
                            break;
                        }
                    }
                    KeyCode::Char(' ') => app.desktop_fonts_on = !app.desktop_fonts_on,
                    KeyCode::Char('f') => app.font_idx = (app.font_idx + 1) % FONT_ROLES.len(),
                    KeyCode::Char('s') => app.hero_rows = if app.hero_rows == 2 { 3 } else { 2 },
                    KeyCode::Char('t') => app.theme_idx = (app.theme_idx + 1) % 6,
                    KeyCode::Char('p') => app.proto_idx = (app.proto_idx + 1) % PROTO_CHOICES.len(),
                    KeyCode::Char('m') | KeyCode::Char('?') => app.show_modal = !app.show_modal,
                    KeyCode::Char('o') => app.show_toast = !app.show_toast,
                    KeyCode::Char('1') => {
                        app.doc_idx = 0;
                        app.scroll = 0;
                    }
                    KeyCode::Char('2') => {
                        app.doc_idx = 1;
                        app.scroll = 0;
                    }
                    KeyCode::Char('3') => {
                        app.doc_idx = 2;
                        app.scroll = 0;
                    }
                    KeyCode::Char('4') => {
                        app.doc_idx = 3;
                        app.scroll = 0;
                    }
                    KeyCode::Char('5') => {
                        app.doc_idx = 4;
                        app.scroll = 0;
                    }
                    KeyCode::Up => {
                        app.doc_idx = app.doc_idx.saturating_sub(1);
                        app.scroll = 0;
                    }
                    KeyCode::Down => {
                        app.doc_idx = (app.doc_idx + 1).min(DOCS.len() - 1);
                        app.scroll = 0;
                    }
                    KeyCode::Char('j') => app.scroll = app.scroll.saturating_add(1).min(14),
                    KeyCode::Char('k') => app.scroll = app.scroll.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }

    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), app.tracker.was_kitty_used());
    Ok(())
}
