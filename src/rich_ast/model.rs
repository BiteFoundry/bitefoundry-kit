//! Core semantic AST types for parsed HTML and Markdown content.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

/// Compact bitflags representing inline text styling on a [`RichSpan`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TextStyleFlags(u8);

impl TextStyleFlags {
    pub const NONE: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const ITALIC: Self = Self(1 << 1);
    pub const STRIKE: Self = Self(1 << 2);
    pub const UNDERLINE: Self = Self(1 << 3);
    pub const CODE: Self = Self(1 << 4);
    pub const LINK: Self = Self(1 << 5);
    pub const MENTION: Self = Self(1 << 6);

    const ALL_BITS: u8 = Self::BOLD.0
        | Self::ITALIC.0
        | Self::STRIKE.0
        | Self::UNDERLINE.0
        | Self::CODE.0
        | Self::LINK.0
        | Self::MENTION.0;

    #[inline]
    pub const fn empty() -> Self {
        Self::NONE
    }

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL_BITS)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn is_bold(self) -> bool {
        self.contains(Self::BOLD)
    }

    #[inline]
    pub const fn is_italic(self) -> bool {
        self.contains(Self::ITALIC)
    }

    #[inline]
    pub const fn is_strike(self) -> bool {
        self.contains(Self::STRIKE)
    }

    #[inline]
    pub const fn is_underline(self) -> bool {
        self.contains(Self::UNDERLINE)
    }

    #[inline]
    pub const fn is_code(self) -> bool {
        self.contains(Self::CODE)
    }

    #[inline]
    pub const fn is_link(self) -> bool {
        self.contains(Self::LINK)
    }

    #[inline]
    pub const fn is_mention(self) -> bool {
        self.contains(Self::MENTION)
    }
}

impl BitOr for TextStyleFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for TextStyleFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for TextStyleFlags {
    type Output = Self;

    #[inline]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for TextStyleFlags {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Inline styled run of text with optional hyperlink destination.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RichSpan {
    pub text: String,
    pub style: TextStyleFlags,
    pub href: Option<String>,
}

impl RichSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: TextStyleFlags::NONE,
            href: None,
        }
    }

    pub fn styled(text: impl Into<String>, style: TextStyleFlags, href: Option<String>) -> Self {
        let style = if href.is_some() {
            style | TextStyleFlags::LINK
        } else {
            style
        };
        Self {
            text: text.into(),
            style,
            href,
        }
    }

    #[inline]
    pub fn same_formatting(&self, style: TextStyleFlags, href: Option<&str>) -> bool {
        self.style == style && self.href.as_deref() == href
    }
}

/// Single list item inside a [`RichBlock::BulletList`] or [`RichBlock::OrderedList`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RichListItem {
    pub spans: Vec<RichSpan>,
    pub depth: u8,
    pub checked: Option<bool>,
}

impl RichListItem {
    pub fn new(spans: Vec<RichSpan>) -> Self {
        Self {
            spans,
            depth: 0,
            checked: None,
        }
    }

    pub fn with_depth(spans: Vec<RichSpan>, depth: u8) -> Self {
        Self {
            spans,
            depth,
            checked: None,
        }
    }

    pub fn task(spans: Vec<RichSpan>, depth: u8, checked: bool) -> Self {
        Self {
            spans,
            depth,
            checked: Some(checked),
        }
    }
}

/// Structured data table extracted from HTML or GFM Markdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RichTable {
    pub headers: Vec<Vec<RichSpan>>,
    pub rows: Vec<Vec<Vec<RichSpan>>>,
}

impl RichTable {
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty() && self.rows.is_empty()
    }

    pub fn col_count(&self) -> usize {
        self.headers
            .len()
            .max(self.rows.iter().map(Vec::len).max().unwrap_or(0))
    }
}

/// Block-level semantic node produced by HTML or Markdown ingress parsing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RichBlock<Ext = ()> {
    Paragraph(Vec<RichSpan>),
    Heading {
        level: u8,
        spans: Vec<RichSpan>,
    },
    Quote(Vec<RichSpan>),
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    BulletList(Vec<RichListItem>),
    OrderedList {
        start: u64,
        items: Vec<RichListItem>,
    },
    Table(RichTable),
    Divider,
    AttachmentChip {
        id: String,
        name: Option<String>,
    },
    InlineImageChip {
        src: String,
        content_id: Option<String>,
        index: usize,
    },
    Custom(Ext),
}

