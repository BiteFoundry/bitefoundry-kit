//! Plain-text and GFM Markdown serializers for [`RichBlock`] slices.

use super::model::{RichBlock, RichListItem, RichSpan};

/// Hook trait for rendering [`RichBlock::Custom`] payloads to plain text and GFM Markdown.
pub trait CustomBlockFormatter<Ext> {
    fn format_plain(&self, _ext: &Ext) -> Option<String> {
        None
    }

    fn format_markdown(&self, _ext: &Ext) -> Option<String> {
        None
    }
}

impl CustomBlockFormatter<()> for () {}

/// Concatenates the plain text content of `spans`.
pub fn spans_to_plain(spans: &[RichSpan]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

/// Serializes `spans` to inline GFM Markdown.
pub fn spans_to_markdown(spans: &[RichSpan]) -> String {
    let total_len: usize = spans.iter().map(|s| s.text.len()).sum();
    let mut out = String::with_capacity(total_len);
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let href = span.href.as_deref().filter(|u| !u.is_empty());
        if href.is_some() {
            out.push('[');
        }
        if !span.style.is_code() {
            if span.style.is_underline() {
                out.push_str("<u>");
            }
            if span.style.is_strike() {
                out.push_str("~~");
            }
            if span.style.is_italic() {
                out.push('*');
            }
            if span.style.is_bold() {
                out.push_str("**");
            }
            out.push_str(&span.text);
            if span.style.is_bold() {
                out.push_str("**");
            }
            if span.style.is_italic() {
                out.push('*');
            }
            if span.style.is_strike() {
                out.push_str("~~");
            }
            if span.style.is_underline() {
                out.push_str("</u>");
            }
        } else if span.text.contains('`') {
            out.push_str("`` ");
            out.push_str(&span.text);
            out.push_str(" ``");
        } else {
            out.push('`');
            out.push_str(&span.text);
            out.push('`');
        }
        if let Some(url) = href {
            out.push_str("](");
            out.push_str(url);
            out.push(')');
        }
    }
    out
}

/// Serializes `blocks` to plain text (skipping [`RichBlock::Custom`] payloads).
pub fn blocks_to_plain<Ext>(blocks: &[RichBlock<Ext>]) -> String {
    blocks_to_plain_with(blocks, |_| None)
}

/// Serializes `blocks` to plain text using a [`CustomBlockFormatter`].
pub fn blocks_to_plain_formatted<Ext, F: CustomBlockFormatter<Ext>>(
    blocks: &[RichBlock<Ext>],
    formatter: &F,
) -> String {
    blocks_to_plain_with(blocks, |ext| formatter.format_plain(ext))
}

/// Serializes `blocks` to plain text with a closure for [`RichBlock::Custom`].
pub fn blocks_to_plain_with<Ext, F>(blocks: &[RichBlock<Ext>], format_custom: F) -> String
where
    F: Fn(&Ext) -> Option<String>,
{
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            RichBlock::Paragraph(spans) | RichBlock::Heading { spans, .. } => {
                let s = spans_to_plain(spans);
                if !s.trim().is_empty() {
                    parts.push(s.trim().to_string());
                }
            }
            RichBlock::Quote(spans) => {
                let s = spans_to_plain(spans);
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    parts.push(
                        trimmed
                            .lines()
                            .map(|l| format!("> {}", l.trim()))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
            }
            RichBlock::CodeBlock { code, .. } => {
                let trimmed = code.trim_end();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
            RichBlock::BulletList(items) => {
                if let Some(rendered) = format_list_items(items, None, spans_to_plain) {
                    parts.push(rendered);
                }
            }
            RichBlock::OrderedList { start, items } => {
                if let Some(rendered) = format_list_items(items, Some(*start), spans_to_plain) {
                    parts.push(rendered);
                }
            }
            RichBlock::Table(table) => {
                let mut lines = Vec::new();
                if !table.headers.is_empty() {
                    let h = table
                        .headers
                        .iter()
                        .map(|c| spans_to_plain(c).trim().to_string())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    if !h.trim().is_empty() {
                        lines.push(h);
                    }
                }
                for row in &table.rows {
                    let r = row
                        .iter()
                        .map(|c| spans_to_plain(c).trim().to_string())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    if !r.trim().is_empty() {
                        lines.push(r);
                    }
                }
                if !lines.is_empty() {
                    parts.push(lines.join("\n"));
                }
            }
            RichBlock::Divider => parts.push("---".to_string()),
            RichBlock::AttachmentChip { id, name } => {
                let label = name.as_deref().unwrap_or(id.as_str());
                parts.push(format!("[Attachment: {label}]"));
            }
            RichBlock::InlineImageChip { index, .. } => {
                parts.push(format!("[Image #{}]", index + 1));
            }
            RichBlock::Custom(ext) => {
                if let Some(s) = format_custom(ext) {
                    if !s.trim().is_empty() {
                        parts.push(s);
                    }
                }
            }
        }
    }
    parts.join("\n")
}

