//! Mutable arena-backed DOM parsed from HTML via `scraper`.

use scraper::node::Node;
use scraper::Html;

/// Arena index identifying a node within a [`DomDocument`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DomNodeId(pub usize);

/// Kind of DOM node stored in the arena.
#[derive(Debug, Clone)]
pub enum DomNodeKind {
    Document,
    Element(ElementData),
    Text(String),
}

/// Mutable state for an HTML element node.
#[derive(Debug, Clone)]
pub struct ElementData {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub open: bool,
    pub checked: bool,
    pub value: String,
    pub selected_index: usize,
    pub hidden: bool,
    pub display_none: bool,
    pub inline_color: Option<String>,
    /// Tracks explicit inline `style="display: ..."` value (lowercased) to override stylesheet rules.
    pub(crate) inline_display: Option<String>,
}

impl ElementData {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.to_ascii_lowercase(),
            attrs: Vec::new(),
            open: false,
            checked: false,
            value: String::new(),
            selected_index: 0,
            hidden: false,
            display_none: false,
            inline_color: None,
            inline_display: None,
        }
    }

    pub fn get_attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    pub fn input_type(&self) -> &str {
        self.get_attr("type").unwrap_or("text")
    }

    pub fn has_event_handler_attr(&self) -> bool {
        self.attrs
            .iter()
            .any(|(k, v)| k.starts_with("on") && k.len() > 2 && !v.trim().is_empty())
    }

    pub(crate) fn sync_from_attrs(&mut self) {
        self.open = self.has_attr("open");
        self.checked = self.has_attr("checked");
        self.hidden = self.has_attr("hidden");
        if self.tag == "input" {
            if let Some(v) = self.get_attr("value") {
                self.value = v.to_string();
            }
        }
        self.parse_inline_style();
    }

    pub(crate) fn parse_inline_style(&mut self) {
        self.display_none = false;
        self.inline_display = None;
        self.inline_color = None;
        let Some(style) = self.get_attr("style").map(|s| s.to_string()) else {
            return;
        };
        for decl in style.split(';') {
            let Some((prop, val)) = decl.split_once(':') else {
                continue;
            };
            let prop = prop.trim().to_ascii_lowercase();
            let val = val.trim().trim_end_matches("!important").trim().to_string();
            if prop == "display" {
                let lower = val.to_ascii_lowercase();
                self.display_none = lower == "none";
                self.inline_display = Some(lower);
            } else if prop == "color" && !val.is_empty() {
                self.inline_color = Some(val);
            }
        }
    }
}

/// A single node in the arena.
#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: DomNodeId,
    pub parent: Option<DomNodeId>,
    pub children: Vec<DomNodeId>,
    pub kind: DomNodeKind,
}

#[derive(Debug, Clone)]
struct StyleRule {
    /// Selector tokenized once at parse time; matching runs per element per rule.
    chain: Vec<SelectorStep>,
    display: Option<String>,
    variables: Vec<(String, String)>,
    color: Option<String>,
}

/// Mutable arena-based HTML DOM document.
#[derive(Debug, Clone)]
pub struct DomDocument {
    nodes: Vec<DomNode>,
    root: DomNodeId,
    scripts: Vec<String>,
    pub external_scripts: Vec<String>,
    style_rules: Vec<StyleRule>,
    title_override: Option<String>,
}

impl DomDocument {
    /// Parses a full HTML string into a mutable [`DomDocument`].
    pub fn parse(html: &str) -> Self {
        let parsed = Html::parse_document(html);
        let mut doc = Self {
            nodes: vec![DomNode {
                id: DomNodeId(0),
                parent: None,
                children: Vec::new(),
                kind: DomNodeKind::Document,
            }],
            root: DomNodeId(0),
            scripts: Vec::new(),
            external_scripts: Vec::new(),
            style_rules: Vec::new(),
            title_override: None,
        };

        doc.ingest_scraper_tree(DomNodeId(0), &parsed, false);

        doc.finalize_subtree(DomNodeId(0), true);
        doc
    }

    fn ingest_scraper_tree(&mut self, root_parent: DomNodeId, html: &Html, unwrap_html_root: bool) {
        let mut stack = Vec::new();
        let top_children: Vec<_> = html.tree.root().children().collect();
        for child in top_children.into_iter().rev() {
            if unwrap_html_root {
                if let Node::Element(el) = child.value() {
                    if el.name().eq_ignore_ascii_case("html") {
                        let grand: Vec<_> = child.children().collect();
                        for g in grand.into_iter().rev() {
                            stack.push((root_parent, g));
                        }
                        continue;
                    }
                }
            }
            stack.push((root_parent, child));
        }

        while let Some((parent, node_ref)) = stack.pop() {
            match node_ref.value() {
                Node::Element(el) => {
                    let mut data = ElementData::new(el.name());
                    for (name, value) in el.attrs() {
                        data.attrs
                            .push((name.to_ascii_lowercase(), value.to_string()));
                    }
                    data.sync_from_attrs();

                    let id = self.alloc_node(Some(parent), DomNodeKind::Element(data));
                    self.nodes[parent.0].children.push(id);
                    let children: Vec<_> = node_ref.children().collect();
                    for child in children.into_iter().rev() {
                        stack.push((id, child));
                    }
                }
                Node::Text(text) => {
                    let s = text.text.to_string();
                    let id = self.alloc_node(Some(parent), DomNodeKind::Text(s));
                    self.nodes[parent.0].children.push(id);
                }
                Node::Document | Node::Fragment => {
                    let children: Vec<_> = node_ref.children().collect();
                    for child in children.into_iter().rev() {
                        stack.push((parent, child));
                    }
                }
                Node::Doctype(_) | Node::Comment(_) | Node::ProcessingInstruction(_) => {}
            }
        }
    }

