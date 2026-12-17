//! Interactive HTML & Markdown preview modal state, semantic theme mapping,
//! layout hit-testing, and keyboard/mouse input handlers.
//!
//! Wraps [`bitefoundry_html::HtmlViewSession`] (`0 MB` idle on static HTML/Markdown;
//! on-demand sandboxed QuickJS when the `html-js` feature is enabled) and bridges inline
//! graphics through [`bitefoundry_media`] + Ratatui [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip)
//! cell masking.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use bitefoundry_html::{ContentKind, HtmlEffect, HtmlViewSession, JsKeyModifiers, SourceKind};
use bitefoundry_media::{RenderedTerminalImage, TerminalImageProtocol};
use bitefoundry_tui_chrome::{
    centered_modal_rect, is_actionable_key, normalize_ime_key, printable_text_char,
};
use bitefoundry_tui_mouse::{ScrollbarDrag, ScrollbarGeom};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::pixel::rect_contains;

pub use crate::html_preview_render::{
    draw_html_preview_modal, html_theme_from_semantic, html_theme_from_tokens,
    render_html_preview_modal, HtmlRenderContext, HtmlThemeExt,
};

/// Display mode of [`HtmlPreviewState`] (Rich/Rendered DOM vs. Raw source view).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HtmlPreviewMode {
    /// Interactive rendered HTML or Markdown document.
    #[default]
    Rich,
    /// Syntax-highlighted raw HTML or Markdown source view.
    Raw,
}

impl HtmlPreviewMode {
    /// Returns `true` when displaying raw source text.
    #[must_use]
    pub const fn is_raw(self) -> bool {
        matches!(self, Self::Raw)
    }

    /// Returns the toggled counterpart mode.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Rich => Self::Raw,
            Self::Raw => Self::Rich,
        }
    }

    /// Returns the compact title-bar badge (`RAW`, `MD`, or `HTML`).
    #[must_use]
    pub const fn badge(self, source_kind: SourceKind) -> &'static str {
        match self {
            Self::Raw => "RAW",
            Self::Rich => match source_kind {
                SourceKind::Markdown => "MD",
                SourceKind::Html => "HTML",
            },
        }
    }
}

/// Outcome returned by [`HtmlPreviewState`] key, mouse, scroll, and scrollbar handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlPreviewOutcome {
    /// Event consumed; keep the modal open with no external side-effect.
    Continue,
    /// Dismiss the modal (`Esc`, `q`, `Ctrl+C`, or clicking `[✕ Esc]`).
    Close,
    /// Serve/open the current document in an external browser (`o` or clicking `[o: Browser]`).
    OpenInBrowser,
    /// Copy the raw HTML/Markdown source to the clipboard (`y`).
    CopyRaw,
    /// Switched between Rich/Rendered and Raw source mode (`m` / `r` or clicking `[m: ...]`).
    ToggleMode,
    /// Vertical scroll position changed via keyboard, wheel, or scrollbar click/drag.
    ScrollChanged,
    /// Document state or inline rendering options changed and a re-render is requested.
    RequestReRender,
    /// User activated an external hyperlink inside the HTML/Markdown document.
    OpenUrl(String),
    /// User interaction or inline script produced a status/toast message.
    Toast(String),
}

/// Rendered screen geometry for an HTML preview modal, enabling direct mouse hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HtmlPreviewLayout {
    /// Outer modal border rectangle.
    pub modal: Rect,
    /// Inner scrollable document content viewport (excludes scrollbar and footer).
    pub viewport: Rect,
    /// Clickable `[m: Raw]` / `[m: Rich]` toggle pill on the top border (or [`Rect::ZERO`]).
    pub mode_button: Rect,
    /// Clickable `[o: Browser]` pill on the top border (or [`Rect::ZERO`]).
    pub browser_button: Rect,
    /// Clickable `[✕ Esc]` pill on the top-right border (or [`Rect::ZERO`]).
    pub close_button: Rect,
    /// Vertical scrollbar track rectangle (or [`Rect::ZERO`] if not scrollable).
    pub scrollbar: Rect,
    /// Computed scrollbar geometry for track click & thumb drag mapping.
    pub scrollbar_geom: Option<ScrollbarGeom>,
    /// Total rendered logical lines in the current layout width & mode.
    pub total_lines: usize,
    /// Maximum valid `scroll_y` offset for the current viewport height.
    pub max_scroll_y: u16,
}

impl HtmlPreviewLayout {
    /// Returns `true` when the modal did not fit in the available terminal area.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.modal.width == 0 || self.modal.height == 0
    }
}

