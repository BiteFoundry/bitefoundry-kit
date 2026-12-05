//! Selective desktop-grade typography slots rendered via system fonts (`resvg`) and emitted over
//! terminal pixel protocols (Kitty, iTerm2, Sixel) with automatic fallback to native cell text.
//!
//! Designed for high-impact typographic slots (H1/H2 document titles, hero KPI numbers, editorial
//! pull quotes) while keeping body copy, lists, inputs, and chrome as 100% native terminal text.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use anyhow::Result;
use ratatui_core::layout::Rect;

use crate::cache::DecodedImageCache;
use crate::protocol::{
    compute_sixel_safe_pixel_height, ActivePixelGraphic, TerminalGraphicsCaps,
    TerminalImageProtocol, DEFAULT_PREVIEW_BG_RGB, MAX_RENDER_PX_H, MAX_RENDER_PX_W,
};

#[cfg(feature = "svg-graphics")]
use crate::{
    halfblock::render_rgba_to_halfblock_lines,
    kitty::{choose_kitty_fit_axis, encode_iterm2_tui_payload, encode_kitty_tui_payload},
    render::RenderedTerminalImage,
    sixel::encode_sixel_rgba,
    sniff::shared_fontdb,
};

/// Semantic desktop font role with curated cross-platform system font fallback stacks
/// (Windows, macOS, Linux, including Korean/CJK fallbacks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontRole<'a> {
    /// Modern proportional sans-serif for hero headings and document titles.
    DisplaySans,
    /// Editorial serif for magazine-style headings and pull quotes.
    EditorialSerif,
    /// Clean UI sans-serif for compact subheadings and cards.
    UiSans,
    /// Geometric / humanist condensed sans for dashboards and KPI callouts.
    GeometricSans,
    /// Modern programming monospace rendered at arbitrary display sizes.
    MonoDisplay,
    /// Explicit CSS `font-family` stack (e.g. `"Pretendard, Segoe UI, sans-serif"`).
    Custom(&'a str),
}

impl<'a> FontRole<'a> {
    /// Returns the ordered CSS `font-family` stack for this role.
    pub fn css_stack(self) -> &'a str {
        match self {
            Self::DisplaySans => {
                "Pretendard, Segoe UI Variable Display, SF Pro Display, Inter, Segoe UI, Malgun Gothic, Apple SD Gothic Neo, Noto Sans CJK KR, sans-serif"
            }
            Self::EditorialSerif => {
                "Newsreader, Georgia, Charter, Times New Roman, Batang, AppleMyungjo, Noto Serif CJK KR, serif"
            }
            Self::UiSans => {
                "Pretendard, Segoe UI Variable Text, SF Pro Text, Inter, Segoe UI, Malgun Gothic, Noto Sans CJK KR, sans-serif"
            }
            Self::GeometricSans => {
                "Bahnschrift, Avenir Next, Futura, Trebuchet MS, Malgun Gothic, sans-serif"
            }
            Self::MonoDisplay => {
                "Cascadia Code, JetBrains Mono, Fira Code, D2Coding, Consolas, monospace"
            }
            Self::Custom(stack) => stack,
        }
    }

    /// Human-readable label for UI badges and demos.
    pub fn label(self) -> &'a str {
        match self {
            Self::DisplaySans => "Display Sans",
            Self::EditorialSerif => "Editorial Serif",
            Self::UiSans => "UI Sans",
            Self::GeometricSans => "Geometric Sans",
            Self::MonoDisplay => "Mono Display",
            Self::Custom(stack) => stack,
        }
    }
}

