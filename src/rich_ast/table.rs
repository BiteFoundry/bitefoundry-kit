//! Layout-vs-data HTML table heuristics, layout table linearization, and data table extraction.

use scraper::{ElementRef, Node};

use super::html::{
    collect_inline_spans, collect_quote_spans, emit_block, flush_through_hooks, handle_element,
    walk_children, HookDecision, HtmlEmitSink, HtmlIngressHooks,
};
use super::html_filters::{has_display_none, is_ignored_noise_tag, is_presentation_role};
use super::model::{spans_are_blank, trim_spans, RichBlock, RichSpan, RichTable, TextStyleFlags};

/// Returns `true` if `table_el` contains any descendant `<table>`.
pub fn has_nested_table(table_el: ElementRef<'_>) -> bool {
    table_el
        .descendants()
        .skip(1)
        .any(|d| ElementRef::wrap(d).is_some_and(|el| el.value().name() == "table"))
}

/// Heuristic distinguishing layout wrapper tables (`true`) from tabular data tables (`false`).
pub fn should_linearize_table(table_el: ElementRef<'_>) -> bool {
    if is_presentation_role(table_el.value()) || has_nested_table(table_el) {
        return true;
    }
    let mut max_cols = 0usize;
    let mut has_th_or_thead = false;
    let mut has_block_td = false;
    for child_el in table_el.children().filter_map(ElementRef::wrap) {
        if is_presentation_role(child_el.value()) {
            return true;
        }
        match child_el.value().name() {
            "thead" | "tbody" | "tfoot" => {
                if child_el.value().name() == "thead" {
                    has_th_or_thead = true;
                }
                for row_el in child_el.children().filter_map(ElementRef::wrap) {
                    if row_el.value().name() == "tr" {
                        if is_presentation_role(row_el.value()) {
                            return true;
                        }
                        max_cols = max_cols.max(count_row_columns(row_el));
                        row_has_th_or_block_td(row_el, &mut has_th_or_thead, &mut has_block_td);
                    }
                }
            }
            "tr" => {
                max_cols = max_cols.max(count_row_columns(child_el));
                row_has_th_or_block_td(child_el, &mut has_th_or_thead, &mut has_block_td);
            }
            _ => {}
        }
    }
    max_cols <= 1 || (!has_th_or_thead && has_block_td)
}

fn count_row_columns(row_el: ElementRef<'_>) -> usize {
    let mut cols = 0usize;
    for cell in row_el.children().filter_map(ElementRef::wrap) {
        if matches!(cell.value().name(), "td" | "th") {
            let span = cell
                .value()
                .attr("colspan")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .filter(|&n| n > 0)
                .unwrap_or(1);
            cols += span;
        }
    }
    cols
}

fn row_has_th_or_block_td(row_el: ElementRef<'_>, has_th: &mut bool, has_block_td: &mut bool) {
    for cell in row_el.children().filter_map(ElementRef::wrap) {
        match cell.value().name() {
            "th" => *has_th = true,
            "td" if cell.descendants().skip(1).any(|d| {
                ElementRef::wrap(d).is_some_and(|el| {
                    matches!(
                        el.value().name(),
                        "div"
                            | "p"
                            | "ul"
                            | "ol"
                            | "blockquote"
                            | "pre"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "hr"
                            | "table"
                    )
                })
            }) =>
            {
                *has_block_td = true;
            }
            _ => {}
        }
    }
}

