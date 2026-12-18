//! Raster/SVG/HTML content sniffing, `data:image/*` URI decoding, and optional SVG rasterization.

use std::sync::Arc;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::{STANDARD as B64_STANDARD, STANDARD_NO_PAD as B64_NO_PAD};
use base64::Engine as _;

use crate::protocol::FitBox;

/// Maximum decoded byte size accepted for `data:image/*` URIs (8 MiB).
const MAX_DATA_URI_BYTES: usize = 8 * 1024 * 1024;

#[cfg(feature = "svg-graphics")]
const MAX_SVG_RASTER_DIM_PX: u32 = 2048;

fn ascii_lower_trimmed_prefix(bytes: &[u8], max_len: usize) -> String {
    let mut slice = bytes;
    if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
        slice = &slice[3..];
    }
    while let Some(&b) = slice.first() {
        if b.is_ascii_whitespace() {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    let take = slice.len().min(max_len);
    slice[..take]
        .iter()
        .map(|&b| (b as char).to_ascii_lowercase())
        .collect()
}

/// Returns `true` if `bytes` appear to be an SVG XML document (`<svg ...>` or `<?xml ...><svg ...>`).
pub fn looks_like_svg_bytes(bytes: &[u8]) -> bool {
    let head = ascii_lower_trimmed_prefix(bytes, 1024);
    if head.is_empty() || !head.starts_with('<') {
        return false;
    }
    let has_svg_tag = |s: &str| {
        let mut rest = s;
        while let Some(pos) = rest.find("<svg") {
            let after = &rest[pos + 4..];
            if after.is_empty()
                || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            {
                return true;
            }
            rest = &rest[pos + 4..];
        }
        false
    };
    if let Some(after) = head.strip_prefix("<svg") {
        return after.is_empty()
            || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/');
    }
    (head.starts_with("<?xml") || head.starts_with("<!doctype svg") || head.starts_with("<!--"))
        && has_svg_tag(&head)
}

/// Returns `true` if `bytes` appear to be an HTML/XHTML document rather than raster image data.
pub fn looks_like_html_bytes(bytes: &[u8]) -> bool {
    if looks_like_svg_bytes(bytes) {
        return false;
    }
    let head = ascii_lower_trimmed_prefix(bytes, 512);
    if head.is_empty() || !head.starts_with('<') {
        return false;
    }
    if head.starts_with("<!doctype html")
        || head.starts_with("<html")
        || head.starts_with("<head")
        || head.starts_with("<body")
        || head.starts_with("<title")
        || head.starts_with("<meta")
        || head.starts_with("<script")
        || head.starts_with("<div")
        || head.starts_with("<p>")
        || head.starts_with("<p ")
    {
        return true;
    }
    if head.starts_with("<!--") || head.starts_with("<?xml") {
        return head.contains("<!doctype html") || head.contains("<html");
    }
    false
}

/// Returns `true` if `bytes` have a valid raster image magic header (PNG/JPEG/GIF/WebP/BMP)
/// and are not spoofed HTML or SVG markup.
pub fn is_safe_raster_image(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || looks_like_html_bytes(bytes) || looks_like_svg_bytes(bytes) {
        return false;
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return true;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return true;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return true;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    if bytes.starts_with(b"BM") && bytes.len() >= 14 {
        return true;
    }
    false
}

pub(crate) fn reject_html_bytes(bytes: &[u8]) -> Result<()> {
    if looks_like_html_bytes(bytes) {
        bail!("Received HTML document instead of raster image data");
    }
    Ok(())
}

/// Validates that `bytes` represent a supported raster image (or SVG when `svg-graphics` is enabled),
/// explicitly rejecting HTML documents with a clear diagnostic error.
pub fn validate_raster_image_bytes(bytes: &[u8]) -> Result<()> {
    if is_safe_raster_image(bytes) {
        return Ok(());
    }
    if looks_like_svg_bytes(bytes) {
        #[cfg(feature = "svg-graphics")]
        {
            return Ok(());
        }
        #[cfg(not(feature = "svg-graphics"))]
        {
            bail!(
                "SVG rasterization is disabled in this build (rebuild with `--features svg-graphics`)"
            );
        }
    }
    if looks_like_html_bytes(bytes) {
        bail!("Content is HTML rather than a raster image (open in interactive HTML viewer)");
    }
    bail!("Failed to decode image: unsupported or invalid raster image header")
}

/// Returns `true` if a MIME type or filename looks like a supported image
/// (`png`, `jpeg`, `jpg`, `gif`, `webp`, `bmp`, `svg`).
/// Explicitly rejects HTML (`.html`, `.htm`, `.xhtml`, `text/html`, `application/xhtml+xml`).
pub fn is_image_mime_or_name(content_type: &str, file_name: Option<&str>) -> bool {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    if matches!(ct.as_str(), "text/html" | "application/xhtml+xml") {
        return false;
    }
    if let Some(name) = file_name {
        let base = name
            .split(['#', '?'])
            .next()
            .unwrap_or(name)
            .trim()
            .to_ascii_lowercase();
        if base.ends_with(".html") || base.ends_with(".htm") || base.ends_with(".xhtml") {
            return false;
        }
        if base.ends_with(".png")
            || base.ends_with(".jpg")
            || base.ends_with(".jpeg")
            || base.ends_with(".gif")
            || base.ends_with(".webp")
            || base.ends_with(".bmp")
            || base.ends_with(".svg")
        {
            return true;
        }
    }
    matches!(
        ct.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/svg+xml"
            | "hostedcontent"
    )
}

/// Returns `true` if an attachment's MIME type or filename represents an image (including `.svg`/`.svgz`),
/// while explicitly rejecting HTML/XHTML attachments.
pub fn is_image_attachment(mime_type: &str, filename: &str) -> bool {
    let m_base = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(m_base.as_str(), "text/html" | "application/xhtml+xml") || m_base.contains("html") {
        return false;
    }

    let f = filename.trim().to_ascii_lowercase();
    if f.ends_with(".html") || f.ends_with(".htm") || f.ends_with(".xhtml") {
        return false;
    }

    if m_base == "image/svg+xml" || m_base.starts_with("image/") {
        return true;
    }
    f.ends_with(".png")
        || f.ends_with(".jpg")
        || f.ends_with(".jpeg")
        || f.ends_with(".gif")
        || f.ends_with(".webp")
        || f.ends_with(".svg")
        || f.ends_with(".svgz")
}

/// Decodes a `data:image/*` URI into `(raw_bytes, mime)`, enforcing the 8 MiB limit and
/// verifying magic bytes so spoofed HTML/script payloads are rejected.
pub fn decode_data_image_uri(uri: &str) -> Result<(Vec<u8>, String)> {
    let trimmed = uri.trim();
    if trimmed.len() < 5 || !trimmed.as_bytes()[..5].eq_ignore_ascii_case(b"data:") {
        bail!("malformed data: URI");
    }
    if trimmed.len() > MAX_DATA_URI_BYTES * 2 {
        bail!("data:image URI exceeds maximum allowed size");
    }
    let Some((meta, payload)) = trimmed[5..].split_once(',') else {
        bail!("malformed data: URI (missing comma separator)");
    };
    let mut parts = meta.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let is_svg = mime == "image/svg+xml";

    #[cfg(not(feature = "svg-graphics"))]
    if is_svg {
        bail!(
            "SVG image preview is disabled in this build (rebuild with `--features svg-graphics`)"
        );
    }

    if !matches!(
        mime.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/x-ms-bmp"
            | "image/svg+xml"
    ) {
        bail!("unsupported data URI MIME type: {mime}");
    }

    let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let bytes = if is_base64 {
        let compact: String = payload
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if compact.len() > (MAX_DATA_URI_BYTES * 4) / 3 + 16 {
            bail!("base64 data URI payload exceeds 8 MiB limit");
        }
        B64_STANDARD
            .decode(compact.as_bytes())
            .or_else(|_| B64_NO_PAD.decode(compact.as_bytes()))
            .context("invalid base64 payload in data URI")?
    } else {
        #[cfg(not(feature = "svg-graphics"))]
        {
            bail!("non-base64 data:image URI requires the `svg-graphics` feature");
        }
        #[cfg(feature = "svg-graphics")]
        {
            percent_decode_bytes(payload)
        }
    };

    if bytes.is_empty() {
        bail!("empty data:image payload");
    }
    if bytes.len() > MAX_DATA_URI_BYTES {
        bail!("decoded data:image payload exceeds 8 MiB limit");
    }

    if is_svg {
        if !looks_like_svg_bytes(&bytes) {
            bail!("data:image/svg+xml payload failed SVG verification");
        }
    } else if !is_safe_raster_image(&bytes) {
        bail!("data:{mime} payload failed raster magic verification");
    }

    Ok((bytes, mime))
}

#[cfg(feature = "svg-graphics")]
fn percent_decode_bytes(input: &str) -> Vec<u8> {
    fn hex_val(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }

    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(hi), Some(lo)) = (hex_val(raw[i + 1]), hex_val(raw[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

#[cfg(feature = "svg-graphics")]
static FONTDB: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> = std::sync::OnceLock::new();

#[cfg(feature = "svg-graphics")]
pub(crate) fn shared_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    Arc::clone(FONTDB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        // Without shared data, usvg re-reads and copies the whole font file on every text
        // render (24 MB per Korean typography slot). Only the curated stacks are mapped.
        for id in crate::typography::curated_stack_face_ids(&db) {
            // SAFETY: maps an installed OS font file read-only; the mapping stays valid because
            // system font files are not truncated or rewritten in place while the process runs.
            let _ = unsafe { db.make_shared_face_data(id) };
        }
        Arc::new(db)
    }))
}

#[cfg(feature = "svg-graphics")]
static EMPTY_FONTDB: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> =
    std::sync::OnceLock::new();

/// `true` when `bytes` may draw text: gzip or non-UTF-8 input, a `<text` / `:text` element,
/// or a nested `data:image/svg` document. Other SVGs render without scanning system fonts.
#[cfg(feature = "svg-graphics")]
fn svg_needs_fonts(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0x1F, 0x8B]) || std::str::from_utf8(bytes).is_err() {
        return true;
    }
    [&b"<text"[..], b":text", b"data:image/svg"]
        .iter()
        .any(|needle| {
            bytes
                .windows(needle.len())
                .any(|w| w.eq_ignore_ascii_case(needle))
        })
}

