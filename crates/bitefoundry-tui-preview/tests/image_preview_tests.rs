use std::io::Cursor;

use bitefoundry_media::{
    decode_and_render_for_protocol, parse_pixel_key, ParsedPixelKey, TerminalGraphicsCaps,
    TerminalImageProtocol,
};
use bitefoundry_theme::{midnight_dark, SemanticStyles};
use bitefoundry_tui_preview::{
    clamp_zoom_pct, compute_image_viewport, crop_cache_key, draw_image_preview_modal,
    render_image_preview_modal, ImagePreviewLayout, ImagePreviewOutcome, ImagePreviewState,
    ImageRenderContext, PixelLayerPlacement, DEFAULT_ZOOM_PCT, MAX_ZOOM_PCT, MIN_ZOOM_PCT,
};
use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn make_test_png(w: u32, h: u32) -> Vec<u8> {
    let img: RgbaImage = ImageBuffer::from_fn(w, h, |x, y| {
        Rgba([
            ((x * 255) / w.max(1)) as u8,
            ((y * 255) / h.max(1)) as u8,
            180,
            255,
        ])
    });
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .unwrap();
    buf.into_inner()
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

fn draw_img(
    state: &mut ImagePreviewState,
    area: Rect,
    ctx: &ImageRenderContext<'_>,
) -> (
    Terminal<TestBackend>,
    ImagePreviewLayout,
    Vec<PixelLayerPlacement>,
) {
    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut pixels = Vec::new();
    let mut layout = ImagePreviewLayout::default();
    terminal
        .draw(|frame| {
            layout = draw_image_preview_modal(frame, area, state, ctx, &mut pixels);
        })
        .unwrap();
    (terminal, layout, pixels)
}

#[test]
fn footer_shortcuts_can_be_hidden_independently() {
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = ImageRenderContext::new(&semantic, "note", None);
    let new_state = || ImagePreviewState::new("note", 0, 1);
    for (mut state, shortcuts) in [
        (new_state(), " · o: Open · d: Save"),
        (new_state().with_open_hint(false), " · d: Save"),
        (new_state().with_save_hint(false), " · o: Open"),
        (new_state().with_open_hint(false).with_save_hint(false), ""),
    ] {
        let (term, _, _) = draw_img(&mut state, Rect::new(0, 0, 140, 24), &ctx);
        let expected = format!("  ↑↓/Wheel: Scroll{shortcuts} · Esc/q/v: Close ");
        assert!(
            buffer_text(term.backend().buffer()).contains(&expected),
            "{expected}"
        );
    }
}

#[test]
fn zoom_clamping_fit_mode_and_crop_key_generation() {
    assert_eq!(clamp_zoom_pct(0), MIN_ZOOM_PCT);
    assert_eq!(clamp_zoom_pct(24), MIN_ZOOM_PCT);
    assert_eq!(clamp_zoom_pct(100), DEFAULT_ZOOM_PCT);
    assert_eq!(clamp_zoom_pct(500), MAX_ZOOM_PCT);

    let mut state = ImagePreviewState::new("chart.png", 0, 2);
    assert_eq!(state.zoom_pct, 100);
    assert!(state.fit_mode);

    // Zoom in clamps at 300%.
    for _ in 0..20 {
        state.zoom_in();
    }
    assert_eq!(state.zoom_pct, 300);
    assert!(!state.fit_mode);

    // Zoom out clamps at 25% and resets pan.
    state.pan_x = 12;
    state.pan_y = 8;
    for _ in 0..20 {
        state.zoom_out();
    }
    assert_eq!(state.zoom_pct, 25);
    assert_eq!((state.pan_x, state.pan_y), (0, 0));

    // Reset fit returns to 100% + fit_mode = true.
    state.pan_y = 6;
    state.reset_fit();
    assert_eq!(state.zoom_pct, 100);
    assert!(state.fit_mode);
    assert_eq!((state.pan_x, state.pan_y), (0, 0));

    // Crop key omits suffix when full image fits at (0, 0), adds #crop: when overflowing or panned.
    assert_eq!(crop_cache_key("img:1", 0, 0, 80, 24, 60, 20), "img:1");
    let cropped = crop_cache_key("img:1", 4, 10, 80, 24, 120, 60);
    assert_eq!(cropped, "img:1#crop:4,10,80,24");
    assert_eq!(
        parse_pixel_key(&cropped),
        ParsedPixelKey {
            base_key: "img:1",
            crop: Some((4, 10, 80, 24)),
        }
    );
}

#[test]
fn gallery_wrapping_clamping_pan_bounds_and_keyboard_shortcuts() {
    // Wrapping gallery (default).
    let mut wrap = ImagePreviewState::new("a.png", 0, 3);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Left)),
        ImagePreviewOutcome::PrevImage
    );
    assert_eq!(wrap.index, 2);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Right)),
        ImagePreviewOutcome::NextImage
    );
    assert_eq!(wrap.index, 0);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char(']'))),
        ImagePreviewOutcome::NextImage
    );
    assert_eq!(wrap.index, 1);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('['))),
        ImagePreviewOutcome::PrevImage
    );
    assert_eq!(wrap.index, 0);

    // Non-wrapping (clamping) gallery.
    let mut clamped = ImagePreviewState::new("a.png", 0, 3).with_wrap_gallery(false);
    assert_eq!(
        clamped.handle_key(key(KeyCode::Left)),
        ImagePreviewOutcome::Continue
    );
    assert_eq!(clamped.index, 0);
    assert_eq!(
        clamped.handle_key(key(KeyCode::Right)),
        ImagePreviewOutcome::NextImage
    );
    assert_eq!(
        clamped.handle_key(key(KeyCode::Right)),
        ImagePreviewOutcome::NextImage
    );
    assert_eq!(clamped.index, 2);
    assert_eq!(
        clamped.handle_key(key(KeyCode::Right)),
        ImagePreviewOutcome::Continue
    );
    assert_eq!(clamped.index, 2);

    // Zoom, protocol, external, save, close & Korean IME.
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('+'))),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(wrap.zoom_pct, 125);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('='))),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(wrap.zoom_pct, 150);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('-'))),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(wrap.zoom_pct, 125);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('0'))),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(wrap.zoom_pct, 100);

    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('p'))),
        ImagePreviewOutcome::ProtocolChanged
    );
    assert_eq!(wrap.protocol, TerminalImageProtocol::Kitty);
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('o'))),
        ImagePreviewOutcome::OpenExternal
    );
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('d'))),
        ImagePreviewOutcome::SaveAs
    );
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('s'))),
        ImagePreviewOutcome::SaveAs
    );
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('v'))),
        ImagePreviewOutcome::Close
    );
    assert_eq!(
        wrap.handle_key(key(KeyCode::Char('ㅂ'))),
        ImagePreviewOutcome::Close
    );

    let mut release = key(KeyCode::Esc);
    release.kind = KeyEventKind::Release;
    assert_eq!(wrap.handle_key(release), ImagePreviewOutcome::Continue);

    // Viewport pan clamping & Sixel non-exact safety row.
    let vp = compute_image_viewport(Rect::new(2, 2, 40, 20), 60, 50, 999, 999, true);
    assert!(vp.show_v_scrollbar);
    assert!(vp.show_h_scrollbar);
    assert_eq!(vp.avail_w, 39);
    assert_eq!(vp.avail_h, 18); // 20 - 1 sixel safety - 1 horizontal scrollbar
    assert_eq!(vp.pan_x, vp.max_pan_x);
    assert_eq!(vp.pan_y, vp.max_pan_y);
}