/// Configuration for a single desktop-typography slot rendered into a terminal cell `Rect`.
#[derive(Debug, Clone)]
pub struct TypoSlot<'a> {
    /// Visible text to render (single line, clipped cleanly to the slot width).
    pub text: &'a str,
    /// Optional smaller subtitle/eyebrow rendered to the right or omitted when `None`.
    pub badge: Option<&'a str>,
    /// Semantic or custom desktop font family stack.
    pub font: FontRole<'a>,
    /// CSS font weight (`400` normal, `600` semibold, `700` bold).
    pub weight: u16,
    /// Render in italic slant when supported by the resolved font face.
    pub italic: bool,
    /// Font height relative to the slot's pixel height (`0.40..=0.90`, default `0.66`).
    pub scale: f32,
    /// Optional letter spacing in pixels (e.g. `-0.5` for tight display headlines).
    pub letter_spacing_px: f32,
    /// Foreground text RGB.
    pub fg: (u8, u8, u8),
    /// Surface background RGB.
    ///
    /// On Sixel, passing the exact opaque tonal surface RGB (e.g. `bar_surface_bg` or
    /// `elevated_surface_bg`) pre-composites anti-aliased edges cleanly with zero alpha fringe.
    /// On Kitty/iTerm2, `None` produces a transparent RGBA PNG.
    pub bg: Option<(u8, u8, u8)>,
    /// Optional crisp vector left accent bar RGB (3px rounded vertical pill).
    pub accent_bar: Option<(u8, u8, u8)>,
    /// Left horizontal inset in pixels.
    pub pad_x_px: f32,
    /// When `false` (recommended default), returns `Ok(None)` on Halfblock terminals so the
    /// caller cleanly falls back to native terminal text instead of blurry halfblocks.
    pub allow_halfblock: bool,
}

impl<'a> TypoSlot<'a> {
    /// Creates a bold display heading slot with sensible defaults.
    pub fn heading(text: &'a str, fg: (u8, u8, u8), bg: Option<(u8, u8, u8)>) -> Self {
        Self {
            text,
            badge: None,
            font: FontRole::DisplaySans,
            weight: 700,
            italic: false,
            scale: 0.66,
            letter_spacing_px: -0.4,
            fg,
            bg,
            accent_bar: None,
            pad_x_px: 6.0,
            allow_halfblock: false,
        }
    }

    /// Creates an editorial italic serif pull-quote slot with an optional accent bar.
    pub fn quote(
        text: &'a str,
        fg: (u8, u8, u8),
        bg: Option<(u8, u8, u8)>,
        accent_bar: Option<(u8, u8, u8)>,
    ) -> Self {
        Self {
            text,
            badge: None,
            font: FontRole::EditorialSerif,
            weight: 400,
            italic: true,
            scale: 0.58,
            letter_spacing_px: 0.0,
            fg,
            bg,
            accent_bar,
            pad_x_px: 12.0,
            allow_halfblock: false,
        }
    }
}

/// Resolves the first actually-installed OS font family name matching `role`'s fallback stack.
///
/// Useful for diagnostics and status indicators showing which real system font is active.
#[cfg(feature = "svg-graphics")]
pub fn resolve_installed_font_name(role: FontRole<'_>) -> Option<String> {
    let db = shared_fontdb();
    for candidate in role.css_stack().split(',').map(str::trim) {
        if matches!(
            candidate.to_ascii_lowercase().as_str(),
            "sans-serif" | "serif" | "monospace" | "cursive" | "fantasy" | ""
        ) {
            continue;
        }
        for face in db.faces() {
            for (fam, _) in &face.families {
                if fam.eq_ignore_ascii_case(candidate) {
                    return Some(fam.clone());
                }
            }
        }
    }
    None
}

#[cfg(not(feature = "svg-graphics"))]
pub fn resolve_installed_font_name(_role: FontRole<'_>) -> Option<String> {
    None
}

/// Lists curated installed system font families on this host (deduplicated, sorted) suitable for
/// interactive typography previews.
#[cfg(feature = "svg-graphics")]
pub fn installed_font_families(limit: usize) -> Vec<String> {
    let db = shared_fontdb();
    let mut names: Vec<String> = Vec::new();
    for face in db.faces() {
        if let Some((fam, _)) = face.families.first() {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(fam)) {
                names.push(fam.clone());
            }
        }
    }
    names.sort_by_key(|s| s.to_ascii_lowercase());
    names.truncate(limit);
    names
}

