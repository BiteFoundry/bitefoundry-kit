use std::collections::HashMap;
use std::io::Cursor;

use base64::{engine::general_purpose::STANDARD as B64_STANDARD, Engine as _};
use bitefoundry_media::*;
use image::{
    codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    DynamicImage, ExtendedColorType, ImageBuffer, ImageEncoder, ImageFormat, Rgba, RgbaImage,
};
use ratatui_core::{layout::Rect, style::Color};

#[test]
fn docx_env_uses_first_valid_non_auto_override() {
    let mut vars = HashMap::from([
        ("BITEFOUNDRY_IMAGE_PROTOCOL", "invalid"),
        ("DOCX_IMAGE_PROTOCOL", "kitty"),
        ("TEAMS_IMAGE_PROTOCOL", "sixel"),
        ("TMUX", "session"),
    ]);
    let resolve = |vars: &HashMap<&str, &str>| {
        resolve_protocol_from_env_map(ImageProtocolPreference::Iterm2, vars)
    };
    assert_eq!(resolve(&vars), TerminalImageProtocol::Kitty);
    vars.insert("BITEFOUNDRY_IMAGE_PROTOCOL", "auto");
    assert_eq!(resolve(&vars), TerminalImageProtocol::Kitty);
    vars.insert("DOCX_IMAGE_PROTOCOL", "auto");
    assert_eq!(resolve(&vars), TerminalImageProtocol::Sixel);
    vars.insert("BITEFOUNDRY_IMAGE_PROTOCOL", "halfblock");
    assert_eq!(resolve(&vars), TerminalImageProtocol::Halfblock);
}

#[test]
fn tmux_byte_writer_and_kitty_cleanup_are_pane_scoped() {
    let raw = b"\x1b\x1b\xff\x00\x1b\\";
    let mut out = Vec::new();
    write_tmux_passthrough(&mut out, raw, false).unwrap();
    assert_eq!(out, raw);
    out.clear();
    write_tmux_passthrough(&mut out, raw, true).unwrap();
    assert_eq!(out, b"\x1bPtmux;\x1b\x1b\x1b\x1b\xff\x00\x1b\x1b\\\x1b\\");
    out.clear();
    delete_kitty_image_with_passthrough(&mut out, 4312, true).unwrap();
    cleanup_kitty_graphics_with_passthrough(&mut out, true).unwrap();
    assert_eq!(
        out,
        b"\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=4312,q=2\x1b\x1b\\\x1b\\"
    );
    out.clear();
    cleanup_kitty_graphics_with_passthrough(&mut out, false).unwrap();
    assert_eq!(out, kitty_cleanup_sequence());
}

#[test]
fn tmux_sixel_splits_at_cells_and_retries_the_whole_strip_after_io_failure() {
    let geom = CanvasBandGeom {
        origin_row: 2,
        origin_col: 7,
        cols: 128,
        rows: 12,
        px_w: 1024,
        cell_h: 20,
    };
    let mut state = 31u32;
    let frame: Vec<_> = (0..1024 * 240)
        .flat_map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = (state >> 24) as u8;
            [x, 255 - x, x, 255]
        })
        .collect();
    let mut prev = vec![0; frame.len()];
    let strip = compute_dirty_sixel_strip(&frame, &prev, geom)
        .unwrap()
        .unwrap();
    let mut out = Vec::new();
    let len =
        emit_sixel_strip_with_passthrough(&mut out, &frame, &mut prev, geom, strip, true).unwrap();
    assert_eq!(prev, frame);
    let text = std::str::from_utf8(&out).unwrap();
    let mut row = 3;
    let mut payload = 0;
    let mut chunks = 0;
    for part in text.split("\x1b[").skip(1) {
        let (cup, dcs) = part.split_once('H').unwrap();
        assert_eq!(cup, format!("{row};8"));
        assert!(dcs.len() <= 512 * 1024);
        assert!(dcs.ends_with("\x1b\x1b\\\x1b\\"));
        let header = dcs
            .strip_prefix("\x1bPtmux;\x1b\x1bP0;1;q\"1;1;1024;")
            .unwrap();
        let h = header.split_once('#').unwrap().0.parse::<u16>().unwrap();
        assert_eq!(h % 60, 0);
        row += h / geom.cell_h;
        payload += dcs.len();
        chunks += 1;
    }
    assert!(chunks > 1);
    assert_eq!(row, 15);
    assert_eq!(payload, len);

    prev.fill(0);
    let mut partial = vec![0; text.rfind("\x1b[").unwrap() + 10];
    assert!(emit_sixel_strip_with_passthrough(
        &mut partial.as_mut_slice(),
        &frame,
        &mut prev,
        geom,
        strip,
        true
    )
    .is_err());
    assert!(prev.iter().all(|&b| b == 0));
    assert_eq!(
        compute_dirty_sixel_strip(&frame, &prev, geom).unwrap(),
        Some(strip)
    );
    assert!(emit_sixel_strip(
        &mut [0u8; 12].as_mut_slice(),
        &frame,
        &mut prev,
        geom,
        strip
    )
    .is_err());
    assert!(prev.iter().all(|&b| b == 0));
    emit_sixel_strip_with_passthrough(&mut std::io::sink(), &frame, &mut prev, geom, strip, true)
        .unwrap();
    assert_eq!(prev, frame);
}

fn encode_test_png(img: &DynamicImage) -> Vec<u8> {
    let mut out = Vec::new();
    let rgba = img.to_rgba8();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::NoFilter);
    encoder
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    out
}

/// Decodes the PNG carried by a chunked Kitty APC payload.
fn decode_kitty_payload_png(payload: &str) -> DynamicImage {
    let mut b64 = String::new();
    for frame in payload.split("\x1b\\") {
        if let Some((_, chunk)) = frame.split_once(';') {
            b64.push_str(chunk);
        }
    }
    image::load_from_memory(&B64_STANDARD.decode(&b64).unwrap()).unwrap()
}

fn make_test_png(w: u32, h: u32) -> Vec<u8> {
    let img: RgbaImage = ImageBuffer::from_fn(w, h, |x, y| {
        if y < h / 2 {
            Rgba([(x * 16) as u8, 120, 40, 255])
        } else {
            Rgba([20, 40, 200, 128])
        }
    });
    encode_test_png(&DynamicImage::ImageRgba8(img))
}

