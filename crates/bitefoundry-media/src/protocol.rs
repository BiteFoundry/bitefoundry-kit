//! Core protocol enums, sizing contracts, cell-pixel math, color conversion, and cache keys.

use std::fmt::{self, Write as _};
use std::io;
use std::str::FromStr;
use std::time::Duration;

use ratatui_core::{layout::Rect, style::Color};

/// Environment variables checked in precedence order for terminal image protocol overrides.
///
/// Generic `BITEFOUNDRY_*` takes top precedence; app-specific variables override the legacy
/// `TEAMS_IMAGE_PROTOCOL` fallback, and `SHAREPOINT_*` overrides `ONEDRIVE_*`.
pub const ENV_PROTOCOL_KEYS: &[&str] = &[
    "BITEFOUNDRY_IMAGE_PROTOCOL",
    "DOCX_IMAGE_PROTOCOL",
    "OBSIDIAN_IMAGE_PROTOCOL",
    "ATLASSIAN_IMAGE_PROTOCOL",
    "OUTLOOK_IMAGE_PROTOCOL",
    "ONENOTE_IMAGE_PROTOCOL",
    "SHAREPOINT_IMAGE_PROTOCOL",
    "ONEDRIVE_IMAGE_PROTOCOL",
    "NOTION_IMAGE_PROTOCOL",
    "TEAMS_IMAGE_PROTOCOL",
];

/// Environment variables checked in precedence order for cell pixel size (`WxH`) overrides.
pub const ENV_CELL_PX_KEYS: &[&str] = &[
    "BITEFOUNDRY_CELL_PIXEL_SIZE",
    "DOCX_CELL_PIXEL_SIZE",
    "OBSIDIAN_CELL_PIXEL_SIZE",
    "ATLASSIAN_CELL_PIXEL_SIZE",
    "OUTLOOK_CELL_PIXEL_SIZE",
    "ONENOTE_CELL_PIXEL_SIZE",
    "SHAREPOINT_CELL_PIXEL_SIZE",
    "ONEDRIVE_CELL_PIXEL_SIZE",
    "NOTION_CELL_PIXEL_SIZE",
    "TEAMS_CELL_PIXEL_SIZE",
];

/// Upper memory budget (8 MiB) for decoded terminal inline image caches.
pub const MAX_IMAGE_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// Default maximum entry count for [`crate::DecodedImageCache`].
pub const DEFAULT_MAX_IMAGE_CACHE_ENTRIES: usize = 64;

/// Default dark background RGB (`#1E1F22`) used for alpha compositing when no theme color is passed.
pub const DEFAULT_PREVIEW_BG_RGB: (u8, u8, u8) = (0x1E, 0x1F, 0x22);

/// Fixed Kitty graphics image ID used by TUI preview overlays so prior placements can be cleanly deleted.
pub const KITTY_PREVIEW_IMAGE_ID: u32 = 4242;

/// Platform default cell pixel dimensions `(width, height)` when probing or `TIOCGWINSZ` is unavailable.
#[cfg(windows)]
pub const DEFAULT_FALLBACK_CELL_PX: (u16, u16) = (10, 20);

/// Platform default cell pixel dimensions `(width, height)` when probing or `TIOCGWINSZ` is unavailable.
#[cfg(not(windows))]
pub const DEFAULT_FALLBACK_CELL_PX: (u16, u16) = (8, 16);

/// Maximum rendered pixel width for high-DPI pixel protocols.
pub const MAX_RENDER_PX_W: u32 = 4096;

/// Maximum rendered pixel height for high-DPI pixel protocols.
pub const MAX_RENDER_PX_H: u32 = 8192;

/// Maximum pixel count budget for Sixel quantization & transmission.
pub const MAX_SIXEL_PIXELS: u64 = 4_000_000;

/// Maximum lookup cache size reported by Sixel quantization stats.
pub const MAX_QUANT_LOOKUP_CACHE: usize = 16_384;

pub(crate) const MAX_ITERM2_RAW_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(150);
pub(crate) const PROBE_TIMEOUT_SSH: Duration = Duration::from_millis(800);
pub(crate) const MAX_HALFBLOCK_COLS: u32 = 512;
pub(crate) const MAX_HALFBLOCK_SUBROWS: u32 = 2048;

