//! Semantic HTML DOM walker and extensible [`HtmlIngressHooks`] trait.
//!
//! Filter helpers and layout-vs-data table functions are re-exported here from
//! [`super::html_filters`] and [`super::table`].

use scraper::{ElementRef, Html, Node};

use super::html_filters::extract_cid;
use super::model::{
    spans_are_blank, trim_spans, RichBlock, RichListItem, RichSpan, TextStyleFlags,
};
use super::table::parse_data_table;

pub use super::hooks::{HookDecision, HtmlEmitSink, HtmlIngressHooks, NoopHtmlHooks};
pub use super::html_filters::{
    collect_raw_text, detect_code_lang, has_display_none, is_ignored_noise_tag,
    is_presentation_role, lang_from_class, normalize_content_id,
};
pub use super::table::{has_nested_table, linearize_table, should_linearize_table};

/// Parses an HTML fragment into `Vec<RichBlock<()>>` using default rules.
pub fn parse_html_to_blocks(html: &str) -> Vec<RichBlock> {
    let mut hooks = NoopHtmlHooks;
    parse_html_to_blocks_with_hooks(html, &mut hooks)
}

/// Parses an HTML fragment into `Vec<RichBlock<Ext>>` with custom [`HtmlIngressHooks`].
pub fn parse_html_to_blocks_with_hooks<Ext, H: HtmlIngressHooks<Ext>>(
    html: &str,
    hooks: &mut H,
) -> Vec<RichBlock<Ext>> {
    let mut sink = HtmlEmitSink::new();
    if !html.trim().is_empty() {
        let fragment = Html::parse_fragment(html);
        walk_children(
            fragment.root_element(),
            TextStyleFlags::NONE,
            None,
            &mut sink,
            hooks,
        );
        flush_through_hooks(&mut sink, hooks);
    }
    let mut blocks = sink.into_blocks();
    hooks.on_finish(&mut blocks);
    blocks
}

pub(crate) fn emit_block<Ext, H: HtmlIngressHooks<Ext>>(
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
    block: RichBlock<Ext>,
) {
    if let Some(b) = hooks.on_block(block) {
        sink.push_block(b);
    }
}

pub(crate) fn flush_through_hooks<Ext, H: HtmlIngressHooks<Ext>>(
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    if let Some(p) = sink.take_paragraph() {
        emit_block(sink, hooks, p);
    }
}