#[cfg(feature = "serde")]
#[test]
fn test_image_protocol_preference_toml_serde_compatibility() {
    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
    struct DummyConfig {
        #[serde(default)]
        image_protocol: ImageProtocolPreference,
    }

    // Default when omitted
    let empty: DummyConfig = toml::from_str("").unwrap();
    assert_eq!(empty.image_protocol, ImageProtocolPreference::Auto);

    // All canonical values round-trip cleanly
    for (raw, expected) in [
        ("auto", ImageProtocolPreference::Auto),
        ("kitty", ImageProtocolPreference::Kitty),
        ("iterm2", ImageProtocolPreference::Iterm2),
        ("sixel", ImageProtocolPreference::Sixel),
        ("halfblock", ImageProtocolPreference::Halfblock),
    ] {
        let cfg: DummyConfig = toml::from_str(&format!("image_protocol = \"{raw}\"")).unwrap();
        assert_eq!(cfg.image_protocol, expected);
        let serialized = toml::to_string(&cfg).unwrap();
        assert!(serialized.contains(&format!("image_protocol = \"{raw}\"")));
    }

    // All legacy aliases deserialize identically to all 7 apps' config.toml
    for (alias, expected) in [
        ("iterm", ImageProtocolPreference::Iterm2),
        ("halfblocks", ImageProtocolPreference::Halfblock),
        ("ansi", ImageProtocolPreference::Halfblock),
    ] {
        let cfg: DummyConfig = toml::from_str(&format!("image_protocol = \"{alias}\"")).unwrap();
        assert_eq!(cfg.image_protocol, expected);
    }
}

#[test]
fn test_protocol_enums_fitbox_and_active_graphic_equality() {
    // Preference cycle & parsing
    assert_eq!(
        ImageProtocolPreference::Auto.next(),
        ImageProtocolPreference::Kitty
    );
    assert_eq!(
        ImageProtocolPreference::Kitty.next(),
        ImageProtocolPreference::Iterm2
    );
    assert_eq!(
        ImageProtocolPreference::Iterm2.next(),
        ImageProtocolPreference::Sixel
    );
    assert_eq!(
        ImageProtocolPreference::Sixel.next(),
        ImageProtocolPreference::Halfblock
    );
    assert_eq!(
        ImageProtocolPreference::Halfblock.next(),
        ImageProtocolPreference::Auto
    );
    assert_eq!(
        "iterm".parse::<ImageProtocolPreference>(),
        Ok(ImageProtocolPreference::Iterm2)
    );
    assert_eq!(ImageProtocolPreference::Iterm2.to_string(), "iterm2");
    assert_eq!(ImageProtocolPreference::Iterm2.label(), "iTerm2");

    // TerminalImageProtocol helpers & legacy TerminalGraphicsProtocol round-trip
    for proto in [
        TerminalImageProtocol::Kitty,
        TerminalImageProtocol::ITerm2,
        TerminalImageProtocol::Sixel,
        TerminalImageProtocol::Halfblock,
    ] {
        let legacy: TerminalGraphicsProtocol = proto.into();
        let back: TerminalImageProtocol = legacy.into();
        assert_eq!(back, proto);
        assert_eq!(
            TerminalImageProtocol::parse_str(proto.as_str()),
            Some(proto)
        );
    }
    assert_eq!(
        TerminalImageProtocol::Kitty.next_manual(),
        TerminalImageProtocol::ITerm2
    );
    assert_eq!(
        TerminalImageProtocol::ITerm2.next_manual(),
        TerminalImageProtocol::Sixel
    );
    assert_eq!(
        TerminalImageProtocol::Sixel.next_manual(),
        TerminalImageProtocol::Halfblock
    );
    assert_eq!(
        TerminalImageProtocol::Halfblock.next_manual(),
        TerminalImageProtocol::Kitty
    );
    assert!(TerminalImageProtocol::Kitty.is_pixel());
    assert!(TerminalImageProtocol::ITerm2.is_pixel());
    assert!(TerminalImageProtocol::Sixel.is_pixel());
    assert!(!TerminalImageProtocol::Halfblock.is_pixel());

    // FitBox constructors & clamping
    assert_eq!(FitBox::fixed(80, 24), FitBox::fit(80, 24));
    assert_eq!(FitBox::fixed(80, 24), FitBox::fit_to_box(80, 24));
    assert_eq!(FitBox::fixed(80, 24), FitBox::contained(80, 24));
    assert_eq!(FitBox::scrollable(80, 24, 10), FitBox::modal(80, 24, 25));
    assert_eq!(
        FitBox::new(80, 24, 999, true),
        FitBox::scrollable(80, 24, 300)
    );

    // ActivePixelGraphic PartialEq ignores payload_len
    let a = ActivePixelGraphic {
        cache_key: "k1".into(),
        rect: Rect::new(2, 3, 40, 20),
        protocol: TerminalImageProtocol::Sixel,
        cols: 40,
        rows: 20,
        payload_len: 0,
    };
    let b = ActivePixelGraphic {
        payload_len: 8192,
        ..a.clone()
    };
    assert_eq!(a, b);
}

