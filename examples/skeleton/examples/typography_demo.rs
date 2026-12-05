//! Interactive Modern TUI v2 + Desktop Typography Slots prototype.
//!
//! Run in Windows Terminal (v1.22+ Sixel), Kitty, Ghostty, WezTerm, or iTerm2:
//!   cargo run -p bitefoundry-skeleton --example typography_demo
//!
//! Hotkeys:
//!   Space     Toggle Desktop Fonts ON / OFF (instant A/B comparison)
//!   f         Cycle font family (Display Sans / Editorial Serif / Geometric / Mono)
//!   s         Cycle heading scale (2-row Compact / 3-row Hero)
//!   t         Cycle theme (editorial-dark / editorial-light / tokyo-night / catppuccin / nord)
//!   p         Cycle graphics protocol (Auto / Sixel / Kitty / iTerm2 / Halfblock)
//!   m or ?    Toggle floating modal overlay (verify pixel z-order hide/restore)
//!   1-3 / ↑↓  Switch sample documents (English + Korean)
//!   j / k     Scroll document body
//!   q / Esc   Quit cleanly

use std::io;
use std::time::{Duration, Instant};

use anyhow::Result;
use bitefoundry_media::{
    color_to_rgb, flush_kitty_cleanup_if_used, mark_always_update_rects,
    probe_terminal_graphics_caps, reconcile_and_emit_pixels, render_typo_slot,
    resolve_cached_pixel_payload, resolve_installed_font_name, typo_slot_cache_key,
    ActivePixelGraphic, DecodedImageCache, FontRole, ImageProtocolPreference, PixelLayerTracker,
    TerminalGraphicsCaps, TerminalImageProtocol, TypoSlot,
};
use bitefoundry_theme::{
    catppuccin_mocha, editorial_dark, editorial_light, nord, tokyo_night, SemanticStyles,
    ThemeTokens,
};
use bitefoundry_tui_chrome::{
    apply_backdrop_scrim, draw_elevated_card, draw_surface_frame, fill_surface,
    open_resilient_terminal, paint_accent_row, FrameHeader, FrameHint, FrameStyles, FrameTab,
    TerminalGuard, TerminalOptions,
};
use bitefoundry_tui_mouse::HitMap;
use ratatui::{
    buffer::CellDiffOption,
    crossterm::event::{self, Event, KeyCode, KeyEventKind},
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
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
    badge: &'static str,
    h2: &'static str,
    quote: &'static str,
    body: &'static [&'static str],
}

