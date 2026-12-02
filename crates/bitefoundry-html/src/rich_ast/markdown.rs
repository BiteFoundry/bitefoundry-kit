//! Plain-Markdown ingress parser (`pulldown-cmark`) and re-exported block serializers.

use std::borrow::Cow;
use std::ops::Range;

use pulldown_cmark::{
    CodeBlockKind, Event as MdEvent, HeadingLevel, Options as MdOptions, Parser as MdParser,
    Tag as MdTag, TagEnd as MdTagEnd,
};

use super::model::{
    collapse_inline_spaces, push_merged_span, spans_are_blank, trim_spans, RichBlock, RichListItem,
    RichSpan, RichTable, TextStyleFlags,
};

pub use super::serialize::{
    blocks_to_markdown, blocks_to_markdown_formatted, blocks_to_markdown_with, blocks_to_plain,
    blocks_to_plain_formatted, blocks_to_plain_with, spans_to_markdown, spans_to_plain,
    CustomBlockFormatter,
};

/// Parses plain/GFM Markdown into `Vec<RichBlock<()>>` via `pulldown-cmark`.
pub fn parse_markdown_to_blocks(input: &str) -> Vec<RichBlock> {
    parse_markdown_to_blocks_ext::<()>(input)
}

/// Parses plain/GFM Markdown into `Vec<RichBlock<Ext>>` via `pulldown-cmark`.
pub fn parse_markdown_to_blocks_ext<Ext>(input: &str) -> Vec<RichBlock<Ext>> {
    if input.trim().is_empty() {
        return Vec::new();
    }

    let opts = MdOptions::ENABLE_STRIKETHROUGH
        | MdOptions::ENABLE_TASKLISTS
        | MdOptions::ENABLE_TABLES
        | MdOptions::ENABLE_GFM;

    let input = strip_html_comments(input, opts);
    let mut state = MdIngressState::<Ext>::new();
    for event in MdParser::new_ext(&input, opts) {
        state.handle_event(event);
    }
    state.finish()
}

fn strip_html_comments(input: &str, opts: MdOptions) -> Cow<'_, str> {
    if !input.contains("<!--") {
        return Cow::Borrowed(input);
    }

    // Mask openers without shifting offsets so a comment cannot hide a later code block.
    let masked = input.replace("<!--", "xxxx");
    let mut code_blocks = Vec::new();
    let mut code_spans = Vec::new();
    for (event, range) in MdParser::new_ext(&masked, opts).into_offset_iter() {
        match event {
            MdEvent::Start(MdTag::CodeBlock(_)) => code_blocks.push(range),
            MdEvent::Code(_) => code_spans.push(range),
            _ => {}
        }
    }

    let mut output = String::with_capacity(input.len());
    let mut cursor = 0;
    let in_code =
        |offset| in_code_range(&code_blocks, offset) || in_code_range(&code_spans, offset);
    let mut openers = input
        .match_indices("<!--")
        .filter(|&(open, _)| {
            !in_code(open)
                && input[..open]
                    .bytes()
                    .rev()
                    .take_while(|&b| b == b'\\')
                    .count()
                    .is_multiple_of(2)
        })
        .peekable();
    let mut closers = input
        .match_indices("-->")
        .filter(|(offset, _)| !in_code(*offset))
        .peekable();
    while let Some((open, marker)) = openers.next() {
        output.push_str(&input[cursor..open]);
        let after_open = open + marker.len();
        while closers.next_if(|(close, _)| *close < after_open).is_some() {}
        let next_open = openers.peek().map_or(input.len(), |(next, _)| *next);
        cursor = closers
            .next_if(|(close, _)| *close < next_open)
            .map_or(after_open, |(close, marker)| close + marker.len());
    }
    output.push_str(&input[cursor..]);
    Cow::Owned(output)
}

fn in_code_range(ranges: &[Range<usize>], offset: usize) -> bool {
    ranges
        .get(ranges.partition_point(|range| range.end <= offset))
        .is_some_and(|range| range.start <= offset)
}

fn is_break_tag(tag: &str) -> bool {
    ["br", "br/", "br /"]
        .iter()
        .any(|br| tag.eq_ignore_ascii_case(br))
}