#[test]
fn test_decoded_image_cache_byte_and_entry_eviction() {
    let png = make_test_png(32, 16);
    let img1 = render_halfblocks(&png, 20, 10).unwrap();
    let img2 = render_halfblocks_with_bg(&png, 20, 10, (0, 0, 0)).unwrap();
    let img3 = decode_and_render_halfblocks(&png, 20, 10, (10, 20, 30)).unwrap();

    // Entry-count eviction
    let mut cache = DecodedImageCache::with_limits(MAX_IMAGE_CACHE_BYTES, 2);
    assert!(cache.is_empty());
    assert!(cache.insert("k1".into(), img1.clone()).is_empty());
    assert!(cache.insert("k2".into(), img2.clone()).is_empty());
    assert_eq!(cache.len(), 2);
    assert!(cache.contains_key("k1"));
    assert!(cache.get("k2").is_some());

    let evicted = cache.insert("k3".into(), img3.clone());
    assert_eq!(evicted, vec!["k1".to_string()]);
    assert_eq!(cache.len(), 2);
    assert!(!cache.contains_key("k1"));

    // Byte-budget eviction (retains at least the newest inserted entry)
    let single_bytes = img1.approx_heap_bytes();
    let mut small_cache = DecodedImageCache::with_limits(single_bytes + 32, 64);
    assert!(small_cache.insert("a".into(), img1.clone()).is_empty());
    let evicted_byte = small_cache.insert("b".into(), img2.clone());
    assert_eq!(evicted_byte, vec!["a".to_string()]);
    assert!(small_cache.total_bytes() <= small_cache.max_bytes() || small_cache.len() == 1);

    assert!(small_cache.remove("b").is_some());
    assert!(small_cache.is_empty());
    assert_eq!(small_cache.total_bytes(), 0);

    let mut default_cache = DecodedImageCache::new();
    default_cache.insert("x".into(), img1);
    default_cache.clear();
    assert!(default_cache.is_empty());
}

#[test]
fn test_is_image_mime_or_name_and_attachment() {
    assert!(is_image_mime_or_name("image/png", None));
    assert!(is_image_mime_or_name("hostedContent", None));
    assert!(is_image_mime_or_name(
        "application/octet-stream",
        Some("photo.WEBP")
    ));
    assert!(!is_image_mime_or_name("application/pdf", Some("doc.pdf")));
    assert!(!is_image_mime_or_name("text/html", Some("photo.png")));
    assert!(!is_image_mime_or_name("text/html; charset=utf-8", None));
    assert!(!is_image_mime_or_name(
        "application/xhtml+xml",
        Some("page.png")
    ));
    assert!(is_image_mime_or_name("image/svg+xml", Some("icon.svg")));
    assert!(is_image_mime_or_name(
        "application/octet-stream",
        Some("vector.SVG?v=1")
    ));
    assert!(!is_image_mime_or_name("text/html", Some("spoof.svg")));
    assert!(!is_image_mime_or_name("image/svg+xml", Some("page.html")));
    assert!(!is_image_mime_or_name("hostedContent", Some("page.html")));
    assert!(!is_image_mime_or_name(
        "application/octet-stream",
        Some("index.HTM?x=1")
    ));

    // is_image_attachment
    assert!(is_image_attachment("image/png", "shot.png"));
    assert!(is_image_attachment("image/svg+xml", "diagram.svg"));
    assert!(is_image_attachment("application/octet-stream", "icon.svgz"));
    assert!(!is_image_attachment("text/html", "fake.png"));
    assert!(!is_image_attachment("image/png", "page.html"));
}

#[test]
fn test_decode_and_render_halfblocks_aspect_coalescing_and_alpha() {
    let png = make_test_png(16, 8);
    let rendered = decode_and_render_halfblocks(&png, 20, 10, (10, 20, 30)).unwrap();
    assert_eq!(rendered.width_px, 16);
    assert_eq!(rendered.height_px, 8);
    assert_eq!(rendered.cols, 16);
    assert_eq!(rendered.rows, 4);
    assert_eq!(rendered.format_label, "PNG");
    assert_eq!(rendered.protocol, TerminalImageProtocol::Halfblock);
    assert!(rendered.pixel_payload.is_none());
    assert!(!rendered.has_scroll_backing());
    assert_eq!(rendered.lines.len(), 4);

    for line in &rendered.lines {
        let char_count: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
        assert_eq!(char_count, 16);
        assert!(line
            .spans
            .iter()
            .all(|s| s.content.chars().all(|c| c == '▀')));
    }

    let solid: RgbaImage = ImageBuffer::from_pixel(10, 4, Rgba([255, 0, 0, 255]));
    let solid_png = encode_test_png(&DynamicImage::ImageRgba8(solid));
    let solid_rendered = decode_and_render_halfblocks(&solid_png, 20, 10, (0, 0, 0)).unwrap();
    assert_eq!(solid_rendered.lines.len(), 2);
    assert_eq!(solid_rendered.lines[0].spans.len(), 1);
    assert_eq!(solid_rendered.lines[0].spans[0].content, "▀▀▀▀▀▀▀▀▀▀");
}