/// Writes one terminal command, doubling each ESC once inside a tmux DCS.
/// Emit pane-local cursor movements separately before calling this function.
pub fn write_tmux_passthrough(
    out: &mut impl io::Write,
    raw: &[u8],
    passthrough: bool,
) -> io::Result<()> {
    if !passthrough {
        return out.write_all(raw);
    }
    out.write_all(b"\x1bPtmux;")?;
    for part in raw.split_inclusive(|&byte| byte == 0x1b) {
        out.write_all(part)?;
        if part.last() == Some(&0x1b) {
            out.write_all(b"\x1b")?;
        }
    }
    out.write_all(b"\x1b\\")
}

/// Terminal image rendering protocol preference (`auto` detects Kitty / iTerm2 / Sixel / Halfblock).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum ImageProtocolPreference {
    #[default]
    Auto,
    Kitty,
    #[cfg_attr(feature = "serde", serde(alias = "iterm"))]
    Iterm2,
    Sixel,
    #[cfg_attr(feature = "serde", serde(alias = "halfblocks", alias = "ansi"))]
    Halfblock,
}

impl ImageProtocolPreference {
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "kitty" => Some(Self::Kitty),
            "iterm2" | "iterm" => Some(Self::Iterm2),
            "sixel" => Some(Self::Sixel),
            "halfblock" | "halfblocks" | "ansi" => Some(Self::Halfblock),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Kitty => "kitty",
            Self::Iterm2 => "iterm2",
            Self::Sixel => "sixel",
            Self::Halfblock => "halfblock",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Kitty => "Kitty",
            Self::Iterm2 => "iTerm2",
            Self::Sixel => "Sixel",
            Self::Halfblock => "Halfblock",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Kitty,
            Self::Kitty => Self::Iterm2,
            Self::Iterm2 => Self::Sixel,
            Self::Sixel => Self::Halfblock,
            Self::Halfblock => Self::Auto,
        }
    }
}

impl fmt::Display for ImageProtocolPreference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ImageProtocolPreference {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s).ok_or_else(|| format!("unknown image protocol preference: {s}"))
    }
}

/// Resolved terminal image rendering protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalImageProtocol {
    Kitty,
    ITerm2,
    Sixel,
    Halfblock,
}

impl TerminalImageProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::ITerm2 => "iterm2",
            Self::Sixel => "sixel",
            Self::Halfblock => "halfblock",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Kitty => "Kitty",
            Self::ITerm2 => "iTerm2",
            Self::Sixel => "Sixel",
            Self::Halfblock => "Halfblock",
        }
    }

    pub fn is_pixel(self) -> bool {
        !matches!(self, Self::Halfblock)
    }

    /// Cycles in caller order, starting at the first allowed entry if absent.
    pub fn next_within(self, allowed: &[Self]) -> Self {
        allowed
            .iter()
            .skip_while(|&&p| p != self)
            .nth(1)
            .or(allowed.first())
            .copied()
            .unwrap_or(self)
    }

    pub fn next_manual(self) -> Self {
        match self {
            Self::Kitty => Self::ITerm2,
            Self::ITerm2 => Self::Sixel,
            Self::Sixel => Self::Halfblock,
            Self::Halfblock => Self::Kitty,
        }
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kitty" => Some(Self::Kitty),
            "iterm2" | "iterm" => Some(Self::ITerm2),
            "sixel" => Some(Self::Sixel),
            "halfblock" | "halfblocks" | "ansi" => Some(Self::Halfblock),
            _ => None,
        }
    }
}

impl fmt::Display for TerminalImageProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TerminalImageProtocol {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s).ok_or_else(|| format!("unknown terminal image protocol: {s}"))
    }
}

/// Legacy stdout graphics protocol enum (kept for drop-in compatibility with BiteFoundry apps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalGraphicsProtocol {
    Kitty,
    ITerm2,
    Sixel,
    HalfBlocks,
}

impl From<TerminalImageProtocol> for TerminalGraphicsProtocol {
    fn from(proto: TerminalImageProtocol) -> Self {
        match proto {
            TerminalImageProtocol::Kitty => Self::Kitty,
            TerminalImageProtocol::ITerm2 => Self::ITerm2,
            TerminalImageProtocol::Sixel => Self::Sixel,
            TerminalImageProtocol::Halfblock => Self::HalfBlocks,
        }
    }
}

impl From<TerminalGraphicsProtocol> for TerminalImageProtocol {
    fn from(proto: TerminalGraphicsProtocol) -> Self {
        match proto {
            TerminalGraphicsProtocol::Kitty => Self::Kitty,
            TerminalGraphicsProtocol::ITerm2 => Self::ITerm2,
            TerminalGraphicsProtocol::Sixel => Self::Sixel,
            TerminalGraphicsProtocol::HalfBlocks => Self::Halfblock,
        }
    }
}

