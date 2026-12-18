#[cfg(feature = "html-graphics")]
use bitefoundry_media::TerminalGraphicsCaps;
use bitefoundry_media::{ActivePixelGraphic, TerminalImageProtocol};
use bitefoundry_theme::{ansi16, editorial_light, midnight_dark, no_color, SemanticStyles};
#[cfg(feature = "html-graphics")]
use bitefoundry_tui_preview::render_html_preview_modal;
use bitefoundry_tui_preview::{
    draw_html_preview_modal, html_theme_from_semantic, mask_pixel_cells, HtmlPreviewLayout,
    HtmlPreviewMode, HtmlPreviewOutcome, HtmlPreviewState, HtmlRenderContext, HtmlTheme,
    HtmlThemeExt, PixelLayerPlacement,
};
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn buffer_text(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in buf.area.top()..buf.area.bottom() {
        for x in buf.area.left()..buf.area.right() {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn draw_html(
    state: &mut HtmlPreviewState,
    area: Rect,
    ctx: &HtmlRenderContext<'_>,
) -> (
    Terminal<TestBackend>,
    HtmlPreviewLayout,
    Vec<PixelLayerPlacement>,
) {
    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut pixels = Vec::new();
    let mut layout = HtmlPreviewLayout::default();
    terminal
        .draw(|frame| {
            layout = draw_html_preview_modal(frame, area, state, ctx, &mut pixels);
        })
        .unwrap();
    (terminal, layout, pixels)
}

#[test]
fn footer_shortcuts_can_be_hidden_independently() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let new_state = || HtmlPreviewState::new(None, String::new());
    for (mut state, shortcuts) in [
        (new_state(), " · o: Browser · y: Copy"),
        (new_state().with_browser_hint(false), " · y: Copy"),
        (new_state().with_copy_hint(false), " · o: Browser"),
        (
            new_state().with_browser_hint(false).with_copy_hint(false),
            "",
        ),
    ] {
        let (term, _, _) = draw_html(&mut state, Rect::new(0, 0, 140, 24), &ctx);
        let expected = format!(
            " Tab/⇧Tab: Focus · Enter/Click: Activate · m: Raw/Rich{shortcuts} · Esc/q: Close "
        );
        assert!(
            buffer_text(term.backend().buffer()).contains(&expected),
            "{expected}"
        );
    }
}

#[test]
fn html_theme_maps_semantic_dark_light_ansi16_and_no_color() {
    let dark = SemanticStyles::new(midnight_dark());
    let dark_html = HtmlTheme::from_semantic(&dark);
    assert_eq!(dark_html, html_theme_from_semantic(&dark));
    assert_eq!(dark_html.text, dark.fg_primary);
    assert_eq!(dark_html.accent, dark.accent);
    assert_eq!(dark_html.code_bg, dark.bg_code);
    assert_eq!(dark_html.focus_bg, dark.accent);

    let light = SemanticStyles::new(editorial_light());
    let light_html = HtmlTheme::from_semantic(&light);
    assert_eq!(light_html.text, light.fg_primary);
    assert_eq!(light_html.focus_bg, light.accent);

    let a16 = SemanticStyles::new(ansi16());
    let a16_html = HtmlTheme::from_semantic(&a16);
    assert_eq!(a16_html.focus_fg, Color::Black);

    let nc = SemanticStyles::new(no_color());
    assert_eq!(HtmlTheme::from_semantic(&nc), HtmlTheme::no_color());
}

#[test]
fn html_preview_renders_pills_toggles_mode_and_routes_header_clicks() {
    let semantic = SemanticStyles::new(midnight_dark());
    let html = "<html><head><title>Release Notes</title></head><body><h1>v1.0</h1><p>Hello world</p></body></html>";
    let mut state = HtmlPreviewState::new(None, html.to_string());
    assert_eq!(state.title(), "Release Notes");
    assert_eq!(state.mode(), HtmlPreviewMode::Rich);

    let area = Rect::new(0, 0, 100, 26);
    let ctx = HtmlRenderContext::new(&semantic);
    let (term, layout, _pixels) = draw_html(&mut state, area, &ctx);

    let text = buffer_text(term.backend().buffer());
    assert!(text.contains("Release Notes"));
    assert!(text.contains("[HTML]"));
    assert!(text.contains(" m Raw "));
    assert!(text.contains(" o Browser "));
    assert!(text.contains(" ✕ Esc "));
    assert!(text.contains("Hello world"));

    assert!(layout.mode_button.width > 0);
    assert!(layout.browser_button.width > 0);
    assert!(layout.close_button.width > 0);
    assert!(layout.viewport.width > 0 && layout.viewport.height > 0);

    // Click [m: Raw] pill -> switches to Raw mode.
    assert_eq!(
        state.handle_mouse_click(layout.mode_button.x, layout.mode_button.y, &layout),
        HtmlPreviewOutcome::ToggleMode
    );
    assert_eq!(state.mode(), HtmlPreviewMode::Raw);

    let (term_raw, layout_raw, _) = draw_html(&mut state, area, &ctx);
    let raw_text = buffer_text(term_raw.backend().buffer());
    assert!(raw_text.contains("[RAW]"));
    assert!(raw_text.contains(" m Rich "));
    assert!(raw_text.contains("<h1>"));

    // Click [o: Browser] pill -> OpenInBrowser.
    assert_eq!(
        state.handle_mouse_click(
            layout_raw.browser_button.x,
            layout_raw.browser_button.y,
            &layout_raw
        ),
        HtmlPreviewOutcome::OpenInBrowser
    );

    // Click [✕ Esc] pill -> Close.
    assert_eq!(
        state.handle_mouse_click(
            layout_raw.close_button.x,
            layout_raw.close_button.y,
            &layout_raw
        ),
        HtmlPreviewOutcome::Close
    );
}

#[test]
fn html_preview_scroll_keys_wheel_and_scrollbar_drag() {
    let semantic = SemanticStyles::new(midnight_dark());
    let mut body = String::from("<html><body>");
    for i in 0..80 {
        body.push_str(&format!("<p>Paragraph line number {i}</p>"));
    }
    body.push_str("</body></html>");

    let mut state = HtmlPreviewState::new(Some("Long Doc".to_string()), body);
    let area = Rect::new(0, 0, 90, 20);
    let ctx = HtmlRenderContext::new(&semantic);

    let (_term, layout, _) = draw_html(&mut state, area, &ctx);
    assert!(layout.total_lines > usize::from(layout.viewport.height));
    assert!(layout.max_scroll_y > 0);
    assert!(layout.scrollbar.width == 1 && layout.scrollbar.height > 0);
    assert!(layout.scrollbar_geom.is_some());

    // Keyboard & wheel scroll.
    assert_eq!(
        state.handle_key(key(KeyCode::Char('j'))),
        HtmlPreviewOutcome::ScrollChanged
    );
    assert_eq!(state.scroll_y(), 2);
    assert_eq!(state.handle_scroll(5), HtmlPreviewOutcome::ScrollChanged);
    assert_eq!(state.scroll_y(), 7);
    assert_eq!(
        state.handle_key(key(KeyCode::Char('k'))),
        HtmlPreviewOutcome::ScrollChanged
    );
    assert_eq!(state.scroll_y(), 5);
    assert_eq!(
        state.handle_key(key(KeyCode::Char('g'))),
        HtmlPreviewOutcome::ScrollChanged
    );
    assert_eq!(state.scroll_y(), 0);
    assert_eq!(
        state.handle_key(key(KeyCode::Char('G'))),
        HtmlPreviewOutcome::ScrollChanged
    );

    let (_term2, layout2, _) = draw_html(&mut state, area, &ctx);
    assert_eq!(state.scroll_y(), layout2.max_scroll_y);

    // Click top of scrollbar track -> pages up; drag thumb -> scrolls smoothly.
    state.set_scroll_y(0);
    let (_term3, layout3, _) = draw_html(&mut state, area, &ctx);
    let geom = layout3.scrollbar_geom.unwrap();
    // Click on thumb top to begin drag.
    assert_eq!(
        state.handle_mouse_click(layout3.scrollbar.x, geom.thumb_top, &layout3),
        HtmlPreviewOutcome::Continue
    );
    let drag_target_row = layout3.scrollbar.bottom().saturating_sub(1);
    assert_eq!(
        state.handle_scrollbar_drag(drag_target_row),
        HtmlPreviewOutcome::ScrollChanged
    );
    assert!(state.scroll_y() > 0);
    state.handle_scrollbar_release();
}

#[test]
fn html_preview_links_inputs_ime_and_markdown_mode() {
    let semantic = SemanticStyles::new(midnight_dark());
    let html = r#"<html><body>
        <p><a href="https://bitefoundry.dev">Visit BiteFoundry</a></p>
        <input type="text" value="hi" />
    </body></html>"#;
    let mut state = HtmlPreviewState::new(Some("Controls".to_string()), html.to_string());
    let area = Rect::new(0, 0, 90, 22);
    let ctx = HtmlRenderContext::new(&semantic);
    let (_term, layout, _) = draw_html(&mut state, area, &ctx);

    // Tab focuses first control (link); Enter activates -> OpenUrl.
    assert_eq!(
        state.handle_key(key(KeyCode::Tab)),
        HtmlPreviewOutcome::RequestReRender
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Enter)),
        HtmlPreviewOutcome::OpenUrl("https://bitefoundry.dev".to_string())
    );

    // Tab to text input, activate editing, type & paste, backspace, finish.
    assert_eq!(
        state.handle_key(key(KeyCode::Tab)),
        HtmlPreviewOutcome::RequestReRender
    );
    let _ = state.handle_key(key(KeyCode::Enter));
    assert!(state.is_editing_input());
    assert_eq!(
        state.handle_key(key(KeyCode::Char('!'))),
        HtmlPreviewOutcome::RequestReRender
    );
    assert_eq!(
        state.handle_paste("ok\n"),
        HtmlPreviewOutcome::RequestReRender
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Backspace)),
        HtmlPreviewOutcome::RequestReRender
    );
    let _ = state.handle_key(key(KeyCode::Esc));
    assert!(!state.is_editing_input());

    // CopyRaw ('y'), IME normalization ('ㅡ' -> 'm', 'ㅂ' -> 'q'), KeyEventKind::Release ignored.
    assert_eq!(
        state.handle_key(key(KeyCode::Char('y'))),
        HtmlPreviewOutcome::CopyRaw
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Char('ㅡ'))),
        HtmlPreviewOutcome::ToggleMode
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Char('ㅂ'))),
        HtmlPreviewOutcome::Close
    );
    let mut release = key(KeyCode::Char('q'));
    release.kind = KeyEventKind::Release;
    assert_eq!(state.handle_key(release), HtmlPreviewOutcome::Continue);

    // Click link directly in viewport coordinates after switching back to Rich.
    state.set_mode(HtmlPreviewMode::Rich);
    let (_term2, layout2, _) = draw_html(&mut state, area, &ctx);
    let theme = HtmlTheme::from_semantic(&semantic);
    let ctrl = state
        .session
        .render(layout2.viewport.width, &theme, false)
        .controls[0]
        .clone();
    let click_col = layout2.viewport.x + ctrl.col_start + 1;
    let click_row = layout2.viewport.y + u16::try_from(ctrl.line).unwrap();
    assert_eq!(
        state.handle_mouse_click(click_col, click_row, &layout2),
        HtmlPreviewOutcome::OpenUrl("https://bitefoundry.dev".to_string())
    );
    assert!(!layout.is_empty());

    // Markdown preview badge & serve_html.
    let mut md = HtmlPreviewState::new_markdown(None, "# Hello MD\n\nBody text".to_string());
    assert_eq!(md.title(), "Markdown Preview");
    assert!(md.serve_html().contains("Hello MD"));
    let (md_term, _, _) = draw_html(&mut md, area, &ctx);
    assert!(buffer_text(md_term.backend().buffer()).contains("[MD]"));
}

