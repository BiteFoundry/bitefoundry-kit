//! Selective desktop-grade typography slots rendered via system fonts (`resvg`) and emitted over
//! terminal pixel protocols (Kitty, iTerm2, Sixel) with automatic fallback to native cell text.
//!
//! # Integration Contract for BiteFoundry Apps (v0.8.0)
//! - **Scope**: Fixed, non-scrolling masthead slots only (document/email/page titles). Do not use
//!   for in-flow scrollable headings or body copy.
//! - **Opt-in default**: Gate behind a [`TypographyPreference`] config value (`typography = "off"`
//!   by default).
//! - **Single pixel pipeline**: Share one [`crate::PixelLayerTracker`] and one `desired` slice with
//!   all other inline/preview pixel placements so Kitty `d=A` cleanup never clobbers sibling slots.
//! - **Dedicated cache**: Keep a small separate [`DecodedImageCache::with_limits`] (e.g. `1 MiB, 32`)
//!   so window-resize tiles never evict decoded inline/attachment images.
//! - **Layout parity & copy**: Keep the slot `Rect` height identical in pixel and fallback modes,
//!   and always draw native fallback text into the Ratatui buffer underneath so drag-copy and
//!   headless `insta` snapshots work identically.
//! - **Sixel surface rule**: Only pass `bg: Some(rgb)` when the terminal cells underneath are
//!   painted with a real `Color::Rgb` tonal surface (never guess for `Color::Reset`); Sixel also
//!   requires `caps.cell_px_exact`.
//! - **Overlay & selection safety**: Omit the slot from `desired` whenever a modal, toast, or mouse
//!   selection highlight overlaps its `Rect`.
//! - **Zero-stall startup**: Call [`crate::prewarm_fonts`] once at TUI startup; until fonts finish
//!   loading in the background, [`render_typo_slot`] returns `Ok(None)` immediately (native fallback).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use anyhow::Result;
use ratatui_core::layout::Rect;

use crate::cache::DecodedImageCache;
use crate::protocol::{ActivePixelGraphic, TerminalGraphicsCaps};

#[cfg(feature = "svg-graphics")]
use crate::{
    kitty::{choose_kitty_fit_axis, encode_iterm2_tui_payload, encode_kitty_tui_payload},
    protocol::{
        compute_sixel_safe_pixel_height, TerminalImageProtocol, MAX_RENDER_PX_H, MAX_RENDER_PX_W,
    },
    render::RenderedTerminalImage,
    sixel::encode_sixel_rgba,
    sniff::{prewarm_fonts, try_shared_fontdb},
};

/// Minimum slot height in terminal rows. 1-row slots render smaller than native terminal text
/// and can produce sub-12px Sixel bands.
pub const MIN_TYPO_SLOT_ROWS: u16 = 2;

/// Minimum slot height in pixels required before rasterizing desktop typography.
pub const MIN_TYPO_SLOT_PX_H: u32 = 28;

/// Hard upper cap on input Unicode scalar values shaped per slot (guards against massive
/// untrusted titles stalling shaping/layout).
pub const MAX_TYPO_INPUT_CHARS: usize = 512;

/// Semantic desktop font role with curated cross-platform system font fallback stacks
/// (Windows, macOS, Linux, including Korean/CJK stacks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontRole<'a> {
    /// Modern proportional sans-serif for hero headings and document titles.
    DisplaySans,
    /// Editorial serif for magazine-style headings and mastheads.
    EditorialSerif,
    /// Clean UI sans-serif for compact headers and cards.
    UiSans,
    /// Geometric / humanist condensed sans for dashboards and KPI callouts.
    GeometricSans,
    /// Modern programming monospace rendered at arbitrary display sizes.
    MonoDisplay,
    /// Explicit CSS `font-family` stack (e.g. `"Pretendard, Segoe UI, sans-serif"`).
    Custom(&'a str),
}

