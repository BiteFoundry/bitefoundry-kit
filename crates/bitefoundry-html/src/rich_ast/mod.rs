//! Semantic HTML & Markdown ingress parser producing a shared `RichBlock` AST.
//!
//! Designed for terminal messaging and mail clients (such as BiteFoundry Teams and Outlook)
//! to parse untrusted HTML or plain-Markdown bodies into structured blocks with:
//! - compact `Copy` bitflags for inline text styling ([`TextStyleFlags`]),
//! - bounded O(1) LRU parse caching ([`HtmlParseCache`]),
//! - extensible DOM hooks ([`HtmlIngressHooks`]) for app-specific elements and post-processing,
//! - layout-vs-data HTML table linearization ([`should_linearize_table`], [`linearize_table`]),
//! - `pulldown-cmark` plain-Markdown ingress fallback ([`parse_markdown_to_blocks`]),
//! - plain-text and GFM Markdown serializers ([`blocks_to_plain`], [`blocks_to_markdown`]).

pub mod cache;
mod hooks;
pub mod html;
mod html_filters;
pub mod markdown;
pub mod model;
mod serialize;
mod table;

#[cfg(test)]
mod tests;

pub use cache::{
    compute_cache_key, FastHash64, HtmlCacheKey, HtmlParseCache, DEFAULT_CACHE_CAPACITY,
    DEFAULT_MAX_HTML_BYTES,
};
pub use html::{
    collect_raw_text, detect_code_lang, has_display_none, has_nested_table, is_ignored_noise_tag,
    is_presentation_role, lang_from_class, linearize_table, normalize_content_id,
    parse_html_to_blocks, parse_html_to_blocks_with_hooks, should_linearize_table, HookDecision,
    HtmlEmitSink, HtmlIngressHooks, NoopHtmlHooks,
};
pub use markdown::{
    blocks_to_markdown, blocks_to_markdown_formatted, blocks_to_markdown_with, blocks_to_plain,
    blocks_to_plain_formatted, blocks_to_plain_with, parse_markdown_to_blocks,
    parse_markdown_to_blocks_ext, spans_to_markdown, spans_to_plain, CustomBlockFormatter,
};
pub use model::{
    collapse_html_whitespace, collapse_inline_spaces, push_merged_span, spans_are_blank,
    trim_spans, trim_spans_end, RichBlock, RichListItem, RichSpan, RichTable, TextStyleFlags,
};