#[test]
fn mask_pixel_cells_sets_skip_diff_option_inside_rect_only() {
    let area = Rect::new(0, 0, 20, 10);
    let mut buf = Buffer::empty(area);
    let target = Rect::new(4, 2, 6, 3);
    mask_pixel_cells(&mut buf, target);

    for y in 0..area.height {
        for x in 0..area.width {
            let expected = if (4..10).contains(&x) && (2..5).contains(&y) {
                CellDiffOption::Skip
            } else {
                CellDiffOption::default()
            };
            assert_eq!(buf[(x, y)].diff_option, expected, "cell ({x}, {y})");
        }
    }

    let placement =
        PixelLayerPlacement::new("k1", target, TerminalImageProtocol::Sixel, Some("p".into()));
    let active: ActivePixelGraphic = (&placement).into();
    assert!(placement.matches_active(&[active]));
}

#[cfg(feature = "html-graphics")]
#[test]
fn inline_svg_emits_pixel_placement_and_masks_active_cells_with_skip() {
    let semantic = SemanticStyles::new(midnight_dark());
    let html = r#"<html><body>
        <p>Before graphic</p>
        <svg xmlns="http://www.w3.org/2000/svg" width="120" height="80">
            <rect width="120" height="80" fill="red"/>
        </svg>
        <p>After graphic</p>
    </body></html>"#;

    let mut state = HtmlPreviewState::new(Some("SVG Demo".to_string()), html.to_string());
    let area = Rect::new(0, 0, 90, 26);
    let caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };

    // Frame 1: no active pixels -> placement emitted, cells NOT skipped yet.
    let ctx1 = HtmlRenderContext::new(&semantic).with_graphics_caps(caps);
    let mut buf1 = Buffer::empty(area);
    let mut pending1 = Vec::new();
    let _layout1 = render_html_preview_modal(&mut buf1, area, &mut state, &ctx1, &mut pending1);
    assert_eq!(pending1.len(), 1, "expected 1 inline Kitty pixel placement");
    assert_eq!(pending1[0].protocol, TerminalImageProtocol::Kitty);
    assert!(pending1[0].payload.is_some());
    assert_eq!(state.cached_graphic_count(), 1);
    let g_rect = pending1[0].rect;
    assert_eq!(
        buf1[(g_rect.x, g_rect.y)].diff_option,
        CellDiffOption::default()
    );

    // Frame 2: placement now active -> cells inside g_rect MUST have CellDiffOption::Skip
    // both in direct Buffer rendering and inside Frame::draw before Terminal diff flush.
    let active = vec![pending1[0].to_pixel_placement()];
    let ctx2 = HtmlRenderContext::new(&semantic)
        .with_graphics_caps(caps)
        .with_active_pixels(&active);
    let mut buf2 = Buffer::empty(area);
    let mut pending2 = Vec::new();
    let _layout2 = render_html_preview_modal(&mut buf2, area, &mut state, &ctx2, &mut pending2);
    assert_eq!(pending2.len(), 1);
    for y in g_rect.top()..g_rect.bottom() {
        for x in g_rect.left()..g_rect.right() {
            assert_eq!(
                buf2[(x, y)].diff_option,
                CellDiffOption::Skip,
                "expected Skip at ({x}, {y})"
            );
        }
    }

    // End-to-end TestBackend check: Frame draw succeeds and skips masked cells during diff.
    let mut term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut frame_pixels = Vec::new();
    term.draw(|frame| {
        let _ = draw_html_preview_modal(frame, area, &mut state, &ctx2, &mut frame_pixels);
        assert_eq!(
            frame.buffer_mut()[(g_rect.x, g_rect.y)].diff_option,
            CellDiffOption::Skip
        );
    })
    .unwrap();
    assert_eq!(frame_pixels.len(), 1);

    // Halfblock fallback emits 0 pixel placements and splices lines directly.
    let mut hb_buf = Buffer::empty(area);
    let mut hb_pixels = Vec::new();
    let hb_ctx = HtmlRenderContext::new(&semantic).with_graphics_caps(TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Halfblock,
        cell_px: (8, 16),
        cell_px_exact: true,
    });
    let _ = render_html_preview_modal(&mut hb_buf, area, &mut state, &hb_ctx, &mut hb_pixels);
    assert!(hb_pixels.is_empty());
}