#[cfg(feature = "svg-graphics")]
pub(crate) fn try_shared_fontdb() -> Option<Arc<resvg::usvg::fontdb::Database>> {
    FONTDB.get().cloned()
}

/// Spawns a one-shot background thread to populate the shared OS font database so the first
/// [`crate::render_typo_slot`] call never stalls the TUI main thread.
pub fn prewarm_fonts() {
    #[cfg(feature = "svg-graphics")]
    {
        use std::sync::Once;
        static PREWARM: Once = Once::new();
        PREWARM.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("bf-fontdb-prewarm".to_string())
                .spawn(|| {
                    let _ = shared_fontdb();
                });
        });
    }
}

/// Loads the shared system font database on the calling thread, for one-shot renders that cannot
/// wait for [`prewarm_fonts`]. Returns `true` once fonts are ready; `false` without the
/// `svg-graphics` feature.
pub fn warm_fonts_blocking() -> bool {
    #[cfg(feature = "svg-graphics")]
    {
        let _ = shared_fontdb();
        true
    }
    #[cfg(not(feature = "svg-graphics"))]
    {
        false
    }
}

/// Returns `true` once the shared system font database has finished loading.
pub fn fonts_ready() -> bool {
    #[cfg(feature = "svg-graphics")]
    {
        FONTDB.get().is_some()
    }
    #[cfg(not(feature = "svg-graphics"))]
    {
        false
    }
}