pub(crate) fn walk_children<Ext, H: HtmlIngressHooks<Ext>>(
    parent: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    for child in parent.children() {
        match child.value() {
            Node::Text(text) => sink.push_inline_text(text.text.as_ref(), style, href),
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    handle_element(child_el, style, href, sink, hooks);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn handle_element<Ext, H: HtmlIngressHooks<Ext>>(
    el_ref: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    let el = el_ref.value();
    let tag = el.name();
    if is_ignored_noise_tag(tag) || has_display_none(el) {
        return;
    }
    if hooks.on_element(el_ref, style, href, sink) == HookDecision::Handled {
        return;
    }

    match tag {
        "br" => sink.push_raw_span("\n", TextStyleFlags::NONE, None),
        "hr" => {
            flush_through_hooks(sink, hooks);
            emit_block(sink, hooks, RichBlock::Divider);
        }
        "b" | "strong" => walk_children(el_ref, style | TextStyleFlags::BOLD, href, sink, hooks),
        "i" | "em" => walk_children(el_ref, style | TextStyleFlags::ITALIC, href, sink, hooks),
        "s" | "strike" | "del" => {
            walk_children(el_ref, style | TextStyleFlags::STRIKE, href, sink, hooks);
        }
        "u" => walk_children(el_ref, style | TextStyleFlags::UNDERLINE, href, sink, hooks),
        "code" => {
            let raw = collect_raw_text(el_ref);
            if !raw.is_empty() {
                sink.push_raw_span(&raw, style | TextStyleFlags::CODE, href);
            }
        }
        "a" => {
            let link_href = el
                .attr("href")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(href);
            let next_style = if link_href.is_some() {
                style | TextStyleFlags::LINK
            } else {
                style
            };
            walk_children(el_ref, next_style, link_href, sink, hooks);
        }
        "p" | "div" | "section" | "article" | "main" | "header" | "footer" | "center" => {
            flush_through_hooks(sink, hooks);
            walk_children(el_ref, style, href, sink, hooks);
            flush_through_hooks(sink, hooks);
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            flush_through_hooks(sink, hooks);
            let level = tag[1..].parse::<u8>().unwrap_or(1);
            let spans = collect_inline_spans(el_ref, style, href, sink, hooks);
            if !spans_are_blank(&spans) {
                emit_block(
                    sink,
                    hooks,
                    RichBlock::Heading {
                        level,
                        spans: trim_spans(spans),
                    },
                );
            }
        }
        "blockquote" => {
            flush_through_hooks(sink, hooks);
            let spans = collect_quote_spans(el_ref, style, href, sink, hooks);
            if !spans_are_blank(&spans) {
                emit_block(sink, hooks, RichBlock::Quote(trim_spans(spans)));
            }
        }
        "pre" => {
            flush_through_hooks(sink, hooks);
            let lang = detect_code_lang(el_ref);
            let code = collect_raw_text(el_ref);
            let trimmed = code.trim_matches(|c| c == '\r' || c == '\n');
            if !trimmed.is_empty() {
                emit_block(
                    sink,
                    hooks,
                    RichBlock::CodeBlock {
                        lang,
                        code: trimmed.to_string(),
                    },
                );
            }
        }
        "ul" => {
            flush_through_hooks(sink, hooks);
            let mut items = Vec::new();
            collect_list_items(el_ref, 0, style, href, sink, hooks, &mut items);
            if !items.is_empty() {
                emit_block(sink, hooks, RichBlock::BulletList(items));
            }
        }
        "ol" => {
            flush_through_hooks(sink, hooks);
            let start = el
                .attr("start")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(1);
            let mut items = Vec::new();
            collect_list_items(el_ref, 0, style, href, sink, hooks, &mut items);
            if !items.is_empty() {
                emit_block(sink, hooks, RichBlock::OrderedList { start, items });
            }
        }
        "table" => {
            flush_through_hooks(sink, hooks);
            if should_linearize_table(el_ref) {
                linearize_table(el_ref, style, href, sink, hooks);
            } else if let Some(table) = parse_data_table(el_ref, style, href, sink, hooks) {
                emit_block(sink, hooks, RichBlock::Table(table));
            }
        }
        "img" => {
            if let Some(src) = el.attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                flush_through_hooks(sink, hooks);
                let content_id = extract_cid(src);
                let index = sink.next_image_index();
                emit_block(
                    sink,
                    hooks,
                    RichBlock::InlineImageChip {
                        src: src.to_string(),
                        content_id,
                        index,
                    },
                );
            }
        }
        _ => walk_children(el_ref, style, href, sink, hooks),
    }
}

fn collect_list_items<Ext, H: HtmlIngressHooks<Ext>>(
    list_el: ElementRef<'_>,
    depth: u8,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
    out: &mut Vec<RichListItem>,
) {
    for child in list_el.children().filter_map(ElementRef::wrap) {
        if is_ignored_noise_tag(child.value().name()) || has_display_none(child.value()) {
            continue;
        }
        if child.value().name() != "li" {
            continue;
        }
        let saved = std::mem::take(&mut sink.current_spans);
        let mut nested = Vec::new();
        for li_child in child.children() {
            match li_child.value() {
                Node::Text(t) => sink.push_inline_text(t.text.as_ref(), style, href),
                Node::Element(el) => {
                    if let Some(el_child) = ElementRef::wrap(li_child) {
                        if matches!(el.name(), "ul" | "ol") {
                            nested.push(el_child);
                        } else {
                            handle_element(el_child, style, href, sink, hooks);
                        }
                    }
                }
                _ => {}
            }
        }
        let spans = std::mem::replace(&mut sink.current_spans, saved);
        if !spans_are_blank(&spans) {
            out.push(RichListItem::with_depth(trim_spans(spans), depth));
        }
        for sub_list in nested {
            collect_list_items(
                sub_list,
                depth.saturating_add(1),
                style,
                href,
                sink,
                hooks,
                out,
            );
        }
    }
}

pub(crate) fn collect_inline_spans<Ext, H: HtmlIngressHooks<Ext>>(
    el_ref: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) -> Vec<RichSpan> {
    let saved = std::mem::take(&mut sink.current_spans);
    walk_children(el_ref, style, href, sink, hooks);
    std::mem::replace(&mut sink.current_spans, saved)
}

pub(crate) fn collect_quote_spans<Ext, H: HtmlIngressHooks<Ext>>(
    el_ref: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) -> Vec<RichSpan> {
    let saved = std::mem::take(&mut sink.current_spans);
    walk_quote_children(el_ref, style, href, sink, hooks);
    std::mem::replace(&mut sink.current_spans, saved)
}

fn walk_quote_children<Ext, H: HtmlIngressHooks<Ext>>(
    parent: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    for child in parent.children() {
        match child.value() {
            Node::Text(text) => sink.push_inline_text(text.text.as_ref(), style, href),
            Node::Element(el) => {
                if is_ignored_noise_tag(el.name()) || has_display_none(el) {
                    continue;
                }
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                if hooks.should_skip_quote_element(child_el) {
                    continue;
                }
                match el.name() {
                    "p" | "div" => {
                        if !sink.current_spans.is_empty() {
                            sink.push_raw_span("\n", TextStyleFlags::NONE, None);
                        }
                        walk_quote_children(child_el, style, href, sink, hooks);
                    }
                    "br" => sink.push_raw_span("\n", TextStyleFlags::NONE, None),
                    "b" | "strong" => {
                        walk_quote_children(
                            child_el,
                            style | TextStyleFlags::BOLD,
                            href,
                            sink,
                            hooks,
                        );
                    }
                    "i" | "em" => {
                        walk_quote_children(
                            child_el,
                            style | TextStyleFlags::ITALIC,
                            href,
                            sink,
                            hooks,
                        );
                    }
                    "a" => {
                        let link_href = el
                            .attr("href")
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or(href);
                        let next_style = if link_href.is_some() {
                            style | TextStyleFlags::LINK
                        } else {
                            style
                        };
                        walk_quote_children(child_el, next_style, link_href, sink, hooks);
                    }
                    "code" => {
                        let raw = collect_raw_text(child_el);
                        if !raw.is_empty() {
                            sink.push_raw_span(&raw, style | TextStyleFlags::CODE, href);
                        }
                    }
                    _ => walk_quote_children(child_el, style, href, sink, hooks),
                }
            }
            _ => {}
        }
    }
}