#[test]
fn toolbar_layout_protocol_badges_and_mouse_click_routing() {
    let semantic = SemanticStyles::new(midnight_dark());
    let area = Rect::new(0, 0, 100, 28);
    let mut state = ImagePreviewState::new("photo.png", 1, 4);

    // Verify all 4 protocol badges in title row.
    for (proto, badge) in [
        (TerminalImageProtocol::Sixel, "[Sixel]"),
        (TerminalImageProtocol::Kitty, "[Kitty]"),
        (TerminalImageProtocol::ITerm2, "[iTerm2]"),
        (TerminalImageProtocol::Halfblock, "[Halfblock]"),
    ] {
        let ctx = ImageRenderContext::new(&semantic, "img:base", None).with_graphics_caps(
            TerminalGraphicsCaps {
                protocol: proto,
                cell_px: (8, 16),
                cell_px_exact: true,
            },
        );
        let (term, layout, _) = draw_img(&mut state, area, &ctx);
        let text = buffer_text(term.backend().buffer());
        assert!(text.contains(badge), "missing {badge} in:\n{text}");
        assert!(text.contains("Loading image…"));
        assert!(layout.prev_button.width > 0);
        assert!(layout.next_button.width > 0);
        assert!(layout.zoom_out_button.width > 0);
        assert!(layout.zoom_in_button.width > 0);
        assert!(layout.fit_button.width > 0);
        assert!(layout.protocol_button.width > 0);
        assert!(layout.close_button.width > 0);
    }

    // Error state rendering.
    state.set_error(Some("corrupt png".to_string()));
    let ctx = ImageRenderContext::new(&semantic, "img:base", None);
    let (err_term, layout, _) = draw_img(&mut state, area, &ctx);
    assert!(buffer_text(err_term.backend().buffer()).contains("corrupt png"));

    // Click every toolbar pill and verify outcome + state transition.
    assert_eq!(
        state.handle_mouse_click(layout.prev_button.x, layout.prev_button.y, &layout),
        ImagePreviewOutcome::PrevImage
    );
    assert_eq!(state.index, 0);

    assert_eq!(
        state.handle_mouse_click(layout.next_button.x, layout.next_button.y, &layout),
        ImagePreviewOutcome::NextImage
    );
    assert_eq!(state.index, 1);

    assert_eq!(
        state.handle_mouse_click(layout.zoom_in_button.x, layout.zoom_in_button.y, &layout),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(state.zoom_pct, 125);

    assert_eq!(
        state.handle_mouse_click(layout.zoom_out_button.x, layout.zoom_out_button.y, &layout),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(state.zoom_pct, 100);

    state.zoom_in();
    assert_eq!(
        state.handle_mouse_click(layout.fit_button.x, layout.fit_button.y, &layout),
        ImagePreviewOutcome::ZoomChanged
    );
    assert_eq!(state.zoom_pct, 100);
    assert!(state.fit_mode);

    let prev_proto = state.protocol;
    assert_eq!(
        state.handle_mouse_click(layout.protocol_button.x, layout.protocol_button.y, &layout),
        ImagePreviewOutcome::ProtocolChanged
    );
    assert_ne!(state.protocol, prev_proto);

    assert_eq!(
        state.handle_mouse_click(layout.close_button.x, layout.close_button.y, &layout),
        ImagePreviewOutcome::Close
    );
}

#[test]
fn tall_png_renders_sixel_crop_keys_scrollbars_and_skip_masking() {
    let semantic = SemanticStyles::new(midnight_dark());
    let area = Rect::new(0, 0, 100, 28);
    let png = make_test_png(320, 1400);

    for proto in [
        TerminalImageProtocol::Halfblock,
        TerminalImageProtocol::Sixel,
    ] {
        let caps = TerminalGraphicsCaps {
            protocol: proto,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        let mut state = ImagePreviewState::new("tall.png", 0, 1).with_protocol(proto);
        let fit = state.fit_box(area);
        let rendered = decode_and_render_for_protocol(&png, fit, (20, 22, 28), caps).unwrap();
        let base_key = format!("doc:tall:{}", proto.as_str());

        let ctx1 =
            ImageRenderContext::new(&semantic, &base_key, Some(&rendered)).with_graphics_caps(caps);
        let mut buf1 = Buffer::empty(area);
        let mut pending1 = Vec::new();
        let layout1 = render_image_preview_modal(&mut buf1, area, &mut state, &ctx1, &mut pending1);

        assert!(
            layout1.max_pan_y > 0,
            "expected scrollable tall image for {proto:?}"
        );
        assert!(layout1.v_scrollbar.width == 1 && layout1.v_scrollbar.height > 0);
        assert!(layout1.v_scrollbar_geom.is_some());

        if proto == TerminalImageProtocol::Sixel {
            assert_eq!(pending1.len(), 1);
            assert!(
                pending1[0]
                    .cache_key
                    .starts_with(&format!("{base_key}#crop:0,0,")),
                "unexpected initial crop key: {}",
                pending1[0].cache_key
            );
            let r = pending1[0].rect;
            assert_eq!(buf1[(r.x, r.y)].diff_option, CellDiffOption::default());

            // Second draw with active placement -> CellDiffOption::Skip over image rect!
            let active = vec![pending1[0].to_pixel_placement()];
            let ctx2 = ImageRenderContext::new(&semantic, &base_key, Some(&rendered))
                .with_graphics_caps(caps)
                .with_active_pixels(&active);
            let mut buf2 = Buffer::empty(area);
            let mut pending2 = Vec::new();
            let _layout2 =
                render_image_preview_modal(&mut buf2, area, &mut state, &ctx2, &mut pending2);
            for y in r.top()..r.bottom() {
                for x in r.left()..r.right() {
                    assert_eq!(
                        buf2[(x, y)].diff_option,
                        CellDiffOption::Skip,
                        "expected Skip at ({x}, {y})"
                    );
                }
            }

            // Also confirm inside Terminal::draw frame buffer before flush.
            let mut term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
            let mut frame_pixels = Vec::new();
            term.draw(|frame| {
                let _ = draw_image_preview_modal(frame, area, &mut state, &ctx2, &mut frame_pixels);
                assert_eq!(
                    frame.buffer_mut()[(r.x, r.y)].diff_option,
                    CellDiffOption::Skip
                );
            })
            .unwrap();
            assert_eq!(frame_pixels.len(), 1);

            // Scroll to bottom -> crop key updates pan_y to max_pan_y!
            state.handle_key(key(KeyCode::Char('G')));
            let (_term3, layout3, pending3) = draw_img(&mut state, area, &ctx1);
            assert_eq!(state.pan_y, layout3.max_pan_y);
            assert!(
                pending3[0]
                    .cache_key
                    .starts_with(&format!("{base_key}#crop:0,{},", layout3.max_pan_y)),
                "unexpected scrolled crop key: {}",
                pending3[0].cache_key
            );
        } else {
            assert!(pending1.is_empty());
        }
    }
}

#[test]
fn compact_header_preserves_controls_and_disables_protocol_hit() {
    use bitefoundry_tui_preview::{render_image_preview_modal_with_options, ImageRenderOptions};
    let semantic = SemanticStyles::new(midnight_dark());
    let ctx = ImageRenderContext::new(&semantic, "image", None);
    let mut state = ImagePreviewState::new("pic", 0, 2);
    let area = Rect::new(0, 0, 140, 24);
    let mut buf = Buffer::empty(area);
    let mut opts = ImageRenderOptions {
        show_close_hint: false,
        ..Default::default()
    };
    let layout = render_image_preview_modal_with_options(
        &mut buf,
        area,
        &mut state,
        &ctx,
        &mut vec![],
        opts,
    );
    let text = buffer_text(&buf);
    assert!(text.contains('✕') && !text.contains("Esc"));
    assert_eq!(layout.close_button.width, 1);
    for rect in [
        layout.prev_button,
        layout.next_button,
        layout.zoom_in_button,
        layout.zoom_out_button,
        layout.fit_button,
        layout.protocol_button,
    ] {
        assert!(rect.width > 0);
    }
    let button = layout.protocol_button;
    opts.protocol_button_enabled = false;
    let disabled = render_image_preview_modal_with_options(
        &mut buf,
        area,
        &mut state,
        &ctx,
        &mut vec![],
        opts,
    );
    assert_eq!(disabled.protocol_button, Rect::default());
    assert_ne!(
        state.handle_mouse_click(button.x, button.y, &disabled),
        ImagePreviewOutcome::ProtocolChanged
    );
    assert_eq!(
        state.handle_mouse_click(layout.close_button.x, layout.close_button.y, &disabled),
        ImagePreviewOutcome::Close
    );
}