/// Cached decoded terminal graphic for an inline HTML `<img>` / `<svg>` / `<canvas>` slot.
#[derive(Debug, Clone)]
pub struct CachedHtmlGraphic {
    pub source_bytes: Arc<[u8]>,
    pub cell_px: (u16, u16),
    pub bg_rgb: (u8, u8, u8),
    pub rendered: RenderedTerminalImage,
}

/// Stateful HTML/Markdown preview modal bridging [`HtmlViewSession`], inline graphic caching,
/// scrollbar dragging, and keyboard/mouse interaction.
pub struct HtmlPreviewState {
    pub session: HtmlViewSession,
    pub last_served_url: Option<String>,
    pub show_link_urls: bool,
    /// Show the browser shortcut in the footer (default `true`).
    pub show_browser_hint: bool,
    /// Show the copy shortcut in the footer (default `true`).
    pub show_copy_hint: bool,
    pub last_layout: HtmlPreviewLayout,
    pub scrollbar_drag: ScrollbarDrag<u8>,
    pub(crate) ensure_focus_visible: bool,
    pub(crate) graphic_cache: HashMap<(usize, u16, TerminalImageProtocol), CachedHtmlGraphic>,
    /// `(pixel_key, kitty_slot_index, payload)` of the viewport-cropped graphics drawn last frame,
    /// so a redraw at an unchanged scroll offset skips the crop and re-encode.
    pub(crate) cropped_payloads: Vec<(String, u32, Arc<str>)>,
}

impl Drop for HtmlPreviewState {
    fn drop(&mut self) {
        self.graphic_cache.clear();
    }
}

impl fmt::Debug for HtmlPreviewState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlPreviewState")
            .field("title", &self.session.title())
            .field("mode", &self.mode())
            .field("js_active", &self.session.js_active)
            .field("scroll_y", &self.session.scroll_y)
            .field("focused_control", &self.session.focused_control)
            .field("editing_input", &self.session.editing_input)
            .field("last_served_url", &self.last_served_url)
            .field("cached_graphics", &self.graphic_cache.len())
            .finish()
    }
}

impl HtmlPreviewState {
    /// Wraps an existing [`HtmlViewSession`] into an [`HtmlPreviewState`].
    #[must_use]
    pub fn from_session(mut session: HtmlViewSession) -> Self {
        let init_effects = session.take_pending_effects();
        for eff in init_effects {
            if let HtmlEffect::Toast(msg) = eff {
                session.last_status = Some(msg);
            }
        }
        Self {
            session,
            last_served_url: None,
            show_link_urls: false,
            show_browser_hint: true,
            show_copy_hint: true,
            last_layout: HtmlPreviewLayout::default(),
            scrollbar_drag: ScrollbarDrag::new(),
            ensure_focus_visible: false,
            graphic_cache: HashMap::new(),
            cropped_payloads: Vec::new(),
        }
    }

    /// Sets the visibility of the browser shortcut in the footer.
    #[must_use]
    pub const fn with_browser_hint(mut self, show: bool) -> Self {
        self.show_browser_hint = show;
        self
    }

    /// Sets the visibility of the copy shortcut in the footer.
    #[must_use]
    pub const fn with_copy_hint(mut self, show: bool) -> Self {
        self.show_copy_hint = show;
        self
    }

    /// Creates an HTML preview modal state from raw HTML source.
    #[must_use]
    pub fn new(title: Option<String>, raw_html: String) -> Self {
        Self::from_session(HtmlViewSession::new(title, raw_html))
    }

    /// Creates a Markdown preview modal state from raw Markdown source.
    #[must_use]
    pub fn new_markdown(title: Option<String>, raw_md: String) -> Self {
        Self::from_session(HtmlViewSession::new_markdown(title, raw_md))
    }

    /// Creates an HTML or Markdown preview modal state from a sniffed [`ContentKind`].
    #[must_use]
    pub fn from_content(title: Option<String>, kind: ContentKind, raw: String) -> Self {
        Self::from_session(HtmlViewSession::from_content(title, kind, raw))
    }

    /// Computes the centered modal bounding rectangle for terminal `area`.
    #[must_use]
    pub fn modal_rect(area: Rect) -> Rect {
        let w = area.width.saturating_sub(4).max(24).min(area.width);
        let h = area.height.saturating_sub(2).max(10).min(area.height);
        centered_modal_rect(area, w, h)
    }

    /// Returns the active display mode ([`HtmlPreviewMode::Rich`] or [`HtmlPreviewMode::Raw`]).
    #[must_use]
    pub const fn mode(&self) -> HtmlPreviewMode {
        if self.session.raw_mode {
            HtmlPreviewMode::Raw
        } else {
            HtmlPreviewMode::Rich
        }
    }

