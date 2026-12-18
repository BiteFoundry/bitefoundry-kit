#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

//! TUI pixel-graphics layer reconciliation, `#crop:` key parsing, Kitty global teardown state,
//! viewport clamping, Ratatui buffer invalidation, and deterministic erase/emit helpers.
//!
//! Designed as a zero-`tokio`, drop-in replacement for the pixel-overlay loop shared across
//! BiteFoundry TUI applications.

use std::borrow::Cow;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::{cursor, queue};
use ratatui_core::buffer::{Buffer, CellDiffOption};
use ratatui_core::{
    backend::Backend,
    layout::{Position, Rect},
    terminal::Terminal,
};

/// Flush a manually rendered frame and retire one-frame invalidations before swapping.
/// Unlike Terminal::draw, this does not increment Frame::count().
pub fn flush_and_reset_always_update<B: Backend>(
    terminal: &mut Terminal<B>,
    cursor_position: Option<Position>,
) -> Result<(), B::Error> {
    terminal.flush()?;
    for cell in &mut terminal.current_buffer_mut().content {
        if cell.diff_option == CellDiffOption::AlwaysUpdate {
            cell.set_diff_option(CellDiffOption::None);
        }
    }
    if let Some(position) = cursor_position {
        terminal.show_cursor()?;
        terminal.set_cursor_position(position)?;
    } else {
        terminal.hide_cursor()?;
    }
    terminal.swap_buffers();
    terminal.backend_mut().flush()
}

use crate::cache::DecodedImageCache;
use crate::kitty::{write_commands, KittyImageIds};
use crate::protocol::{
    erase_pixel_rect_sequence, write_tmux_passthrough, ActivePixelGraphic, TerminalImageProtocol,
    KITTY_PREVIEW_IMAGE_ID,
};

/// Alias for [`ActivePixelGraphic`] representing a single desired or active pixel placement.
pub type PixelPlacement = ActivePixelGraphic;

/// Combined Kitty Graphics delete sequence (fixed preview ID `4242` + delete-all `d=A`, both
/// `q=2` quiet) suitable for frame transitions, `$EDITOR` suspend, and panic-hook teardown.
pub const KITTY_CLEANUP_SEQUENCE: &[u8] = b"\x1b_Ga=d,d=i,i=4242,q=2\x1b\\\x1b_Ga=d,d=A,q=2\x1b\\";

static KITTY_USED_GLOBAL: AtomicBool = AtomicBool::new(false);

/// Serializes tests that read or reset the process-global Kitty usage flag.
#[cfg(test)]
pub(crate) static GLOBAL_KITTY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Returns the combined Kitty Graphics cleanup escape sequence (`d=i,i=4242` + `d=A`, `q=2` quiet).
pub fn kitty_cleanup_sequence() -> &'static [u8] {
    KITTY_CLEANUP_SEQUENCE
}

/// Deletes one caller-owned Kitty image and frees its data. Batch deletes before flushing.
pub fn delete_kitty_image_with_passthrough(
    out: &mut impl io::Write,
    id: u32,
    passthrough: bool,
) -> io::Result<()> {
    let command = format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
    write_tmux_passthrough(out, command.as_bytes(), passthrough)
}

/// Finishes Kitty cleanup. In tmux the caller must first delete its own IDs with
/// [`delete_kitty_image_with_passthrough`], since global cleanup would erase other panes.
pub fn cleanup_kitty_graphics_with_passthrough(
    out: &mut impl io::Write,
    passthrough: bool,
) -> io::Result<()> {
    if !passthrough {
        out.write_all(kitty_cleanup_sequence())?;
    }
    out.flush()
}

/// Records globally that Kitty graphics have been emitted during this process lifetime so panic
/// hooks and terminal suspend/restore guards can deterministically clear orphaned Kitty placements.
pub fn mark_global_kitty_used() {
    KITTY_USED_GLOBAL.store(true, Ordering::Relaxed);
}

/// Returns `true` if Kitty graphics have been emitted during this process lifetime.
pub fn was_global_kitty_used() -> bool {
    KITTY_USED_GLOBAL.load(Ordering::Relaxed)
}

/// Resets the process-global Kitty usage flag (primarily useful in tests or post-teardown resets).
pub fn reset_global_kitty_used() {
    KITTY_USED_GLOBAL.store(false, Ordering::Relaxed);
}

/// Writes [`kitty_cleanup_sequence`] and flushes `writer` if either `local_kitty_used` or
/// [`was_global_kitty_used`] is `true`. Returns `true` when cleanup bytes were written.
pub fn flush_kitty_cleanup_if_used<W: io::Write>(
    writer: &mut W,
    local_kitty_used: bool,
) -> io::Result<bool> {
    if local_kitty_used || was_global_kitty_used() {
        cleanup_kitty_graphics_with_passthrough(writer, false)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

impl ActivePixelGraphic {
    /// Creates an [`ActivePixelGraphic`] whose rendered cell dimensions match `rect`.
    pub fn new(
        cache_key: impl Into<String>,
        rect: Rect,
        protocol: TerminalImageProtocol,
        payload_len: usize,
    ) -> Self {
        Self {
            cache_key: cache_key.into(),
            rect,
            protocol,
            cols: rect.width,
            rows: rect.height,
            payload_len,
        }
    }
}

/// Parsed representation of a pixel-graphic cache key that may carry a `#crop:sx,sy,vw,vh`
/// viewport suffix (scroll offset `(sx, sy)` and viewport dimensions `(vw, vh)` in terminal cells).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsedPixelKey<'a> {
    /// Base cache key without the `#crop:...` suffix (or the full key if no valid crop exists).
    pub base_key: &'a str,
    /// Optional cell-space viewport crop `(scroll_x, scroll_y, view_cols, view_rows)`.
    pub crop: Option<(u16, u16, u16, u16)>,
}

impl<'a> ParsedPixelKey<'a> {
    /// Returns `(self.base_key, self.crop)` as a tuple.
    pub const fn as_tuple(self) -> (&'a str, Option<(u16, u16, u16, u16)>) {
        (self.base_key, self.crop)
    }
}

/// Parses a pixel cache key of the form `"<base>#crop:<sx>,<sy>,<vw>,<vh>"`.
///
/// Malformed `#crop:` suffixes fall back safely to `ParsedPixelKey { base_key: key, crop: None }`.
pub fn parse_pixel_key(key: &str) -> ParsedPixelKey<'_> {
    if let Some((base, crop_str)) = key.rsplit_once("#crop:") {
        let mut parts = crop_str.split(',');
        if let (Some(sx), Some(sy), Some(vw), Some(vh), None) = (
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next().and_then(|s| s.parse::<u16>().ok()),
            parts.next(),
        ) {
            return ParsedPixelKey {
                base_key: base,
                crop: Some((sx, sy, vw, vh)),
            };
        }
    }
    ParsedPixelKey {
        base_key: key,
        crop: None,
    }
}

