//! Plain-Markdown ingress parser (`pulldown-cmark`) and re-exported block serializers.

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

    let mut state = MdIngressState::<Ext>::new();
    for event in MdParser::new_ext(input, opts) {
        state.handle_event(event);
    }
    state.finish()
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
            MdTagEnd::Paragraph => {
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