    /// Explicitly sets the display mode, finishing any inline input edit and resetting scroll.
    pub fn set_mode(&mut self, mode: HtmlPreviewMode) {
        if self.mode() != mode {
            let _ = self.toggle_mode();
        }
    }

    /// Toggles between [`HtmlPreviewMode::Rich`] and [`HtmlPreviewMode::Raw`], resetting scroll.
    pub fn toggle_mode(&mut self) -> HtmlPreviewMode {
        if self.session.editing_input.is_some() {
            let _ = self.session.finish_editing();
        }
        let raw = self.session.toggle_raw_mode();
        self.session.scroll_y = 0;
        if raw {
            HtmlPreviewMode::Raw
        } else {
            HtmlPreviewMode::Rich
        }
    }

    /// Returns `true` while the user is typing into an inline HTML `<input>` / `<textarea>`.
    #[must_use]
    pub const fn is_editing_input(&self) -> bool {
        self.session.editing_input.is_some()
    }

    /// Returns the resolved document title or a sensible source-kind fallback.
    #[must_use]
    pub fn title(&self) -> &str {
        self.session
            .title()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(match self.session.source_kind() {
                SourceKind::Markdown => "Markdown Preview",
                SourceKind::Html => "HTML Preview",
            })
    }

    /// Returns the underlying raw HTML or Markdown source string.
    #[must_use]
    pub fn raw_html(&self) -> &str {
        self.session.raw_html()
    }

    /// Returns standalone HTML ready to serve in an external browser.
    #[must_use]
    pub fn serve_html(&self) -> String {
        self.session.serve_html()
    }

    /// Returns the current vertical scroll offset in terminal rows.
    #[must_use]
    pub const fn scroll_y(&self) -> u16 {
        self.session.scroll_y
    }

    /// Sets the vertical scroll offset (clamped on the next render pass).
    pub fn set_scroll_y(&mut self, scroll_y: u16) {
        self.session.scroll_y = scroll_y;
    }

    /// Returns the number of cached inline graphics currently held by this modal.
    #[must_use]
    pub fn cached_graphic_count(&self) -> usize {
        self.graphic_cache.len()
    }

    /// Evicts all cached inline graphics (forces re-decode on next render).
    pub fn clear_graphic_cache(&mut self) {
        self.graphic_cache.clear();
        self.cropped_payloads.clear();
    }