#[test]
fn test_protocol_auto_detection_matrix() {
    let empty = HashMap::new();
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Kitty, &empty),
        TerminalImageProtocol::Kitty
    );
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Iterm2, &empty),
        TerminalImageProtocol::ITerm2
    );
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Sixel, &empty),
        TerminalImageProtocol::Sixel
    );
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Halfblock, &empty),
        TerminalImageProtocol::Halfblock
    );
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &empty),
        TerminalImageProtocol::Halfblock
    );

    // App-specific overrides beat TEAMS_IMAGE_PROTOCOL; BITEFOUNDRY_IMAGE_PROTOCOL beats all
    let mut env_override = HashMap::new();
    env_override.insert("TMUX", "/tmp/tmux-1000/default,1,0");
    env_override.insert("TEAMS_IMAGE_PROTOCOL", "sixel");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &env_override),
        TerminalImageProtocol::Sixel
    );
    env_override.insert("ONEDRIVE_IMAGE_PROTOCOL", "iterm2");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &env_override),
        TerminalImageProtocol::ITerm2
    );
    env_override.insert("SHAREPOINT_IMAGE_PROTOCOL", "kitty");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &env_override),
        TerminalImageProtocol::Kitty
    );
    env_override.insert("BITEFOUNDRY_IMAGE_PROTOCOL", "halfblocks");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Kitty, &env_override),
        TerminalImageProtocol::Halfblock
    );

    // TMUX / STY guard forces Halfblock in Auto mode
    let mut tmux_env = HashMap::new();
    tmux_env.insert("TMUX", "/tmp/tmux-1000/default,1,0");
    tmux_env.insert("KITTY_WINDOW_ID", "1");
    tmux_env.insert("WT_SESSION", "guid-1");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &tmux_env),
        TerminalImageProtocol::Halfblock
    );

    let mut screen_env = HashMap::new();
    screen_env.insert("STY", "1234.pts-0.host");
    screen_env.insert("TERM", "foot");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &screen_env),
        TerminalImageProtocol::Halfblock
    );

    // StackBite PTY guard suppresses inherited terminal vars
    let mut sb_env = HashMap::new();
    sb_env.insert("WT_SESSION", "guid-1234");
    sb_env.insert("KITTY_WINDOW_ID", "1");
    sb_env.insert("STACKBITE_ROOM_ID", "room-abc");
    assert!(is_stackbite_env_with(&|k| sb_env
        .get(k)
        .map(|v| (*v).to_string())));
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &sb_env),
        TerminalImageProtocol::Halfblock
    );

    // Kitty, Ghostty, WezTerm
    for (k, v) in [
        ("KITTY_WINDOW_ID", "42"),
        ("TERM_PROGRAM", "Ghostty"),
        (
            "WEZTERM_EXECUTABLE",
            "C:\\Program Files\\WezTerm\\wezterm-gui.exe",
        ),
        ("TERM_PROGRAM", "WezTerm"),
    ] {
        let mut e = HashMap::new();
        e.insert(k, v);
        e.insert("WT_SESSION", "guid-1");
        assert_eq!(
            resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &e),
            TerminalImageProtocol::Kitty
        );
    }

    // WT_SESSION alone or inside VS Code -> Halfblock until verified via live DA1 `;4`
    let mut wt_only = HashMap::new();
    wt_only.insert("WT_SESSION", "00000000-0000-0000-0000-000000000001");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &wt_only),
        TerminalImageProtocol::Halfblock
    );
    wt_only.insert("TERM_PROGRAM", "vscode");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &wt_only),
        TerminalImageProtocol::Halfblock
    );

    // iTerm2 & foot
    let mut iterm_env = HashMap::new();
    iterm_env.insert("TERM_PROGRAM", "iTerm.app");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &iterm_env),
        TerminalImageProtocol::ITerm2
    );

    let mut foot_env = HashMap::new();
    foot_env.insert("TERM", "foot");
    assert_eq!(
        resolve_protocol_from_env_map(ImageProtocolPreference::Auto, &foot_env),
        TerminalImageProtocol::Sixel
    );
}

#[test]
fn test_sixel_encoder_solid_and_multiband_and_gradient() {
    let solid: RgbaImage = ImageBuffer::from_pixel(10, 8, Rgba([255, 0, 0, 255]));
    let solid_png = encode_test_png(&DynamicImage::ImageRgba8(solid));
    let caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let rendered =
        decode_and_render_for_protocol(&solid_png, FitBox::fixed(40, 20), (0, 0, 0), caps).unwrap();
    assert_eq!(rendered.protocol, TerminalImageProtocol::Sixel);
    assert!(rendered.lines.is_empty());
    assert!(rendered.has_scroll_backing());
    let payload = rendered.pixel_payload.as_deref().unwrap();
    assert!(payload.starts_with("\x1bP0;1;q\"1;1;"));
    assert!(payload.contains("#0;2;100;0;0"));
    assert!(payload.contains('!'));
    assert!(payload.contains('-'));
    assert!(payload.ends_with("\x1b\\"));
    assert!(!payload.ends_with('\n'));
    assert!(rendered.approx_heap_bytes() > std::mem::size_of::<RenderedTerminalImage>());

    let grad: RgbaImage = ImageBuffer::from_fn(32, 16, |x, y| {
        Rgba([
            ((x * 8) % 256) as u8,
            ((y * 16) % 256) as u8,
            (((x + y) * 5) % 256) as u8,
            if y < 8 { 255 } else { 128 },
        ])
    });
    let grad_png = encode_test_png(&DynamicImage::ImageRgba8(grad));
    let grad_rendered =
        decode_and_render_for_protocol(&grad_png, FitBox::fixed(20, 10), (12, 24, 36), caps)
            .unwrap();
    let grad_payload = grad_rendered.pixel_payload.as_deref().unwrap();
    assert!(grad_payload.starts_with("\x1bP0;1;q\"1;1;"));
    assert!(grad_payload.contains(";2;"));
    assert!(grad_payload.contains('-'));
    assert!(grad_payload.ends_with("\x1b\\"));
}

#[test]
fn test_kitty_and_iterm2_tui_vs_cli_stdout_payloads() {
    let png = make_test_png(16, 8);

    let kitty_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let kitty_tui =
        decode_and_render_for_protocol(&png, FitBox::fixed(20, 10), (0, 0, 0), kitty_caps).unwrap();
    let kitty_payload = kitty_tui.pixel_payload.as_deref().unwrap();
    assert!(kitty_payload.starts_with(&format!(
        "\x1b_Gf=100,a=T,q=2,i={KITTY_PREVIEW_IMAGE_ID},c={},C=1,m=",
        kitty_tui.cols
    )));
    assert!(!kitty_payload.contains(",r="));
    assert!(kitty_payload.ends_with("\x1b\\"));
    assert!(!kitty_payload.ends_with('\n'));
    assert_eq!(
        kitty_delete_preview_sequence(),
        "\x1b_Ga=d,d=i,i=4242,q=2\x1b\\"
    );

    let iterm_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::ITerm2,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let iterm_tui =
        decode_and_render_for_protocol(&png, FitBox::fixed(20, 10), (0, 0, 0), iterm_caps).unwrap();
    let iterm_payload = iterm_tui.pixel_payload.as_deref().unwrap();
    assert!(iterm_payload.starts_with(&format!(
        "\x1b]1337;File=inline=1;width={};height={};preserveAspectRatio=1;doNotMoveCursor=1:",
        iterm_tui.cols, iterm_tui.rows
    )));
    assert!(iterm_payload.ends_with('\x07'));
    assert!(!iterm_payload.ends_with('\n'));

    // CLI stdout payloads
    let kitty_cli = render_ansi_stdout_with_caps(&png, 16, 8, kitty_caps).unwrap();
    assert!(kitty_cli.starts_with("\x1b_Gf=100,a=T,m="));
    assert!(!kitty_cli.contains("C=1"));
    assert!(kitty_cli.ends_with("\x1b\\\n"));

    let iterm_cli = render_ansi_stdout_with_caps(&png, 16, 8, iterm_caps).unwrap();
    assert!(iterm_cli.starts_with("\x1b]1337;File=inline=1;"));
    assert!(!iterm_cli.contains("doNotMoveCursor=1"));
    assert!(iterm_cli.ends_with("\x07\n"));

    let sixel_cli =
        render_for_stdout_with_protocol(&png, 16, 8, TerminalGraphicsProtocol::Sixel).unwrap();
    assert!(sixel_cli.starts_with("\x1bP0;1;q\"1;1;"));
    assert!(sixel_cli.ends_with("\x1b\\\n"));

    let half_cli =
        render_for_stdout_with_protocol(&png, 16, 8, TerminalGraphicsProtocol::HalfBlocks).unwrap();
    assert!(half_cli.contains("\x1b[38;2;"));
    assert!(half_cli.contains('▀'));
    assert!(half_cli.ends_with("\x1b[0m\n"));
}