/// Probed terminal graphics capabilities (resolved protocol and cell pixel dimensions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalGraphicsCaps {
    pub protocol: TerminalImageProtocol,
    pub cell_px: (u16, u16),
    pub cell_px_exact: bool,
}

impl Default for TerminalGraphicsCaps {
    fn default() -> Self {
        Self {
            protocol: TerminalImageProtocol::Halfblock,
            cell_px: DEFAULT_FALLBACK_CELL_PX,
            cell_px_exact: false,
        }
    }
}

/// Explicit sizing contract for terminal image rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FitBox {
    pub view_cols: u16,
    pub view_rows: u16,
    pub zoom_pct: u16,
    pub scrollable: bool,
}

const fn clamp_zoom(zoom_pct: u16) -> u16 {
    if zoom_pct < 25 {
        25
    } else if zoom_pct > 300 {
        300
    } else {
        zoom_pct
    }
}

impl FitBox {
    /// Creates a `FitBox` with explicit viewport size, zoom percentage (clamped to `25..=300`),
    /// and scrollability flag.
    pub const fn new(view_cols: u16, view_rows: u16, zoom_pct: u16, scrollable: bool) -> Self {
        Self {
            view_cols,
            view_rows,
            zoom_pct: clamp_zoom(zoom_pct),
            scrollable,
        }
    }

    /// Fixed (non-scrollable) fit box at 100% zoom.
    pub const fn fixed(view_cols: u16, view_rows: u16) -> Self {
        Self {
            view_cols,
            view_rows,
            zoom_pct: 100,
            scrollable: false,
        }
    }

    /// Alias for [`FitBox::fixed`].
    pub const fn fit(view_cols: u16, view_rows: u16) -> Self {
        Self::fixed(view_cols, view_rows)
    }

    /// Alias for [`FitBox::fixed`].
    pub const fn fit_to_box(view_cols: u16, view_rows: u16) -> Self {
        Self::fixed(view_cols, view_rows)
    }

    /// Alias for [`FitBox::fixed`].
    pub const fn contained(view_cols: u16, view_rows: u16) -> Self {
        Self::fixed(view_cols, view_rows)
    }

    /// Scrollable fit box with zoom percentage clamped to `25..=300`.
    pub const fn scrollable(view_cols: u16, view_rows: u16, zoom_pct: u16) -> Self {
        Self {
            view_cols,
            view_rows,
            zoom_pct: clamp_zoom(zoom_pct),
            scrollable: true,
        }
    }

    /// Alias for [`FitBox::scrollable`].
    pub const fn modal(view_cols: u16, view_rows: u16, zoom_pct: u16) -> Self {
        Self::scrollable(view_cols, view_rows, zoom_pct)
    }
}

/// Cell-aligned canvas geometry shared by the dirty-band Kitty
/// ([`crate::emit_kitty_dirty_bands`]) and dirty-strip Sixel ([`crate::emit_sixel_strip`])
/// streaming encoders.
///
/// `origin_col` / `origin_row` are the 0-based terminal cell of the canvas' top-left corner, so
/// canvas row `row0` is addressed with the 1-based CSI CUP `origin_row + row0 + 1 ; origin_col + 1`.
/// The RGBA frame described by a geometry is exactly `px_w * rows * cell_h * 4` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CanvasBandGeom {
    pub origin_col: u16,
    pub origin_row: u16,
    pub cols: u16,
    pub rows: u16,
    pub px_w: u32,
    pub cell_h: u16,
}

impl TerminalGraphicsCaps {
    /// Sixel pixels have no terminal-side scaling. Budget for 8x16 cells until measured.
    pub fn sixel_cell_px(self) -> (u16, u16) {
        if self.cell_px_exact {
            self.cell_px
        } else {
            (self.cell_px.0.min(8), self.cell_px.1.min(16))
        }
    }

    /// Canvas with complete six-pixel bands ending exactly at a cell boundary.
    pub fn sixel_canvas(self, area: Rect) -> CanvasBandGeom {
        let (w, cell_h) = self.sixel_cell_px();
        let band = crate::sixel_band_rows(cell_h);
        CanvasBandGeom {
            origin_col: area.x,
            origin_row: area.y,
            cols: area.width,
            rows: area.height / band * band,
            px_w: u32::from(area.width) * u32::from(w),
            cell_h,
        }
    }
}