#[cfg(not(feature = "svg-graphics"))]
pub fn installed_font_families(_limit: usize) -> Vec<String> {
    Vec::new()
}

/// Computes the deterministic cache key for a typography slot at `(rect, caps)`.
pub fn typo_slot_cache_key(slot: &TypoSlot<'_>, rect: Rect, caps: TerminalGraphicsCaps) -> String {
    let mut hasher = DefaultHasher::new();
    slot.text.hash(&mut hasher);
    slot.badge.hash(&mut hasher);
    slot.font.css_stack().hash(&mut hasher);
    slot.weight.hash(&mut hasher);
    slot.italic.hash(&mut hasher);
    slot.scale.to_bits().hash(&mut hasher);
    slot.letter_spacing_px.to_bits().hash(&mut hasher);
    slot.fg.hash(&mut hasher);
    slot.bg.hash(&mut hasher);
    slot.accent_bar.hash(&mut hasher);
    slot.pad_x_px.to_bits().hash(&mut hasher);
    caps.cell_px.hash(&mut hasher);
    caps.protocol.hash(&mut hasher);
    rect.width.hash(&mut hasher);
    rect.height.hash(&mut hasher);
    let h = hasher.finish();
    format!(
        "typo:{h:016x}:{}x{}:{}",
        rect.width,
        rect.height,
        caps.protocol.label()
    )
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Builds the SVG document for a [`TypoSlot`] sized to `(px_w, px_h)`.
pub fn build_typo_svg(
    slot: &TypoSlot<'_>,
    px_w: u32,
    px_h: u32,
    effective_bg: Option<(u8, u8, u8)>,
) -> String {
    let w = px_w.max(1);
    let h = px_h.max(1);
    let scale = slot.scale.clamp(0.35, 0.92);
    let font_size = ((h as f32) * scale).clamp(10.0, (h as f32) * 0.92);
    let baseline_y = (h as f32) * 0.5 + font_size * 0.34;
    let font_style = if slot.italic { "italic" } else { "normal" };
    let weight = slot.weight.clamp(100, 900);
    let (fr, fg, fb) = slot.fg;
    let family = escape_xml(slot.font.css_stack());
    let text = escape_xml(slot.text);

    let mut svg = String::with_capacity(512 + text.len());
    svg.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#
    ));

    if let Some((br, bg, bb)) = effective_bg {
        svg.push_str(&format!(
            r#"<rect x="0" y="0" width="{w}" height="{h}" fill="rgb({br},{bg},{bb})"/>"#
        ));
    }

    let mut text_x = slot.pad_x_px.max(0.0);
    if let Some((ar, ag, ab)) = slot.accent_bar {
        let bar_y = ((h as f32) * 0.16).round();
        let bar_h = ((h as f32) * 0.68).max(4.0).round();
        svg.push_str(&format!(
            r#"<rect x="2" y="{bar_y}" width="3.5" height="{bar_h}" rx="1.75" fill="rgb({ar},{ag},{ab})"/>"#
        ));
        text_x = text_x.max(13.0);
    }

    let letter_spacing_attr = if slot.letter_spacing_px.abs() > 0.01 {
        format!(r#" letter-spacing="{:.2}px""#, slot.letter_spacing_px)
    } else {
        String::new()
    };

    svg.push_str(&format!(
        r#"<text x="{text_x:.1}" y="{baseline_y:.1}" font-family="{family}" font-size="{font_size:.1}px" font-weight="{weight}" font-style="{font_style}"{letter_spacing_attr} fill="rgb({fr},{fg},{fb})">{text}</text>"#
    ));

    if let Some(badge) = slot.badge.filter(|b| !b.trim().is_empty()) {
        let badge_esc = escape_xml(badge);
        let badge_fs = (font_size * 0.48).clamp(10.0, 16.0);
        let badge_y = (h as f32) * 0.5 + badge_fs * 0.34;
        let badge_x = (w as f32 - 8.0).max(text_x + 20.0);
        svg.push_str(&format!(
            r#"<text x="{badge_x:.1}" y="{badge_y:.1}" text-anchor="end" font-family="{family}" font-size="{badge_fs:.1}px" font-weight="500" fill="rgb({fr},{fg},{fb})" opacity="0.58">{badge_esc}</text>"#
        ));
    }

    svg.push_str("</svg>");
    svg
}