    fn finalize_subtree(&mut self, root: DomNodeId, collect_scripts_and_styles: bool) {
        let mut stack = vec![root];
        let mut order = Vec::new();
        while let Some(id) = stack.pop() {
            order.push(id);
            let children = self.nodes[id.0].children.clone();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }

        for id in order {
            let tag = match &self.nodes[id.0].kind {
                DomNodeKind::Element(el) => el.tag.clone(),
                _ => continue,
            };

            if tag == "textarea" {
                let txt = self.text_content(id).replace("\r\n", "\n");
                if let Some(el) = self.element_mut(id) {
                    el.value = txt;
                }
            } else if tag == "select" {
                self.sync_select_state(id);
            } else if collect_scripts_and_styles && tag == "script" {
                let script_meta = self.element(id).map(|el| {
                    (
                        el.get_attr("src").map(|s| s.trim().to_string()),
                        el.get_attr("type").map(|t| t.trim().to_ascii_lowercase()),
                    )
                });
                if let Some((src_opt, type_opt)) = script_meta {
                    if let Some(src) = src_opt.filter(|s| !s.is_empty()) {
                        if !self.external_scripts.contains(&src) {
                            self.external_scripts.push(src);
                        }
                        continue;
                    }
                    let is_module = matches!(type_opt.as_deref(), Some("module"));
                    let is_js_type = matches!(
                        type_opt.as_deref(),
                        None | Some("")
                            | Some("text/javascript" | "application/javascript" | "module")
                    );
                    if is_js_type {
                        let body = self.text_content(id);
                        if !body.trim().is_empty() {
                            if is_module && looks_like_es_module_syntax(&body) {
                                let label = "inline ES module".to_string();
                                if !self.external_scripts.contains(&label) {
                                    self.external_scripts.push(label);
                                }
                            } else {
                                self.scripts.push(body);
                            }
                        }
                    }
                }
            } else if collect_scripts_and_styles && tag == "style" {
                let css = self.text_content(id);
                self.parse_stylesheet(&css);
            }
        }
    }

    fn sync_select_state(&mut self, select_id: DomNodeId) {
        let options = self.collect_option_nodes(select_id);
        if options.is_empty() {
            if let Some(el) = self.element_mut(select_id) {
                el.selected_index = 0;
                el.value.clear();
            }
            return;
        }
        let selected_idx = options
            .iter()
            .position(|&opt_id| self.element(opt_id).is_some_and(|e| e.has_attr("selected")))
            .unwrap_or(0);
        let selected_val = self.option_value(options[selected_idx]);
        if let Some(el) = self.element_mut(select_id) {
            el.selected_index = selected_idx;
            el.value = selected_val;
        }
    }

    fn parse_stylesheet(&mut self, css: &str) {
        // Strip /* ... */ comments.
        let mut clean = String::with_capacity(css.len());
        let mut chars = css.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '/' && chars.peek() == Some(&'*') {
                chars.next();
                while let Some(cc) = chars.next() {
                    if cc == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            } else {
                clean.push(c);
            }
        }

        // Brace-depth scanner that cleanly skips nested @media/@supports/@keyframes/@font-face blocks.
        let bytes = clean.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut selector_start = 0usize;

        while i < len {
            match bytes[i] {
                b'"' | b'\'' => {
                    i = skip_css_string(bytes, i);
                }
                b';' => {
                    // Statement at-rule such as `@import ...;` or `@charset ...;`
                    i += 1;
                    selector_start = i;
                }
                b'{' => {
                    let selectors_str = clean[selector_start..i].trim();
                    let body_start = i + 1;
                    let mut depth = 1usize;
                    i += 1;
                    while i < len && depth > 0 {
                        match bytes[i] {
                            b'"' | b'\'' => {
                                i = skip_css_string(bytes, i);
                                continue;
                            }
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            _ => {}
                        }
                        i += 1;
                    }
                    let body_end = if depth == 0 { i.saturating_sub(1) } else { len };
                    let body = &clean[body_start..body_end];
                    selector_start = i;

                    if selectors_str.is_empty() || selectors_str.starts_with('@') {
                        // Skip nested at-rule blocks (@media, @supports, @keyframes, @font-face, etc.)
                        continue;
                    }

                    let mut display = None;
                    let mut variables = Vec::new();
                    let mut color = None;
                    for decl in body.split(';') {
                        let Some((prop, val)) = decl.split_once(':') else {
                            continue;
                        };
                        let prop = prop.trim();
                        let val = val.trim().trim_end_matches("!important").trim().to_string();
                        if prop.starts_with("--") {
                            variables.push((prop.to_owned(), val));
                            continue;
                        }
                        let prop = prop.to_ascii_lowercase();
                        if prop == "display" {
                            display = Some(val.to_ascii_lowercase());
                        } else if prop == "color" && !val.is_empty() {
                            color = Some(val);
                        }
                    }
                    if display.is_some() || color.is_some() || !variables.is_empty() {
                        for chain in tokenize_selector_list(selectors_str) {
                            self.style_rules.push(StyleRule {
                                chain,
                                display: display.clone(),
                                variables: variables.clone(),
                                color: color.clone(),
                            });
                        }
                    }
                }
                b'}' => {
                    // Stray closing brace at depth 0: advance safely.
                    i += 1;
                    selector_start = i;
                }
                _ => {
                    i += 1;
                }
            }
        }
    }

    fn alloc_node(&mut self, parent: Option<DomNodeId>, kind: DomNodeKind) -> DomNodeId {
        let id = DomNodeId(self.nodes.len());
        self.nodes.push(DomNode {
            id,
            parent,
            children: Vec::new(),
            kind,
        });
        id
    }

    pub fn root(&self) -> DomNodeId {
        self.root
    }

    pub fn node(&self, id: DomNodeId) -> Option<&DomNode> {
        self.nodes.get(id.0)
    }

    pub fn node_mut(&mut self, id: DomNodeId) -> Option<&mut DomNode> {
        self.nodes.get_mut(id.0)
    }