#[test]
fn test_decode_rejects_invalid_bytes_all_protocols() {
    assert!(decode_and_render_halfblocks(b"not-an-image", 20, 10, (0, 0, 0)).is_err());
    assert!(render_ansi_stdout(b"not-an-image", 20, 10).is_err());
    assert!(render_for_stdout(b"not-an-image", 20, 10).is_err());

    for proto in [
        TerminalImageProtocol::Halfblock,
        TerminalImageProtocol::ITerm2,
        TerminalImageProtocol::Kitty,
        TerminalImageProtocol::Sixel,
    ] {
        let caps = TerminalGraphicsCaps {
            protocol: proto,
            ..Default::default()
        };
        assert!(render_ansi_stdout_with_caps(b"bad-bytes", 16, 8, caps).is_err());
    }
}

#[test]
fn test_terminal_probe_reply_parsers() {
    assert_eq!(parse_csi_cell_size_reply(b"\x1b[6;24;12t"), Some((12, 24)));
    assert_eq!(
        parse_csi_cell_size_reply(b"noise\x1b[6;20;10t\x1b[?62;4c"),
        Some((10, 20))
    );
    assert_eq!(parse_csi_cell_size_reply(b"\x1b[6;0;10t"), None);
    assert_eq!(parse_csi_cell_size_reply(b"\x1b[4;1080;1920t"), None);
    assert_eq!(
        parse_csi_cell_size_reply(b"\x1b[6;500;200t"),
        Some((64, 128))
    );

    assert_eq!(
        parse_csi_win_size_reply(b"\x1b[4;960;1920t", 160, 40),
        Some((12, 24))
    );
    assert_eq!(
        parse_csi_win_size_reply(b"\x1b[4;995;1590t", 100, 50),
        Some((16, 20))
    );
    assert_eq!(compute_rounded_cell_px(1590, 995, 100, 50), Some((16, 20)));
    assert_eq!(cell_px_from_window_px(1590, 995, 100, 50), Some((16, 20)));
    assert_eq!(parse_csi_win_size_reply(b"\x1b[4;800;1200t", 0, 40), None);
    assert_eq!(parse_csi_win_size_reply(b"\x1b[4;0;1200t", 120, 40), None);

    assert!(parse_kitty_query_ok(b"\x1b_Gi=31;OK\x1b\\"));
    assert!(parse_kitty_query_ok(
        b"\x1b[6;20;10t\x1b_Gi=31,s=1;OK\x07\x1b[?62c"
    ));
    assert!(!parse_kitty_query_ok(b"\x1b_Gi=31;ENOENT:not found\x1b\\"));
    assert!(!parse_kitty_query_ok(b"\x1b_Gi=99;OK\x1b\\"));
    assert!(!parse_kitty_query_ok(b"\x1b[?62;4c"));

    assert!(parse_da1_has_sixel(b"\x1b[?62;1;4;6;9;15;22c"));
    assert!(parse_da1_has_sixel(b"\x1b[6;20;10t\x1b[?64;4c"));
    assert!(!parse_da1_has_sixel(b"\x1b[?64;1;6;14;22c"));
    assert!(!parse_da1_has_sixel(b"\x1b[?4;1;6c"));
    assert!(!parse_da1_has_sixel(b""));
}

#[test]
fn test_kitty_caps_source_to_placement_px_and_single_axis() {
    let rgb = image::ImageBuffer::from_fn(640, 480, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
    });
    let dyn_img = DynamicImage::ImageRgb8(rgb);
    let mut jpeg_buf = Cursor::new(Vec::new());
    dyn_img.write_to(&mut jpeg_buf, ImageFormat::Jpeg).unwrap();
    let jpeg_bytes = jpeg_buf.into_inner();

    let kitty_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let payload_px = |caps: TerminalGraphicsCaps| {
        let rendered =
            decode_and_render_for_protocol(&jpeg_bytes, FitBox::fixed(20, 10), (0, 0, 0), caps)
                .unwrap();
        let img = decode_kitty_payload_png(rendered.pixel_payload.as_deref().unwrap());
        (img.width(), img.height())
    };
    // 20x10 cells at 8x16 px place the 4:3 image in 160x120 px.
    assert_eq!(payload_px(kitty_caps), (160, 120));
    // An unprobed cell size keeps 2x headroom for HiDPI terminals.
    let unprobed_caps = TerminalGraphicsCaps {
        cell_px_exact: false,
        ..kitty_caps
    };
    assert_eq!(payload_px(unprobed_caps), (320, 240));

    // Width-constrained landscape -> c=, no r=
    let wide_png = make_test_png(1600, 900);
    let wide =
        decode_and_render_for_protocol(&wide_png, FitBox::fixed(80, 40), (0, 0, 0), kitty_caps)
            .unwrap();
    let wide_header = wide
        .pixel_payload
        .as_deref()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert!(wide_header.contains(",c="));
    assert!(!wide_header.contains(",r="));

    // Height-constrained portrait -> r=, no c=
    let tall_png = make_test_png(400, 1200);
    let tall =
        decode_and_render_for_protocol(&tall_png, FitBox::fixed(80, 20), (0, 0, 0), kitty_caps)
            .unwrap();
    let tall_header = tall
        .pixel_payload
        .as_deref()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    assert!(tall_header.contains(",r="));
    assert!(!tall_header.contains(",c="));
}