/// Formats a cache key with a `#crop:sx,sy,vw,vh` viewport suffix parseable by [`parse_pixel_key`].
pub fn format_pixel_crop_key(
    base_key: &str,
    scroll_x: u16,
    scroll_y: u16,
    view_cols: u16,
    view_rows: u16,
) -> String {
    format!("{base_key}#crop:{scroll_x},{scroll_y},{view_cols},{view_rows}")
}

/// Clamps `rect` to `bounds`, returning `None` when the intersection has zero width or height.
pub fn clamp_pixel_rect(rect: Rect, bounds: Rect) -> Option<Rect> {
    let clipped = rect.intersection(bounds);
    if clipped.width == 0 || clipped.height == 0 {
        None
    } else {
        Some(clipped)
    }
}

/// Clamps `rect` to the terminal viewport while keeping the bottom-most status row (`term_rows - 1`)
/// untouched so pixel graphics never bleed over the status bar.
pub fn clamp_pixel_rect_above_status(rect: Rect, term_cols: u16, term_rows: u16) -> Option<Rect> {
    let safe_bounds = Rect::new(0, 0, term_cols, term_rows.saturating_sub(1));
    clamp_pixel_rect(rect, safe_bounds)
}

/// Marks every non-`Skip` cell inside `rects` (expanding 1 column left for wide/CJK glyph edge
/// safety, plus +2 columns right and +2 rows bottom to cover [`erase_pixel_rect_sequence`])
/// with [`CellDiffOption::AlwaysUpdate`] so Ratatui repaints every erased cell without a full
/// `terminal.clear()`.
pub fn mark_always_update_rects(buf: &mut Buffer, rects: &[Rect]) {
    let area = buf.area;
    for rect in rects {
        let clipped = rect.intersection(area);
        if clipped.width == 0 || clipped.height == 0 {
            continue;
        }
        let x0 = clipped.x.saturating_sub(1).max(area.x);
        let x1 = clipped.right().saturating_add(2).min(area.right());
        let y0 = clipped.y;
        let y1 = clipped.bottom().saturating_add(2).min(area.bottom());
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    if cell.diff_option != CellDiffOption::Skip {
                        cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                    }
                }
            }
        }
    }
}

/// Deterministic reconciliation plan computed by [`PixelLayerTracker::plan_transition`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PixelReconcilePlan {
    /// `true` when previously painted pixel graphics must be erased and their underlying Ratatui
    /// cells marked with [`mark_always_update_rects`] before redrawing.
    pub erase_and_redraw: bool,
    /// `true` when only a Sixel `#crop:...` viewport changed on the exact same cell rect,
    /// dimensions, and base image without a terminal resize (avoids redraw flicker).
    pub sixel_crop_only: bool,
    /// `true` when Kitty Graphics delete sequences must be written before redraw.
    pub delete_kitty: bool,
    /// Cell rectangles of previously active pixel graphics to erase and repaint.
    pub erase_rects: Vec<Rect>,
    /// `true` when `desired` is non-empty and its pixel payloads should be emitted after Ratatui flushes.
    pub emit_desired: bool,
}

impl PixelReconcilePlan {
    /// Returns `true` when neither erase nor emit work is required on this frame.
    pub fn is_noop(&self) -> bool {
        !self.erase_and_redraw && !self.sixel_crop_only && !self.delete_kitty && !self.emit_desired
    }
}

/// Tracks active terminal pixel graphic placements across frames to compute minimal
/// erase/redraw/emit reconciliation plans without full-screen flicker.
#[derive(Debug, Default, Clone)]
pub struct PixelLayerTracker {
    active: Vec<ActivePixelGraphic>,
    last_term_size: (u16, u16),
    kitty_used: bool,
}

impl PixelLayerTracker {
    /// Creates an empty pixel-layer tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the currently active pixel placements committed on the previous frame.
    pub fn active_placements(&self) -> &[ActivePixelGraphic] {
        &self.active
    }

    /// Returns `true` when at least one pixel placement is currently active on screen.
    pub fn has_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Returns the terminal size `(cols, rows)` from the last committed frame.
    pub fn last_term_size(&self) -> (u16, u16) {
        self.last_term_size
    }

    /// Marks that Kitty graphics have been emitted on this tracker (and process-globally).
    pub fn mark_kitty_used(&mut self) {
        self.kitty_used = true;
        mark_global_kitty_used();
    }

    /// Clears the tracker-local Kitty usage flag after Kitty placements have been deleted.
    pub fn clear_kitty_used(&mut self) {
        self.kitty_used = false;
    }