#[cfg(feature = "html-graphics")]
#[test]
fn graphic_cache_drops_stale_width_and_protocol_entries_and_reuses_cropped_payload() {
    let semantic = SemanticStyles::new(midnight_dark());
    // Banded so every row-offset crop holds different pixels.
    let bands: String = (0..20)
        .map(|i| {
            format!(
                r##"<rect y="{}" width="120" height="20" fill="#{:02x}40c0"/>"##,
                i * 20,
                i * 12
            )
        })
        .collect();
    let html = format!(
        r#"<html><body><p>Before</p>
        <svg xmlns="http://www.w3.org/2000/svg" width="120" height="400">{bands}</svg>
        <p>After</p></body></html>"#
    );
    let mut state = HtmlPreviewState::new(Some("Resize".to_string()), html);
    let kitty = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let render = |state: &mut HtmlPreviewState, width: u16, caps: TerminalGraphicsCaps| {
        let area = Rect::new(0, 0, width, 14);
        let ctx = HtmlRenderContext::new(&semantic).with_graphics_caps(caps);
        let mut buf = Buffer::empty(area);
        let mut pending = Vec::new();
        let _ = render_html_preview_modal(&mut buf, area, state, &ctx, &mut pending);
        pending
    };

    // Every terminal width used to leave one more decoded copy of each graphic behind.
    for width in [90, 84, 78, 72] {
        assert_eq!(render(&mut state, width, kitty).len(), 1);
        assert_eq!(state.cached_graphic_count(), 1, "width {width}");
    }
    let sixel = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        ..kitty
    };
    assert_eq!(render(&mut state, 72, sixel).len(), 1);
    assert_eq!(state.cached_graphic_count(), 1, "protocol switch");

    // Scrolled so the graphic is cropped at the top: an unchanged redraw yields the same
    // payload, and a further scroll yields a different crop rather than the remembered one.
    let crop_y = |p: &PixelLayerPlacement| -> u16 {
        let (_, crop) = p.cache_key.rsplit_once(":c").unwrap();
        crop.split_once(',').unwrap().0.parse().unwrap()
    };
    state.set_scroll_y(4);
    let first = render(&mut state, 72, kitty);
    assert!(crop_y(&first[0]) > 0);
    assert!(first[0].payload.is_some());
    let again = render(&mut state, 72, kitty);
    assert_eq!(first[0], again[0]);
    assert!(std::sync::Arc::ptr_eq(
        first[0].payload.as_ref().unwrap(),
        again[0].payload.as_ref().unwrap()
    ));
    state.set_scroll_y(6);
    let scrolled = render(&mut state, 72, kitty);
    assert!(crop_y(&scrolled[0]) > crop_y(&first[0]));
    assert_ne!(first[0].payload, scrolled[0].payload);
}

