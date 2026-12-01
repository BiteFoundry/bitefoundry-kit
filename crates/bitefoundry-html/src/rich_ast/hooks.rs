//! Extensible hook trait and output sink for semantic HTML DOM walking.

use scraper::ElementRef;

use super::model::{
    collapse_html_whitespace, push_merged_span, spans_are_blank, trim_spans, RichBlock, RichSpan,
    TextStyleFlags,
};

/// Result returned by [`HtmlIngressHooks::on_element`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookDecision {
    /// Proceed with the default built-in handler for this element.
    Continue,
    /// Element was completely handled (or suppressed); skip default handling and children.
    Handled,
}

/// Mutable output sink exposed to [`HtmlIngressHooks`] during HTML DOM walking.
#[derive(Debug)]
pub struct HtmlEmitSink<Ext = ()> {
    blocks: Vec<RichBlock<Ext>>,
    pub(crate) current_spans: Vec<RichSpan>,
    next_image_index: usize,
}

impl<Ext> Default for HtmlEmitSink<Ext> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Ext> HtmlEmitSink<Ext> {
    pub fn new() -> Self {
        Self {
            blocks: Vec::new(),
            current_spans: Vec::new(),
            next_image_index: 0,
        }
    }

    pub fn blocks(&self) -> &[RichBlock<Ext>] {
        &self.blocks
    }

    pub fn blocks_mut(&mut self) -> &mut Vec<RichBlock<Ext>> {
        &mut self.blocks
    }

    pub fn into_blocks(self) -> Vec<RichBlock<Ext>> {
        self.blocks
    }

    /// Allocates and returns the next 0-based inline image index.
    pub fn next_image_index(&mut self) -> usize {
        let idx = self.next_image_index;
        self.next_image_index += 1;
        idx
    }

    /// Pushes collapsed inline text into the active paragraph buffer.
    pub fn push_inline_text(&mut self, raw: &str, style: TextStyleFlags, href: Option<&str>) {
        let collapsed = collapse_html_whitespace(raw);
        if collapsed.is_empty() {
            return;
        }
        let to_push = if collapsed == " "
            && (self.current_spans.is_empty()
                || self
                    .current_spans
                    .last()
                    .is_some_and(|s| s.text.ends_with('\n') || s.text.ends_with(' ')))
        {
            return;
        } else if self.current_spans.is_empty() {
            collapsed.trim_start().to_string()
        } else {
            collapsed
        };
        if !to_push.is_empty() {
            self.push_raw_span(&to_push, style, href);
        }
    }

    /// Pushes pre-normalized text directly into the active paragraph buffer.
    pub fn push_raw_span(&mut self, text: &str, style: TextStyleFlags, href: Option<&str>) {
        push_merged_span(&mut self.current_spans, text, style, href);
    }

    /// Drains the active inline spans into a trimmed [`RichBlock::Paragraph`] if non-blank.
    pub fn take_paragraph(&mut self) -> Option<RichBlock<Ext>> {
        let spans = std::mem::take(&mut self.current_spans);
        if spans_are_blank(&spans) {
            None
        } else {
            Some(RichBlock::Paragraph(trim_spans(spans)))
        }
    }

    /// Flushes any buffered inline spans as a paragraph directly onto `blocks`.
    pub fn flush_paragraph(&mut self) {
        if let Some(p) = self.take_paragraph() {
            self.blocks.push(p);
        }
    }

    /// Appends a completed block directly onto `blocks`.
    pub fn push_block(&mut self, block: RichBlock<Ext>) {
        self.blocks.push(block);
    }
}

/// Extension hooks for app-specific HTML semantics (e.g. Teams `<at>`/`<attachment>`/`<emoji>`,
/// Outlook `cid:` tracking, tracking pixels, and quoted-history folding).
pub trait HtmlIngressHooks<Ext = ()> {
    /// Called for every visible element before built-in tag handling.
    fn on_element(
        &mut self,
        _el_ref: ElementRef<'_>,
        _style: TextStyleFlags,
        _href: Option<&str>,
        _sink: &mut HtmlEmitSink<Ext>,
    ) -> HookDecision {
        HookDecision::Continue
    }

    /// Return `true` to skip an element inside `<blockquote>` (e.g. Teams `itemprop="time"`).
    fn should_skip_quote_element(&mut self, _el_ref: ElementRef<'_>) -> bool {
        false
    }

    /// Intercepts every block emitted by the built-in walker. Return `None` to consume/redirect it.
    fn on_block(&mut self, block: RichBlock<Ext>) -> Option<RichBlock<Ext>> {
        Some(block)
    }

    /// Called once after DOM walking and final paragraph flush complete.
    fn on_finish(&mut self, _blocks: &mut Vec<RichBlock<Ext>>) {}
}

/// Default no-op hooks implementation for plain [`RichBlock<()>`] parsing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopHtmlHooks;

impl HtmlIngressHooks<()> for NoopHtmlHooks {}