/// Linearizes a layout/presentation HTML table by walking its cells in document order.
pub fn linearize_table<Ext, H: HtmlIngressHooks<Ext>>(
    table_el: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    for child in table_el.children() {
        match child.value() {
            Node::Text(text) => sink.push_inline_text(text.text.as_ref(), style, href),
            Node::Element(el) => {
                if is_ignored_noise_tag(el.name()) || has_display_none(el) {
                    continue;
                }
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                if hooks.on_element(child_el, style, href, sink) == HookDecision::Handled {
                    continue;
                }
                match el.name() {
                    "thead" | "tbody" | "tfoot" => {
                        for row_node in child_el.children() {
                            match row_node.value() {
                                Node::Text(t) => {
                                    sink.push_inline_text(t.text.as_ref(), style, href)
                                }
                                Node::Element(rel) => {
                                    if is_ignored_noise_tag(rel.name()) || has_display_none(rel) {
                                        continue;
                                    }
                                    if let Some(row_el) = ElementRef::wrap(row_node) {
                                        if rel.name() == "tr" {
                                            if hooks.on_element(row_el, style, href, sink)
                                                != HookDecision::Handled
                                            {
                                                linearize_table_row(
                                                    row_el, style, href, sink, hooks,
                                                );
                                            }
                                        } else {
                                            handle_element(row_el, style, href, sink, hooks);
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "tr" => linearize_table_row(child_el, style, href, sink, hooks),
                    "caption" => {
                        flush_through_hooks(sink, hooks);
                        walk_children(child_el, style, href, sink, hooks);
                        flush_through_hooks(sink, hooks);
                    }
                    _ => handle_element(child_el, style, href, sink, hooks),
                }
            }
            _ => {}
        }
    }
    flush_through_hooks(sink, hooks);
}

fn linearize_table_row<Ext, H: HtmlIngressHooks<Ext>>(
    row_el: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) {
    for cell_node in row_el.children() {
        match cell_node.value() {
            Node::Text(text) => sink.push_inline_text(text.text.as_ref(), style, href),
            Node::Element(cel) => {
                if is_ignored_noise_tag(cel.name()) || has_display_none(cel) {
                    continue;
                }
                let Some(cell_el) = ElementRef::wrap(cell_node) else {
                    continue;
                };
                if matches!(cel.name(), "td" | "th") {
                    if hooks.on_element(cell_el, style, href, sink) == HookDecision::Handled {
                        continue;
                    }
                    flush_through_hooks(sink, hooks);
                    walk_children(cell_el, style, href, sink, hooks);
                    flush_through_hooks(sink, hooks);
                } else {
                    handle_element(cell_el, style, href, sink, hooks);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn parse_data_table<Ext, H: HtmlIngressHooks<Ext>>(
    table_el: ElementRef<'_>,
    style: TextStyleFlags,
    href: Option<&str>,
    sink: &mut HtmlEmitSink<Ext>,
    hooks: &mut H,
) -> Option<RichTable> {
    let mut headers: Vec<Vec<RichSpan>> = Vec::new();
    let mut rows: Vec<Vec<Vec<RichSpan>>> = Vec::new();
    let mut saw_thead = false;
    let mut raw_rows: Vec<(bool, ElementRef<'_>)> = Vec::new();

    for child_el in table_el.children().filter_map(ElementRef::wrap) {
        let el = child_el.value();
        if is_ignored_noise_tag(el.name()) || has_display_none(el) {
            continue;
        }
        match el.name() {
            "caption" => {
                let cap_spans =
                    collect_inline_spans(child_el, style | TextStyleFlags::BOLD, href, sink, hooks);
                if !spans_are_blank(&cap_spans) {
                    emit_block(sink, hooks, RichBlock::Paragraph(trim_spans(cap_spans)));
                }
            }
            "thead" => {
                saw_thead = true;
                for r in child_el.children().filter_map(ElementRef::wrap) {
                    if r.value().name() == "tr" && !has_display_none(r.value()) {
                        raw_rows.push((true, r));
                    }
                }
            }
            "tbody" | "tfoot" => {
                for r in child_el.children().filter_map(ElementRef::wrap) {
                    if r.value().name() == "tr" && !has_display_none(r.value()) {
                        raw_rows.push((false, r));
                    }
                }
            }
            "tr" => raw_rows.push((false, child_el)),
            _ => {}
        }
    }

    for (idx, (in_thead, row_el)) in raw_rows.into_iter().enumerate() {
        let mut cells: Vec<Vec<RichSpan>> = Vec::new();
        let mut th_count = 0usize;
        let mut total_cells = 0usize;
        for cell_el in row_el.children().filter_map(ElementRef::wrap) {
            let cel = cell_el.value();
            if has_display_none(cel) {
                continue;
            }
            if matches!(cel.name(), "th" | "td") {
                total_cells += 1;
                if cel.name() == "th" {
                    th_count += 1;
                }
                let spans = trim_spans(collect_quote_spans(cell_el, style, href, sink, hooks));
                cells.push(spans);
            }
        }
        if cells.is_empty() || cells.iter().all(|c| spans_are_blank(c)) {
            continue;
        }
        let is_header = (in_thead && headers.is_empty())
            || (!saw_thead && idx == 0 && headers.is_empty() && th_count == total_cells);
        if is_header {
            headers = cells;
        } else {
            rows.push(cells);
        }
    }

    let table = RichTable { headers, rows };
    (!table.is_empty()).then_some(table)
}