impl CanvasBandGeom {
    /// Bytes of one terminal row of the frame (`px_w * cell_h * 4`), after checking that
    /// `frame_len` is the byte length of the whole frame. `None` on mismatch or overflow.
    pub(crate) fn row_bytes_for(&self, frame_len: usize) -> Option<usize> {
        let row_bytes = usize::try_from(self.px_w)
            .ok()?
            .checked_mul(usize::from(self.cell_h))?
            .checked_mul(4)?;
        (row_bytes.checked_mul(usize::from(self.rows))? == frame_len).then_some(row_bytes)
    }

    /// CSI CUP sequence that moves the cursor to the first cell of canvas row `row0`.
    pub(crate) fn cursor_to_row(&self, row0: u16) -> String {
        format!(
            "\x1b[{};{}H",
            u32::from(self.origin_row) + u32::from(row0) + 1,
            u32::from(self.origin_col) + 1
        )
    }
}

/// Constraining axis for Kitty Graphics Protocol single-axis placement (`c=` OR `r=`, never both).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KittyFitAxis {
    Cols(u16),
    Rows(u16),
}

/// Tracks an active terminal pixel graphic placement (Kitty / iTerm2 / Sixel) painted onto the screen
/// so frame transitions can deterministically erase stale pixels before Ratatui redraws.
#[derive(Debug, Clone, Eq)]
pub struct ActivePixelGraphic {
    pub cache_key: String,
    pub rect: Rect,
    pub protocol: TerminalImageProtocol,
    pub cols: u16,
    pub rows: u16,
    pub payload_len: usize,
}

impl PartialEq for ActivePixelGraphic {
    fn eq(&self, other: &Self) -> bool {
        self.cache_key == other.cache_key
            && self.rect == other.rect
            && self.protocol == other.protocol
            && self.cols == other.cols
            && self.rows == other.rows
    }
}

/// Canonical preview image cache key incorporating viewport dimensions, zoom, cell pixel size, and protocol.
pub fn preview_image_cache_key(
    owner: &str,
    attachment: &str,
    view_cols: u16,
    view_rows: u16,
    zoom_pct: u16,
    cell_px: (u16, u16),
    protocol: TerminalImageProtocol,
) -> String {
    format!(
        "{owner}:{attachment}:{view_cols}x{view_rows}:{zoom_pct}%:{}x{}:{}",
        cell_px.0,
        cell_px.1,
        protocol.as_str()
    )
}

/// Builds a canonical preview cache key from a [`FitBox`] and [`TerminalGraphicsCaps`].
pub fn preview_image_cache_key_for_fit(
    owner: &str,
    attachment_id: &str,
    fit: FitBox,
    caps: TerminalGraphicsCaps,
) -> String {
    let (cw, ch) = caps.cell_px;
    format!(
        "hd:{owner}:{attachment_id}:{}x{}:{}%:{cw}x{ch}:{}",
        fit.view_cols,
        fit.view_rows,
        fit.zoom_pct,
        caps.protocol.as_str()
    )
}

/// Attachment-scoped preview cache key incorporating viewport size, zoom, cell pixel size, and protocol.
pub fn preview_cache_key(
    att_id: &str,
    view_cols: u16,
    view_rows: u16,
    zoom_pct: u16,
    cell_px: (u16, u16),
    protocol: TerminalImageProtocol,
) -> String {
    format!(
        "{att_id}:{view_cols}x{view_rows}@{zoom_pct}%:{}x{}:{}",
        cell_px.0,
        cell_px.1,
        protocol.as_str()
    )
}

/// Converts a `ratatui_core::style::Color` (re-exported as `ratatui::style::Color`) into an `(r, g, b)` tuple for alpha compositing,
/// falling back to `fallback` for `Color::Reset`.
pub fn color_to_rgb(color: Color, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (205, 49, 49),
        Color::Green => (13, 188, 121),
        Color::Yellow => (229, 229, 16),
        Color::Blue => (36, 114, 200),
        Color::Magenta => (188, 63, 188),
        Color::Cyan => (17, 168, 205),
        Color::Gray => (204, 204, 204),
        Color::DarkGray => (118, 118, 118),
        Color::LightRed => (241, 76, 76),
        Color::LightGreen => (35, 209, 139),
        Color::LightYellow => (245, 245, 67),
        Color::LightBlue => (59, 142, 234),
        Color::LightMagenta => (214, 112, 214),
        Color::LightCyan => (41, 184, 219),
        Color::White => (255, 255, 255),
        Color::Indexed(idx) => ansi256_to_rgb(idx),
        Color::Reset => fallback,
    }
}