#[test]
fn test_html_svg_sniff_validation_and_data_uri_decoding() {
    let png = make_test_png(4, 4);
    let html = b"<!DOCTYPE html><html><body>Not an image</body></html>";
    let svg = br##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#e11d48"/></svg>"##;

    assert!(looks_like_html_bytes(html));
    assert!(looks_like_html_bytes(
        b"\xEF\xBB\xBF  \n<HTML lang=\"en\"><head></head></html>"
    ));
    assert!(!looks_like_html_bytes(&png));

    assert!(looks_like_svg_bytes(svg));
    assert!(looks_like_svg_bytes(b"<!DOCTYPE svg><svg></svg>"));
    assert!(!looks_like_svg_bytes(html));
    assert!(!looks_like_svg_bytes(&png));

    assert!(is_safe_raster_image(&png));
    assert!(!is_safe_raster_image(html));
    assert!(!is_safe_raster_image(svg));

    assert!(validate_raster_image_bytes(&png).is_ok());
    assert!(validate_raster_image_bytes(html)
        .unwrap_err()
        .to_string()
        .contains("HTML"));

    // data:image/png;base64,... decodes cleanly
    let png_uri = format!("data:image/png;base64,{}", B64_STANDARD.encode(&png));
    let (decoded_bytes, decoded_mime) = decode_data_image_uri(&png_uri).unwrap();
    assert_eq!(decoded_bytes, png);
    assert_eq!(decoded_mime, "image/png");

    // Spoofed HTML inside data:image/png must fail
    let spoof_uri = format!("data:image/png;base64,{}", B64_STANDARD.encode(html));
    assert!(decode_data_image_uri(&spoof_uri).is_err());

    let sixel_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    assert!(decode_and_render_halfblocks(html, 20, 10, (0, 0, 0))
        .unwrap_err()
        .to_string()
        .contains("HTML"));
    assert!(
        decode_and_render_for_protocol(html, FitBox::fixed(20, 10), (0, 0, 0), sixel_caps)
            .unwrap_err()
            .to_string()
            .contains("HTML")
    );

    #[cfg(feature = "svg-graphics")]
    {
        assert!(validate_raster_image_bytes(svg).is_ok());
        let svg_hb = decode_and_render_halfblocks(svg, 20, 10, (0, 0, 0)).unwrap();
        assert_eq!(svg_hb.format_label, "SVG");
        assert!(!svg_hb.lines.is_empty());

        let svg_sixel =
            decode_and_render_for_protocol(svg, FitBox::fixed(20, 10), (0, 0, 0), sixel_caps)
                .unwrap();
        assert_eq!(svg_sixel.format_label, "SVG");
        assert!(svg_sixel
            .pixel_payload
            .as_deref()
            .is_some_and(|p| p.starts_with("\x1bP0;1;q")));

        let svg_uri = format!("data:image/svg+xml;base64,{}", B64_STANDARD.encode(svg));
        let (svg_bytes, svg_mime) = decode_data_image_uri(&svg_uri).unwrap();
        assert_eq!(svg_mime, "image/svg+xml");
        assert!(looks_like_svg_bytes(&svg_bytes));
    }

    #[cfg(not(feature = "svg-graphics"))]
    {
        assert!(validate_raster_image_bytes(svg)
            .unwrap_err()
            .to_string()
            .contains("svg-graphics"));
        assert!(decode_and_render_halfblocks(svg, 20, 10, (0, 0, 0))
            .unwrap_err()
            .to_string()
            .contains("svg-graphics"));
        assert!(
            decode_and_render_for_protocol(svg, FitBox::fixed(20, 10), (0, 0, 0), sixel_caps)
                .unwrap_err()
                .to_string()
                .contains("svg-graphics")
        );
    }
}

#[test]
fn test_sixel_erase_sequence_and_safe_pixel_height() {
    assert_eq!(compute_sixel_safe_pixel_height(10, 16), 156);
    assert_eq!(compute_sixel_safe_pixel_height(10, 18), 180);
    assert_eq!(compute_sixel_safe_pixel_height(0, 16), 0);

    let seq = erase_pixel_rect_sequence(4, 2, 10, 5, 80, 24);
    assert!(seq.starts_with("\x1b[0m"));
    assert!(seq.contains("\x1b[3;5H"));
    assert!(seq.contains("\x1b[9;5H"));
    assert!(!seq.contains("\x1b[10;5H"));
    assert!(seq.contains(&" ".repeat(12)));

    let clamped = erase_pixel_rect_sequence(75, 22, 10, 5, 80, 24);
    assert!(clamped.contains("\x1b[23;76H     "));
    assert!(clamped.contains("\x1b[24;76H     "));
    assert!(!clamped.contains("\x1b[25;"));
    assert!(erase_pixel_rect_sequence(0, 0, 0, 5, 80, 24).is_empty());
    assert_eq!(kitty_delete_all_sequence(), "\x1b_Ga=d,d=A,q=2\x1b\\");
}

#[test]
fn test_viewport_pixel_payload_dims_and_source_cropping() {
    let tall: RgbaImage = ImageBuffer::from_fn(800, 2400, |x, y| {
        Rgba([((x * 255) / 800) as u8, ((y * 255) / 2400) as u8, 180, 255])
    });
    let png = encode_test_png(&DynamicImage::ImageRgba8(tall));
    let fit = FitBox::modal(40, 20, 100);

    // Sixel viewport crop + O(1) dims parity
    let sixel_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Sixel,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let sixel = decode_and_render_for_protocol(&png, fit, (0, 0, 0), sixel_caps).unwrap();
    assert!(sixel.rows > 20);
    let (top_sixel, top_w, top_h) = sixel.viewport_pixel_payload(0, 0, 40, 20).unwrap();
    assert_eq!(
        sixel.viewport_pixel_dims(0, 0, 40, 20),
        Some((top_w, top_h))
    );
    assert_eq!(sixel.viewport_cell_dims(0, 0, 40, 20), Some((top_w, top_h)));
    let (mid_sixel, mid_w, mid_h) = sixel.viewport_pixel_payload(0, 10, 40, 20).unwrap();
    assert!(top_w <= 40 && top_h <= 20);
    assert!(mid_w <= 40 && mid_h <= 20);
    assert_ne!(top_sixel, mid_sixel);

    // Kitty crops come from the source held at the 400x1200 px placement size
    let kitty_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (10, 20),
        cell_px_exact: true,
    };
    let kitty = decode_and_render_for_protocol(&png, fit, (0, 0, 0), kitty_caps).unwrap();
    let (payload, draw_cols, draw_rows) = kitty.viewport_pixel_payload(0, 10, 40, 20).unwrap();
    assert_eq!(
        kitty.viewport_pixel_dims(0, 10, 40, 20),
        Some((draw_cols, draw_rows))
    );
    assert_eq!(draw_cols, 40);
    assert_eq!(draw_rows, 20);

    let decoded_img = decode_kitty_payload_png(&payload);
    assert_eq!((decoded_img.width(), decoded_img.height()), (400, 400));
}