impl<'a> FontRole<'a> {
    /// Returns the ordered CSS `font-family` stack for Latin-first text.
    pub fn css_stack(self) -> &'a str {
        match self {
            Self::DisplaySans => {
                "Pretendard, Segoe UI Variable Display, SF Pro Display, Inter, Segoe UI, Malgun Gothic, Apple SD Gothic Neo, Noto Sans CJK KR, Noto Sans, Ubuntu, Liberation Sans, DejaVu Sans, FreeSans, sans-serif"
            }
            Self::EditorialSerif => {
                "Newsreader, Georgia, Charter, Times New Roman, RIDIBatang, Batang, AppleMyungjo, Noto Serif CJK KR, Noto Serif, Liberation Serif, DejaVu Serif, FreeSerif, serif"
            }
            Self::UiSans => {
                "Pretendard, Segoe UI Variable Text, SF Pro Text, Inter, Segoe UI, Malgun Gothic, Noto Sans CJK KR, Noto Sans, Ubuntu, Liberation Sans, DejaVu Sans, FreeSans, sans-serif"
            }
            Self::GeometricSans => {
                "Bahnschrift, Avenir Next, Futura, Trebuchet MS, Malgun Gothic, Apple SD Gothic Neo, Noto Sans CJK KR, Noto Sans, Ubuntu, Liberation Sans, DejaVu Sans, FreeSans, sans-serif"
            }
            Self::MonoDisplay => {
                "Cascadia Code, JetBrains Mono, Fira Code, D2Coding, Consolas, Malgun Gothic, DejaVu Sans Mono, Liberation Mono, Ubuntu Mono, FreeMono, monospace"
            }
            Self::Custom(stack) => stack,
        }
    }

    /// Returns the CJK-prioritized CSS `font-family` stack used when the slot text contains
    /// Korean Hangul, Kana, or CJK ideographs so CJK headings use harmonious weights/styles
    /// instead of falling back to an arbitrary system face.
    pub fn cjk_css_stack(self) -> &'a str {
        match self {
            Self::DisplaySans | Self::UiSans => {
                "Pretendard, Malgun Gothic, Apple SD Gothic Neo, Noto Sans CJK KR, Segoe UI Variable Display, SF Pro Display, Inter, Segoe UI, Noto Sans, Ubuntu, Liberation Sans, DejaVu Sans, FreeSans, sans-serif"
            }
            Self::EditorialSerif => {
                "RIDIBatang, Batang, AppleMyungjo, Noto Serif CJK KR, Newsreader, Georgia, Charter, Times New Roman, Noto Serif, Liberation Serif, DejaVu Serif, FreeSerif, serif"
            }
            Self::GeometricSans => {
                "Pretendard, Malgun Gothic, Apple SD Gothic Neo, Noto Sans CJK KR, Bahnschrift, Avenir Next, Futura, Trebuchet MS, Noto Sans, Ubuntu, Liberation Sans, DejaVu Sans, FreeSans, sans-serif"
            }
            Self::MonoDisplay => {
                "D2Coding, Malgun Gothic, Cascadia Code, JetBrains Mono, Fira Code, Consolas, DejaVu Sans Mono, Liberation Mono, Ubuntu Mono, FreeMono, monospace"
            }
            Self::Custom(stack) => stack,
        }
    }

    /// Returns the effective CSS `font-family` stack for `text` (CJK-first when CJK is present).
    pub fn effective_css_stack(self, text: &str) -> &'a str {
        if contains_cjk(text) {
            self.cjk_css_stack()
        } else {
            self.css_stack()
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

/// Opt-in desktop-font masthead preference (`off` by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum TypographyPreference {
    /// Native cell text only.
    #[default]
    Off,
    /// [`FontRole::DisplaySans`] mastheads.
    Sans,
    /// [`FontRole::EditorialSerif`] mastheads.
    Serif,
}

impl TypographyPreference {
    /// Every preference in [`Self::cycle`] order.
    pub const ALL: &'static [Self] = &[Self::Off, Self::Sans, Self::Serif];