    /// Handles a single [`KeyEvent`] (with Korean 2-beolsik IME normalization in navigation mode
    /// and Windows AltGr-safe character entry in inline `<input>` editing mode).
    pub fn handle_key(&mut self, key: KeyEvent) -> HtmlPreviewOutcome {
        if !is_actionable_key(key) {
            return HtmlPreviewOutcome::Continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(normalize_ime_key(key).code, KeyCode::Char('c' | 'C'))
        {
            return HtmlPreviewOutcome::Close;
        }

        if self.session.editing_input.is_some() {
            return self.handle_editing_key(key);
        }

        let key = normalize_ime_key(key);
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page_step = self.last_layout.viewport.height.saturating_sub(2).max(10);

        // Page scripts see navigation keys first; a handled key skips the default scroll/activation.
        if let Some((dom_key, dom_code)) = dom_nav_key(key.code).filter(|_| self.session.js_active)
        {
            let mods = JsKeyModifiers {
                ctrl: has_ctrl,
                alt: key.modifiers.contains(KeyModifiers::ALT),
                shift: key.modifiers.contains(KeyModifiers::SHIFT),
                meta: key.modifiers.contains(KeyModifiers::SUPER),
            };
            let (prevented, effects) = self.session.dispatch_key(dom_key, dom_code, mods);
            if !effects.is_empty() {
                return self.apply_effects(effects);
            }
            if prevented {
                return HtmlPreviewOutcome::Continue;
            }
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') if !has_ctrl => HtmlPreviewOutcome::Close,
            KeyCode::Tab => {
                self.session.focus_next_control();
                self.ensure_focus_visible = true;
                HtmlPreviewOutcome::RequestReRender
            }
            KeyCode::BackTab => {
                self.session.focus_prev_control();
                self.ensure_focus_visible = true;
                HtmlPreviewOutcome::RequestReRender
            }
            KeyCode::Enter => {
                let effects = self.session.activate_focused();
                self.apply_effects(effects)
            }
            KeyCode::Char(' ') => {
                if self.session.focused_control.is_some() {
                    let effects = self.session.activate_focused();
                    self.apply_effects(effects)
                } else {
                    self.handle_scroll(i32::from((page_step / 2).max(4)))
                }
            }
            KeyCode::Char('m' | 'M' | 'r' | 'R') if !has_ctrl => {
                self.toggle_mode();
                HtmlPreviewOutcome::ToggleMode
            }
            KeyCode::Char('o' | 'O') if !has_ctrl => HtmlPreviewOutcome::OpenInBrowser,
            KeyCode::Char('y') if !has_ctrl => HtmlPreviewOutcome::CopyRaw,
            KeyCode::Char('h') if !has_ctrl => {
                self.show_link_urls = !self.show_link_urls;
                HtmlPreviewOutcome::RequestReRender
            }
            KeyCode::Up | KeyCode::Char('k') if !has_ctrl => self.handle_scroll(-2),
            KeyCode::Down | KeyCode::Char('j') if !has_ctrl => self.handle_scroll(2),
            KeyCode::PageUp => self.handle_scroll(-i32::from(page_step)),
            KeyCode::PageDown => self.handle_scroll(i32::from(page_step)),
            KeyCode::Char('u') if has_ctrl => self.handle_scroll(-i32::from(page_step / 2).max(1)),
            KeyCode::Char('d') if has_ctrl => self.handle_scroll(i32::from(page_step / 2).max(1)),
            KeyCode::Home | KeyCode::Char('g') if !has_ctrl => {
                self.session.scroll_y = 0;
                HtmlPreviewOutcome::ScrollChanged
            }
            KeyCode::End | KeyCode::Char('G') if !has_ctrl => {
                self.session.scroll_y = if self.last_layout.total_lines > 0 {
                    self.last_layout.max_scroll_y
                } else {
                    u16::MAX
                };
                HtmlPreviewOutcome::ScrollChanged
            }
            _ => HtmlPreviewOutcome::Continue,
        }
    }

    fn handle_editing_key(&mut self, key: KeyEvent) -> HtmlPreviewOutcome {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                let effects = self.session.finish_editing();
                self.apply_effects(effects)
            }
            KeyCode::Backspace => {
                self.session.backspace();
                HtmlPreviewOutcome::RequestReRender
            }
            KeyCode::Tab => {
                let effects = self.session.finish_editing();
                self.session.focus_next_control();
                self.ensure_focus_visible = true;
                let outcome = self.apply_effects(effects);
                if outcome == HtmlPreviewOutcome::Continue {
                    HtmlPreviewOutcome::RequestReRender
                } else {
                    outcome
                }
            }
            KeyCode::BackTab => {
                let effects = self.session.finish_editing();
                self.session.focus_prev_control();
                self.ensure_focus_visible = true;
                let outcome = self.apply_effects(effects);
                if outcome == HtmlPreviewOutcome::Continue {
                    HtmlPreviewOutcome::RequestReRender
                } else {
                    outcome
                }
            }
            _ => {
                if let Some(ch) = printable_text_char(key) {
                    self.session.input_char(ch);
                    HtmlPreviewOutcome::RequestReRender
                } else {
                    HtmlPreviewOutcome::Continue
                }
            }
        }
    }

    /// Pastes text into the currently active inline HTML text input (ignoring control chars).
    pub fn handle_paste(&mut self, text: &str) -> HtmlPreviewOutcome {
        if self.session.editing_input.is_none() {
            return HtmlPreviewOutcome::Continue;
        }
        let mut changed = false;
        for ch in text.chars() {
            if !ch.is_control() {
                self.session.input_char(ch);
                changed = true;
            }
        }
        if changed {
            HtmlPreviewOutcome::RequestReRender
        } else {
            HtmlPreviewOutcome::Continue
        }
    }

    /// Applies a relative vertical scroll `delta` (negative = up, positive = down).
    pub fn handle_scroll(&mut self, delta: i32) -> HtmlPreviewOutcome {
        let prev = self.session.scroll_y;
        if delta < 0 {
            let step = u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX);
            self.session.scroll_y = self.session.scroll_y.saturating_sub(step);
        } else if delta > 0 {
            let step = u16::try_from(delta).unwrap_or(u16::MAX);
            let next = self.session.scroll_y.saturating_add(step);
            self.session.scroll_y = if self.last_layout.total_lines > 0 {
                next.min(self.last_layout.max_scroll_y)
            } else {
                next
            };
        }
        if self.session.scroll_y != prev || delta != 0 {
            HtmlPreviewOutcome::ScrollChanged
        } else {
            HtmlPreviewOutcome::Continue
        }
    }

    /// Routes a primary mouse click at terminal `(col, row)` against `layout`.
    pub fn handle_mouse_click(
        &mut self,
        col: u16,
        row: u16,
        layout: &HtmlPreviewLayout,
    ) -> HtmlPreviewOutcome {
        if rect_contains(layout.close_button, col, row) {
            return HtmlPreviewOutcome::Close;
        }
        if rect_contains(layout.mode_button, col, row) {
            self.toggle_mode();
            return HtmlPreviewOutcome::ToggleMode;
        }
        if rect_contains(layout.browser_button, col, row) {
            return HtmlPreviewOutcome::OpenInBrowser;
        }
        if rect_contains(layout.scrollbar, col, row) {
            if let Some(geom) = layout.scrollbar_geom {
                if let Some(new_offset) = self.scrollbar_drag.handle_click(0_u8, geom, row) {
                    self.session.scroll_y = u16::try_from(new_offset).unwrap_or(u16::MAX);
                    return HtmlPreviewOutcome::ScrollChanged;
                }
            }
            return HtmlPreviewOutcome::Continue;
        }
        if rect_contains(layout.viewport, col, row) {
            let line_index =
                usize::from(self.session.scroll_y) + usize::from(row - layout.viewport.y);
            let rel_col = col - layout.viewport.x;
            let effects = self.session.click_at(line_index, rel_col);
            return self.apply_effects(effects);
        }
        HtmlPreviewOutcome::Continue
    }

    /// Updates vertical scroll while the user drags the scrollbar thumb to `row`.
    pub fn handle_scrollbar_drag(&mut self, row: u16) -> HtmlPreviewOutcome {
        if let Some(new_offset) = self.scrollbar_drag.update(row) {
            let next = u16::try_from(new_offset).unwrap_or(u16::MAX);
            if next != self.session.scroll_y {
                self.session.scroll_y = next;
                return HtmlPreviewOutcome::ScrollChanged;
            }
        }
        HtmlPreviewOutcome::Continue
    }

    /// Ends any active scrollbar thumb drag gesture.
    pub fn handle_scrollbar_release(&mut self) {
        self.scrollbar_drag.end();
    }

    fn apply_effects(&mut self, effects: Vec<HtmlEffect>) -> HtmlPreviewOutcome {
        let mut open_url: Option<String> = None;
        let mut toast: Option<String> = None;
        let mut dom_changed = false;

        for effect in effects {
            match effect {
                HtmlEffect::None => {}
                HtmlEffect::DomChanged => {
                    dom_changed = true;
                    self.graphic_cache.clear();
                }
                HtmlEffect::OpenUrl(url) => {
                    if open_url.is_none() {
                        open_url = Some(url);
                    }
                }
                HtmlEffect::Toast(msg) => {
                    self.session.last_status = Some(msg.clone());
                    toast = Some(msg);
                }
                HtmlEffect::FormSubmitted { action, fields } => {
                    let target = if action.trim().is_empty() {
                        "local form"
                    } else {
                        action.as_str()
                    };
                    let summary = if fields.is_empty() {
                        format!("Form submitted -> {target}")
                    } else {
                        let pairs = fields
                            .iter()
                            .map(|(k, v)| format!("{k}={v}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("Form submitted -> {target} ({pairs})")
                    };
                    self.session.last_status = Some(summary.clone());
                    toast = Some(summary);
                }
            }
        }

        if let Some(url) = open_url {
            HtmlPreviewOutcome::OpenUrl(url)
        } else if let Some(msg) = toast {
            HtmlPreviewOutcome::Toast(msg)
        } else if dom_changed {
            HtmlPreviewOutcome::RequestReRender
        } else {
            HtmlPreviewOutcome::Continue
        }
    }
}

/// W3C `KeyboardEvent` `(key, code)` of the navigation keys forwarded to page scripts.
fn dom_nav_key(code: KeyCode) -> Option<(&'static str, &'static str)> {
    Some(match code {
        KeyCode::Left => ("ArrowLeft", "ArrowLeft"),
        KeyCode::Right => ("ArrowRight", "ArrowRight"),
        KeyCode::Up => ("ArrowUp", "ArrowUp"),
        KeyCode::Down => ("ArrowDown", "ArrowDown"),
        KeyCode::PageUp => ("PageUp", "PageUp"),
        KeyCode::PageDown => ("PageDown", "PageDown"),
        KeyCode::Home => ("Home", "Home"),
        KeyCode::End => ("End", "End"),
        KeyCode::Char(' ') => (" ", "Space"),
        _ => return None,
    })
}