#[test]
fn test_large_kitty_png_backing_is_held_at_placement_size_and_still_crops() {
    let png = make_test_png(2400, 1800);
    let kitty_caps = TerminalGraphicsCaps {
        protocol: TerminalImageProtocol::Kitty,
        cell_px: (8, 16),
        cell_px_exact: true,
    };
    let rendered =
        decode_and_render_for_protocol(&png, FitBox::fixed(80, 24), (0, 0, 0), kitty_caps).unwrap();
    assert_eq!((rendered.width_px, rendered.height_px), (2400, 1800));
    assert_eq!((rendered.cols, rendered.rows), (64, 24));

    // 512x384 px placement: payload and backing together stay far below the 2400x1800 decode.
    let full = decode_kitty_payload_png(rendered.pixel_payload.as_deref().unwrap());
    assert_eq!((full.width(), full.height()), (512, 384));
    let raw_decoded_bytes = 2400 * 1800 * 4;
    assert!(rendered.approx_heap_bytes() < raw_decoded_bytes / 5);

    // Scrolled 6 rows into a 12-row viewport: 12 rows * 16 px of the placement.
    let (payload, draw_cols, draw_rows) = rendered.viewport_pixel_payload(0, 6, 80, 12).unwrap();
    assert_eq!((draw_cols, draw_rows), (64, 12));
    let cropped = decode_kitty_payload_png(&payload);
    assert_eq!((cropped.width(), cropped.height()), (512, 192));
    // The crop spans placement rows 96..288, so the image's opaque-to-translucent seam (row 192
    // of 384) lands mid-crop instead of staying below it as in an unscrolled crop.
    let cropped = cropped.to_rgba8();
    assert_eq!(cropped.get_pixel(0, 80)[3], 255);
    assert!(cropped.get_pixel(0, 112)[3] < 200);
}

#[test]
fn test_fit_box_sizing_invariants_and_cache_keys_and_theme_bg() {
    let fit = FitBox::scrollable(176, 25, 100);
    for proto in [
        TerminalImageProtocol::Kitty,
        TerminalImageProtocol::ITerm2,
        TerminalImageProtocol::Sixel,
    ] {
        for cell_px in [(8, 16), (10, 20)] {
            let (_pw, _ph, occ_cols, occ_rows) =
                compute_pixel_fit_for_protocol(1920, 1080, fit, cell_px, proto);
            assert!(occ_cols <= 176 && occ_rows <= 25);
        }
    }
    let (hb_w, hb_h) = compute_halfblock_dims(1920, 1080, fit, (10, 20));
    assert!(hb_w <= 176 && hb_h / 2 <= 25);

    // Tall screenshot >92 cols & zoom 300% scaling
    let cell_px = (10, 20);
    let (w100, h100, c100, r100) = compute_pixel_fit_for_protocol(
        1200,
        4000,
        FitBox::modal(140, 30, 100),
        cell_px,
        TerminalImageProtocol::Kitty,
    );
    let (w200, h200, c200, r200) = compute_pixel_fit_for_protocol(
        1200,
        4000,
        FitBox::modal(140, 30, 200),
        cell_px,
        TerminalImageProtocol::Kitty,
    );
    let (w300, h300, c300, r300) = compute_pixel_fit_for_protocol(
        1200,
        4000,
        FitBox::modal(140, 30, 300),
        cell_px,
        TerminalImageProtocol::Kitty,
    );
    assert!(c100 > 92);
    assert!(w200 > 1920);
    assert!(w100 < w200 && w200 < w300);
    assert!(h100 < h200 && h200 < h300);
    assert!(c100 < c200 && c200 < c300);
    assert!(r100 < r200 && r200 < r300);

    // Cache key formats
    let k1 = preview_image_cache_key(
        "note",
        "pic.png",
        80,
        24,
        100,
        (10, 20),
        TerminalImageProtocol::Sixel,
    );
    let k2 = preview_image_cache_key(
        "note",
        "pic.png",
        80,
        24,
        100,
        (16, 32),
        TerminalImageProtocol::Sixel,
    );
    assert_ne!(k1, k2);
    assert!(k1.contains("10x20"));
    assert!(
        preview_cache_key("att-1", 80, 24, 125, (10, 20), TerminalImageProtocol::Kitty)
            .contains("@125%")
    );
    assert!(preview_image_cache_key_for_fit(
        "p1",
        "0",
        FitBox::scrollable(80, 24, 100),
        TerminalGraphicsCaps::default()
    )
    .starts_with("hd:p1:0:"));

    // Transparent PNG over light theme background + aspect ratio check
    let transparent: RgbaImage = ImageBuffer::from_pixel(16, 16, Rgba([0, 0, 0, 0]));
    let transparent_png = encode_test_png(&DynamicImage::ImageRgba8(transparent));
    let light_bg = color_to_rgb(Color::Rgb(245, 247, 250), (0, 0, 0));
    assert_eq!(color_to_rgb(Color::Reset, (1, 2, 3)), (1, 2, 3));
    assert_eq!(color_to_rgb(Color::Indexed(196), (0, 0, 0)), (255, 0, 0));
    let rendered = decode_and_render_halfblocks_with_cell_px(
        &transparent_png,
        FitBox::fixed(16, 8),
        light_bg,
        (8, 16),
    )
    .unwrap();
    for line in &rendered.lines {
        for span in &line.spans {
            assert_eq!(span.style.fg, Some(Color::Rgb(245, 247, 250)));
            assert_eq!(span.style.bg, Some(Color::Rgb(245, 247, 250)));
        }
    }

    // Halfblock physical aspect ratio with non-1:2 cell_px=(9, 22)
    let sq: RgbaImage = ImageBuffer::from_pixel(200, 200, Rgba([80, 140, 220, 255]));
    let sq_png = encode_test_png(&DynamicImage::ImageRgba8(sq));
    let sq_rendered = decode_and_render_halfblocks_with_cell_px(
        &sq_png,
        FitBox::fixed(40, 20),
        (0, 0, 0),
        (9, 22),
    )
    .unwrap();
    let physical_ratio = (sq_rendered.cols as f64 * 9.0) / (sq_rendered.rows as f64 * 22.0);
    assert!((0.90..=1.10).contains(&physical_ratio));
}