    /// Font role to render mastheads with, or `None` for native cell text.
    pub const fn font_role(self) -> Option<FontRole<'static>> {
        match self {
            Self::Off => None,
            Self::Sans => Some(FontRole::DisplaySans),
            Self::Serif => Some(FontRole::EditorialSerif),
        }
    }

    /// `true` when mastheads render with a desktop font.
    pub const fn is_enabled(self) -> bool {
        self.font_role().is_some()
    }

    /// Next preference in [`Self::ALL`], wrapping to the first.
    pub fn cycle(self) -> Self {
        let index = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    /// Short label for settings and status bars.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Sans => "Sans",
            Self::Serif => "Serif",
        }
    }
}

/// Configuration for a single fixed desktop-typography masthead slot rendered into a terminal
/// cell `Rect`.
#[derive(Debug, Clone)]
pub struct TypoSlot<'a> {
    /// Visible text to render (single line; long titles fade cleanly at the right edge when `bg`
    /// is opaque).
    pub text: &'a str,
    /// Semantic or custom desktop font family stack.
    pub font: FontRole<'a>,
    /// CSS font weight (`400` normal, `600` semibold, `700` bold).
    pub weight: u16,
    /// Render in italic slant when supported by the resolved font face.
    pub italic: bool,
    /// Font height relative to the slot's pixel height (`0.35..=0.90`, default `0.66`).
    pub scale: f32,
    /// Optional letter spacing in pixels (e.g. `-0.4` for tight display headlines).
    pub letter_spacing_px: f32,
    /// Foreground text RGB.
    pub fg: (u8, u8, u8),
    /// Surface background RGB.
    ///
    /// - On **Sixel**, must be `Some(rgb)` matching the exact opaque tonal surface painted beneath
    ///   the slot (if `None`, [`render_typo_slot`] returns `Ok(None)` instead of guessing).
    /// - On **Kitty / iTerm2**, `None` emits a transparent RGBA PNG; `Some(rgb)` fills the slot
    ///   surface and enables a smooth right-edge overflow fade.
    pub bg: Option<(u8, u8, u8)>,
    /// Optional crisp vector left accent bar RGB (3.5px rounded vertical pill).
    pub accent_bar: Option<(u8, u8, u8)>,
    /// Left horizontal inset in pixels.
    pub pad_x_px: f32,
}

impl<'a> TypoSlot<'a> {
    /// Creates a bold display masthead heading slot with sensible defaults.
    pub fn heading(text: &'a str, fg: (u8, u8, u8), bg: Option<(u8, u8, u8)>) -> Self {
        Self {
            text,
            font: FontRole::DisplaySans,
            weight: 700,
            italic: false,
            scale: 0.66,
            letter_spacing_px: -0.4,
            fg,
            bg,
            accent_bar: None,
            pad_x_px: 6.0,
        }
    }

    /// Creates an editorial italic serif masthead/quote slot with an optional accent bar.
    pub fn quote(
        text: &'a str,
        fg: (u8, u8, u8),
        bg: Option<(u8, u8, u8)>,
        accent_bar: Option<(u8, u8, u8)>,
    ) -> Self {
        Self {
            text,
            font: FontRole::EditorialSerif,
            weight: 400,
            italic: true,
            scale: 0.58,
            letter_spacing_px: 0.0,
            fg,
            bg,
            accent_bar,
            pad_x_px: 12.0,
        }
    }
}

/// Returns `true` when `text` contains Korean Hangul, Kana, or CJK unified ideographs.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x1100..=0x11FF
                | 0x3040..=0x30FF
                | 0x3130..=0x318F
                | 0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
        )
    })
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c as u32,
        0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