#[cfg(feature = "html-graphics")]
#[test]
fn pixel_key_tracks_dom_version_at_identical_layout() {
    let semantic = SemanticStyles::new(midnight_dark());
    let html = r#"<html><body>
        <svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80" fill="red"/></svg>
        <input type="text" value="" />
    </body></html>"#;
    let mut state = HtmlPreviewState::new(None, html.to_string());
    let area = Rect::new(0, 0, 90, 26);
    let caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let ctx = HtmlRenderContext::new(&semantic).with_graphics_caps(caps);
    let render = |state: &mut HtmlPreviewState| {
        let mut buf = Buffer::empty(area);
        let mut pending = Vec::new();
        let _ = render_html_preview_modal(&mut buf, area, state, &ctx, &mut pending);
        pending.remove(0)
    };

    let before = render(&mut state);
    let v0 = state.session.dom_version();
    state.handle_key(key(KeyCode::Tab));
    state.handle_key(key(KeyCode::Enter));
    state.handle_key(key(KeyCode::Char('x')));
    state.handle_key(key(KeyCode::Esc));
    assert!(state.session.dom_version() > v0);

    let after = render(&mut state);
    assert_eq!(before.rect, after.rect);
    assert_ne!(before.cache_key, after.cache_key);
}

#[cfg(feature = "html-js")]
const JS_DECK: &str = r#"<html><body>
    <section id="s1">Slide One</section>
    <section id="s2" hidden>Slide Two</section>
    <button onclick="document.getElementById('log').textContent = 'clicked'">Act</button>
    <input type="text" value="" />
    <p id="log">idle</p>
    <script>
      document.addEventListener('keydown', function(e) {
        if (e.key === 'ArrowRight') {
          document.getElementById('s1').hidden = true;
          document.getElementById('s2').hidden = false;
        } else if (e.key === 'PageDown') {
          e.preventDefault();
        } else if (e.key === 'End') {
          e.preventDefault();
          alert('end of deck');
        } else if (e.key === 'Home') {
          e.preventDefault();
          window.open('https://example.com/first');
        }
      });
    </script>