#[test]
fn one_frame_invalidation() {
    use ratatui_core::{
        backend::{Backend, ClearType, WindowSize},
        buffer::Cell,
        layout::{Position, Size},
        terminal::Terminal,
    };
    use std::io::Result;
    struct Count(usize);
    impl Backend for Count {
        type Error = std::io::Error;
        fn draw<'a, I: Iterator<Item = (u16, u16, &'a Cell)>>(&mut self, content: I) -> Result<()> {
            self.0 += content.count();
            Ok(())
        }
        fn hide_cursor(&mut self) -> Result<()> {
            Ok(())
        }
        fn show_cursor(&mut self) -> Result<()> {
            Ok(())
        }
        fn get_cursor_position(&mut self) -> Result<Position> {
            Ok(Position::default())
        }
        fn set_cursor_position<P: Into<Position>>(&mut self, _: P) -> Result<()> {
            Ok(())
        }
        fn clear(&mut self) -> Result<()> {
            Ok(())
        }
        fn clear_region(&mut self, _: ClearType) -> Result<()> {
            Ok(())
        }
        fn size(&self) -> Result<Size> {
            Ok(Size::new(10, 5))
        }
        fn window_size(&mut self) -> Result<WindowSize> {
            unreachable!()
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    let mut term = Terminal::new(Count(0)).unwrap();
    mark_always_update_rects(term.current_buffer_mut(), &[Rect::new(1, 1, 3, 2)]);
    flush_and_reset_always_update(&mut term, None).unwrap();
    assert!(term.backend().0 > 0);
    term.backend_mut().0 = 0;
    flush_and_reset_always_update(&mut term, None).unwrap();
    assert_eq!(term.backend().0, 0);
    term.current_buffer_mut()[(1, 1)].set_symbol("x");
    flush_and_reset_always_update(&mut term, Some(Position::new(1, 1))).unwrap();
    assert_eq!(term.backend().0, 1);
    assert_eq!(term.get_frame().count(), 0);
}

#[test]
fn kitty_stdout_axes_and_owned_slots() {
    let png = encode_png_rgba_fast(&[255; 16], 2, 2).unwrap();
    for (w, h, expected) in [
        (None, None, "a=T,m="),
        (Some(11), None, "c=11,"),
        (None, Some(4), "r=4,"),
        (Some(11), Some(4), "r=4,"),
        (Some(5), Some(4), "c=5,"),
    ] {
        assert!(render_kitty_png_fitted(&png, w, h, (8, 16))
            .unwrap()
            .contains(expected));
    }
    let mut ids = KittyImageIds::new(true);
    let rect = Rect::new(1, 1, 2, 2);
    let kitty = ActivePixelGraphic::new("k", rect, TerminalImageProtocol::Kitty, 1);
    let sixel = ActivePixelGraphic::new("s", rect, TerminalImageProtocol::Sixel, 1);
    let mut tracker = PixelLayerTracker::new();
    let mut out = Vec::new();
    let payload = "\x1b_Ga=T,i=4248,m=1;foo\x1b\\\x1b_Gm=0;bar\x1b\\";
    reconcile_and_emit_pixels_with_options(
        &mut tracker,
        &mut out,
        &[kitty.clone(), kitty],
        (10, 10),
        &mut ids,
        |_, _| Ok(()),
        |_, _| Some(payload.into()),
    )
    .unwrap();
    let output = String::from_utf8(out).unwrap();
    for i in [0, 1] {
        assert!(output.contains(&format!("i={},", ids.preview_id(i))));
    }
    assert_eq!(output.matches("\x1bPtmux;").count(), 4);
    assert!(!output.contains("d=A"));
    assert_ne!(ids.preview_id(58), ids.band_id(0));
    let geom = CanvasBandGeom {
        origin_col: 0,
        origin_row: 0,
        cols: 2,
        rows: 1,
        px_w: 2,
        cell_h: 2,
    };
    let mut web = vec![];
    emit_kitty_dirty_bands_with_options(&mut web, &[255; 16], &mut vec![], geom, &mut ids).unwrap();
    assert!(String::from_utf8(web)
        .unwrap()
        .contains(&format!("i={},", ids.band_id(0))));
    for (step, n) in [(0, 2), (1, 0)] {
        let mut out = vec![];
        reconcile_and_emit_pixels_with_options(
            &mut tracker,
            &mut out,
            std::slice::from_ref(&sixel),
            (10 + step, 10),
            &mut ids,
            |_, _| Ok(()),
            |_, _| Some("\x1bPqfoo\x1b\\".into()),
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s.matches("_G").count(), n);
        assert_eq!(s.matches("d=I").count(), n);
        assert_eq!(s.matches("Ptmux;").count(), n + 1);
    }
    let mut cleanup = vec![];
    ids.delete_bands(&mut cleanup).unwrap();
    ids.delete_bands(&mut cleanup).unwrap();
    assert_eq!(
        String::from_utf8(cleanup)
            .unwrap()
            .matches(&format!("i={},", ids.band_id(0)))
            .count(),
        1
    );
}