const DOCS: &[SampleDoc] = &[
    SampleDoc {
        nav_label: "Desktop Typography",
        eyebrow: "PROTOTYPE · BITEFOUNDRY-KIT",
        title: "Modern TUI Typography",
        badge: "Display Slot",
        h2: "Why Selective Slots Win",
        quote: "“Keep body text native; elevate only the headlines that define visual hierarchy.”",
        body: &[
            "Body paragraphs, lists, tables, code blocks, and command inputs stay 100% native",
            "terminal text — preserving instant scrolling, drag-copy, search, and Korean IME.",
            "",
            "  [Space]  Compare Desktop Fonts ON vs OFF side-by-side",
            "  [f]      Switch real OS fonts (Segoe UI / Pretendard / Georgia / Bahnschrift)",
            "  [s]      Toggle 2-row Compact vs 3-row Hero display scale",
            "  [t]      Cycle themes (editorial-dark / editorial-light / tokyo-night / catppuccin / nord)",
            "  [p]      Cycle protocol (Auto / Sixel / Kitty / iTerm2 / Halfblock)",
            "  [m]      Open floating modal over headings (tests clean z-order hide/restore)",
            "",
            "  [x] Zero new Cargo dependencies (reuses resvg 0.50 + bitefoundry-media)",
            "  [x] Pre-composited onto tonal surface RGB -> clean Sixel on Windows Terminal",
            "  [x] O(1) LRU cache -> 0ms re-rasterization on steady frames",
            "  [x] Automatic fallback to Modern TUI v2 native headings on SSH / tmux / Halfblock",
        ],
    },
    SampleDoc {
        nav_label: "한글 타이포그래피",
        eyebrow: "KOREAN · MIXED CJK + LATIN",
        title: "터미널에서 데스크톱 폰트 쓰기",
        badge: "한글 + 영문",
        h2: "가변폭 서체와 네이티브 본문의 조합",
        quote: "“타이틀과 인용구만 데스크톱 서체로 올려도 앱의 인상이 완전히 달라집니다.”",
        body: &[
            "한글 본문, 목록, 코드 블록, 입력창은 터미널 네이티브 텍스트로 유지합니다.",
            "덕분에 2벌식 한글 IME, 드래그 복사, 빠른 스크롤, 스냅샷 테스트가 그대로 동작합니다.",
            "",
            "  • [Space] 데스크톱 폰트 ON / OFF 즉시 비교",
            "  • [f]     시스템 설치 폰트 순환 (Pretendard / 맑은 고딕 / 바탕 / Georgia 등)",
            "  • [s]     헤딩 크기 전환 (2행 Compact ↔ 3행 Hero)",
            "  • [t]     테마 전환 (editorial-dark / editorial-light / tokyo-night / catppuccin / nord)",
            "  • [p]     프로토콜 전환 (Auto / Sixel / Kitty / iTerm2 / Halfblock)",
            "  • [m]     플로팅 모달 z-order 테스트",
            "",
            "Windows Terminal v1.22+에서는 Sixel로 출력되며, 카드 배경색에 사전 합성해",
            "투명 터미널(Acrylic) 환경에서도 외곽선 깨짐 없이 부드럽게 표시됩니다.",
        ],
    },
    SampleDoc {
        nav_label: "Q4 Architecture RFC",
        eyebrow: "RFC-042 · CORE PLATFORM",
        title: "Zero-Downtime EU Gateway Cutover",
        badge: "Approved",
        h2: "Rollout & Latency Guardrails",
        quote: "“Target p99 read latency below 15ms with deterministic SQLite WAL isolation.”",
        body: &[
            "Status: IN REVIEW   Owner: Alex Rivera   Reviewers: Maya Patel, Jordan Lee",
            "",
            "  Component         p50      p99     Status",
            "  ──────────────────────────────────────────────",
            "  SQLite FTS5       1.1ms    3.8ms   Verified",
            "  Graph Delta Sync  42ms     118ms   Canary 25%",
            "  Typo Tile Cache   0.02ms   0.08ms  Hit 99.4%",
            "",
            "  [x] Pre-warm Envoy clusters and validate mTLS certificates",
            "  [x] Shift 25% canary traffic via gatewayctl route --weight 25",
            "  [ ] Promote to 100% and retire legacy regional read pool",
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
    match idx % 5 {
        0 => ("editorial-dark", editorial_dark()),
        1 => ("editorial-light", editorial_light()),
        2 => ("tokyo-night", tokyo_night()),
        3 => ("catppuccin-mocha", catppuccin_mocha()),
        _ => ("nord", nord()),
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
    scroll: u16,
    detected_caps: TerminalGraphicsCaps,
    cache: DecodedImageCache,
    tracker: PixelLayerTracker,
    last_render_us: u128,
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
            scroll: 0,
            detected_caps,
            cache: DecodedImageCache::new(),
            tracker: PixelLayerTracker::new(),
            last_render_us: 0,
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
    main: Rect,
    header_band: Rect,
    h1_rect: Rect,
    meta_rect: Rect,
    h2_rect: Rect,
    quote_rect: Rect,
    body_rect: Rect,
    status_row: Rect,
}

fn compute_layout(inner: Rect, hero_rows: u16) -> ComputedSlots {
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
        usize::from(inner.height > 0) as u16,
    );

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(25), Constraint::Min(30)])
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
    let header_band_h = h1_h + 2;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_band_h),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(content);

    let header_band = Rect::new(main.x, main.y, main.width, header_band_h.min(main.height));
    let h1_rect = Rect::new(
        content.x,
        chunks[0].y.saturating_add(1),
        content.width,
        h1_h.min(chunks[0].height.saturating_sub(1)),
    );

    ComputedSlots {
        sidebar,
        main,
        header_band,
        h1_rect,
        meta_rect: chunks[1],
        h2_rect: chunks[3],
        quote_rect: chunks[5],
        body_rect: chunks[7],
        status_row,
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

fn prepare_slots(
    app: &mut DemoApp,
    slots: &ComputedSlots,
    styles: &SemanticStyles,
) -> (
    Vec<ActivePixelGraphic>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    if !app.desktop_fonts_on || app.show_modal {
        return (Vec::new(), None, None, None);
    }

    let caps = app.effective_caps();
    let doc = &DOCS[app.doc_idx];
    let role = app.active_font();
    let tokens = styles.tokens();
    let fg = color_to_rgb(tokens.fg_primary, (238, 240, 246));
    let accent = color_to_rgb(tokens.accent, (124, 156, 255));
    let fallback_bg = if tokens.is_light {
        (244, 246, 250)
    } else {
        (28, 31, 40)
    };
    let header_bg = color_to_rgb(styles.bar_surface_bg(), fallback_bg);
    let card_bg = color_to_rgb(styles.elevated_surface_bg(), fallback_bg);
    let allow_halfblock = caps.protocol == TerminalImageProtocol::Halfblock
        && PROTO_CHOICES[app.proto_idx].0 == Some(TerminalImageProtocol::Halfblock);

    let mut h1 = TypoSlot::heading(doc.title, fg, Some(header_bg));
    h1.font = role;
    h1.badge = Some(doc.badge);
    h1.scale = if app.hero_rows >= 3 { 0.72 } else { 0.68 };
    h1.allow_halfblock = allow_halfblock;

    let mut h2 = TypoSlot::heading(doc.h2, accent, Some(card_bg));
    h2.font = role;
    h2.weight = 600;
    h2.scale = 0.56;
    h2.allow_halfblock = allow_halfblock;

    let mut quote = TypoSlot::quote(doc.quote, fg, Some(card_bg), Some(accent));
    quote.allow_halfblock = allow_halfblock;

    let t0 = Instant::now();
    let mut desired = Vec::new();
    let h1_key = Some(typo_slot_cache_key(&h1, slots.h1_rect, caps));
    let h2_key = Some(typo_slot_cache_key(&h2, slots.h2_rect, caps));
    let q_key = Some(typo_slot_cache_key(&quote, slots.quote_rect, caps));

    if let Ok(Some(g)) = render_typo_slot(&h1, slots.h1_rect, caps, &mut app.cache) {
        desired.push(g);
    }
    if let Ok(Some(g)) = render_typo_slot(&h2, slots.h2_rect, caps, &mut app.cache) {
        desired.push(g);
    }
    if let Ok(Some(g)) = render_typo_slot(&quote, slots.quote_rect, caps, &mut app.cache) {
        desired.push(g);
    }
    app.last_render_us = t0.elapsed().as_micros();

    (desired, h1_key, h2_key, q_key)
}

#[allow(clippy::too_many_arguments)]
fn draw_ui(
    frame: &mut Frame<'_>,
    app: &DemoApp,
    styles: &SemanticStyles,
    theme_name: &str,
    slots: &ComputedSlots,
    desired: &[ActivePixelGraphic],
    halfblock_keys: (&Option<String>, &Option<String>, &Option<String>),
    skip_existing_pixels: bool,
) {
    let area = frame.area();
    let tokens = styles.tokens();
    let fs = FrameStyles::from_semantic(styles);
    let caps = app.effective_caps();
    let mode_badge = if app.desktop_fonts_on {
        format!("FONTS ON · {}", caps.protocol.label())
    } else {
        "FONTS OFF · Native".to_string()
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
            key: "p".into(),
            label: "Proto".into(),
            button: 4u8,
            active: false,
        },
        FrameHint {
            key: "m".into(),
            label: "Modal".into(),
            button: 5u8,
            active: app.show_modal,
        },
        FrameHint {
            key: "q".into(),
            label: "Quit".into(),
            button: 6u8,
            active: false,
        },
    ];
    let badge_style = if app.desktop_fonts_on {
        styles.brand_pill_style(true)
    } else {
        fs.keycap
    };
    let header = FrameHeader {
        title_prefix: "Typography Demo",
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
            "DOCUMENTS",
            Style::default()
                .fg(tokens.fg_muted)
                .bg(styles.sidebar_surface_bg())
                .add_modifier(Modifier::BOLD),
        )),
        sb_header,
    );

    for (idx, doc) in DOCS.iter().enumerate() {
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
            Paragraph::new(format!("{} {}", idx + 1, doc.nav_label)).style(st),
            text_rect,
        );
    }

    let muted_style = Style::default().fg(tokens.fg_muted);

    // Sidebar diagnostics footer
    let diag_y = slots.sidebar.bottom().saturating_sub(6);
    if diag_y > slots.sidebar.y + 7 {
        let resolved_font = resolve_installed_font_name(app.active_font())
            .unwrap_or_else(|| "system fallback".to_string());
        let diag_lines = vec![
            Line::from(Span::styled("ACTIVE ENGINE", muted_style)),
            Line::from(Span::styled(
                format!("Proto: {}", caps.protocol.label()),
                Style::default().fg(tokens.fg_primary),
            )),
            Line::from(Span::styled(
                format!("Cell:  {}x{}px", caps.cell_px.0, caps.cell_px.1),
                muted_style,
            )),
            Line::from(Span::styled(
                format!("Role:  {}", app.active_font().label()),
                Style::default().fg(tokens.accent),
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
                6,
            ),
        );
    }

    // Main header band tonal surface (so Sixel pre-compositing blends seamlessly!)
    let bar_style = Style::default().bg(styles.bar_surface_bg());
    let card_style = Style::default().bg(styles.elevated_surface_bg());
    fill_surface(frame.buffer_mut(), slots.header_band, bar_style);
    let doc = &DOCS[app.doc_idx];
    let eyebrow_rect = Rect::new(slots.h1_rect.x, slots.header_band.y, slots.h1_rect.width, 1);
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

    // Paint H2 & Quote tonal surface cards
    let h2_band = Rect::new(
        slots.main.x + 1,
        slots.h2_rect.y,
        slots.main.width.saturating_sub(2),
        slots.h2_rect.height,
    );
    let q_band = Rect::new(
        slots.main.x + 1,
        slots.quote_rect.y,
        slots.main.width.saturating_sub(2),
        slots.quote_rect.height,
    );
    fill_surface(frame.buffer_mut(), h2_band, card_style);
    fill_surface(frame.buffer_mut(), q_band, card_style);

    // Render native fallback or halfblock preview into each slot (always written behind pixels
    // so drag-copy and native fallback work cleanly).
    let draw_slot_fallback = |frame: &mut Frame<'_>,
                              rect: Rect,
                              text: &str,
                              bg: ratatui::style::Color,
                              fg_style: Style,
                              hb_key: &Option<String>| {
        if app.desktop_fonts_on
            && caps.protocol == TerminalImageProtocol::Halfblock
            && PROTO_CHOICES[app.proto_idx].0 == Some(TerminalImageProtocol::Halfblock)
        {
            if let Some(lines) = hb_key
                .as_deref()
                .and_then(|k| app.cache.get(k))
                .map(|r| &r.lines)
            {
                if !lines.is_empty() {
                    frame.render_widget(Paragraph::new(lines.clone()), rect);
                    return;
                }
            }
        }
        frame.render_widget(Paragraph::new(text).style(fg_style.bg(bg)), rect);
    };

    draw_slot_fallback(
        frame,
        slots.h1_rect,
        doc.title,
        styles.bar_surface_bg(),
        Style::default()
            .fg(tokens.fg_primary)
            .add_modifier(Modifier::BOLD),
        halfblock_keys.0,
    );
    draw_slot_fallback(
        frame,
        slots.h2_rect,
        doc.h2,
        styles.elevated_surface_bg(),
        Style::default()
            .fg(tokens.accent)
            .add_modifier(Modifier::BOLD),
        halfblock_keys.1,
    );
    draw_slot_fallback(
        frame,
        slots.quote_rect,
        doc.quote,
        styles.elevated_surface_bg(),
        Style::default()
            .fg(tokens.fg_primary)
            .add_modifier(Modifier::ITALIC),
        halfblock_keys.2,
    );

    // Metadata line
    let resolved_font =
        resolve_installed_font_name(app.active_font()).unwrap_or_else(|| "sans-serif".to_string());
    let meta = format!(
        "Font: {} ({})  ·  Scale: {}-row  ·  Protocol: {} ({})  ·  Tile time: {}us",
        app.active_font().label(),
        resolved_font,
        app.hero_rows,
        PROTO_CHOICES[app.proto_idx].1,
        caps.protocol.label(),
        app.last_render_us
    );
    frame.render_widget(Paragraph::new(meta).style(muted_style), slots.meta_rect);

    // Native monospace body lines
    let body_lines: Vec<Line<'static>> = doc
        .body
        .iter()
        .skip(app.scroll as usize)
        .map(|&line| {
            if line.trim_start().starts_with("[x]") {
                Line::from(Span::styled(line, Style::default().fg(tokens.success)))
            } else if line.trim_start().starts_with("[ ]") {
                Line::from(Span::styled(line, Style::default().fg(tokens.fg_muted)))
            } else {
                Line::from(Span::styled(line, Style::default().fg(tokens.fg_primary)))
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(body_lines), slots.body_rect);

    // Bottom status bar
    if slots.status_row.height > 0 {
        fill_surface(frame.buffer_mut(), slots.status_row, fs.bar);
        let status_text = format!(
            "  {} · [Space] Fonts {} · [f] {} · [s] {}-row · [t] {} · [p] {} · [m] Modal · [1-3] Docs",
            doc.nav_label,
            if app.desktop_fonts_on { "ON" } else { "OFF" },
            app.active_font().label(),
            app.hero_rows,
            theme_name,
            PROTO_CHOICES[app.proto_idx].1,
        );
        frame.render_widget(Paragraph::new(status_text).style(fs.bar), slots.status_row);
    }

    // If existing pixels are unchanged on this frame, skip diffing their cells so Sixel/Kitty
    // graphics stay rock-solid with zero flicker.
    if skip_existing_pixels {
        for g in desired {
            mask_rect_skip(frame.buffer_mut(), g.rect);
        }
    }

    // Optional floating modal to verify clean pixel z-order hide/restore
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
            Line::from("Desktop font pixel tiles underneath were automatically"),
            Line::from("erased by PixelLayerTracker before drawing this card."),
            Line::from(""),
            Line::from("Close this modal (m / Esc) and all font tiles will"),
            Line::from("re-appear instantaneously from the O(1) cache."),
            Line::from(""),
            Line::from(Span::styled(
                "Tip: try [Space] (ON/OFF), [f] (Font), [t] (Theme), [p] (Proto)",
                Style::default().fg(tokens.accent),
            )),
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
    let _guard = TerminalGuard::enter_with_options(TerminalOptions::default())?;
    let detected_caps = probe_terminal_graphics_caps(ImageProtocolPreference::Auto);
    let mut terminal = open_resilient_terminal(io::stdout())?;
    let mut app = DemoApp::new(detected_caps);

    loop {
        let term_size = terminal.size()?;
        let area = Rect::new(0, 0, term_size.width, term_size.height);
        // Reserve 1 top bar row matching draw_surface_frame (borderless top bar)
        let inner = Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        );
        let slots = compute_layout(inner, app.hero_rows);
        let (theme_name, tokens) = theme_by_idx(app.theme_idx);
        let styles = SemanticStyles::from_tokens(&tokens);

        let (desired, h1_key, h2_key, q_key) = prepare_slots(&mut app, &slots, &styles);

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
                        (&h1_key, &h2_key, &q_key),
                        skip_existing,
                    );
                })?;
                Ok(())
            },
            |_idx, g| {
                resolve_cached_pixel_payload(cache_ref, &g.cache_key, g.rect.width, g.rect.height)
            },
        );
        app.tracker = tracker;
        outcome?;

        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                match key.code {
                    KeyCode::Char('q') => break,
                    KeyCode::Esc => {
                        if app.show_modal {
                            app.show_modal = false;
                        } else {
                            break;
                        }
                    }
                    KeyCode::Char(' ') => app.desktop_fonts_on = !app.desktop_fonts_on,
                    KeyCode::Char('f') => app.font_idx = (app.font_idx + 1) % FONT_ROLES.len(),
                    KeyCode::Char('s') => app.hero_rows = if app.hero_rows == 2 { 3 } else { 2 },
                    KeyCode::Char('t') => app.theme_idx = (app.theme_idx + 1) % 5,
                    KeyCode::Char('p') => app.proto_idx = (app.proto_idx + 1) % PROTO_CHOICES.len(),
                    KeyCode::Char('m') | KeyCode::Char('?') => app.show_modal = !app.show_modal,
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
                    KeyCode::Up => {
                        app.doc_idx = app.doc_idx.saturating_sub(1);
                        app.scroll = 0;
                    }
                    KeyCode::Down => {
                        app.doc_idx = (app.doc_idx + 1).min(DOCS.len() - 1);
                        app.scroll = 0;
                    }
                    KeyCode::Char('j') => app.scroll = app.scroll.saturating_add(1).min(8),
                    KeyCode::Char('k') => app.scroll = app.scroll.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }

    let _ = flush_kitty_cleanup_if_used(&mut io::stdout(), app.tracker.was_kitty_used());
    Ok(())
}