/// Rasterizes (or retrieves from `cache`) a [`TypoSlot`] for `rect` under `caps`.
///
/// - On pixel protocols (`Kitty`, `Iterm2`, `Sixel`), populates `cache` and returns
///   `Ok(Some(ActivePixelGraphic))` ready for [`crate::reconcile_and_emit_pixels`].
/// - On `Halfblock`: returns `Ok(None)` unless `slot.allow_halfblock` is `true` (in which case
///   `cache` receives the rendered halfblock `lines` and `Ok(None)` is still returned since no
///   pixel overlay placement is emitted).
#[cfg(feature = "svg-graphics")]
pub fn render_typo_slot(
    slot: &TypoSlot<'_>,
    rect: Rect,
    caps: TerminalGraphicsCaps,
    cache: &mut DecodedImageCache,
) -> Result<Option<ActivePixelGraphic>> {
    use anyhow::anyhow;
    use resvg::tiny_skia::{Pixmap, Transform};
    use resvg::usvg;

    if rect.width == 0 || rect.height == 0 || slot.text.trim().is_empty() {
        return Ok(None);
    }

    if !caps.protocol.is_pixel() && !slot.allow_halfblock {
        return Ok(None);
    }

    let key = typo_slot_cache_key(slot, rect, caps);
    if let Some(existing) = cache.get(&key) {
        if caps.protocol.is_pixel() {
            if let Some(payload) = &existing.pixel_payload {
                return Ok(Some(ActivePixelGraphic::new(
                    key,
                    rect,
                    caps.protocol,
                    payload.len(),
                )));
            }
        }
        return Ok(None);
    }

    let cell_w = caps.cell_px.0.max(1) as u32;
    let cell_h = caps.cell_px.1.max(1) as u32;
    let px_w = (rect.width as u32)
        .saturating_mul(cell_w)
        .clamp(16, MAX_RENDER_PX_W);
    let px_h = if caps.protocol == TerminalImageProtocol::Sixel {
        compute_sixel_safe_pixel_height(rect.height, caps.cell_px.1).clamp(6, MAX_RENDER_PX_H)
    } else {
        (rect.height as u32)
            .saturating_mul(cell_h)
            .clamp(12, MAX_RENDER_PX_H)
    };

    // Sixel has no partial alpha; always composite onto an opaque surface RGB so anti-aliasing
    // blends smoothly with zero fringe artifacts.
    let effective_bg = match caps.protocol {
        TerminalImageProtocol::Sixel | TerminalImageProtocol::Halfblock => {
            Some(slot.bg.unwrap_or(DEFAULT_PREVIEW_BG_RGB))
        }
        TerminalImageProtocol::Kitty | TerminalImageProtocol::ITerm2 => slot.bg,
    };

    let svg = build_typo_svg(slot, px_w, px_h, effective_bg);
    let opts = usvg::Options {
        fontdb: shared_fontdb(),
        font_family: "sans-serif".to_string(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(&svg, &opts)
        .map_err(|e| anyhow!("Failed to parse typography SVG: {e}"))?;

    let mut pixmap = Pixmap::new(px_w, px_h)
        .ok_or_else(|| anyhow!("failed to allocate {px_w}x{px_h} typography pixmap"))?;
    resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());

    let (pixel_payload, lines) = match caps.protocol {
        TerminalImageProtocol::Kitty => {
            let png = pixmap
                .encode_png()
                .map_err(|e| anyhow!("Failed to encode typography PNG: {e}"))?;
            let fit_axis = choose_kitty_fit_axis(px_w, px_h, rect.width, rect.height, caps.cell_px);
            (Some(encode_kitty_tui_payload(&png, fit_axis)), Vec::new())
        }
        TerminalImageProtocol::ITerm2 => {
            let png = pixmap
                .encode_png()
                .map_err(|e| anyhow!("Failed to encode typography PNG: {e}"))?;
            (
                Some(encode_iterm2_tui_payload(&png, rect.width, rect.height)),
                Vec::new(),
            )
        }
        TerminalImageProtocol::Sixel => {
            let payload = encode_sixel_rgba(pixmap.data(), px_w, px_h);
            (Some(payload), Vec::new())
        }
        TerminalImageProtocol::Halfblock => {
            let bg = effective_bg.unwrap_or(DEFAULT_PREVIEW_BG_RGB);
            let lines =
                if let Some(img) = image::RgbaImage::from_raw(px_w, px_h, pixmap.data().to_vec()) {
                    let resized = image::imageops::resize(
                        &img,
                        rect.width as u32,
                        (rect.height as u32).saturating_mul(2).max(2),
                        image::imageops::FilterType::Triangle,
                    );
                    render_rgba_to_halfblock_lines(&resized, bg)
                } else {
                    Vec::new()
                };
            (None, lines)
        }
    };

    let placement = pixel_payload
        .as_ref()
        .map(|p| ActivePixelGraphic::new(key.clone(), rect, caps.protocol, p.len()));

    let rendered = RenderedTerminalImage {
        width_px: px_w,
        height_px: px_h,
        cols: rect.width,
        rows: rect.height,
        format_label: format!("Typo ({})", slot.font.label()),
        protocol: caps.protocol,
        lines,
        pixel_payload,
        scroll_backing: None,
    };
    cache.insert(key, rendered);

    Ok(placement)
}

#[cfg(not(feature = "svg-graphics"))]
pub fn render_typo_slot(
    _slot: &TypoSlot<'_>,
    _rect: Rect,
    _caps: TerminalGraphicsCaps,
    _cache: &mut DecodedImageCache,
) -> Result<Option<ActivePixelGraphic>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_typo_svg_escapes_xml_and_includes_accent_and_bg() {
        let mut slot = TypoSlot::heading("A & B <Modern>", (240, 240, 245), Some((28, 30, 38)));
        slot.accent_bar = Some((99, 102, 241));
        slot.badge = Some("RFC-042");

        let svg = build_typo_svg(&slot, 600, 36, slot.bg);
        assert!(svg.contains("A &amp; B &lt;Modern&gt;"));
        assert!(svg.contains("fill=\"rgb(28,30,38)\""));
        assert!(svg.contains("fill=\"rgb(99,102,241)\""));
        assert!(svg.contains("RFC-042"));
    }

    #[test]
    fn halfblock_defaults_to_native_text_fallback() {
        let slot = TypoSlot::heading("Native fallback", (255, 255, 255), Some((20, 20, 24)));
        let caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Halfblock,
            cell_px: (10, 20),
            cell_px_exact: true,
        };
        let mut cache = DecodedImageCache::new();
        let placement = render_typo_slot(&slot, Rect::new(0, 0, 40, 2), caps, &mut cache).unwrap();
        assert!(placement.is_none());
        assert!(cache.is_empty());
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn sixel_and_kitty_render_and_hit_cache() {
        let slot = TypoSlot::heading(
            "Desktop Font Demo · 한글",
            (235, 240, 248),
            Some((30, 32, 42)),
        );
        let rect = Rect::new(4, 2, 48, 2);
        let mut cache = DecodedImageCache::new();

        for proto in [TerminalImageProtocol::Sixel, TerminalImageProtocol::Kitty] {
            let caps = TerminalGraphicsCaps {
                protocol: proto,
                cell_px: (10, 20),
                cell_px_exact: true,
            };
            let p1 = render_typo_slot(&slot, rect, caps, &mut cache)
                .unwrap()
                .expect("pixel placement expected");
            assert_eq!(p1.protocol, proto);
            assert!(p1.payload_len > 32);

            let p2 = render_typo_slot(&slot, rect, caps, &mut cache)
                .unwrap()
                .expect("cached placement expected");
            assert_eq!(p1.cache_key, p2.cache_key);
            assert_eq!(p1.payload_len, p2.payload_len);
        }
    }
}