</body></html>"#;

#[cfg(feature = "html-js")]
fn rich_text(state: &mut HtmlPreviewState) -> String {
    let rendered = state.session.render(80, &HtmlTheme::dark(), false);
    rendered
        .lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(feature = "html-js")]
#[test]
fn js_keydown_runs_before_default_navigation() {
    let deck = || HtmlPreviewState::new(None, JS_DECK.to_string());

    // Handled: the slide advances and the default does not run.
    let mut state = deck();
    assert_eq!(
        state.handle_key(key(KeyCode::Right)),
        HtmlPreviewOutcome::RequestReRender
    );
    let text = rich_text(&mut state);
    assert!(
        text.contains("Slide Two") && !text.contains("Slide One"),
        "{text}"
    );

    // Unhandled: Down still scrolls.
    let mut state = deck();
    assert_eq!(
        state.handle_key(key(KeyCode::Down)),
        HtmlPreviewOutcome::ScrollChanged
    );
    assert_eq!(state.scroll_y(), 2);

    // preventDefault alone: nothing to re-render and no scroll.
    let mut state = deck();
    state.set_scroll_y(5);
    assert_eq!(
        state.handle_key(key(KeyCode::PageDown)),
        HtmlPreviewOutcome::Continue
    );
    assert_eq!(state.scroll_y(), 5);

    // preventDefault with alert()/open(): the effect surfaces and scroll stays put.
    assert_eq!(
        state.handle_key(key(KeyCode::End)),
        HtmlPreviewOutcome::Toast("end of deck".to_string())
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Home)),
        HtmlPreviewOutcome::Toast("Script requested https://example.com/first".to_string())
    );
    assert_eq!(
        state.take_pending_script_url().as_deref(),
        Some("https://example.com/first")
    );
    assert_eq!(state.pending_script_url(), None);
    assert_eq!(state.scroll_y(), 5);

    // Unhandled Space on a focused control activates it.
    let mut state = deck();
    state.handle_key(key(KeyCode::Tab));
    assert_eq!(
        state.handle_key(key(KeyCode::Char(' '))),
        HtmlPreviewOutcome::RequestReRender
    );
    assert!(rich_text(&mut state).contains("clicked"));

    // While editing an <input>, keys go to the input, not to page scripts.
    let mut state = deck();
    state.handle_key(key(KeyCode::Tab));
    state.handle_key(key(KeyCode::Tab));
    state.handle_key(key(KeyCode::Enter));
    assert!(state.is_editing_input());
    assert_eq!(
        state.handle_key(key(KeyCode::Right)),
        HtmlPreviewOutcome::Continue
    );
    assert_eq!(
        state.handle_key(key(KeyCode::Char(' '))),
        HtmlPreviewOutcome::RequestReRender
    );
    state.handle_key(key(KeyCode::Esc));
    let text = rich_text(&mut state);
    assert!(
        text.contains("Slide One") && !text.contains("Slide Two"),
        "{text}"
    );
}

