//! Noise/hidden-element filters, code language detection, and raw text / Content-ID helpers.

use scraper::{node::Element, ElementRef, Node};

/// Returns `true` for HTML/Office/SVG tags whose subtrees should be discarded as non-content noise.
pub fn is_ignored_noise_tag(tag: &str) -> bool {
    const NOISE: &[&str] = &[
        "script", "style", "head", "meta", "title", "noscript", "template", "xml", "o:p", "svg",
        "canvas",
    ];
    NOISE.iter().any(|t| tag.eq_ignore_ascii_case(t))
}

/// Returns `true` if `el` carries an inline `style="... display: none ..."` declaration.
pub fn has_display_none(el: &Element) -> bool {
    let Some(style) = el.attr("style") else {
        return false;
    };
    for decl in style.split(';') {
        let Some((prop, val)) = decl.split_once(':') else {
            continue;
        };
        let val_clean = val.split('!').next().unwrap_or("").trim();
        if prop.trim().eq_ignore_ascii_case("display") && val_clean.eq_ignore_ascii_case("none") {
            return true;
        }
    }
    false
}

/// Returns `true` if `el` has `role="presentation"` or `role="none"`.
pub fn is_presentation_role(el: &Element) -> bool {
    el.attr("role").is_some_and(|r| {
        let t = r.trim();
        t.eq_ignore_ascii_case("presentation") || t.eq_ignore_ascii_case("none")
    })
}

/// Detects the programming language hint on a `<pre>` element or its direct `<code>` child.
pub fn detect_code_lang(pre_el: ElementRef<'_>) -> Option<String> {
    let el = pre_el.value();
    if let Some(lang) = el
        .attr("lang")
        .or_else(|| el.attr("data-lang"))
        .and_then(non_empty)
    {
        return Some(lang);
    }
    if let Some(lang) = lang_from_class(el.attr("class")) {
        return Some(lang);
    }
    for child in pre_el.children() {
        if let Node::Element(child_el) = child.value() {
            if child_el.name() == "code" {
                if let Some(lang) = child_el.attr("lang").and_then(non_empty) {
                    return Some(lang);
                }
                if let Some(lang) = lang_from_class(child_el.attr("class")) {
                    return Some(lang);
                }
            }
        }
    }
    None
}

/// Extracts a code language identifier from CSS classes like `language-rust` or `lang-ts`.
pub fn lang_from_class(class_attr: Option<&str>) -> Option<String> {
    let classes = class_attr?;
    for cls in classes.split_whitespace() {
        if let Some(rest) = cls
            .strip_prefix("language-")
            .or_else(|| cls.strip_prefix("lang-"))
        {
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// Collects raw text from `el_ref`, skipping noise/hidden elements and preserving `<br>`/`<p>`/`<div>` breaks.
pub fn collect_raw_text(el_ref: ElementRef<'_>) -> String {
    let mut out = String::new();
    collect_raw_text_inner(el_ref, &mut out);
    out
}

fn collect_raw_text_inner(el_ref: ElementRef<'_>, out: &mut String) {
    for child in el_ref.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t.text.as_ref()),
            Node::Element(el) => {
                if is_ignored_noise_tag(el.name()) || has_display_none(el) {
                    continue;
                }
                if el.name() == "br" {
                    out.push('\n');
                } else if let Some(child_el) = ElementRef::wrap(child) {
                    collect_raw_text_inner(child_el, out);
                    if matches!(el.name(), "p" | "div") && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            _ => {}
        }
    }
}

/// Strips optional `cid:` prefix and surrounding `<...>` angle brackets from a MIME Content-ID.
pub fn normalize_content_id(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 4 && s[..4].eq_ignore_ascii_case("cid:") {
        s = s[4..].trim();
    }
    s.trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_string()
}

pub(crate) fn extract_cid(src: &str) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("cid:") {
        let norm = normalize_content_id(&trimmed[4..]);
        if !norm.is_empty() {
            return Some(norm);
        }
    }
    None
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}