fn ansi256_to_rgb(idx: u8) -> (u8, u8, u8) {
    const ANSI16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (128, 0, 0),
        (0, 128, 0),
        (128, 128, 0),
        (0, 0, 128),
        (128, 0, 128),
        (0, 128, 128),
        (192, 192, 192),
        (128, 128, 128),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (0, 0, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    match idx {
        0..=15 => ANSI16[idx as usize],
        16..=231 => {
            let n = idx - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            (level(r), level(g), level(b))
        }
        232..=255 => {
            let v = 8 + (idx - 232) * 10;
            (v, v, v)
        }
    }
}

/// Builds an ANSI sequence (`\x1b[0m` + row cursor moves + space runs) that overwrites `rect`
/// (expanded by +2 cols / +2 rows and clamped to `term_cols x term_rows`) so Sixel and iTerm2
/// cell-bound pixel tiles are deterministically erased before Ratatui redraws.
pub fn erase_pixel_rect_sequence(
    x: u16,
    y: u16,
    width: u16,
    height: u16,
    term_cols: u16,
    term_rows: u16,
) -> String {
    if width == 0 || height == 0 || x >= term_cols || y >= term_rows {
        return String::new();
    }
    let x_end = x.saturating_add(width).saturating_add(2).min(term_cols);
    let y_end = y.saturating_add(height).saturating_add(2).min(term_rows);
    if x >= x_end || y >= y_end {
        return String::new();
    }
    let span_w = (x_end - x) as usize;
    let rows = (y_end - y) as usize;
    let spaces = " ".repeat(span_w);
    let mut out = String::with_capacity(4 + rows * (12 + span_w));
    out.push_str("\x1b[0m");
    for row in y..y_end {
        let _ = write!(out, "\x1b[{};{}H{spaces}", row + 1, x + 1);
    }
    out
}

/// Floors the maximum vertical pixel budget for Sixel encoding to a multiple of 6
/// (`<= rows * cell_px_h`) so the final 6-pixel band never overhangs into the row below `rect`.
pub fn compute_sixel_safe_pixel_height(rows: u16, cell_px_h: u16) -> u32 {
    let budget = (rows as u32).saturating_mul(cell_px_h as u32);
    (budget / 6) * 6
}

/// Computes rounded cell pixel dimensions `(cell_w, cell_h)` from window pixel dimensions and grid size.
pub fn compute_rounded_cell_px(win_w: u32, win_h: u32, cols: u16, rows: u16) -> Option<(u16, u16)> {
    if win_w == 0 || win_h == 0 || cols == 0 || rows == 0 {
        return None;
    }
    let c = cols as u32;
    let r = rows as u32;
    let cw = ((win_w + c / 2) / c).clamp(4, 64) as u16;
    let ch = ((win_h + r / 2) / r).clamp(8, 128) as u16;
    Some((cw, ch))
}

/// Alias for [`compute_rounded_cell_px`].
pub fn cell_px_from_window_px(win_w: u32, win_h: u32, cols: u16, rows: u16) -> Option<(u16, u16)> {
    compute_rounded_cell_px(win_w, win_h, cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allowed_protocols_only() {
        use TerminalImageProtocol::*;
        let allowed = [Halfblock, Sixel];
        assert_eq!(Kitty.next_within(&allowed), Halfblock);
        assert_eq!(Halfblock.next_within(&allowed), Sixel);
        assert_eq!(Sixel.next_within(&allowed), Halfblock);
        assert_eq!(Kitty.next_within(&[Sixel]), Sixel);
        assert_eq!(Kitty.next_within(&[]), Kitty);
    }
    #[test]
    fn canvas_fits_unmeasured_cells() {
        for cell_px_exact in [true, false] {
            let caps = TerminalGraphicsCaps {
                protocol: TerminalImageProtocol::Sixel,
                cell_px: (10, 20),
                cell_px_exact,
            };
            let g = caps.sixel_canvas(Rect::new(1, 1, 80, 13));
            assert_eq!(g.rows, 12);
            assert_eq!(g.cell_h * g.rows % 6, 0);
            if !cell_px_exact {
                for (w, h) in [(8, 16), (9, 18)] {
                    assert!(g.px_w <= 80 * w && g.cell_h * g.rows <= 13 * h);
                }
            }
        }
    }
}