#[cfg(feature = "svg-graphics")]
fn ensure_svg_xmlns(svg_bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if svg_bytes.starts_with(&[0x1F, 0x8B]) {
        return std::borrow::Cow::Borrowed(svg_bytes);
    }
    let Ok(text) = std::str::from_utf8(svg_bytes) else {
        return std::borrow::Cow::Borrowed(svg_bytes);
    };

    let lower = text.to_ascii_lowercase();
    let Some(svg_pos) = lower.find("<svg") else {
        return std::borrow::Cow::Borrowed(svg_bytes);
    };
    let after_tag = svg_pos + 4;
    if let Some(&b) = lower.as_bytes().get(after_tag) {
        if !b.is_ascii_whitespace() && b != b'>' && b != b'/' {
            return std::borrow::Cow::Borrowed(svg_bytes);
        }
    }

    let Some(close_rel) = lower[svg_pos..].find('>') else {
        return std::borrow::Cow::Borrowed(svg_bytes);
    };
    let open_tag_lower = &lower[svg_pos..svg_pos + close_rel];
    let needs_xmlns = !open_tag_lower.contains("xmlns=");
    let needs_xlink = lower.contains("xlink:href") && !open_tag_lower.contains("xmlns:xlink=");

    if !needs_xmlns && !needs_xlink {
        return std::borrow::Cow::Borrowed(svg_bytes);
    }

    let mut out = String::with_capacity(text.len() + 80);
    out.push_str(&text[..after_tag]);
    if needs_xmlns {
        out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
    if needs_xlink {
        out.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }
    out.push_str(&text[after_tag..]);
    std::borrow::Cow::Owned(out.into_bytes())
}

#[cfg(feature = "svg-graphics")]
fn svg_raster_bounds(fit: FitBox, cell_px: (u16, u16)) -> (u32, u32) {
    let zoom = fit.zoom_pct.clamp(25, 300) as u32;
    let max_w = (fit.view_cols.max(4) as u32)
        .saturating_mul(cell_px.0.max(1) as u32)
        .saturating_mul(zoom)
        / 100;
    let max_h = if fit.scrollable {
        MAX_SVG_RASTER_DIM_PX
    } else {
        (fit.view_rows.max(2) as u32)
            .saturating_mul(cell_px.1.max(1) as u32)
            .saturating_mul(zoom)
            / 100
    };
    (
        max_w.clamp(64, MAX_SVG_RASTER_DIM_PX),
        max_h.clamp(64, MAX_SVG_RASTER_DIM_PX),
    )
}

/// `<image href>` resolver: only `data:` payloads resolve (local paths never do), capped at
/// [`MAX_DATA_URI_BYTES`], uncompressed, and at most [`MAX_SVG_RASTER_DIM_PX`] on each side.
#[cfg(feature = "svg-graphics")]
fn resolve_svg_data_href(
    mime: &str,
    data: Arc<Vec<u8>>,
    opts: &resvg::usvg::Options,
) -> Option<resvg::usvg::ImageKind> {
    use resvg::usvg::{ImageHrefResolver, ImageKind};

    if data.len() > MAX_DATA_URI_BYTES || data.starts_with(&[0x1f, 0x8b]) {
        return None;
    }
    if mime != "image/svg+xml" {
        validate_raster_image_bytes(&data).ok()?;
        let (w, h) = image::ImageReader::new(std::io::Cursor::new(data.as_slice()))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        if w > MAX_SVG_RASTER_DIM_PX || h > MAX_SVG_RASTER_DIM_PX {
            return None;
        }
    }
    let kind = (ImageHrefResolver::default_data_resolver())(mime, data, opts)?;
    if let ImageKind::SVG(tree) = &kind {
        let max = MAX_SVG_RASTER_DIM_PX as f32;
        let fits = |v: f32| v.is_finite() && v > 0.0 && v.ceil() <= max;
        if !(fits(tree.size().width()) && fits(tree.size().height())) {
            return None;
        }
    }
    Some(kind)
}

#[cfg(feature = "svg-graphics")]
pub(crate) fn rasterize_svg_png(
    bytes: &[u8],
    fit: FitBox,
    cell_px: (u16, u16),
) -> Result<Arc<[u8]>> {
    use anyhow::anyhow;
    use resvg::tiny_skia::{Pixmap, Transform};
    use resvg::usvg;

    if bytes.is_empty() {
        bail!("empty SVG input");
    }
    let (max_px_w, max_px_h) = svg_raster_bounds(fit, cell_px);
    let normalized = ensure_svg_xmlns(bytes);
    let fontdb = if svg_needs_fonts(bytes) {
        shared_fontdb()
    } else {
        Arc::clone(EMPTY_FONTDB.get_or_init(|| Arc::new(resvg::usvg::fontdb::Database::new())))
    };
    let opts = usvg::Options {
        resources_dir: None,
        fontdb,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(resolve_svg_data_href),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data_nested(&normalized, &opts)
        .map_err(|e| anyhow!("Failed to rasterize SVG image: {e}"))?;

    let src_size = tree.size();
    let src_w = src_size.width();
    let src_h = src_size.height();
    if src_w <= 0.0 || src_h <= 0.0 || !src_w.is_finite() || !src_h.is_finite() {
        bail!("SVG has invalid dimensions ({src_w}x{src_h})");
    }

    let cap_w = max_px_w.clamp(1, MAX_SVG_RASTER_DIM_PX) as f32;
    let cap_h = max_px_h.clamp(1, MAX_SVG_RASTER_DIM_PX) as f32;
    let scale = (cap_w / src_w).min(cap_h / src_h).min(1.0);

    let out_w = (src_w * scale)
        .round()
        .clamp(1.0, MAX_SVG_RASTER_DIM_PX as f32) as u32;
    let out_h = (src_h * scale)
        .round()
        .clamp(1.0, MAX_SVG_RASTER_DIM_PX as f32) as u32;

    let mut pixmap = Pixmap::new(out_w, out_h)
        .ok_or_else(|| anyhow!("failed to allocate {out_w}x{out_h} pixmap"))?;
    let sx = out_w as f32 / src_w;
    let sy = out_h as f32 / src_h;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    let png = pixmap
        .encode_png()
        .map_err(|e| anyhow!("Failed to encode rasterized SVG PNG: {e}"))?;
    Ok(Arc::from(png))
}

#[cfg(not(feature = "svg-graphics"))]
pub(crate) fn rasterize_svg_png(
    _bytes: &[u8],
    _fit: FitBox,
    _cell_px: (u16, u16),
) -> Result<Arc<[u8]>> {
    bail!(
        "SVG image preview requires the `svg-graphics` feature (rebuild with `--features svg-graphics`)"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn non_ascii_prefix_is_not_a_data_uri() {
        assert!(super::decode_data_image_uri("한글").is_err());
    }

    #[test]
    fn warm_fonts_blocking_loads_fonts_only_with_svg_graphics() {
        let warmed = super::warm_fonts_blocking();
        assert_eq!(warmed, cfg!(feature = "svg-graphics"));
        assert_eq!(super::fonts_ready(), warmed);
    }

    #[cfg(feature = "svg-graphics")]
    fn red_png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[cfg(feature = "svg-graphics")]
    fn red_svg(w: u32, h: u32) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="red"/></svg>"#
        )
    }

    /// Highest alpha in a rasterized 10x10 `<svg>` holding one `<image href=...>`.
    #[cfg(feature = "svg-graphics")]
    fn image_href_alpha(href: &str) -> u8 {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="{href}" width="10" height="10"/></svg>"#
        );
        let fit = crate::protocol::FitBox::fixed(40, 20);
        let png = super::rasterize_svg_png(svg.as_bytes(), fit, (8, 16)).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        img.pixels().map(|p| p.0[3]).max().unwrap()
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn rasterize_svg_png_ignores_local_file_hrefs_and_huge_nested_svg() {
        use base64::Engine as _;
        // Rasters are never drawn (resvg is built without `raster-images`), so a local SVG file
        // is what makes a resolved path visible.
        let path = std::env::temp_dir().join(format!("bf-media-href-{}.svg", std::process::id()));
        std::fs::write(&path, red_svg(4, 4)).unwrap();
        let direct = image_href_alpha(&path.display().to_string());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(direct, 0);

        let data_svg = |w| {
            format!(
                "data:image/svg+xml;base64,{}",
                super::B64_STANDARD.encode(red_svg(w, 4))
            )
        };
        assert_eq!(image_href_alpha(&data_svg(4)), 255);
        assert_eq!(
            image_href_alpha(&data_svg(super::MAX_SVG_RASTER_DIM_PX + 1)),
            0
        );
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn svg_data_href_resolver_rejects_gzip_oversized_and_huge_images() {
        use super::{resolve_svg_data_href, MAX_DATA_URI_BYTES, MAX_SVG_RASTER_DIM_PX};
        use std::sync::Arc;

        let opts = resvg::usvg::Options::default();
        let resolves = |mime: &str, data: Vec<u8>| {
            resolve_svg_data_href(mime, Arc::new(data), &opts).is_some()
        };
        assert!(resolves("image/png", red_png(4, 4)));
        assert!(resolves("image/svg+xml", red_svg(4, 4).into_bytes()));
        assert!(!resolves(
            "image/png",
            red_png(MAX_SVG_RASTER_DIM_PX + 1, 4)
        ));
        assert!(!resolves(
            "image/png",
            red_png(4, MAX_SVG_RASTER_DIM_PX + 1)
        ));
        assert!(!resolves(
            "image/png",
            b"<html><body>not an image</body></html>".to_vec()
        ));
        assert!(!resolves(
            "image/svg+xml",
            red_svg(4, MAX_SVG_RASTER_DIM_PX + 1).into_bytes()
        ));
        assert!(!resolves(
            "image/svg+xml",
            [&[0x1f, 0x8b][..], red_svg(4, 4).as_bytes()].concat()
        ));
        let mut big = red_png(4, 4);
        big.resize(MAX_DATA_URI_BYTES + 1, 0);
        assert!(!resolves("image/png", big));
    }

    #[cfg(feature = "svg-graphics")]
    #[test]
    fn svg_needs_fonts_only_for_text_gzip_nested_svg_or_non_utf8() {
        use super::svg_needs_fonts;

        assert!(!svg_needs_fonts(
            br#"<svg width="10" height="10"><rect width="10" height="10"/><circle r="2"/></svg>"#
        ));
        for svg in [
            &br#"<svg><text x="1" y="9">Hi</text></svg>"#[..],
            br#"<svg><TEXT x="1" y="9">Hi</TEXT></svg>"#,
            br#"<svg:svg xmlns:svg="http://www.w3.org/2000/svg"><svg:text>Hi</svg:text></svg:svg>"#,
            br#"<svg><image href="data:image/svg+xml;base64,PHN2Zz48dGV4dD5IaTwvdGV4dD48L3N2Zz4="/></svg>"#,
            &[0x1F, 0x8B, 0x08, 0x00],
            b"<svg>\xFF</svg>",
        ] {
            assert!(svg_needs_fonts(svg), "{}", String::from_utf8_lossy(svg));
        }
    }
}