#[test]
fn safe_submit_summary_and_compact_controls() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let area = Rect::new(0, 0, 110, 24);
    let mut s=HtmlPreviewState::new(None,r#"<form action="/private"><input name="name" value="visible"><input name="key" type="password" value="passphrase"><input name="token" type="hidden" value="session123"><button>Send</button></form>"#.into()).with_browser_hint(false).with_compact_close_pill(true).with_footer_hint(false);
    let (_, layout, _) = draw_html(&mut s, area, &ctx);
    assert_eq!(layout.browser_button, Rect::default());
    assert_eq!(layout.close_button.width, 1);
    s.session.focused_control = Some(2);
    let outcome = s.handle_key(key(KeyCode::Enter));
    assert_eq!(
        outcome,
        HtmlPreviewOutcome::Toast("Form submitted (1 field)".into())
    );
    assert_eq!(
        s.session.last_status.as_deref(),
        Some("Form submitted (1 field)")
    );
    let (term, _, _) = draw_html(&mut s, area, &ctx);
    let text = buffer_text(term.backend().buffer());
    for banned in [
        "passphrase",
        "session123",
        "private",
        "token",
        "key=",
        "Esc",
        "Browser",
        "Tab/",
    ] {
        assert!(!text.contains(banned), "{text}");
    }
}