    /// Returns `true` if Kitty graphics are tracked as active/used on this tracker.
    pub fn was_kitty_used(&self) -> bool {
        self.kitty_used
    }

    /// Computes a [`PixelReconcilePlan`] transitioning from the currently active placements
    /// to `desired` at `term_size`, using this tracker's `kitty_used` state.
    pub fn plan_transition(
        &self,
        desired: &[ActivePixelGraphic],
        term_size: (u16, u16),
    ) -> PixelReconcilePlan {
        self.plan_transition_with_kitty(desired, term_size, self.kitty_used)
    }

    /// Computes a [`PixelReconcilePlan`] with an explicit external `kitty_used` flag
    /// (logical OR with this tracker's internal `kitty_used` flag).
    pub fn plan_transition_with_kitty(
        &self,
        desired: &[ActivePixelGraphic],
        term_size: (u16, u16),
        kitty_used: bool,
    ) -> PixelReconcilePlan {
        let term_resized = self.last_term_size != term_size;
        if self.active.as_slice() == desired && !term_resized {
            return PixelReconcilePlan::default();
        }

        // Fast-path: avoid redraw flicker when only the `#crop:...` viewport changed on the exact
        // same rect, cell dimensions, and base image for Sixel without a terminal resize.
        // If `rect` shrinks or `cols`/`rows` change, fall through to erase stale pixels.
        let sixel_crop_only = !term_resized
            && self.active.len() == 1
            && desired.len() == 1
            && self.active[0].protocol == TerminalImageProtocol::Sixel
            && desired[0].protocol == TerminalImageProtocol::Sixel
            && self.active[0].rect == desired[0].rect
            && self.active[0].cols == desired[0].cols
            && self.active[0].rows == desired[0].rows
            && parse_pixel_key(&self.active[0].cache_key).base_key
                == parse_pixel_key(&desired[0].cache_key).base_key;

        if sixel_crop_only {
            return PixelReconcilePlan {
                erase_and_redraw: false,
                sixel_crop_only: true,
                delete_kitty: false,
                erase_rects: Vec::new(),
                emit_desired: true,
            };
        }

        let had_active = !self.active.is_empty();
        let effective_kitty = kitty_used || self.kitty_used;
        let delete_kitty = had_active
            && (effective_kitty
                || self
                    .active
                    .iter()
                    .any(|g| g.protocol == TerminalImageProtocol::Kitty));
        let erase_rects = self
            .active
            .iter()
            .map(|prev| {
                Rect::new(
                    prev.rect.x,
                    prev.rect.y,
                    prev.rect.width.max(prev.cols),
                    prev.rect.height.max(prev.rows),
                )
            })
            .collect();

        PixelReconcilePlan {
            erase_and_redraw: had_active,
            sixel_crop_only: false,
            delete_kitty,
            erase_rects,
            emit_desired: !desired.is_empty(),
        }
    }

    /// Commits `desired` placements and `term_size` as the new active frame state.
    /// Automatically marks Kitty usage if any placement uses [`TerminalImageProtocol::Kitty`].
    pub fn commit(&mut self, desired: Vec<ActivePixelGraphic>, term_size: (u16, u16)) {
        if desired
            .iter()
            .any(|g| g.protocol == TerminalImageProtocol::Kitty)
        {
            self.mark_kitty_used();
        }
        self.active = desired;
        self.last_term_size = term_size;
    }

    /// Commits `committed` placements and updates tracker-local Kitty usage according to `plan`:
    /// marks Kitty used if any committed placement is Kitty, or clears tracker-local `kitty_used`
    /// when `plan.delete_kitty` ran and no Kitty placements remain.
    pub fn commit_with_plan(
        &mut self,
        committed: Vec<ActivePixelGraphic>,
        term_size: (u16, u16),
        plan: &PixelReconcilePlan,
    ) {
        let has_kitty = committed
            .iter()
            .any(|g| g.protocol == TerminalImageProtocol::Kitty);
        if has_kitty {
            self.mark_kitty_used();
        } else if plan.delete_kitty {
            self.clear_kitty_used();
        }
        self.active = committed;
        self.last_term_size = term_size;
    }

    /// Clears active placements (preserving `last_term_size` and `kitty_used`) so the next frame
    /// forces re-emission (for example after returning from an external `$EDITOR`).
    pub fn clear(&mut self) {
        self.active.clear();
    }

    /// Resets all tracked state (`active`, `last_term_size`, and tracker-local `kitty_used`).
    pub fn reset(&mut self) {
        self.active.clear();
        self.last_term_size = (0, 0);
        self.kitty_used = false;
    }
}

/// Checks whether `cache` can satisfy `cache_key` within `(fit_cols, fit_rows)` in O(1) without
/// performing viewport cropping or re-encoding, returning the cached payload byte length.
pub fn cached_pixel_payload_len(
    cache: &DecodedImageCache,
    cache_key: &str,
    fit_cols: u16,
    fit_rows: u16,
) -> Option<usize> {
    if fit_cols == 0 || fit_rows == 0 {
        return None;
    }
    let parsed = parse_pixel_key(cache_key);
    let rendered = cache.get(parsed.base_key)?;
    if !rendered.protocol.is_pixel() {
        return None;
    }
    if parsed.crop.is_some() || rendered.cols > fit_cols || rendered.rows > fit_rows {
        if rendered.has_scroll_backing()
            || (rendered.cols <= fit_cols
                && rendered.rows <= fit_rows
                && rendered.pixel_payload.is_some())
        {
            Some(rendered.pixel_payload.as_deref().map_or(0, str::len))
        } else {
            None
        }
    } else {
        rendered.pixel_payload.as_deref().map(str::len)
    }
}