impl<Ext> RichBlock<Ext> {
    /// Returns whether this block contains visible foreground content.
    ///
    /// `Divider` returns `false`; `Custom` blocks delegate to `custom_visible`.
    pub fn has_visible_content_with<F>(&self, custom_visible: F) -> bool
    where
        F: FnOnce(&Ext) -> bool,
    {
        match self {
            Self::Paragraph(spans) | Self::Heading { spans, .. } | Self::Quote(spans) => {
                !spans_are_blank(spans)
            }
            Self::CodeBlock { code, .. } => !code.trim().is_empty(),
            Self::BulletList(items) | Self::OrderedList { items, .. } => {
                items.iter().any(|item| !spans_are_blank(&item.spans))
            }
            Self::Table(table) => !table.is_empty(),
            Self::AttachmentChip { .. } | Self::InlineImageChip { .. } => true,
            Self::Divider => false,
            Self::Custom(ext) => custom_visible(ext),
        }
    }

    /// Returns whether this block contains visible content, treating `Custom` as visible.
    pub fn has_visible_content(&self) -> bool {
        self.has_visible_content_with(|_| true)
    }
}

/// Appends `text` into `buf`, coalescing adjacent spans with identical formatting.
pub fn push_merged_span(
    buf: &mut Vec<RichSpan>,
    text: &str,
    style: TextStyleFlags,
    href: Option<&str>,
) {
    if text.is_empty() {
        return;
    }
    let normalized_style = if href.is_some() {
        style | TextStyleFlags::LINK
    } else {
        style
    };
    if let Some(last) = buf.last_mut() {
        if last.same_formatting(normalized_style, href) {
            last.text.push_str(text);
            return;
        }
    }
    buf.push(RichSpan {
        text: text.to_string(),
        style: normalized_style,
        href: href.map(str::to_string),
    });
}

/// Returns `true` if every span in `spans` is empty or contains only whitespace.
pub fn spans_are_blank(spans: &[RichSpan]) -> bool {
    spans.iter().all(|s| s.text.trim().is_empty())
}

/// Trims leading and trailing ASCII whitespace (`' '`, `'\t'`, `'\n'`, `'\r'`) across span boundaries.
pub fn trim_spans(mut spans: Vec<RichSpan>) -> Vec<RichSpan> {
    let start_idx = spans
        .iter()
        .position(|s| {
            !s.text
                .trim_start_matches([' ', '\t', '\n', '\r'])
                .is_empty()
        })
        .unwrap_or(spans.len());
    if start_idx > 0 {
        spans.drain(..start_idx);
    }
    if let Some(first) = spans.first_mut() {
        let trimmed_len = first.text.trim_start_matches([' ', '\t', '\n', '\r']).len();
        let lead = first.text.len() - trimmed_len;
        if lead > 0 {
            first.text.drain(..lead);
        }
    }
    trim_spans_end(spans)
}

/// Trims trailing ASCII whitespace (`' '`, `'\t'`, `'\n'`, `'\r'`) from the end of `spans`.
pub fn trim_spans_end(mut spans: Vec<RichSpan>) -> Vec<RichSpan> {
    while let Some(last) = spans.last_mut() {
        let trimmed_len = last.text.trim_end_matches([' ', '\t', '\n', '\r']).len();
        if trimmed_len == 0 {
            spans.pop();
        } else {
            if trimmed_len < last.text.len() {
                last.text.truncate(trimmed_len);
            }
            break;
        }
    }
    spans
}

/// Collapses runs of any Unicode whitespace into a single ASCII space (`' '`).
pub fn collapse_html_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

/// Collapses horizontal inline space/tab runs into a single ASCII space while preserving `\n`.
pub fn collapse_inline_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = false;
    for ch in input.chars() {
        if ch == ' ' || ch == '\t' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}