#[cfg(feature = "html-js")]
#[test]
fn script_urls_are_deferred_for_click_and_form_but_direct_links_still_open() {
    for html in [
        r#"<button onclick="window.open('https://example.com/js')">Click</button>"#,
        r#"<form onsubmit="window.open('https://example.com/js')"><button>Submit</button></form>"#,
    ] {
        let mut s = HtmlPreviewState::new(None, html.into());
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            HtmlPreviewOutcome::Toast("Script requested https://example.com/js".into())
        );
        assert_eq!(s.pending_script_url(), Some("https://example.com/js"));
        s.clear_pending_script_url();
        assert_eq!(s.pending_script_url(), None);
    }
    let mut s=HtmlPreviewState::new(None,r#"<a href="https://example.com/direct" onclick="window.open('https://example.com/js')">Link</a>"#.into());
    s.handle_key(key(KeyCode::Tab));
    assert_eq!(
        s.handle_key(key(KeyCode::Enter)),
        HtmlPreviewOutcome::OpenUrl("https://example.com/direct".into())
    );
    assert_eq!(s.pending_script_url(), Some("https://example.com/js"));
}

#[test]
fn rich_and_raw_search_spans_jump_once_and_yield_to_next_tab() {
    use ratatui::style::Modifier;
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let area = Rect::new(0, 0, 70, 14);
    let mut s = HtmlPreviewState::new(
        None,
        format!(
            "<input><button>top</button><p>한<b>글</b> 한글</p>{}<p>한글</p>",
            "<p>filler</p>".repeat(50)
        ),
    );
    s.set_search_query("한글");
    let (term, _, _) = draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 3);
    assert_eq!(s.active_search_match(), Some(0));
    let cells = term
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|c| c.modifier.contains(Modifier::REVERSED))
        .collect::<Vec<_>>();
    assert!(cells.len() >= 4);
    assert_eq!(
        cells
            .iter()
            .filter(|c| c.modifier.contains(Modifier::UNDERLINED))
            .count(),
        2
    );
    s.handle_key(key(KeyCode::Tab));
    assert!(s.jump_to_prev_match());
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.active_search_match(), Some(2));
    assert!(s.scroll_y() > 50);
    s.set_scroll_y(3);
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.scroll_y(), 3);
    s.handle_key(key(KeyCode::Tab));
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.scroll_y(), 0);
    s.set_mode(HtmlPreviewMode::Raw);
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 2);
    s.set_mode(HtmlPreviewMode::Rich);
    s.set_search_query("");
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.active_search_match(), None);
    s.session.focused_control = Some(0);
    s.handle_key(key(KeyCode::Enter));
    for c in ['/', 'n'] {
        s.handle_key(key(KeyCode::Char(c)));
    }
    let (term, _, _) = draw_html(&mut s, area, &ctx);
    assert!(buffer_text(term.backend().buffer()).contains("/n"));
}