fn html_event_text(mut raw: &str) -> String {
    let mut text = String::new();
    while let Some((before, after_open)) = raw.split_once('<') {
        text.push_str(before);
        raw = after_open;
        if let Some(close) = after_open
            .find(['<', '>'])
            .filter(|&i| after_open.as_bytes()[i] == b'>')
        {
            let tag = &after_open[..close];
            // A bare uppercase type parameter such as <T> is common in Markdown prose.
            let type_param =
                matches!(tag.as_bytes(), [param @ b'A'..=b'Z'] if !b"ABIPQSU".contains(param));
            if !type_param
                && tag.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!'))
            {
                if is_break_tag(tag) {
                    text.push('\n');
                }
                raw = &after_open[close + 1..];
                continue;
            }
        }
        text.push('<');
    }
    text.push_str(raw);
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

enum ActiveList {
    Bullet {
        items: Vec<RichListItem>,
    },
    Ordered {
        start: u64,
        items: Vec<RichListItem>,
    },
}

struct MdIngressState<Ext> {
    blocks: Vec<RichBlock<Ext>>,
    style_stack: Vec<(TextStyleFlags, Option<String>)>,
    cur_spans: Vec<RichSpan>,
    heading_level: Option<u8>,
    in_code_block: bool,
    code_lang: Option<String>,
    code_buf: String,
    blockquote_depth: usize,
    quote_spans: Vec<RichSpan>,
    active_list: Option<ActiveList>,
    list_depth: usize,
    in_list_item: bool,
    cur_item_checked: Option<bool>,
    in_table_cell: bool,
    table_headers: Vec<Vec<RichSpan>>,
    table_rows: Vec<Vec<Vec<RichSpan>>>,
    table_cur_row: Vec<Vec<RichSpan>>,
}

impl<Ext> MdIngressState<Ext> {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            style_stack: vec![(TextStyleFlags::NONE, None)],
            cur_spans: Vec::new(),
            heading_level: None,
            in_code_block: false,
            code_lang: None,
            code_buf: String::new(),
            blockquote_depth: 0,
            quote_spans: Vec::new(),
            active_list: None,
            list_depth: 0,
            in_list_item: false,
            cur_item_checked: None,
            in_table_cell: false,
            table_headers: Vec::new(),
            table_rows: Vec::new(),
            table_cur_row: Vec::new(),
        }
    }

    fn current_style(&self) -> (TextStyleFlags, Option<&str>) {
        match self.style_stack.last() {
            Some((s, h)) => (*s, h.as_deref()),
            None => (TextStyleFlags::NONE, None),
        }
    }

    fn push_style(&mut self, flag: TextStyleFlags, href: Option<String>) {
        let (base_style, base_href) = self
            .style_stack
            .last()
            .cloned()
            .unwrap_or((TextStyleFlags::NONE, None));
        let next_href = href.or(base_href);
        let next_style = if next_href.is_some() {
            base_style | flag | TextStyleFlags::LINK
        } else {
            base_style | flag
        };
        self.style_stack.push((next_style, next_href));
    }

    fn flush_paragraph(&mut self) {
        let spans = std::mem::take(&mut self.cur_spans);
        if !spans_are_blank(&spans) {
            self.blocks.push(RichBlock::Paragraph(trim_spans(spans)));
        }
    }

    fn flush_list_item(&mut self) {
        let spans = std::mem::take(&mut self.cur_spans);
        let checked = self.cur_item_checked.take();
        if spans_are_blank(&spans) {
            return;
        }
        let depth = self.list_depth.saturating_sub(1).min(u8::MAX as usize) as u8;
        let item = RichListItem {
            spans: trim_spans(spans),
            depth,
            checked,
        };
        match self.active_list.as_mut() {
            Some(ActiveList::Bullet { items }) | Some(ActiveList::Ordered { items, .. }) => {
                items.push(item);
            }
            None => {}
        }
    }

    fn active_span_buf(&mut self) -> &mut Vec<RichSpan> {
        if self.blockquote_depth > 0 {
            &mut self.quote_spans
        } else {
            &mut self.cur_spans
        }
    }

    fn handle_event(&mut self, event: MdEvent<'_>) {
        match event {
            MdEvent::Start(tag) => self.handle_start(tag),
            MdEvent::End(tag_end) => self.handle_end(tag_end),
            MdEvent::Text(text) => {
                if self.in_code_block {
                    self.code_buf.push_str(&text);
                } else {
                    let normalized = collapse_inline_spaces(&text);
                    let (style, href) = self.current_style();
                    let href_owned = href.map(str::to_string);
                    let buf = self.active_span_buf();
                    push_merged_span(buf, &normalized, style, href_owned.as_deref());
                }
            }
            MdEvent::Code(code) => {
                if self.in_code_block {
                    self.code_buf.push_str(&code);
                } else {
                    let (style, href) = self.current_style();
                    let href_owned = href.map(str::to_string);
                    let buf = self.active_span_buf();
                    push_merged_span(
                        buf,
                        &code,
                        style | TextStyleFlags::CODE,
                        href_owned.as_deref(),
                    );
                }
            }
            MdEvent::SoftBreak | MdEvent::HardBreak => {
                if self.in_code_block {
                    self.code_buf.push('\n');
                } else {
                    let buf = self.active_span_buf();
                    push_merged_span(buf, "\n", TextStyleFlags::NONE, None);
                }
            }
            MdEvent::Html(raw) | MdEvent::InlineHtml(raw) => {
                let trimmed = raw.trim();
                if trimmed.starts_with("<!--") && trimmed.ends_with("-->") {
                    return;
                }
                let text = if trimmed
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .is_some_and(is_break_tag)
                {
                    Cow::Borrowed("\n")
                } else {
                    let text = html_event_text(&raw);
                    if text.trim().is_empty() {
                        return;
                    }
                    Cow::Owned(text)
                };
                let (style, href) = self.current_style();
                let href = href.map(str::to_string);
                push_merged_span(self.active_span_buf(), &text, style, href.as_deref());
            }
            MdEvent::TaskListMarker(checked) => {
                if self.in_list_item && self.blockquote_depth == 0 {
                    self.cur_item_checked = Some(checked);
                } else {
                    let marker = if checked { "[x] " } else { "[ ] " };
                    let buf = self.active_span_buf();
                    push_merged_span(buf, marker, TextStyleFlags::NONE, None);
                }
            }
            MdEvent::Rule if self.blockquote_depth == 0 && self.list_depth == 0 => {
                self.flush_paragraph();
                self.blocks.push(RichBlock::Divider);
            }
            _ => {}
        }
    }

    fn handle_start(&mut self, tag: MdTag<'_>) {
        match tag {
            MdTag::Paragraph => {
                if self.blockquote_depth > 0 {
                    if !self.quote_spans.is_empty()
                        && !self
                            .quote_spans
                            .last()
                            .is_some_and(|s| s.text.ends_with('\n'))
                    {
                        push_merged_span(&mut self.quote_spans, "\n", TextStyleFlags::NONE, None);
                    }
                } else if self.in_list_item
                    && !self.cur_spans.is_empty()
                    && !self
                        .cur_spans
                        .last()
                        .is_some_and(|s| s.text.ends_with('\n'))
                {
                    push_merged_span(&mut self.cur_spans, "\n", TextStyleFlags::NONE, None);
                }
            }
            MdTag::Heading { level, .. } => {
                if self.blockquote_depth == 0 && self.list_depth == 0 {
                    self.flush_paragraph();
                }
                self.heading_level = Some(heading_level_u8(level));
            }
            MdTag::BlockQuote(_) => {
                if self.blockquote_depth == 0 && self.list_depth == 0 {
                    self.flush_paragraph();
                }
                self.blockquote_depth += 1;
            }
            MdTag::CodeBlock(kind) => {
                if self.blockquote_depth == 0 && self.list_depth == 0 {
                    self.flush_paragraph();
                }
                self.in_code_block = true;
                self.code_buf.clear();
                self.code_lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    CodeBlockKind::Indented => None,
                };
            }
            MdTag::List(start_num) => {
                if self.list_depth == 0 {
                    if self.blockquote_depth == 0 {
                        self.flush_paragraph();
                    }
                    self.active_list = Some(match start_num {
                        Some(start) => ActiveList::Ordered {
                            start,
                            items: Vec::new(),
                        },
                        None => ActiveList::Bullet { items: Vec::new() },
                    });
                } else if self.in_list_item && self.blockquote_depth == 0 {
                    self.flush_list_item();
                }
                self.list_depth += 1;
            }
            MdTag::Item => {
                self.in_list_item = true;
                self.cur_item_checked = None;
                if self.blockquote_depth > 0 {
                    if !self.quote_spans.is_empty() {
                        push_merged_span(&mut self.quote_spans, "\n", TextStyleFlags::NONE, None);
                    }
                    push_merged_span(&mut self.quote_spans, "- ", TextStyleFlags::NONE, None);
                }
            }
            MdTag::Table(_) => {
                if self.blockquote_depth == 0 && self.list_depth == 0 {
                    self.flush_paragraph();
                }
                self.table_headers.clear();
                self.table_rows.clear();
                self.table_cur_row.clear();
                self.in_table_cell = false;
            }
            MdTag::TableHead | MdTag::TableRow => self.table_cur_row.clear(),
            MdTag::TableCell => {
                self.in_table_cell = true;
                self.cur_spans.clear();
            }
            MdTag::Strong => self.push_style(TextStyleFlags::BOLD, None),
            MdTag::Emphasis => self.push_style(TextStyleFlags::ITALIC, None),
            MdTag::Strikethrough => self.push_style(TextStyleFlags::STRIKE, None),
            MdTag::Link { dest_url, .. } | MdTag::Image { dest_url, .. } => {
                let url = dest_url.trim();
                let href = (!url.is_empty()).then(|| url.to_string());
                self.push_style(TextStyleFlags::NONE, href);
            }
            _ => {}
        }
    }

    fn handle_end(&mut self, tag_end: MdTagEnd) {
        match tag_end {
            MdTagEnd::Paragraph | MdTagEnd::HtmlBlock => {
                if self.blockquote_depth == 0 && !self.in_list_item && !self.in_table_cell {
                    self.flush_paragraph();
                }
            }
            MdTagEnd::Heading(_) => {
                let level = self.heading_level.take().unwrap_or(1);
                if self.blockquote_depth == 0 && !self.in_list_item {
                    let spans = std::mem::take(&mut self.cur_spans);
                    if !spans_are_blank(&spans) {
                        self.blocks.push(RichBlock::Heading {
                            level,
                            spans: trim_spans(spans),
                        });
                    }
                }
            }
            MdTagEnd::BlockQuote(_) => {
                self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
                if self.blockquote_depth == 0 {
                    let spans = std::mem::take(&mut self.quote_spans);
                    if !spans_are_blank(&spans) {
                        self.blocks.push(RichBlock::Quote(trim_spans(spans)));
                    }
                }
            }
            MdTagEnd::CodeBlock => {
                self.in_code_block = false;
                let trimmed = self.code_buf.trim_matches(|c| c == '\r' || c == '\n');
                if !trimmed.is_empty() {
                    if self.blockquote_depth > 0 {
                        if !self.quote_spans.is_empty() {
                            push_merged_span(
                                &mut self.quote_spans,
                                "\n",
                                TextStyleFlags::NONE,
                                None,
                            );
                        }
                        push_merged_span(
                            &mut self.quote_spans,
                            trimmed,
                            TextStyleFlags::CODE,
                            None,
                        );
                    } else {
                        self.blocks.push(RichBlock::CodeBlock {
                            lang: self.code_lang.take(),
                            code: trimmed.to_string(),
                        });
                    }
                }
                self.code_lang = None;
                self.code_buf.clear();
            }
            MdTagEnd::Item => {
                if self.blockquote_depth == 0 {
                    self.flush_list_item();
                }
                self.in_list_item = false;
            }
            MdTagEnd::List(_) => {
                self.list_depth = self.list_depth.saturating_sub(1);
                if self.list_depth == 0 && self.blockquote_depth == 0 {
                    if let Some(list) = self.active_list.take() {
                        match list {
                            ActiveList::Bullet { items } if !items.is_empty() => {
                                self.blocks.push(RichBlock::BulletList(items));
                            }
                            ActiveList::Ordered { start, items } if !items.is_empty() => {
                                self.blocks.push(RichBlock::OrderedList { start, items });
                            }
                            _ => {}
                        }
                    }
                }
            }
            MdTagEnd::TableHead => {
                if !self.table_cur_row.is_empty() {
                    self.table_headers = std::mem::take(&mut self.table_cur_row);
                }
            }
            MdTagEnd::TableRow => {
                if !self.table_cur_row.is_empty() {
                    self.table_rows
                        .push(std::mem::take(&mut self.table_cur_row));
                }
            }
            MdTagEnd::TableCell => {
                self.in_table_cell = false;
                self.table_cur_row
                    .push(trim_spans(std::mem::take(&mut self.cur_spans)));
            }
            MdTagEnd::Table => {
                let table = RichTable {
                    headers: std::mem::take(&mut self.table_headers),
                    rows: std::mem::take(&mut self.table_rows),
                };
                if !table.is_empty() {
                    self.blocks.push(RichBlock::Table(table));
                }
            }
            MdTagEnd::Strong
            | MdTagEnd::Emphasis
            | MdTagEnd::Strikethrough
            | MdTagEnd::Link
            | MdTagEnd::Image
                if self.style_stack.len() > 1 =>
            {
                self.style_stack.pop();
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<RichBlock<Ext>> {
        self.flush_paragraph();
        if !spans_are_blank(&self.quote_spans) {
            self.blocks
                .push(RichBlock::Quote(trim_spans(self.quote_spans)));
        }
        self.blocks
    }
}

fn heading_level_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclosed_html_comment_preserves_following_markdown() {
        let blocks = parse_markdown_to_blocks(
            "<!-- note\n\nA paragraph.\n\n## A heading\n\nAnother paragraph.",
        );
        assert!(
            matches!(blocks.as_slice(), [RichBlock::Paragraph(note), RichBlock::Paragraph(first), RichBlock::Heading { level: 2, spans }, RichBlock::Paragraph(last)]
            if spans_to_plain(note) == "note"
                && spans_to_plain(first) == "A paragraph."
                && spans_to_plain(spans) == "A heading"
                && spans_to_plain(last) == "Another paragraph.")
        );
    }

    #[test]
    fn strips_closed_comments_and_keeps_surrounding_text() {
        let blocks = parse_markdown_to_blocks(
            "<!-- a --> visible <!-- b -->\n\n<!-- `hidden`\n```\nhidden example\n```\ncomment -->tail",
        );
        assert!(
            matches!(blocks.as_slice(), [RichBlock::Paragraph(first), RichBlock::Paragraph(last)]
            if spans_to_plain(first) == "visible" && spans_to_plain(last) == "tail")
        );
    }

    #[test]
    fn html_comments_inside_fences_and_code_spans_stay_literal() {
        let blocks = parse_markdown_to_blocks("<!-- note\n\n````text\n<!-- keep -->\n```\n<!-- keep too -->\n````\n\n~~~\n<!-- tilde -->\n~~~\n\n`<!-- inline -->`\n\n<!-- outside --> tail");
        assert!(
            matches!(blocks.as_slice(), [RichBlock::Paragraph(note), RichBlock::CodeBlock { lang, code }, RichBlock::CodeBlock { code: tilde, .. }, RichBlock::Paragraph(inline), RichBlock::Paragraph(tail)]
            if spans_to_plain(note) == "note"
                && lang.as_deref() == Some("text")
                && code == "<!-- keep -->\n```\n<!-- keep too -->"
                && tilde == "<!-- tilde -->"
                && spans_to_plain(inline) == "<!-- inline -->"
                && spans_to_plain(tail) == "tail")
        );
    }

    #[test]
    fn html_events_preserve_visible_text_and_line_breaks() {
        let blocks = parse_markdown_to_blocks("<details><summary>More</summary>\nInner text\n</details>\n\n<div>Vec<T> &amp; &lt;X&gt; &quot;quote&quot; &#39;text&#39; &amp;lt;</div>\n\nline1<br>line2<BR/>line3<br />line4");
        assert!(
            matches!(blocks.as_slice(), [RichBlock::Paragraph(details), RichBlock::Paragraph(div), RichBlock::Paragraph(lines)]
            if spans_to_plain(details) == "More\nInner text"
                && spans_to_plain(div) == "Vec<T> & <X> \"quote\" 'text' &lt;"
                && spans_to_plain(lines) == "line1\nline2\nline3\nline4")
        );
        let blocks = parse_markdown_to_blocks("Type: Vec<T>.");
        assert!(matches!(blocks.as_slice(), [RichBlock::Paragraph(spans)]
            if spans_to_plain(spans) == "Type: Vec<T>."));
    }
}