    pub fn element(&self, id: DomNodeId) -> Option<&ElementData> {
        match &self.nodes.get(id.0)?.kind {
            DomNodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    pub fn element_mut(&mut self, id: DomNodeId) -> Option<&mut ElementData> {
        match &mut self.nodes.get_mut(id.0)?.kind {
            DomNodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    /// Returns document `<title>` text, if present and non-empty.
    pub fn title(&self) -> Option<String> {
        if let Some(ref override_title) = self.title_override {
            return Some(override_title.clone());
        }
        let title_id = self.query_selector("title")?;
        let text = self.text_content(title_id);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    pub fn set_title(&mut self, title: &str) {
        self.title_override = Some(title.to_string());
    }

    /// Inline `<script>` bodies collected during parsing.
    pub fn inline_scripts(&self) -> &[String] {
        &self.scripts
    }

    /// External `<script src=...>` URLs and unsupported ES module entries recorded during parsing.
    pub fn external_scripts(&self) -> &[String] {
        &self.external_scripts
    }

    /// Returns `true` if the document contains any inline `<script>` tags or `on*` event handler attributes.
    pub fn has_scripts_or_handlers(&self) -> bool {
        if !self.scripts.is_empty() {
            return true;
        }
        self.descendants_preorder(self.root).into_iter().any(|id| {
            self.element(id)
                .is_some_and(ElementData::has_event_handler_attr)
        })
    }

    /// Returns whether an element is effectively hidden via `hidden`, inline `display:none`, or `<style>` rule.
    pub fn is_effectively_hidden(&self, id: DomNodeId) -> bool {
        let Some(el) = self.element(id) else {
            return false;
        };
        if el.hidden {
            return true;
        }
        el.display_none || self.display(id) == Some("none")
    }

    fn display(&self, id: DomNodeId) -> Option<&str> {
        self.element(id)?.inline_display.as_deref().or_else(|| {
            self.style_rules
                .iter()
                .rev()
                .find(|rule| rule.display.is_some() && self.matches_chain(id, &rule.chain))?
                .display
                .as_deref()
        })
    }

    pub(crate) fn display_break(&self, id: DomNodeId) -> Option<char> {
        match self.display(id)? {
            "block" => Some('\n'),
            "inline-block" => Some(' '),
            _ => None,
        }
    }

    /// Effective CSS color from inline style or `<style>` rule.
    pub fn effective_color(&self, id: DomNodeId) -> Option<String> {
        let el = self.element(id)?;
        if el.inline_color.is_some() {
            return el.inline_color.clone();
        }
        let mut result = None;
        for rule in &self.style_rules {
            if let Some(ref c) = rule.color {
                if self.matches_chain(id, &rule.chain) {
                    result = Some(c.clone());
                }
            }
        }
        result
    }

    fn descendants_preorder(&self, root: DomNodeId) -> Vec<DomNodeId> {
        let mut out = Vec::new();
        let mut stack = Vec::new();
        if let Some(node) = self.nodes.get(root.0) {
            for &c in node.children.iter().rev() {
                stack.push(c);
            }
        }
        while let Some(id) = stack.pop() {
            out.push(id);
            if let Some(node) = self.nodes.get(id.0) {
                for &c in node.children.iter().rev() {
                    stack.push(c);
                }
            }
        }
        out
    }

    pub fn get_element_by_id(&self, id_attr: &str) -> Option<DomNodeId> {
        for id in self.descendants_preorder(self.root) {
            if let Some(el) = self.element(id) {
                if el.get_attr("id") == Some(id_attr) {
                    return Some(id);
                }
            }
        }
        None
    }

    pub fn query_selector(&self, selector: &str) -> Option<DomNodeId> {
        self.query_selector_from(self.root, selector)
    }

    pub fn query_selector_all(&self, selector: &str) -> Vec<DomNodeId> {
        self.query_selector_all_from(self.root, selector)
    }

    pub fn query_selector_from(&self, root: DomNodeId, selector: &str) -> Option<DomNodeId> {
        let chains = tokenize_selector_list(selector);
        if chains.is_empty() {
            return None;
        }
        self.descendants_preorder(root).into_iter().find(|&id| {
            self.element(id).is_some() && chains.iter().any(|c| self.matches_chain(id, c))
        })
    }

    pub fn query_selector_all_from(&self, root: DomNodeId, selector: &str) -> Vec<DomNodeId> {
        let chains = tokenize_selector_list(selector);
        if chains.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for id in self.descendants_preorder(root) {
            if self.element(id).is_some() && chains.iter().any(|c| self.matches_chain(id, c)) {
                matches.push(id);
            }
        }
        matches
    }

    fn matches_chain(&self, node_id: DomNodeId, chain: &[SelectorStep]) -> bool {
        let Some((last, rest)) = chain.split_last() else {
            return true;
        };
        if !self.matches_compound(node_id, &last.compound) {
            return false;
        }
        if rest.is_empty() {
            return true;
        }
        match last.combinator_from_prev {
            Combinator::Child => {
                let Some(parent) = self.nodes[node_id.0].parent else {
                    return false;
                };
                self.element(parent).is_some() && self.matches_chain(parent, rest)
            }
            Combinator::Descendant | Combinator::None => {
                let mut cur = self.nodes[node_id.0].parent;
                while let Some(anc) = cur {
                    if self.element(anc).is_some() && self.matches_chain(anc, rest) {
                        return true;
                    }
                    cur = self.nodes[anc.0].parent;
                }
                false
            }
        }
    }

    fn matches_compound(&self, node_id: DomNodeId, compound: &str) -> bool {
        let Some(el) = self.element(node_id) else {
            return false;
        };
        if compound == ":root" {
            return el.tag == "html";
        }
        let bytes = compound.as_bytes();
        let mut i = 0;
        let len = bytes.len();
        if len == 0 {
            return false;
        }

        // Optional leading tag or '*'
        if bytes[0] != b'#' && bytes[0] != b'.' && bytes[0] != b'[' {
            let start = i;
            while i < len && bytes[i] != b'#' && bytes[i] != b'.' && bytes[i] != b'[' {
                i += 1;
            }
            let tag = &compound[start..i];
            if tag != "*" && !el.tag.eq_ignore_ascii_case(tag) {
                return false;
            }
        }

        while i < len {
            match bytes[i] {
                b'#' => {
                    i += 1;
                    let start = i;
                    while i < len && bytes[i] != b'#' && bytes[i] != b'.' && bytes[i] != b'[' {
                        i += 1;
                    }
                    let expected = &compound[start..i];
                    if el.get_attr("id") != Some(expected) {
                        return false;
                    }
                }
                b'.' => {
                    i += 1;
                    let start = i;
                    while i < len && bytes[i] != b'#' && bytes[i] != b'.' && bytes[i] != b'[' {
                        i += 1;
                    }
                    let expected = &compound[start..i];
                    if !self.has_class(node_id, expected) {
                        return false;
                    }
                }
                b'[' => {
                    i += 1;
                    let start = i;
                    while i < len && bytes[i] != b']' {
                        i += 1;
                    }
                    let inner = compound[start..i].trim();
                    if i < len && bytes[i] == b']' {
                        i += 1;
                    }
                    if let Some((attr, raw_val)) = inner.split_once('=') {
                        let attr = attr.trim();
                        let val = raw_val.trim().trim_matches('"').trim_matches('\'');
                        if el.get_attr(attr) != Some(val) {
                            return false;
                        }
                    } else if !el.has_attr(inner) {
                        return false;
                    }
                }
                _ => {
                    i += 1;
                }
            }
        }
        true
    }

    /// Concatenates all descendant text node contents (unfiltered; used for QuickJS `.textContent`
    /// and `<script>`/`<style>` extraction).
    pub fn text_content(&self, id: DomNodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    /// Concatenates visible descendant text only, skipping non-visual/metadata tags
    /// (`script`, `style`, `noscript`, `template`, `head`, `meta`, `link`, `title`,
    /// `xml`, `o:p`, `svg`, `canvas`, `metadata`, `desc`, `ac:parameter`, `ac:plain-text-link-body`)
    /// and effectively hidden elements.
    pub fn visible_text_content(&self, id: DomNodeId) -> String {
        let mut out = String::new();
        self.collect_visible_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: DomNodeId, out: &mut String) {
        let Some(node) = self.nodes.get(id.0) else {
            return;
        };
        match &node.kind {
            DomNodeKind::Text(t) => out.push_str(t),
            DomNodeKind::Document | DomNodeKind::Element(_) => {
                for &child in &node.children {
                    self.collect_text(child, out);
                }
            }
        }
    }

    fn collect_visible_text(&self, id: DomNodeId, out: &mut String) {
        let Some(node) = self.nodes.get(id.0) else {
            return;
        };
        match &node.kind {
            DomNodeKind::Text(t) => out.push_str(t),
            DomNodeKind::Document => {
                for &child in &node.children {
                    self.collect_visible_text(child, out);
                }
            }
            DomNodeKind::Element(el) => {
                if is_non_visual_tag(&el.tag) || self.is_effectively_hidden(id) {
                    return;
                }
                for &child in &node.children {
                    self.collect_visible_text(child, out);
                }
            }
        }
    }

    /// Replaces children of `id` with a single text node (or clears children when empty).
    pub fn set_text_content(&mut self, id: DomNodeId, text: &str) {
        if self.nodes.get(id.0).is_none() {
            return;
        }
        if let DomNodeKind::Text(ref mut existing) = self.nodes[id.0].kind {
            *existing = text.to_string();
            return;
        }
        let old_children = std::mem::take(&mut self.nodes[id.0].children);
        for c in old_children {
            self.nodes[c.0].parent = None;
        }
        if !text.is_empty() {
            let txt_id = self.alloc_node(Some(id), DomNodeKind::Text(text.to_string()));
            self.nodes[id.0].children.push(txt_id);
        }
        if let Some(el) = self.element_mut(id) {
            if el.tag == "textarea" {
                el.value = text.to_string();
            }
        }
    }

    /// Re-parses an HTML fragment and replaces `id`'s children with the parsed nodes.
    pub fn set_inner_html(&mut self, id: DomNodeId, html: &str) {
        if self.nodes.get(id.0).is_none() {
            return;
        }
        let old_children = std::mem::take(&mut self.nodes[id.0].children);
        for c in old_children {
            self.nodes[c.0].parent = None;
        }
        let frag = Html::parse_fragment(html);
        self.ingest_scraper_tree(id, &frag, true);
        self.finalize_subtree(id, false);
    }

    /// Serializes an element's children back to HTML.
    pub fn inner_html(&self, id: DomNodeId) -> String {
        let Some(node) = self.nodes.get(id.0) else {
            return String::new();
        };
        let in_svg = self.element(id).is_some_and(|e| e.tag == "svg")
            || self.ancestor_tag(id, "svg").is_some();
        let mut out = String::new();
        for &child in &node.children {
            self.serialize_node(child, in_svg, &mut out, None);
        }
        out
    }

    /// Serializes `id` itself and its entire subtree as XML/HTML-safe outer markup,
    /// preserving canonical SVG tag and attribute casing when serializing `<svg>` trees.
    pub fn serialize_outer_html(&self, id: DomNodeId) -> String {
        let in_svg = self.element(id).is_some_and(|e| e.tag == "svg")
            || self.ancestor_tag(id, "svg").is_some();
        let mut out = String::new();
        self.serialize_node(id, in_svg, &mut out, None);
        out
    }

    #[cfg(feature = "graphics")]
    pub(crate) fn themed_svg(&self, id: DomNodeId, theme: &crate::HtmlTheme) -> String {
        let mut out = String::new();
        self.serialize_node(id, true, &mut out, Some(theme));
        out
    }

    fn variable(&self, mut id: DomNodeId, name: &str) -> Option<&str> {
        loop {
            if let Some(style) = self.get_attr(id, "style") {
                for decl in style.rsplit(';') {
                    if let Some((k, v)) = decl.split_once(':') {
                        if k.trim() == name {
                            return Some(v.trim());
                        }
                    }
                }
            }
            for rule in self.style_rules.iter().rev() {
                if let Some((_, v)) = rule.variables.iter().rev().find(|(k, _)| k == name) {
                    if self.matches_chain(id, &rule.chain) {
                        return Some(v);
                    }
                }
            }
            id = self.node(id)?.parent?;
        }
    }

    fn svg_paint(&self, id: DomNodeId, mut value: &str, theme: &crate::HtmlTheme) -> String {
        let mut out = String::new();
        while let Some((prefix, rest)) = value.split_once("var(") {
            let mut depth = 0;
            let Some(end) = rest.find(|c| match c {
                '(' => {
                    depth += 1;
                    false
                }
                ')' if depth == 0 => true,
                ')' => {
                    depth -= 1;
                    false
                }
                _ => false,
            }) else {
                break;
            };
            out.push_str(prefix);
            let (name, fallback) = rest[..end].split_once(',').unwrap_or((&rest[..end], ""));
            let mut paint = self.variable(id, name.trim()).unwrap_or(fallback.trim());
            // Follow aliases and nested fallbacks without recursing on cyclic CSS.
            let mut seen = Vec::new();
            while let Some(inner) = paint.strip_prefix("var(").and_then(|v| v.strip_suffix(')')) {
                let (key, alt) = inner.split_once(',').unwrap_or((inner, ""));
                if seen.contains(&key) {
                    paint = "";
                    break;
                }
                seen.push(key);
                paint = self.variable(id, key.trim()).unwrap_or(alt.trim());
            }
            if !paint.is_empty() {
                out.push_str(paint);
            } else {
                let text = self
                    .element(id)
                    .is_some_and(|e| matches!(e.tag.as_str(), "text" | "tspan"))
                    || matches!(name.trim(), "--fg" | "--text" | "--muted");
                let color = if text { theme.text } else { theme.accent };
                match color {
                    ratatui_core::style::Color::Rgb(r, g, b) => {
                        out.push_str(&format!("#{r:02x}{g:02x}{b:02x}"))
                    }
                    ratatui_core::style::Color::Reset => out.push_str("currentColor"),
                    _ => out.push_str(&color.to_string()),
                }
            }
            value = &rest[end + 1..];
        }
        out.push_str(value);
        out
    }

    fn serialize_node(
        &self,
        id: DomNodeId,
        in_svg: bool,
        out: &mut String,
        theme: Option<&crate::HtmlTheme>,
    ) {
        let Some(node) = self.nodes.get(id.0) else {
            return;
        };
        match &node.kind {
            DomNodeKind::Text(t) => {
                escape_xml_text(t, out);
            }
            DomNodeKind::Document => {
                for &c in &node.children {
                    self.serialize_node(c, in_svg, out, theme);
                }
            }
            DomNodeKind::Element(el) => {
                let child_in_svg = in_svg || el.tag == "svg";
                let tag_name = if child_in_svg {
                    canonical_svg_tag(&el.tag)
                } else {
                    el.tag.as_str()
                };
                out.push('<');
                out.push_str(tag_name);
                for (k, v) in &el.attrs {
                    let attr_name = if child_in_svg {
                        canonical_svg_attr(k)
                    } else {
                        k.as_str()
                    };
                    out.push(' ');
                    out.push_str(attr_name);
                    out.push_str("=\"");
                    if let Some(theme) = theme.filter(|_| {
                        v.contains("var(")
                            && matches!(
                                k.as_str(),
                                "fill" | "stroke" | "color" | "style" | "stop-color"
                            )
                    }) {
                        escape_xml_attr(&self.svg_paint(id, v, theme), out);
                    } else {
                        escape_xml_attr(v, out);
                    }
                    out.push('"');
                }
                out.push('>');
                if !is_void_tag(&el.tag) {
                    for &c in &node.children {
                        self.serialize_node(c, child_in_svg, out, theme);
                    }
                    out.push_str("</");
                    out.push_str(tag_name);
                    out.push('>');
                }
            }
        }
    }

    pub fn get_attr(&self, id: DomNodeId, name: &str) -> Option<&str> {
        self.element(id)?.get_attr(name)
    }

    pub fn set_attr(&mut self, id: DomNodeId, name: &str, value: &str) {
        let Some(el) = self.element_mut(id) else {
            return;
        };
        let lower = name.to_ascii_lowercase();
        if let Some((_, existing)) = el.attrs.iter_mut().find(|(k, _)| *k == lower) {
            *existing = value.to_string();
        } else {
            el.attrs.push((lower.clone(), value.to_string()));
        }
        match lower.as_str() {
            "open" => el.open = true,
            "checked" => el.checked = true,
            "hidden" => el.hidden = true,
            "value" => el.value = value.to_string(),
            "style" => el.parse_inline_style(),
            _ => {}
        }
    }

    pub fn remove_attr(&mut self, id: DomNodeId, name: &str) {
        let Some(el) = self.element_mut(id) else {
            return;
        };
        let lower = name.to_ascii_lowercase();
        el.attrs.retain(|(k, _)| *k != lower);
        match lower.as_str() {
            "open" => el.open = false,
            "checked" => el.checked = false,
            "hidden" => el.hidden = false,
            "style" => el.parse_inline_style(),
            _ => {}
        }
    }

    pub fn has_class(&self, id: DomNodeId, class_name: &str) -> bool {
        let Some(classes) = self.get_attr(id, "class") else {
            return false;
        };
        classes.split_whitespace().any(|c| c == class_name)
    }

    pub fn add_class(&mut self, id: DomNodeId, class_name: &str) {
        let class_name = class_name.trim();
        if class_name.is_empty() || self.has_class(id, class_name) {
            return;
        }
        let mut classes: Vec<String> = self
            .get_attr(id, "class")
            .unwrap_or("")
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        classes.push(class_name.to_string());
        self.set_attr(id, "class", &classes.join(" "));
    }

    pub fn remove_class(&mut self, id: DomNodeId, class_name: &str) {
        let class_name = class_name.trim();
        let Some(existing) = self.get_attr(id, "class") else {
            return;
        };
        let remaining: Vec<&str> = existing
            .split_whitespace()
            .filter(|&c| c != class_name)
            .collect();
        let joined = remaining.join(" ");
        if joined.is_empty() {
            self.remove_attr(id, "class");
        } else {
            self.set_attr(id, "class", &joined);
        }
    }

    /// Toggles `class_name` on `id` and returns whether the class is now present.
    pub fn toggle_class(&mut self, id: DomNodeId, class_name: &str) -> bool {
        if self.has_class(id, class_name) {
            self.remove_class(id, class_name);
            false
        } else {
            self.add_class(id, class_name);
            true
        }
    }

    /// Sets an inline CSS property (e.g. `display`, `color`) on an element's `style` attribute.
    pub fn set_style_property(&mut self, id: DomNodeId, prop: &str, val: &str) {
        let prop_lower = prop.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();
        let existing = self.get_attr(id, "style").unwrap_or("").to_string();
        let mut decls: Vec<(String, String)> = existing
            .split(';')
            .filter_map(|part| {
                let (k, v) = part.split_once(':')?;
                let k = k.trim().to_ascii_lowercase();
                let v = v.trim().to_string();
                if k.is_empty() {
                    None
                } else {
                    Some((k, v))
                }
            })
            .collect();

        if val_trimmed.is_empty() {
            decls.retain(|(k, _)| *k != prop_lower);
        } else if let Some((_, v)) = decls.iter_mut().find(|(k, _)| *k == prop_lower) {
            *v = val_trimmed.to_string();
        } else {
            decls.push((prop_lower, val_trimmed.to_string()));
        }

        let rebuilt = decls
            .into_iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if rebuilt.is_empty() {
            self.remove_attr(id, "style");
        } else {
            self.set_attr(id, "style", &rebuilt);
        }
    }

    /// Gets an inline CSS property from an element's `style` attribute.
    pub fn get_style_property(&self, id: DomNodeId, prop: &str) -> String {
        let prop_lower = prop.trim().to_ascii_lowercase();
        let Some(existing) = self.get_attr(id, "style") else {
            return String::new();
        };
        for part in existing.split(';') {
            if let Some((k, v)) = part.split_once(':') {
                if k.trim().eq_ignore_ascii_case(&prop_lower) {
                    return v.trim().to_string();
                }
            }
        }
        String::new()
    }

    pub fn create_element(&mut self, tag: &str) -> DomNodeId {
        self.alloc_node(None, DomNodeKind::Element(ElementData::new(tag)))
    }

    pub fn create_text_node(&mut self, text: &str) -> DomNodeId {
        self.alloc_node(None, DomNodeKind::Text(text.to_string()))
    }

    pub fn append_child(&mut self, parent: DomNodeId, child: DomNodeId) -> bool {
        if self.nodes.get(parent.0).is_none()
            || self.nodes.get(child.0).is_none()
            || parent == child
        {
            return false;
        }
        if let Some(old_parent) = self.nodes[child.0].parent {
            self.nodes[old_parent.0].children.retain(|&c| c != child);
        }
        self.nodes[child.0].parent = Some(parent);
        self.nodes[parent.0].children.push(child);
        true
    }

    pub fn remove_node(&mut self, id: DomNodeId) -> bool {
        let Some(parent) = self.nodes.get(id.0).and_then(|n| n.parent) else {
            return false;
        };
        self.nodes[parent.0].children.retain(|&c| c != id);
        self.nodes[id.0].parent = None;
        true
    }

    /// Toggles a `<details>` element (accepts either the `<details>` or its `<summary>` child).
    pub fn toggle_details(&mut self, node_id: DomNodeId) -> bool {
        let details_id = match self.element(node_id).map(|e| e.tag.as_str()) {
            Some("details") => node_id,
            Some("summary") => match self.nodes[node_id.0].parent {
                Some(p) if self.element(p).is_some_and(|e| e.tag == "details") => p,
                _ => return false,
            },
            _ => return false,
        };
        let new_open = !self.element(details_id).is_some_and(|e| e.open);
        if new_open {
            self.set_attr(details_id, "open", "");
        } else {
            self.remove_attr(details_id, "open");
        }
        new_open
    }

    /// Toggles a checkbox or selects a radio button (unchecking same-`name` radio siblings).
    pub fn toggle_checkbox_or_radio(&mut self, id: DomNodeId) -> bool {
        let (is_radio, radio_name, cur_checked) = match self.element(id) {
            Some(el) if el.tag == "input" => {
                let kind = el.input_type().to_ascii_lowercase();
                if kind == "checkbox" {
                    (false, None, el.checked)
                } else if kind == "radio" {
                    (
                        true,
                        el.get_attr("name").map(ToString::to_string),
                        el.checked,
                    )
                } else {
                    return false;
                }
            }
            _ => return false,
        };

        if !is_radio {
            let next = !cur_checked;
            if next {
                self.set_attr(id, "checked", "");
            } else {
                self.remove_attr(id, "checked");
            }
            return next;
        }

        // Radio group exclusivity: uncheck other radios with the same `name`.
        if let Some(ref name) = radio_name {
            if !name.is_empty() {
                let scope_root = self.ancestor_tag(id, "form").unwrap_or(self.root);
                let all_nodes = self.descendants_preorder(scope_root);
                for other_id in all_nodes {
                    if other_id == id {
                        continue;
                    }
                    let same_group = self.element(other_id).is_some_and(|el| {
                        el.tag == "input"
                            && el.input_type().eq_ignore_ascii_case("radio")
                            && el.get_attr("name") == Some(name.as_str())
                    });
                    if same_group {
                        self.remove_attr(other_id, "checked");
                    }
                }
            }
        }

        self.set_attr(id, "checked", "");
        true
    }

    fn collect_option_nodes(&self, select_id: DomNodeId) -> Vec<DomNodeId> {
        self.descendants_preorder(select_id)
            .into_iter()
            .filter(|&cid| self.element(cid).is_some_and(|e| e.tag == "option"))
            .collect()
    }

    fn option_value(&self, option_id: DomNodeId) -> String {
        if let Some(v) = self.get_attr(option_id, "value") {
            v.to_string()
        } else {
            self.text_content(option_id).trim().to_string()
        }
    }

    /// Returns `(value, label)` pairs for all `<option>` descendants of a `<select>`.
    pub fn select_options(&self, select_id: DomNodeId) -> Vec<(String, String)> {
        self.collect_option_nodes(select_id)
            .into_iter()
            .map(|opt_id| {
                let label = collapse_option_label(&self.visible_text_content(opt_id));
                let val = self.option_value(opt_id);
                (val, label)
            })
            .collect()
    }

    /// Cycles a `<select>` to its next `<option>`, returning `(new_index, label)`.
    pub fn cycle_select(&mut self, id: DomNodeId) -> Option<(usize, String)> {
        if !self.element(id).is_some_and(|e| e.tag == "select") {
            return None;
        }
        let options = self.collect_option_nodes(id);
        if options.is_empty() {
            return None;
        }
        let cur = self.element(id)?.selected_index;
        let next_idx = (cur + 1) % options.len();
        self.set_select_index(id, next_idx)
    }

    pub fn set_select_index(&mut self, id: DomNodeId, index: usize) -> Option<(usize, String)> {
        let options = self.collect_option_nodes(id);
        if options.is_empty() {
            return None;
        }
        let clamped = index.min(options.len() - 1);
        for (i, &opt_id) in options.iter().enumerate() {
            if i == clamped {
                self.set_attr(opt_id, "selected", "");
            } else {
                self.remove_attr(opt_id, "selected");
            }
        }
        let new_val = self.option_value(options[clamped]);
        let label = collapse_option_label(&self.visible_text_content(options[clamped]));
        if let Some(el) = self.element_mut(id) {
            el.selected_index = clamped;
            el.value = new_val;
        }
        Some((clamped, label))
    }

    /// Updates a text input or textarea's value.
    pub fn set_input_value(&mut self, id: DomNodeId, value: &str) {
        let Some(tag) = self.element(id).map(|e| e.tag.clone()) else {
            return;
        };
        if tag == "textarea" {
            self.set_text_content(id, value);
        } else if tag == "select" {
            let options = self.collect_option_nodes(id);
            if let Some(idx) = options.iter().position(|&o| self.option_value(o) == value) {
                self.set_select_index(id, idx);
            } else if let Some(el) = self.element_mut(id) {
                el.value = value.to_string();
            }
        } else {
            self.set_attr(id, "value", value);
        }
    }

    /// Finds the nearest ancestor element with the given tag name.
    pub fn ancestor_tag(&self, id: DomNodeId, tag: &str) -> Option<DomNodeId> {
        let mut cur = self.nodes.get(id.0)?.parent;
        while let Some(p) = cur {
            if self
                .element(p)
                .is_some_and(|e| e.tag.eq_ignore_ascii_case(tag))
            {
                return Some(p);
            }
            cur = self.nodes[p.0].parent;
        }
        None
    }

    pub(crate) fn sensitive_fields(&self, form: DomNodeId) -> usize {
        self.descendants_preorder(form)
            .into_iter()
            .filter_map(|id| self.element(id))
            .filter(|el| {
                el.tag == "input"
                    && el.get_attr("name").is_some_and(|n| !n.is_empty())
                    && matches!(
                        el.input_type().to_ascii_lowercase().as_str(),
                        "password" | "hidden"
                    )
            })
            .count()
    }

    /// Collects `(action, fields)` for the `<form>` enclosing `control_id` (or `control_id` itself if it's a `<form>`).
    pub fn collect_form_data(
        &self,
        control_id: DomNodeId,
    ) -> Option<(String, Vec<(String, String)>)> {
        let form_id = if self.element(control_id).is_some_and(|e| e.tag == "form") {
            control_id
        } else {
            self.ancestor_tag(control_id, "form")?
        };
        let action = self.get_attr(form_id, "action").unwrap_or("").to_string();
        let mut fields = Vec::new();
        for id in self.descendants_preorder(form_id) {
            let Some(el) = self.element(id) else {
                continue;
            };
            let Some(name) = el.get_attr("name").filter(|n| !n.is_empty()) else {
                continue;
            };
            match el.tag.as_str() {
                "input" => {
                    let t = el.input_type().to_ascii_lowercase();
                    if t == "checkbox" || t == "radio" {
                        if el.checked {
                            let val = if el.value.is_empty() {
                                "on".to_string()
                            } else {
                                el.value.clone()
                            };
                            fields.push((name.to_string(), val));
                        }
                    } else if t != "button" && t != "submit" && t != "reset" {
                        fields.push((name.to_string(), el.value.clone()));
                    }
                }
                "textarea" | "select" => {
                    fields.push((name.to_string(), el.value.clone()));
                }
                _ => {}
            }
        }
        Some((action, fields))
    }
}

/// Extract visible HTML text before any terminal decoration or wrapping.
pub fn render_html_plain_text(html: &str) -> String {
    fn collect(doc: &DomDocument, id: DomNodeId, pre: bool, out: &mut String) {
        let Some(node) = doc.node(id) else { return };
        let tag = match &node.kind {
            DomNodeKind::Text(t) => {
                if pre {
                    out.push_str(t);
                } else {
                    for ch in t.chars() {
                        if ch.is_ascii_whitespace() {
                            if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                                out.push(' ');
                            }
                        } else {
                            out.push(ch);
                        }
                    }
                }
                return;
            }
            DomNodeKind::Document => "",
            DomNodeKind::Element(el) => el.tag.as_str(),
        };
        if doc.is_effectively_hidden(id) {
            return;
        }
        if matches!(tag, "svg" | "canvas") {
            if let Some(alt) = doc
                .get_attr(id, "aria-label")
                .or_else(|| doc.get_attr(id, "title"))
            {
                out.push_str(alt);
            }
        }
        if is_non_visual_tag(tag) {
            return;
        }
        let separator = doc.display_break(id).or(match tag {
            "td" | "th" => Some('\t'),
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "form"
            | "aside" | "figure" | "figcaption" | "li" | "ul" | "ol" | "pre" | "br" | "hr"
            | "tr" | "table" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "dt"
            | "dd" => Some('\n'),
            _ => None,
        });
        let separate = |s: &mut String| {
            if let Some(c) = separator {
                if c == '\n' && !pre {
                    while s.ends_with([' ', '\t']) {
                        s.pop();
                    }
                }
                if !s.is_empty() && !s.ends_with(['\n', c]) {
                    s.push(c);
                }
            }
        };
        separate(out);
        if tag == "img" {
            out.push_str(doc.get_attr(id, "alt").unwrap_or(""));
        }
        for &child in &node.children {
            collect(doc, child, pre || matches!(tag, "pre" | "code"), out);
        }
        separate(out);
    }
    let doc = DomDocument::parse(html);
    let mut out = String::new();
    collect(&doc, doc.root(), false, &mut out);
    out.trim_matches('\n').to_owned()
}

/// Extract Markdown text through the same DOM and table handling as HTML.
pub fn render_markdown_plain_text(markdown: &str) -> String {
    render_html_plain_text(&crate::markdown_to_html_document(None, markdown))
}

fn is_non_visual_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "template"
            | "head"
            | "meta"
            | "link"
            | "title"
            | "xml"
            | "o:p"
            | "svg"
            | "canvas"
            | "metadata"
            | "desc"
            | "ac:parameter"
            | "ac:plain-text-link-body"
    )
}

fn looks_like_es_module_syntax(code: &str) -> bool {
    for line in code.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("import ")
            || trimmed.starts_with("import{")
            || trimmed.starts_with("import*")
            || trimmed.starts_with("import\"")
            || trimmed.starts_with("import'")
            || trimmed.starts_with("export ")
            || trimmed.starts_with("export{")
            || trimmed.starts_with("export*")
        {
            return true;
        }
    }
    false
}

fn skip_css_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn collapse_option_label(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escape_xml_text(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn escape_xml_attr(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn canonical_svg_tag(tag: &str) -> &str {
    match tag {
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "clippath" => "clipPath",
        "foreignobject" => "foreignObject",
        "textpath" => "textPath",
        "fegaussianblur" => "feGaussianBlur",
        "fedropshadow" => "feDropShadow",
        "feoffset" => "feOffset",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "fecomposite" => "feComposite",
        "feflood" => "feFlood",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "femorphology" => "feMorphology",
        "feimage" => "feImage",
        "fetile" => "feTile",
        "feturbulence" => "feTurbulence",
        "fedisplacementmap" => "feDisplacementMap",
        "fecomponenttransfer" => "feComponentTransfer",
        "fefuncr" => "feFuncR",
        "fefuncg" => "feFuncG",
        "fefuncb" => "feFuncB",
        "fefunca" => "feFuncA",
        "fediffuselighting" => "feDiffuseLighting",
        "fespecularlighting" => "feSpecularLighting",
        "fepointlight" => "fePointLight",
        "fedistantlight" => "feDistantLight",
        "fespotlight" => "feSpotLight",
        "glyphref" => "glyphRef",
        "altglyph" => "altGlyph",
        _ => tag,
    }
}

fn canonical_svg_attr(attr: &str) -> &str {
    match attr {
        "viewbox" => "viewBox",
        "preserveaspectratio" => "preserveAspectRatio",
        "gradientunits" => "gradientUnits",
        "gradienttransform" => "gradientTransform",
        "patternunits" => "patternUnits",
        "patterncontentunits" => "patternContentUnits",
        "patterntransform" => "patternTransform",
        "clippathunits" => "clipPathUnits",
        "maskunits" => "maskUnits",
        "maskcontentunits" => "maskContentUnits",
        "filterunits" => "filterUnits",
        "primitiveunits" => "primitiveUnits",
        "spreadmethod" => "spreadMethod",
        "stddeviation" => "stdDeviation",
        "basefrequency" => "baseFrequency",
        "numoctaves" => "numOctaves",
        "markerwidth" => "markerWidth",
        "markerheight" => "markerHeight",
        "markerunits" => "markerUnits",
        "refx" => "refX",
        "refy" => "refY",
        "textlength" => "textLength",
        "lengthadjust" => "lengthAdjust",
        "startoffset" => "startOffset",
        "pathlength" => "pathLength",
        "specularconstant" => "specularConstant",
        "specularexponent" => "specularExponent",
        "surfacescale" => "surfaceScale",
        "tablevalues" => "tableValues",
        "xchannelselector" => "xChannelSelector",
        "ychannelselector" => "yChannelSelector",
        "edgemode" => "edgeMode",
        "kernelmatrix" => "kernelMatrix",
        "kernelunitlength" => "kernelUnitLength",
        "stitchtiles" => "stitchTiles",
        _ => attr,
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
}

#[derive(Debug, Clone)]
struct SelectorStep {
    combinator_from_prev: Combinator,
    compound: String,
}

/// Tokenizes a comma-separated selector list, dropping empty selectors (which match nothing).
fn tokenize_selector_list(selectors: &str) -> Vec<Vec<SelectorStep>> {
    selectors
        .split(',')
        .map(tokenize_selector_chain)
        .filter(|chain| !chain.is_empty())
        .collect()
}

fn tokenize_selector_chain(selector: &str) -> Vec<SelectorStep> {
    let mut steps = Vec::new();
    let mut chars = selector.trim().chars().peekable();
    let mut pending_comb = Combinator::None;

    while chars.peek().is_some() {
        // Consume whitespace / `>` combinators
        let mut saw_space = false;
        let mut saw_gt = false;
        while let Some(&c) = chars.peek() {
            if c.is_ascii_whitespace() {
                saw_space = true;
                chars.next();
            } else if c == '>' {
                saw_gt = true;
                chars.next();
            } else {
                break;
            }
        }
        if !steps.is_empty() {
            pending_comb = if saw_gt {
                Combinator::Child
            } else if saw_space {
                Combinator::Descendant
            } else {
                Combinator::None
            };
        }

        // Read one compound selector (respecting brackets `[...]`)
        let mut compound = String::new();
        let mut in_brackets = false;
        while let Some(&c) = chars.peek() {
            if c == '[' {
                in_brackets = true;
                compound.push(c);
                chars.next();
            } else if c == ']' {
                in_brackets = false;
                compound.push(c);
                chars.next();
            } else if !in_brackets && (c.is_ascii_whitespace() || c == '>') {
                break;
            } else {
                compound.push(c);
                chars.next();
            }
        }

        if !compound.is_empty() {
            steps.push(SelectorStep {
                combinator_from_prev: pending_comb,
                compound,
            });
        }
    }

    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_query_selectors() {
        let html = r#"
            <html>
              <head><title>Demo Page</title></head>
              <body>
                <div id="main" class="box primary">
                  <p class="intro" data-role="lead">Hello</p>
                  <button data-action="go">Go</button>
                </div>
              </body>
            </html>
        "#;
        let doc = DomDocument::parse(html);
        assert_eq!(doc.title().as_deref(), Some("Demo Page"));
        assert!(!doc.has_scripts_or_handlers());

        let main_id = doc.get_element_by_id("main").unwrap();
        assert!(doc.has_class(main_id, "box"));
        assert!(doc.has_class(main_id, "primary"));

        assert_eq!(doc.query_selector("#main"), Some(main_id));
        assert_eq!(doc.query_selector("div.primary"), Some(main_id));

        let lead = doc
            .query_selector("div#main p[data-role=\"lead\"]")
            .unwrap();
        assert_eq!(doc.text_content(lead), "Hello");

        let both = doc.query_selector_all("p.intro, button[data-action]");
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn stylesheet_rules_match_pretokenized_chains_and_attr_names_ignore_case() {
        let html = r#"
            <style>
              .card > p.note, #gone { display: none }
              section .warn { color: red }
            </style>
            <section>
              <div class="card">
                <p class="note" id="direct">a</p>
                <span><p class="note" id="nested">b</p></span>
              </div>
              <em class="warn" DATA-Kind="x">c</em>
            </section>
            <p id="gone">d</p>
            <em class="warn" id="outside">e</em>
        "#;
        let doc = DomDocument::parse(html);
        let by_id = |id: &str| doc.get_element_by_id(id).unwrap();

        // Child combinator, compound, and comma-separated selectors resolve per rule.
        assert!(doc.is_effectively_hidden(by_id("direct")));
        assert!(!doc.is_effectively_hidden(by_id("nested")));
        assert!(doc.is_effectively_hidden(by_id("gone")));

        // Descendant combinator.
        let warn = doc.query_selector("section .warn").unwrap();
        assert_eq!(doc.effective_color(warn).as_deref(), Some("red"));
        assert_eq!(doc.effective_color(by_id("outside")), None);
        assert_eq!(doc.query_selector_all("p.note, #gone, , ").len(), 3);

        // Attribute names are stored lowercase and looked up case-insensitively.
        let el = doc.element(warn).unwrap();
        assert_eq!(el.get_attr("data-kind"), Some("x"));
        assert_eq!(el.get_attr("DATA-KIND"), Some("x"));
        assert!(el.has_attr("Data-Kind"));
        assert!(!el.has_attr("data-kin"));
    }

    #[test]
    fn details_checkbox_radio_and_select_mutations() {
        let html = r#"
            <details id="d"><summary id="s">More</summary><p>Secret</p></details>
            <input id="cb" type="checkbox" />
            <input id="r1" type="radio" name="grp" value="a" checked />
            <input id="r2" type="radio" name="grp" value="b" />
            <select id="sel">
              <option value="one">One</option>
              <option value="two" selected>Two</option>
              <option value="three">Three</option>
            </select>
        "#;
        let mut doc = DomDocument::parse(html);

        let d = doc.get_element_by_id("d").unwrap();
        let s = doc.get_element_by_id("s").unwrap();
        assert!(!doc.element(d).unwrap().open);
        assert!(doc.toggle_details(s));
        assert!(doc.element(d).unwrap().open);
        assert!(!doc.toggle_details(d));
        assert!(!doc.element(d).unwrap().open);

        let cb = doc.get_element_by_id("cb").unwrap();
        assert!(!doc.element(cb).unwrap().checked);
        assert!(doc.toggle_checkbox_or_radio(cb));
        assert!(doc.element(cb).unwrap().checked);

        let r1 = doc.get_element_by_id("r1").unwrap();
        let r2 = doc.get_element_by_id("r2").unwrap();
        assert!(doc.element(r1).unwrap().checked);
        assert!(!doc.element(r2).unwrap().checked);
        doc.toggle_checkbox_or_radio(r2);
        assert!(!doc.element(r1).unwrap().checked);
        assert!(doc.element(r2).unwrap().checked);

        let sel = doc.get_element_by_id("sel").unwrap();
        assert_eq!(doc.element(sel).unwrap().selected_index, 1);
        assert_eq!(doc.element(sel).unwrap().value, "two");
        let (idx, label) = doc.cycle_select(sel).unwrap();
        assert_eq!(idx, 2);
        assert_eq!(label, "Three");
        assert_eq!(doc.element(sel).unwrap().value, "three");
        let (idx, label) = doc.cycle_select(sel).unwrap();
        assert_eq!(idx, 0);
        assert_eq!(label, "One");
    }

    #[test]
    fn set_inner_html_re_parses_children() {
        let mut doc = DomDocument::parse("<div id=\"box\">Old</div>");
        let box_id = doc.get_element_by_id("box").unwrap();
        doc.set_inner_html(
            box_id,
            "<span class=\"hi\">New</span><button id=\"b2\">OK</button>",
        );
        assert_eq!(doc.text_content(box_id), "NewOK");
        let b2 = doc.get_element_by_id("b2").unwrap();
        assert_eq!(doc.text_content(b2), "OK");
    }
}