#[cfg(feature = "html-graphics")]
#[test]
fn remeasurement_and_theme_change_force_new_placement() {
    let semantic = SemanticStyles::new(midnight_dark());
    let area = Rect::new(0, 0, 90, 14);
    let mut s = HtmlPreviewState::new(
        None,
        r#"<svg width="120" height="400"><rect width="120" height="400" fill="var(--bar)"/></svg>"#
            .into(),
    );
    let caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: false,
    };
    let draw = |s: &mut HtmlPreviewState, theme: &SemanticStyles, caps| {
        draw_html(
            s,
            area,
            &HtmlRenderContext::new(theme).with_graphics_caps(caps),
        )
        .2
        .remove(0)
    };
    let a = draw(&mut s, &semantic, caps);
    let exact = TerminalGraphicsCaps {
        cell_px_exact: true,
        ..caps
    };
    let b = draw(&mut s, &semantic, exact);
    let c = draw(&mut s, &SemanticStyles::new(editorial_light()), exact);
    assert_ne!(a.cache_key, b.cache_key);
    assert_ne!(b.cache_key, c.cache_key);
    assert_ne!(b.payload, c.payload);
}

#[test]
fn ascii_image_marker_leaves_the_scrollbar_column_clear() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let mut s = HtmlPreviewState::new(None, "<p><img alt='thumbnail'>끝</p>".repeat(40));
    let (term, layout, _) = draw_html(&mut s, Rect::new(0, 0, 32, 12), &ctx);
    assert_eq!(layout.scrollbar.x, layout.viewport.right());
    let buf = term.backend().buffer();
    assert!(buffer_text(buf).contains("[img: thumbnail]"));
    for y in layout.scrollbar.top()..layout.scrollbar.bottom() {
        assert_ne!(buf[(layout.scrollbar.x, y)].symbol(), " ");
    }
}

#[test]
fn search_recomputes_for_markdown_width_and_reload() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let mut s = HtmlPreviewState::new_markdown(None, "abc **def**".into());
    s.set_search_query("abc def");
    let area = Rect::new(0, 0, 80, 16);
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 1);
    s.session = bitefoundry_html::HtmlViewSession::new(
        None,
        "<p>abc def abc def abc def abc def abc def</p>".into(),
    );
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 5);
    s.set_search_query("abc def abc def abc def abc def abc def");
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 1);
    draw_html(&mut s, Rect::new(0, 0, 26, 16), &ctx);
    assert_eq!(s.search_match_count(), 0);
}

#[cfg(feature = "html-js")]
#[test]
fn search_observes_dom_edits_and_mouse_script_requests() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = HtmlRenderContext::new(&semantic);
    let area = Rect::new(0, 0, 90, 20);
    let mut s=HtmlPreviewState::new(None,r#"<button onclick="document.getElementById('out').textContent='changed'; window.open('https://example.com/click')">Go</button><p id="out">start</p>"#.into());
    s.set_search_query("changed");
    let (_, layout, _) = draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 0);
    assert_eq!(
        s.handle_mouse_click(layout.viewport.x, layout.viewport.y, &layout),
        HtmlPreviewOutcome::Toast("Script requested https://example.com/click".into())
    );
    draw_html(&mut s, area, &ctx);
    assert_eq!(s.search_match_count(), 1);
}