/// Returns `true` if `c` is supported by our curated desktop-font stacks.
///
/// Emoji, ZWJ/ZWNJ, variation selectors, private-use/non-character codepoints, and exotic scripts
/// return `false` so [`render_typo_slot`] cleanly falls back to native terminal rendering (`Ok(None)`)
/// instead of triggering slow system-wide fallback scans or tofu glyphs.
fn is_supported_typo_char(c: char) -> bool {
    if is_bidi_control(c) || c.is_control() {
        // Stripped or replaced with space during sanitization; never triggers fallback.
        return true;
    }
    let cp = c as u32;
    // Reject ZWJ/ZWNJ, variation selectors, non-characters, surrogates, and astral emoji blocks.
    if matches!(
        cp,
        0x200B..=0x200D
            | 0xFE00..=0xFE0F
            | 0xFDD0..=0xFDEF
            | 0xFFFE..=0xFFFF
            | 0x10000..=0x10FFFF
    ) {
        return false;
    }
    matches!(
        cp,
        // Basic Latin printable
        0x0020..=0x007E
            // Latin-1 Supplement + Latin Extended-A/B
            | 0x00A0..=0x024F
            // Greek & Coptic
            | 0x0370..=0x03FF
            // Cyrillic
            | 0x0400..=0x04FF
            // Hangul Jamo
            | 0x1100..=0x11FF
            // General Punctuation (excluding ZWJ/bidi handled above)
            | 0x2000..=0x206F
            // Currency, Letterlike, Number Forms, Arrows, Math Operators
            | 0x20A0..=0x22FF
            // CJK Symbols/Punctuation, Hiragana, Katakana
            | 0x3000..=0x30FF
            // Hangul Compatibility Jamo
            | 0x3130..=0x318F
            // CJK Extension A & Unified Ideographs
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            // Hangul Syllables
            | 0xAC00..=0xD7AF
            // CJK Compatibility Ideographs
            | 0xF900..=0xFAFF
            // Halfwidth & Fullwidth ASCII/Punctuation
            | 0xFF01..=0xFF60
    )
}

/// Returns `true` when `text` contains emoji, ZWJ sequences, or scripts outside our curated font
/// stacks and should fall back to native terminal rendering (`Ok(None)`).
pub fn has_unsupported_typo_chars(text: &str) -> bool {
    text.chars().any(|c| !is_supported_typo_char(c))
}