/// Resolves a pixel-protocol escape payload from `cache` for `cache_key` (supporting
/// `#crop:sx,sy,vw,vh` viewport suffixes and clamping to `(fit_cols, fit_rows)`).
///
/// Returns a borrowed slice when the full pre-encoded payload fits without cropping,
/// or an owned cropped payload when viewport slicing is needed.
pub fn resolve_cached_pixel_payload<'a>(
    cache: &'a DecodedImageCache,
    cache_key: &str,
    fit_cols: u16,
    fit_rows: u16,
) -> Option<Cow<'a, str>> {
    if fit_cols == 0 || fit_rows == 0 {
        return None;
    }
    let parsed = parse_pixel_key(cache_key);
    let rendered = cache.get(parsed.base_key)?;
    if !rendered.protocol.is_pixel() {
        return None;
    }
    if let Some((sx, sy, vw, vh)) = parsed.crop {
        let eff_vw = vw.min(fit_cols);
        let eff_vh = vh.min(fit_rows);
        rendered
            .viewport_pixel_payload_cow(sx, sy, eff_vw, eff_vh)
            .map(|(p, _, _)| p)
            .or_else(|| {
                if rendered.cols <= eff_vw && rendered.rows <= eff_vh {
                    rendered.pixel_payload.as_deref().map(Cow::Borrowed)
                } else {
                    None
                }
            })
    } else if rendered.cols <= fit_cols && rendered.rows <= fit_rows {
        rendered.pixel_payload.as_deref().map(Cow::Borrowed)
    } else {
        rendered
            .viewport_pixel_payload_cow(0, 0, fit_cols, fit_rows)
            .map(|(p, _, _)| p)
    }
}