/// Serializes `blocks` to GFM Markdown (skipping [`RichBlock::Custom`] payloads).
pub fn blocks_to_markdown<Ext>(blocks: &[RichBlock<Ext>]) -> String {
    blocks_to_markdown_with(blocks, |_| None)
}

/// Serializes `blocks` to GFM Markdown using a [`CustomBlockFormatter`].
pub fn blocks_to_markdown_formatted<Ext, F: CustomBlockFormatter<Ext>>(
    blocks: &[RichBlock<Ext>],
    formatter: &F,
) -> String {
    blocks_to_markdown_with(blocks, |ext| formatter.format_markdown(ext))
}

/// Serializes `blocks` to GFM Markdown with a closure for [`RichBlock::Custom`].
pub fn blocks_to_markdown_with<Ext, F>(blocks: &[RichBlock<Ext>], format_custom: F) -> String
where
    F: Fn(&Ext) -> Option<String>,
{
    let mut parts = Vec::new();
    for block in blocks {
        match block {
            RichBlock::Paragraph(spans) => {
                let s = spans_to_markdown(spans);
                if !s.trim().is_empty() {
                    parts.push(s.trim().to_string());
                }
            }
            RichBlock::Heading { level, spans } => {
                let s = spans_to_markdown(spans);
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                    parts.push(format!("{hashes} {trimmed}"));
                }
            }
            RichBlock::Quote(spans) => {
                let s = spans_to_markdown(spans);
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    parts.push(
                        trimmed
                            .lines()
                            .map(|l| format!("> {}", l.trim_end()))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
            }
            RichBlock::CodeBlock { lang, code } => {
                let lang_str = lang.as_deref().unwrap_or("");
                parts.push(format!(
                    "```{lang_str}\n{}\n```",
                    code.trim_end_matches('\n')
                ));
            }
            RichBlock::BulletList(items) => {
                if let Some(rendered) = format_list_items(items, None, spans_to_markdown) {
                    parts.push(rendered);
                }
            }
            RichBlock::OrderedList { start, items } => {
                if let Some(rendered) = format_list_items(items, Some(*start), spans_to_markdown) {
                    parts.push(rendered);
                }
            }
            RichBlock::Table(table) => {
                let cols = table.col_count();
                if cols > 0 {
                    let mut lines = Vec::new();
                    let hdr: Vec<String> = (0..cols)
                        .map(|i| {
                            table
                                .headers
                                .get(i)
                                .map(|c| escape_md_table_cell(&spans_to_markdown(c)))
                                .unwrap_or_default()
                        })
                        .collect();
                    lines.push(format!("| {} |", hdr.join(" | ")));
                    lines.push(format!("| {} |", vec!["---"; cols].join(" | ")));
                    for row in &table.rows {
                        let cells: Vec<String> = (0..cols)
                            .map(|i| {
                                row.get(i)
                                    .map(|c| escape_md_table_cell(&spans_to_markdown(c)))
                                    .unwrap_or_default()
                            })
                            .collect();
                        lines.push(format!("| {} |", cells.join(" | ")));
                    }
                    parts.push(lines.join("\n"));
                }
            }
            RichBlock::Divider => parts.push("---".to_string()),
            RichBlock::AttachmentChip { id, name } => {
                let label = name.as_deref().unwrap_or(id.as_str());
                parts.push(format!("[Attachment: {label}]"));
            }
            RichBlock::InlineImageChip {
                src,
                content_id,
                index,
            } => {
                if let Some(cid) = content_id {
                    parts.push(format!("![image-{}](cid:{cid})", index + 1));
                } else {
                    parts.push(format!("![image-{}]({src})", index + 1));
                }
            }
            RichBlock::Custom(ext) => {
                if let Some(s) = format_custom(ext) {
                    if !s.trim().is_empty() {
                        parts.push(s);
                    }
                }
            }
        }
    }
    parts.join("\n\n")
}

fn format_list_items<F>(
    items: &[RichListItem],
    ordered_start: Option<u64>,
    render_spans: F,
) -> Option<String>
where
    F: Fn(&[RichSpan]) -> String,
{
    let mut lines = Vec::new();
    let mut next_num = ordered_start.unwrap_or(1);
    for item in items {
        let body = render_spans(&item.spans);
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = "  ".repeat(item.depth as usize);
        let task = match item.checked {
            Some(true) => "[x] ",
            Some(false) => "[ ] ",
            None => "",
        };
        if ordered_start.is_some() && item.depth == 0 {
            lines.push(format!("{indent}{next_num}. {task}{trimmed}"));
            next_num += 1;
        } else {
            lines.push(format!("{indent}- {task}{trimmed}"));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn escape_md_table_cell(raw: &str) -> String {
    raw.trim().replace('\n', " ").replace('|', "\\|")
}