/// Resolves the first actually-installed OS font family name matching `role`'s effective stack for
/// `sample_text`. Non-blocking: returns `None` until the shared font database has finished loading.
#[cfg(feature = "svg-graphics")]
pub fn resolve_installed_font_name(role: FontRole<'_>, sample_text: &str) -> Option<String> {
    let db = try_shared_fontdb()?;
    let stack = role.effective_css_stack(sample_text);
    for candidate in stack.split(',').map(str::trim) {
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
pub fn resolve_installed_font_name(_role: FontRole<'_>, _sample_text: &str) -> Option<String> {
    None
}

fn cap_input_chars(text: &str, max_chars: usize) -> &str {
    let cap = max_chars.clamp(1, MAX_TYPO_INPUT_CHARS);
    match text.char_indices().nth(cap) {
        Some((byte_idx, _)) => &text[..byte_idx],
        None => text,
    }
}

/// Computes the deterministic cache key for a typography slot at `(rect, caps)`.
pub fn typo_slot_cache_key(slot: &TypoSlot<'_>, rect: Rect, caps: TerminalGraphicsCaps) -> String {
    let max_chars = (rect.width as usize)
        .saturating_mul(3)
        .clamp(16, MAX_TYPO_INPUT_CHARS);
    let capped = cap_input_chars(slot.text, max_chars);
    let mut hasher = DefaultHasher::new();
    capped.hash(&mut hasher);
    slot.font.effective_css_stack(capped).hash(&mut hasher);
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

fn sanitize_and_escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if is_bidi_control(ch) {
            continue;
        }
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
///
/// Caps input length, strips bidi override controls, and adds a smooth right-edge gradient fade
/// when `effective_bg` is opaque so overflowing titles never slice harshly mid-glyph.
pub fn build_typo_svg(
    slot: &TypoSlot<'_>,
    px_w: u32,
    px_h: u32,
    effective_bg: Option<(u8, u8, u8)>,
) -> String {
    let w = px_w.max(1);
    let h = px_h.max(1);
    let capped = cap_input_chars(slot.text, MAX_TYPO_INPUT_CHARS);
    let scale = slot.scale.clamp(0.35, 0.90);
    let max_fs = ((h as f32) * 0.92).max(1.0);
    let min_fs = 10.0_f32.min(max_fs);
    let font_size = ((h as f32) * scale).clamp(min_fs, max_fs);
    let baseline_y = (h as f32) * 0.5 + font_size * 0.34;
    let font_style = if slot.italic { "italic" } else { "normal" };
    let weight = slot.weight.clamp(100, 900);
    let (fr, fg, fb) = slot.fg;
    let family = sanitize_and_escape_xml(slot.font.effective_css_stack(capped));
    let text = sanitize_and_escape_xml(capped);

    let mut svg = String::with_capacity(512 + text.len());
    svg.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#
    ));

    if let Some((br, bg, bb)) = effective_bg {
        svg.push_str(&format!(
            r#"<defs><linearGradient id="bf-fade" x1="0" y1="0" x2="1" y2="0"><stop offset="0%" stop-color="rgb({br},{bg},{bb})" stop-opacity="0"/><stop offset="100%" stop-color="rgb({br},{bg},{bb})" stop-opacity="1"/></linearGradient></defs>"#
        ));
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

    if effective_bg.is_some() && w >= 48 {
        let fade_w = (w / 6).clamp(16, 36);
        let fade_x = w.saturating_sub(fade_w);
        svg.push_str(&format!(
            r#"<rect x="{fade_x}" y="0" width="{fade_w}" height="{h}" fill="url(#bf-fade)"/>"#
        ));
    }

    svg.push_str("</svg>");
    svg
}

/// Resolves the ordered list of `fontdb::ID` candidates matching `stack` at `(weight, italic)` so
/// `usvg`'s fallback loop ONLY searches faces within the curated CSS stack instead of scanning all
/// system fonts in DB order.
#[cfg(feature = "svg-graphics")]
fn resolve_stack_face_ids(
    db: &resvg::usvg::fontdb::Database,
    stack: &str,
    weight: u16,
    italic: bool,
) -> Vec<resvg::usvg::fontdb::ID> {
    use resvg::usvg::fontdb::{Family, Query, Stretch, Style as DbStyle, Weight};

    let style = if italic {
        DbStyle::Italic
    } else {
        DbStyle::Normal
    };
    let mut ids = Vec::new();

    for raw in stack.split(',').map(str::trim) {
        if raw.is_empty() {
            continue;
        }
        let family = match raw.to_ascii_lowercase().as_str() {
            "sans-serif" => Family::SansSerif,
            "serif" => Family::Serif,
            "monospace" => Family::Monospace,
            "cursive" => Family::Cursive,
            "fantasy" => Family::Fantasy,
            _ => Family::Name(raw),
        };
        let query = Query {
            families: &[family],
            weight: Weight(weight.clamp(100, 900)),
            stretch: Stretch::Normal,
            style,
        };
        if let Some(id) = db.query(&query) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Faces the built-in [`FontRole`] stacks resolve to (Latin and CJK order, regular / semibold /
/// bold, upright and italic): the only faces [`render_typo_slot`] loads for those roles.
#[cfg(feature = "svg-graphics")]
pub(crate) fn curated_stack_face_ids(
    db: &resvg::usvg::fontdb::Database,
) -> Vec<resvg::usvg::fontdb::ID> {
    let mut ids = Vec::new();
    for role in [
        FontRole::DisplaySans,
        FontRole::EditorialSerif,
        FontRole::UiSans,
        FontRole::GeometricSans,
        FontRole::MonoDisplay,
    ] {
        for stack in [role.css_stack(), role.cjk_css_stack()] {
            for weight in [400, 600, 700] {
                for italic in [false, true] {
                    for id in resolve_stack_face_ids(db, stack, weight, italic) {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
            }
        }
    }
    ids
}

/// Rasterizes (or retrieves from `cache`) a [`TypoSlot`] for `rect` under `caps`.
///
/// Returns `Ok(None)` (telling the caller to keep native terminal text) whenever:
/// - `caps.protocol` is not a pixel protocol (`Halfblock`),
/// - `rect.height < MIN_TYPO_SLOT_ROWS` or effective pixel height `< MIN_TYPO_SLOT_PX_H`,
/// - `Sixel` lacks an explicit opaque `slot.bg` or exact `caps.cell_px_exact`,
/// - `slot.text` contains emoji, ZWJ, or unsupported scripts,
/// - or the shared OS font database is still warming up in the background.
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

    if !caps.protocol.is_pixel()
        || rect.width == 0
        || rect.height < MIN_TYPO_SLOT_ROWS
        || slot.text.trim().is_empty()
    {
        return Ok(None);
    }

    // F6 + F13: Never guess a Sixel background RGB or emit unprobed Sixel dimensions.
    if caps.protocol == TerminalImageProtocol::Sixel && (slot.bg.is_none() || !caps.cell_px_exact) {
        return Ok(None);
    }

    let cell_w = caps.cell_px.0.max(1) as u32;
    let cell_h = caps.cell_px.1.max(1) as u32;
    let px_w = (rect.width as u32)
        .saturating_mul(cell_w)
        .clamp(16, MAX_RENDER_PX_W);
    let px_h = if caps.protocol == TerminalImageProtocol::Sixel {
        compute_sixel_safe_pixel_height(rect.height, caps.cell_px.1)
    } else {
        (rect.height as u32).saturating_mul(cell_h)
    };
    // F3: Guard against sub-threshold Sixel heights (avoids panic & unreadable micro text).
    if !(MIN_TYPO_SLOT_PX_H..=MAX_RENDER_PX_H).contains(&px_h) {
        return Ok(None);
    }

    // F5: Cap untrusted title length before script check / shaping.
    let max_chars = (rect.width as usize)
        .saturating_mul(3)
        .clamp(16, MAX_TYPO_INPUT_CHARS);
    let capped_text = cap_input_chars(slot.text, max_chars);

    // F1: Reject emoji, ZWJ, variation selectors, and unsupported scripts cleanly -> native text.
    if has_unsupported_typo_chars(capped_text) {
        return Ok(None);
    }

    // F8: Non-blocking fontdb access. If not warm yet, start background prewarm and return None.
    let Some(fontdb) = try_shared_fontdb() else {
        prewarm_fonts();
        return Ok(None);
    };

    let mut effective_slot = slot.clone();
    effective_slot.text = capped_text;

    let key = typo_slot_cache_key(&effective_slot, rect, caps);
    if let Some(existing) = cache.get(&key) {
        if let Some(payload) = &existing.pixel_payload {
            return Ok(Some(ActivePixelGraphic::new(
                key,
                rect,
                caps.protocol,
                payload.len(),
            )));
        }
        return Ok(None);
    }

    let effective_bg = slot.bg;
    let svg = build_typo_svg(&effective_slot, px_w, px_h, effective_bg);
    let stack = effective_slot.font.effective_css_stack(capped_text);
    let fallback_ids =
        resolve_stack_face_ids(&fontdb, stack, effective_slot.weight, effective_slot.italic);

    let font_resolver = usvg::FontResolver {
        select_font: usvg::FontResolver::default_font_selector(),
        select_fallback: Box::new(move |_c, used_fonts, _db| {
            fallback_ids
                .iter()
                .copied()
                .find(|id| !used_fonts.contains(id))
        }),
    };

    let opts = usvg::Options {
        fontdb,
        font_family: "sans-serif".to_string(),
        font_resolver,
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(&svg, &opts)
        .map_err(|e| anyhow!("Failed to parse typography SVG: {e}"))?;

    let mut pixmap = Pixmap::new(px_w, px_h)
        .ok_or_else(|| anyhow!("failed to allocate {px_w}x{px_h} typography pixmap"))?;
    resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());

    let pixel_payload = match caps.protocol {
        TerminalImageProtocol::Kitty => {
            let png = pixmap
                .encode_png()
                .map_err(|e| anyhow!("Failed to encode typography PNG: {e}"))?;
            let fit_axis = choose_kitty_fit_axis(px_w, px_h, rect.width, rect.height, caps.cell_px);
            encode_kitty_tui_payload(&png, fit_axis)
        }
        TerminalImageProtocol::ITerm2 => {
            let png = pixmap
                .encode_png()
                .map_err(|e| anyhow!("Failed to encode typography PNG: {e}"))?;
            encode_iterm2_tui_payload(&png, rect.width, rect.height)
        }
        TerminalImageProtocol::Sixel => encode_sixel_rgba(pixmap.data(), px_w, px_h),
        TerminalImageProtocol::Halfblock => return Ok(None),
    };

    let placement = ActivePixelGraphic::new(key.clone(), rect, caps.protocol, pixel_payload.len());
    let rendered = RenderedTerminalImage {
        width_px: px_w,
        height_px: px_h,
        cols: rect.width,
        rows: rect.height,
        format_label: format!("Typo ({})", effective_slot.font.label()),
        protocol: caps.protocol,
        lines: Vec::new(),
        pixel_payload: Some(pixel_payload.into()),
        scroll_backing: None,
    };
    cache.insert(key, rendered);

    Ok(Some(placement))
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
    use crate::protocol::TerminalImageProtocol;

    #[test]
    fn build_typo_svg_escapes_xml_strips_bidi_and_adds_fade() {
        let mut slot = TypoSlot::heading(
            "Invoice \u{202E}fdp.exe & <Q4>",
            (240, 240, 245),
            Some((28, 30, 38)),
        );
        slot.accent_bar = Some((99, 102, 241));

        let svg = build_typo_svg(&slot, 600, 36, slot.bg);
        assert!(svg.contains("Invoice fdp.exe &amp; &lt;Q4&gt;"));
        assert!(!svg.contains('\u{202E}'));
        assert!(svg.contains("fill=\"rgb(28,30,38)\""));
        assert!(svg.contains("fill=\"rgb(99,102,241)\""));
        assert!(svg.contains("url(#bf-fade)"));
    }

    #[test]
    fn emoji_and_zwj_fall_back_to_native_text() {
        assert!(has_unsupported_typo_chars("🚀 Launch Plan"));
        assert!(has_unsupported_typo_chars("👨‍👩‍👧‍👦 family 한글"));
        assert!(has_unsupported_typo_chars("bad\u{FDD0}char"));
        assert!(!has_unsupported_typo_chars(
            "터미널에서 데스크톱 폰트 쓰기 · RFC-042"
        ));

        let slot = TypoSlot::heading("🚀 Launch Plan", (255, 255, 255), Some((20, 20, 24)));
        let caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (10, 20),
            cell_px_exact: true,
        };
        let mut cache = DecodedImageCache::new();
        let placement = render_typo_slot(&slot, Rect::new(0, 0, 40, 2), caps, &mut cache).unwrap();
        assert!(placement.is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn sixel_rejects_missing_bg_unprobed_cell_px_and_tiny_slots_without_panic() {
        let caps_exact = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (10, 20),
            cell_px_exact: true,
        };
        let caps_inexact = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (10, 20),
            cell_px_exact: false,
        };
        let caps_tiny = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (5, 10),
            cell_px_exact: true,
        };
        let mut cache = DecodedImageCache::new();

        // F6: Sixel with bg: None -> Ok(None)
        let no_bg = TypoSlot::heading("Reset surface", (240, 240, 240), None);
        assert!(
            render_typo_slot(&no_bg, Rect::new(0, 0, 40, 2), caps_exact, &mut cache)
                .unwrap()
                .is_none()
        );

        // F13: Sixel with cell_px_exact: false -> Ok(None)
        let with_bg = TypoSlot::heading("Inexact cell", (240, 240, 240), Some((28, 30, 38)));
        assert!(
            render_typo_slot(&with_bg, Rect::new(0, 0, 40, 2), caps_inexact, &mut cache)
                .unwrap()
                .is_none()
        );

        // F3: Sixel with tiny 1-row or sub-28px slot -> Ok(None), never panics
        assert!(
            render_typo_slot(&with_bg, Rect::new(0, 0, 40, 1), caps_tiny, &mut cache)
                .unwrap()
                .is_none()
        );
        assert!(
            render_typo_slot(&with_bg, Rect::new(0, 0, 40, 2), caps_tiny, &mut cache)
                .unwrap()
                .is_none()
        );
        // Direct build_typo_svg on 6px height also never panics
        let tiny_svg = build_typo_svg(&with_bg, 200, 6, with_bg.bg);
        assert!(tiny_svg.contains("<svg"));
    }

    #[test]
    fn typography_preference_defaults_off_and_cycles_through_all() {
        use TypographyPreference::{Off, Sans, Serif};
        assert_eq!(TypographyPreference::default(), Off);
        let mut pref = Off;
        let mut seen = Vec::new();
        for _ in TypographyPreference::ALL {
            seen.push(pref);
            pref = pref.cycle();
        }
        assert_eq!(seen, TypographyPreference::ALL);
        assert_eq!(pref, Off);

        assert_eq!(Off.font_role(), None);
        assert_eq!(Sans.font_role(), Some(FontRole::DisplaySans));
        assert_eq!(Serif.font_role(), Some(FontRole::EditorialSerif));
        let flags: Vec<_> = TypographyPreference::ALL
            .iter()
            .map(|p| (p.is_enabled(), p.label()))
            .collect();
        assert_eq!(flags, [(false, "Off"), (true, "Sans"), (true, "Serif")]);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn typography_preference_round_trips_lowercase_names() {
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        struct Config {
            typography: TypographyPreference,
        }
        for (pref, name) in [
            (TypographyPreference::Off, "off"),
            (TypographyPreference::Sans, "sans"),
            (TypographyPreference::Serif, "serif"),
        ] {
            let text = format!("typography = \"{name}\"\n");
            let config: Config = toml::from_str(&text).unwrap();
            assert_eq!(config, Config { typography: pref });
            assert_eq!(toml::to_string(&config).unwrap(), text);
        }
        assert!(toml::from_str::<Config>("typography = \"on\"").is_err());
    }

    #[test]
    fn halfblock_always_falls_back_to_native_text() {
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
    fn korean_stack_stays_in_curated_families_and_200k_input_is_capped() {
        // Ensure shared fontdb is loaded synchronously for deterministic unit testing.
        let db = crate::sniff::shared_fontdb();

        let stack = FontRole::DisplaySans.effective_css_stack("터미널에서 데스크톱 폰트 쓰기");
        assert!(stack.starts_with("Pretendard, Malgun Gothic"));

        let ids = resolve_stack_face_ids(&db, stack, 700, false);
        assert!(
            !ids.is_empty(),
            "expected at least one installed font in DisplaySans stack"
        );
        // Every resolved fallback candidate must belong to the requested stack (never Batang for DisplaySans)
        for id in &ids {
            let face = db.face(*id).unwrap();
            let fams: Vec<&str> = face.families.iter().map(|(f, _)| f.as_str()).collect();
            assert!(
                !fams.iter().any(|f| f.eq_ignore_ascii_case("Batang")),
                "DisplaySans fallback must never select Batang: {fams:?}"
            );
        }

        // F5: 200,000-char untrusted input is capped and renders quickly (<2s even in debug)
        let huge = "A".repeat(200_000);
        let slot = TypoSlot::heading(&huge, (235, 240, 248), Some((30, 32, 42)));
        let rect = Rect::new(4, 2, 48, 2);
        let caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (10, 20),
            cell_px_exact: true,
        };
        let mut cache = DecodedImageCache::new();
        let t0 = std::time::Instant::now();
        let p = render_typo_slot(&slot, rect, caps, &mut cache)
            .unwrap()
            .expect("capped long title should still render");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "200k-char title took too long: {:?}",
            t0.elapsed()
        );
        assert!(p.payload_len > 32);
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn only_curated_stack_font_files_share_mapped_data() {
        use resvg::usvg::fontdb::Source;

        let db = crate::sniff::shared_fontdb();
        let mut curated_files = Vec::new();
        for id in curated_stack_face_ids(&db) {
            match &db.face(id).unwrap().source {
                Source::SharedFile(path, _) => curated_files.push(path.clone()),
                other => panic!("curated face must use shared mapped data, got {other:?}"),
            }
        }
        // Every other system face stays a lazy `Source::File`: nothing outside the stacks is mapped.
        for face in db.faces() {
            if let Source::SharedFile(path, _) = &face.source {
                assert!(
                    curated_files.contains(path),
                    "non-curated font file was mapped: {}",
                    path.display()
                );
            }
        }
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn sixel_and_kitty_render_and_hit_cache() {
        let _ = crate::sniff::shared_fontdb();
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