/// Assign a preview slot even if the HTML renderer has already assigned an ID.
pub fn rewrite_kitty_image_id(payload: Cow<'_, str>, kitty_index: u32) -> Cow<'_, str> {
    let id = KITTY_PREVIEW_IMAGE_ID.saturating_add(kitty_index);
    rewrite_id(payload, id)
}

fn rewrite_id(mut cmd: Cow<'_, str>, id: u32) -> Cow<'_, str> {
    let Some((header, _)) = cmd.split_once(';') else {
        return cmd;
    };
    let Some(start) = header.find("i=").map(|i| i + 2) else {
        return cmd;
    };
    let end = start
        + header[start..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
    if end > start && header[start..end].parse::<u32>() != Ok(id) {
        cmd.to_mut().replace_range(start..end, &id.to_string());
    }
    cmd
}

/// Executes the erase half of a [`PixelReconcilePlan`]: deletes Kitty placements if
/// `plan.delete_kitty` is set, writes space-fill sequences for every rect in `plan.erase_rects`,
/// and flushes `writer`.
///
/// Returns `true` when any erase bytes were written.
pub fn erase_pixel_plan<W: io::Write>(
    writer: &mut W,
    plan: &PixelReconcilePlan,
    term_size: (u16, u16),
) -> io::Result<bool> {
    if !plan.erase_and_redraw {
        return Ok(false);
    }
    let mut wrote = false;
    if plan.delete_kitty {
        writer.write_all(kitty_cleanup_sequence())?;
        wrote = true;
    }
    for rect in &plan.erase_rects {
        let erase = erase_pixel_rect_sequence(
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            term_size.0,
            term_size.1,
        );
        if !erase.is_empty() {
            writer.write_all(erase.as_bytes())?;
            wrote = true;
        }
    }
    if wrote {
        writer.flush()?;
    }
    Ok(wrote)
}

/// Emits pixel-protocol payloads for `desired` when `plan.emit_desired` is `true`, handling:
/// - Lazy payload resolution via `resolve_payload(index, graphic)`
/// - Kitty pre-emit cleanup (`kitty_cleanup_sequence`) and [`mark_global_kitty_used`]
/// - Unique Kitty image-ID rewriting for multi-image frames via [`rewrite_kitty_image_id`]
/// - Cursor positioning (`MoveTo(rect.x, rect.y)`) and flushing
///
/// Returns the placements that should be committed to [`PixelLayerTracker`]. When
/// `plan.emit_desired` is `false`, nothing is written and `desired.to_vec()` is returned.
pub fn emit_pixel_payloads<'a, W, F>(
    writer: &mut W,
    desired: &[ActivePixelGraphic],
    plan: &PixelReconcilePlan,
    mut resolve_payload: F,
) -> io::Result<Vec<ActivePixelGraphic>>
where
    W: io::Write,
    F: FnMut(usize, &ActivePixelGraphic) -> Option<Cow<'a, str>>,
{
    if !plan.emit_desired {
        return Ok(desired.to_vec());
    }

    let mut resolved: Vec<(ActivePixelGraphic, Cow<'a, str>)> = Vec::with_capacity(desired.len());
    for (idx, graphic) in desired.iter().enumerate() {
        if let Some(payload) = resolve_payload(idx, graphic) {
            resolved.push((graphic.clone(), payload));
        }
    }

    let any_kitty = resolved
        .iter()
        .any(|(g, _)| g.protocol == TerminalImageProtocol::Kitty);
    if any_kitty {
        writer.write_all(kitty_cleanup_sequence())?;
        mark_global_kitty_used();
    }

    let mut kitty_idx: u32 = 0;
    let mut committed = Vec::with_capacity(resolved.len());
    for (graphic, payload) in resolved {
        queue!(writer, cursor::MoveTo(graphic.rect.x, graphic.rect.y))?;
        let emitted = if graphic.protocol == TerminalImageProtocol::Kitty {
            let rewritten = rewrite_kitty_image_id(payload, kitty_idx);
            kitty_idx = kitty_idx.saturating_add(1);
            rewritten
        } else {
            payload
        };
        writer.write_all(emitted.as_bytes())?;
        committed.push(graphic);
    }

    if !committed.is_empty() || any_kitty {
        writer.flush()?;
    }

    Ok(committed)
}

/// Outcome returned by [`reconcile_and_emit_pixels`].
#[derive(Debug, Clone)]
pub struct PixelReconcileOutcome {
    /// The transition plan that was computed and executed.
    pub plan: PixelReconcilePlan,
    /// Active placements committed to the tracker after this frame.
    pub committed: Vec<ActivePixelGraphic>,
    /// `true` if any erase or emit bytes were written to the writer.
    pub pixels_touched: bool,
}

/// Executes the full pixel-layer reconciliation lifecycle for a single frame:
/// 1. Plans the transition against `tracker`.
/// 2. Erases stale pixel regions when `plan.erase_and_redraw` is `true`.
/// 3. Invokes `render_tui(writer, &plan)` so the caller can repaint Ratatui's buffer between
///    erasing old pixels and emitting new pixels.
/// 4. Emits desired pixel payloads (with Kitty unique-ID rewriting and global Kitty tracking).
/// 5. Commits the resulting placements and Kitty state back to `tracker`.
pub fn reconcile_and_emit_pixels<'a, W, RenderTui, ResolvePayload>(
    tracker: &mut PixelLayerTracker,
    writer: &mut W,
    desired: &[ActivePixelGraphic],
    term_size: (u16, u16),
    render_tui: RenderTui,
    resolve_payload: ResolvePayload,
) -> io::Result<PixelReconcileOutcome>
where
    W: io::Write,
    RenderTui: FnOnce(&mut W, &PixelReconcilePlan) -> io::Result<()>,
    ResolvePayload: FnMut(usize, &ActivePixelGraphic) -> Option<Cow<'a, str>>,
{
    let plan = tracker.plan_transition(desired, term_size);
    let erased = erase_pixel_plan(writer, &plan, term_size)?;
    render_tui(writer, &plan)?;
    let committed = emit_pixel_payloads(writer, desired, &plan, resolve_payload)?;
    let emitted = plan.emit_desired && !committed.is_empty();
    tracker.commit_with_plan(committed.clone(), term_size, &plan);
    Ok(PixelReconcileOutcome {
        plan,
        committed,
        pixels_touched: erased || emitted,
    })
}

/// Reconcile without global deletes. Share the same owner with the web band emitter.
pub fn reconcile_and_emit_pixels_with_options<'a, W, RenderTui, ResolvePayload>(
    tracker: &mut PixelLayerTracker,
    writer: &mut W,
    desired: &[ActivePixelGraphic],
    term_size: (u16, u16),
    ids: &mut KittyImageIds,
    render_tui: RenderTui,
    mut resolve_payload: ResolvePayload,
) -> io::Result<PixelReconcileOutcome>
where
    W: io::Write,
    RenderTui: FnOnce(&mut W, &PixelReconcilePlan) -> io::Result<()>,
    ResolvePayload: FnMut(usize, &ActivePixelGraphic) -> Option<Cow<'a, str>>,
{
    let mut plan = tracker.plan_transition(desired, term_size);
    let delete = (plan.erase_and_redraw || plan.emit_desired) && !ids.previews.is_empty();
    if delete {
        ids.delete_previews(writer)?;
    }
    plan.delete_kitty = false;
    let erased = erase_pixel_plan(writer, &plan, term_size)?;
    plan.delete_kitty = delete;
    render_tui(writer, &plan)?;
    let mut committed = Vec::new();
    if plan.emit_desired {
        for (index, graphic) in desired.iter().enumerate() {
            let Some(payload) = resolve_payload(index, graphic) else {
                continue;
            };
            queue!(writer, cursor::MoveTo(graphic.rect.x, graphic.rect.y))?;
            if graphic.protocol == TerminalImageProtocol::Kitty {
                for cmd in payload.split_inclusive("\x1b\\") {
                    let has_id = cmd
                        .split_once(';')
                        .is_some_and(|(head, _)| head.contains("i="));
                    let id = ids.preview_id(ids.previews.len() as u32);
                    let cmd = rewrite_id(Cow::Borrowed(cmd), id);
                    write_tmux_passthrough(writer, cmd.as_bytes(), ids.passthrough)?;
                    if has_id {
                        ids.previews.insert(id);
                    }
                }
            } else {
                write_commands(writer, &payload, ids.passthrough)?;
            }
            committed.push(graphic.clone());
        }
        writer.flush()?;
    } else {
        committed.extend_from_slice(desired);
    }
    tracker.active.clone_from(&committed);
    tracker.last_term_size = term_size;
    tracker.kitty_used = !ids.previews.is_empty();
    let pixels_touched = delete || erased || (plan.emit_desired && !committed.is_empty());
    Ok(PixelReconcileOutcome {
        plan,
        committed,
        pixels_touched,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;

    use super::*;
    use crate::protocol::{FitBox, TerminalGraphicsCaps};
    use crate::render::decode_and_render_for_protocol;
    use image::{
        codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
        ImageBuffer, ImageEncoder, Rgba, RgbaImage,
    };

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img: RgbaImage =
            ImageBuffer::from_fn(w, h, |x, y| Rgba([(x * 9) as u8, (y * 13) as u8, 180, 255]));
        let mut out = Vec::new();
        let encoder =
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::NoFilter);
        encoder
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    #[test]
    fn test_parse_pixel_key_plain_valid_and_malformed() {
        assert_eq!(
            parse_pixel_key("m1:att1:92x140:sixel"),
            ParsedPixelKey {
                base_key: "m1:att1:92x140:sixel",
                crop: None,
            }
        );

        let formatted = format_pixel_crop_key("m1:att1:92x140:sixel", 2, 6, 80, 24);
        assert_eq!(formatted, "m1:att1:92x140:sixel#crop:2,6,80,24");
        let parsed = parse_pixel_key(&formatted);
        assert_eq!(parsed.base_key, "m1:att1:92x140:sixel");
        assert_eq!(parsed.crop, Some((2, 6, 80, 24)));
        assert_eq!(
            parsed.as_tuple(),
            ("m1:att1:92x140:sixel", Some((2, 6, 80, 24)))
        );

        // Multiple `#crop:` tokens: rsplit_once strips only the trailing valid crop
        let nested = parse_pixel_key("note#crop:bad#crop:0,4,40,12");
        assert_eq!(nested.base_key, "note#crop:bad");
        assert_eq!(nested.crop, Some((0, 4, 40, 12)));

        // Malformed suffixes fall back cleanly to (full_key, None)
        for bad in [
            "k#crop:bad",
            "k#crop:1,2,3",
            "k#crop:1,2,3,4,5",
            "k#crop:1,2,-3,4",
            "k#crop:1,2,999999,4",
            "k#crop:",
        ] {
            let res = parse_pixel_key(bad);
            assert_eq!(res.base_key, bad);
            assert_eq!(res.crop, None);
        }
    }

    #[test]
    fn test_tracker_unchanged_moved_disappeared_sixel_crop_and_protocol_switch() {
        let mut tracker = PixelLayerTracker::new();
        assert!(!tracker.has_active());
        assert!(tracker.active_placements().is_empty());

        let img_a = ActivePixelGraphic::new(
            "m1:att1:80x120:sixel#crop:0,0,80,24",
            Rect::new(4, 2, 80, 24),
            TerminalImageProtocol::Sixel,
            4096,
        );

        // First appearance -> emit only, no erase
        let first = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36));
        assert!(!first.erase_and_redraw);
        assert!(!first.sixel_crop_only);
        assert!(!first.delete_kitty);
        assert!(first.erase_rects.is_empty());
        assert!(first.emit_desired);
        tracker.commit_with_plan(vec![img_a.clone()], (120, 36), &first);
        assert!(tracker.has_active());
        assert_eq!(tracker.last_term_size(), (120, 36));

        // Unchanged frame -> total no-op
        let noop = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36));
        assert!(noop.is_noop());

        // Sixel crop-only scroll on exact same rect & cols/rows -> emit without erase/redraw
        let scrolled = ActivePixelGraphic {
            cache_key: "m1:att1:80x120:sixel#crop:0,6,80,24".to_string(),
            ..img_a.clone()
        };
        let scroll_plan = tracker.plan_transition(std::slice::from_ref(&scrolled), (120, 36));
        assert!(!scroll_plan.erase_and_redraw);
        assert!(scroll_plan.sixel_crop_only);
        assert!(!scroll_plan.delete_kitty);
        assert!(scroll_plan.erase_rects.is_empty());
        assert!(scroll_plan.emit_desired);
        tracker.commit_with_plan(vec![scrolled.clone()], (120, 36), &scroll_plan);

        // Sixel crop where drawn height shrinks -> must erase old pixels
        let shrunk = ActivePixelGraphic {
            cache_key: "m1:att1:80x120:sixel#crop:0,10,80,18".to_string(),
            rows: 18,
            ..scrolled.clone()
        };
        let shrink_plan = tracker.plan_transition(std::slice::from_ref(&shrunk), (120, 36));
        assert!(shrink_plan.erase_and_redraw);
        assert!(!shrink_plan.sixel_crop_only);
        assert_eq!(shrink_plan.erase_rects, vec![Rect::new(4, 2, 80, 24)]);
        assert!(shrink_plan.emit_desired);

        // Moved rect -> erase old rect + emit new
        let moved = ActivePixelGraphic::new(
            scrolled.cache_key.clone(),
            Rect::new(10, 4, 80, 24),
            TerminalImageProtocol::Sixel,
            4096,
        );
        let move_plan = tracker.plan_transition(std::slice::from_ref(&moved), (120, 36));
        assert!(move_plan.erase_and_redraw);
        assert!(!move_plan.sixel_crop_only);
        assert_eq!(move_plan.erase_rects, vec![Rect::new(4, 2, 80, 24)]);
        assert!(move_plan.emit_desired);

        // Protocol switch Sixel -> Kitty -> erase Sixel, emit Kitty, mark Kitty used
        let kitty_img = ActivePixelGraphic::new(
            "m1:att1:80x120:kitty",
            Rect::new(4, 2, 80, 24),
            TerminalImageProtocol::Kitty,
            2048,
        );
        let switch_to_kitty = tracker.plan_transition(std::slice::from_ref(&kitty_img), (120, 36));
        assert!(switch_to_kitty.erase_and_redraw);
        assert!(!switch_to_kitty.delete_kitty);
        assert!(switch_to_kitty.emit_desired);
        tracker.commit_with_plan(vec![kitty_img.clone()], (120, 36), &switch_to_kitty);
        assert!(tracker.was_kitty_used());

        // Protocol switch Kitty -> Sixel -> must delete Kitty before emitting Sixel
        let switch_back = tracker.plan_transition(std::slice::from_ref(&img_a), (120, 36));
        assert!(switch_back.erase_and_redraw);
        assert!(switch_back.delete_kitty);
        assert!(switch_back.emit_desired);

        // Disappeared while Kitty active -> erase + delete Kitty, no emit, clears local kitty_used
        let close_plan = tracker.plan_transition(&[], (120, 36));
        assert!(close_plan.erase_and_redraw);
        assert!(close_plan.delete_kitty);
        assert_eq!(close_plan.erase_rects, vec![kitty_img.rect]);
        assert!(!close_plan.emit_desired);
        tracker.commit_with_plan(Vec::new(), (120, 36), &close_plan);
        assert!(!tracker.has_active());
        assert!(!tracker.was_kitty_used());

        // Terminal resize with empty active & empty desired -> no-op
        let empty_resize = tracker.plan_transition(&[], (140, 40));
        assert!(empty_resize.is_noop());

        // `clear()` clears active but keeps last_term_size; `reset()` clears everything
        tracker.commit(vec![kitty_img], (140, 40));
        tracker.clear();
        assert!(!tracker.has_active());
        assert_eq!(tracker.last_term_size(), (140, 40));
        assert!(tracker.was_kitty_used());

        tracker.reset();
        assert!(!tracker.has_active());
        assert_eq!(tracker.last_term_size(), (0, 0));
        assert!(!tracker.was_kitty_used());
    }

    #[test]
    fn test_clamp_pixel_rect_and_status_row_guard() {
        let bounds = Rect::new(2, 1, 80, 22);
        // Partial intersection
        assert_eq!(
            clamp_pixel_rect(Rect::new(0, 0, 10, 5), bounds),
            Some(Rect::new(2, 1, 8, 4))
        );
        // Completely out-of-bounds
        assert_eq!(clamp_pixel_rect(Rect::new(90, 5, 10, 5), bounds), None);
        // Zero-area input
        assert_eq!(clamp_pixel_rect(Rect::new(4, 2, 0, 10), bounds), None);
        assert_eq!(clamp_pixel_rect(Rect::new(4, 2, 10, 0), bounds), None);

        // Status row protection leaves row `term_rows - 1` untouched
        assert_eq!(
            clamp_pixel_rect_above_status(Rect::new(4, 2, 80, 24), 80, 24),
            Some(Rect::new(4, 2, 76, 21))
        );
        // Starting on the status row itself is rejected
        assert_eq!(
            clamp_pixel_rect_above_status(Rect::new(0, 23, 20, 1), 80, 24),
            None
        );
        // 1-row terminal has no safe non-status area
        assert_eq!(
            clamp_pixel_rect_above_status(Rect::new(0, 0, 20, 1), 80, 1),
            None
        );
    }

    #[test]
    fn test_mark_always_update_rects_expands_left_and_preserves_skip() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 6));
        buf[(5, 1)].set_diff_option(CellDiffOption::Skip);

        let rect = Rect::new(4, 1, 3, 2);
        mark_always_update_rects(&mut buf, &[rect]);

        // Expanded 1 column left (x = 3) for wide-glyph boundary safety
        assert_eq!(buf[(3, 1)].diff_option, CellDiffOption::AlwaysUpdate);
        assert_eq!(buf[(4, 1)].diff_option, CellDiffOption::AlwaysUpdate);
        // Continuation `Skip` cell preserved
        assert_eq!(buf[(5, 1)].diff_option, CellDiffOption::Skip);
        assert_eq!(buf[(6, 1)].diff_option, CellDiffOption::AlwaysUpdate);
        assert_eq!(buf[(6, 2)].diff_option, CellDiffOption::AlwaysUpdate);
        // Matches erase_pixel_rect_sequence's +2 cols right (x = 7, 8) and +2 rows bottom (y = 3, 4)
        for y in 1..5 {
            for x in 4..9 {
                if (x, y) != (5, 1) {
                    assert_eq!(
                        buf[(x, y)].diff_option,
                        CellDiffOption::AlwaysUpdate,
                        "erased cell ({x}, {y}) must be marked AlwaysUpdate"
                    );
                }
            }
        }
        // Outside expanded rect untouched
        assert_eq!(buf[(2, 1)].diff_option, CellDiffOption::None);
        assert_eq!(buf[(9, 1)].diff_option, CellDiffOption::None);
        assert_eq!(buf[(4, 0)].diff_option, CellDiffOption::None);
        assert_eq!(buf[(4, 5)].diff_option, CellDiffOption::None);
    }

    #[test]
    fn test_rewrite_kitty_image_id_and_emit_pixel_payloads() {
        let _guard = GLOBAL_KITTY_TEST_LOCK.lock().unwrap();
        reset_global_kitty_used();

        let p0 = "\x1b_Gf=100,a=T,q=2,i=4242,c=20,C=1,m=0;AAAA\x1b\\";
        assert_eq!(rewrite_kitty_image_id(Cow::Borrowed(p0), 0), p0);
        assert_eq!(
            rewrite_kitty_image_id(Cow::Borrowed(p0), 1),
            "\x1b_Gf=100,a=T,q=2,i=4243,c=20,C=1,m=0;AAAA\x1b\\"
        );

        let g1 = ActivePixelGraphic::new(
            "html:img1",
            Rect::new(2, 3, 20, 10),
            TerminalImageProtocol::Kitty,
            p0.len(),
        );
        let g2 = ActivePixelGraphic::new(
            "html:img2",
            Rect::new(2, 15, 20, 10),
            TerminalImageProtocol::Kitty,
            p0.len(),
        );
        let desired = vec![g1, g2];
        let plan = PixelReconcilePlan {
            erase_and_redraw: false,
            sixel_crop_only: false,
            delete_kitty: false,
            erase_rects: Vec::new(),
            emit_desired: true,
        };

        let mut buf = Vec::new();
        let committed =
            emit_pixel_payloads(&mut buf, &desired, &plan, |_, _| Some(Cow::Borrowed(p0))).unwrap();
        assert_eq!(committed.len(), 2);
        assert!(was_global_kitty_used());

        let out = String::from_utf8(buf).unwrap();
        assert!(out.starts_with(std::str::from_utf8(kitty_cleanup_sequence()).unwrap()));
        // Cursor moves are 1-indexed CSI H: (x=2, y=3) -> \x1b[4;3H, (x=2, y=15) -> \x1b[16;3H
        assert!(out.contains("\x1b[4;3H"));
        assert!(out.contains("\x1b[16;3H"));
        assert!(out.contains("i=4242,c=20"));
        assert!(out.contains("i=4243,c=20"));

        // Flush Kitty cleanup helper writes when global flag is set
        let mut teardown = Vec::new();
        assert!(flush_kitty_cleanup_if_used(&mut teardown, false).unwrap());
        assert_eq!(teardown, kitty_cleanup_sequence());

        reset_global_kitty_used();
        let mut noop_teardown = Vec::new();
        assert!(!flush_kitty_cleanup_if_used(&mut noop_teardown, false).unwrap());
        assert!(noop_teardown.is_empty());
    }

    #[test]
    fn test_reconcile_and_emit_pixels_end_to_end_lifecycle() {
        let _guard = GLOBAL_KITTY_TEST_LOCK.lock().unwrap();
        reset_global_kitty_used();

        let mut tracker = PixelLayerTracker::new();
        let sixel_a = ActivePixelGraphic::new(
            "img:a#crop:0,0,20,8",
            Rect::new(4, 2, 20, 8),
            TerminalImageProtocol::Sixel,
            12,
        );

        // Frame 1: initial emit
        let mut out1 = Vec::new();
        let res1 = reconcile_and_emit_pixels(
            &mut tracker,
            &mut out1,
            std::slice::from_ref(&sixel_a),
            (80, 24),
            |w, plan| {
                assert!(!plan.erase_and_redraw);
                w.write_all(b"<TUI>")
            },
            |_, _| Some(Cow::Borrowed("\x1bPqSIXEL_A\x1b\\")),
        )
        .unwrap();
        assert!(res1.pixels_touched);
        assert_eq!(res1.committed.len(), 1);
        let s1 = String::from_utf8(out1).unwrap();
        assert!(s1.starts_with("<TUI>\x1b[3;5H\x1bPqSIXEL_A\x1b\\"));

        // Frame 2: unchanged -> no pixel bytes written, TUI still runs
        let mut out2 = Vec::new();
        let res2 = reconcile_and_emit_pixels(
            &mut tracker,
            &mut out2,
            std::slice::from_ref(&sixel_a),
            (80, 24),
            |w, plan| {
                assert!(plan.is_noop());
                w.write_all(b"<TUI2>")
            },
            |_, _| panic!("resolve_payload must not run on no-op frame"),
        )
        .unwrap();
        assert!(!res2.pixels_touched);
        assert_eq!(out2, b"<TUI2>");

        // Frame 3: disappear -> erases BEFORE <TUI3>, writes no payload
        let mut out3 = Vec::new();
        let res3 = reconcile_and_emit_pixels(
            &mut tracker,
            &mut out3,
            &[],
            (80, 24),
            |w, plan| {
                assert!(plan.erase_and_redraw);
                assert_eq!(plan.erase_rects, vec![sixel_a.rect]);
                w.write_all(b"<TUI3>")
            },
            |_, _| panic!("resolve_payload must not run when desired is empty"),
        )
        .unwrap();
        assert!(res3.pixels_touched);
        assert!(res3.committed.is_empty());
        let s3 = String::from_utf8(out3).unwrap();
        assert!(s3.starts_with("\x1b[0m"));
        assert!(s3.ends_with("<TUI3>"));
    }

    #[test]
    fn test_cached_pixel_payload_len_and_resolve_with_crop() {
        let png = make_png(160, 120);
        let caps = TerminalGraphicsCaps {
            protocol: TerminalImageProtocol::Sixel,
            cell_px: (8, 16),
            cell_px_exact: true,
        };
        let rendered =
            decode_and_render_for_protocol(&png, FitBox::scrollable(20, 8, 200), (0, 0, 0), caps)
                .unwrap();

        // An uncropped viewport shares the stored payload; a cropped one is encoded fresh.
        let (shared, _, _) = rendered.viewport_pixel_payload(0, 0, 200, 100).unwrap();
        assert!(Arc::ptr_eq(
            &shared,
            rendered.pixel_payload.as_ref().unwrap()
        ));
        assert!(matches!(
            rendered.viewport_pixel_payload_cow(0, 0, 200, 100),
            Some((Cow::Borrowed(_), _, _))
        ));
        assert!(matches!(
            rendered.viewport_pixel_payload_cow(1, 1, 10, 4),
            Some((Cow::Owned(_), _, _))
        ));

        let mut cache = DecodedImageCache::new();
        cache.insert("base:img".to_string(), rendered);

        let crop_key = format_pixel_crop_key("base:img", 1, 1, 10, 4);
        assert!(cached_pixel_payload_len(&cache, &crop_key, 10, 4).is_some());
        let payload = resolve_cached_pixel_payload(&cache, &crop_key, 10, 4).unwrap();
        assert!(payload.starts_with("\x1bP0;1;q\"1;1;"));
        assert!(payload.ends_with("\x1b\\"));

        // Full payload path borrows without cloning when viewport fits rendered dimensions
        let full = resolve_cached_pixel_payload(&cache, "base:img", 200, 100).unwrap();
        assert!(matches!(full, Cow::Borrowed(_)));
        assert!(full.starts_with("\x1bP0;1;q\"1;1;"));

        // Zero viewport or missing key returns None
        assert!(cached_pixel_payload_len(&cache, &crop_key, 0, 4).is_none());
        assert!(resolve_cached_pixel_payload(&cache, "missing:key", 10, 4).is_none());
    }
}
