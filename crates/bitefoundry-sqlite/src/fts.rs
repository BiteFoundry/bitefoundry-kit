//! SQLite FTS5 (`trigram` / `unicode61`) setup, safe query construction, CJK/short-query
//! `LIKE` fallback heuristics, and UTF-8 safe contextual snippets.

use rusqlite::Connection;

/// Active tokenizer for an FTS5 virtual table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FtsTokenizer {
    /// FTS5 `trigram` tokenizer — supports fast O(log N) substring and 3+ char CJK matching.
    Trigram,
    /// FTS5 `unicode61` tokenizer — fallback when `trigram` is unavailable in SQLite.
    Unicode61,
}

impl FtsTokenizer {
    /// SQLite FTS5 `tokenize='...'` identifier for this tokenizer.
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Trigram => "trigram",
            Self::Unicode61 => "unicode61",
        }
    }
}

/// Ensures an FTS5 virtual table exists, preferring the `trigram` tokenizer and gracefully
/// falling back to `unicode61` when `trigram` is unavailable in the linked SQLite build.
///
/// - `columns` accepts FTS5 column specifications (e.g. `"msg_key UNINDEXED"`, `"body_plain"`).
/// - `content_table` optionally emits `content='...'` (including `Some("")` for contentless FTS5).
/// - `content_rowid` optionally emits `content_rowid='...'`.
///
/// If the table already exists, inspects `sqlite_master` and returns the tokenizer actually
/// configured on that table.
pub fn ensure_fts5_table(
    conn: &Connection,
    table_name: &str,
    columns: &[&str],
    content_table: Option<&str>,
    content_rowid: Option<&str>,
) -> rusqlite::Result<FtsTokenizer> {
    let table_trimmed = table_name.trim();
    if table_trimmed.is_empty() || columns.is_empty() {
        return Err(rusqlite::Error::InvalidParameterName(
            "FTS5 table_name and columns must not be empty".to_string(),
        ));
    }

    let trigram_sql = build_create_fts5_sql(
        table_trimmed,
        columns,
        content_table,
        content_rowid,
        FtsTokenizer::Trigram,
    );
    if conn.execute_batch(&trigram_sql).is_err() {
        let unicode_sql = build_create_fts5_sql(
            table_trimmed,
            columns,
            content_table,
            content_rowid,
            FtsTokenizer::Unicode61,
        );
        conn.execute_batch(&unicode_sql)?;
        return Ok(FtsTokenizer::Unicode61);
    }

    let sql_def: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table_trimmed],
            |row| row.get(0),
        )
        .ok();
    let uses_trigram = sql_def
        .map(|s| s.to_ascii_lowercase().contains("trigram"))
        .unwrap_or(true);
    Ok(if uses_trigram {
        FtsTokenizer::Trigram
    } else {
        FtsTokenizer::Unicode61
    })
}

fn build_create_fts5_sql(
    table_name: &str,
    columns: &[&str],
    content_table: Option<&str>,
    content_rowid: Option<&str>,
    tokenizer: FtsTokenizer,
) -> String {
    let quoted_table = format!("\"{}\"", table_name.replace('"', "\"\""));
    let mut parts: Vec<String> = columns.iter().map(|c| c.trim().to_string()).collect();
    if let Some(ct) = content_table {
        parts.push(format!("content='{}'", ct.replace('\'', "''")));
    }
    if let Some(cr) = content_rowid {
        let cr_trimmed = cr.trim();
        if !cr_trimmed.is_empty() {
            parts.push(format!(
                "content_rowid='{}'",
                cr_trimmed.replace('\'', "''")
            ));
        }
    }
    parts.push(format!("tokenize='{}'", tokenizer.as_sql()));
    format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {quoted_table} USING fts5({});",
        parts.join(", ")
    )
}

/// Escapes SQL `LIKE` wildcard characters (`\`, `%`, `_`) using `\` as the escape character.
///
/// Pair with `LIKE ?1 ESCAPE '\'` in SQL queries.
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Returns `true` if `s` contains Hangul, CJK Unified Ideographs, Hiragana, or Katakana.
pub fn contains_cjk(s: &str) -> bool {
    s.chars().any(is_cjk_char)
}

fn is_cjk_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x1100..=0x11FF // Hangul Jamo
            | 0x3040..=0x30FF // Hiragana & Katakana
            | 0x3130..=0x318F // Hangul Compatibility Jamo
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
    )
}

/// Builds a syntax-safe FTS5 `MATCH` expression from arbitrary user input.
///
/// Splits on whitespace, strips embedded NUL bytes, escapes embedded double quotes by
/// doubling them, and wraps each term in double quotes so FTS5 operators (`AND`, `OR`,
/// `NOT`, `NEAR`), column filters (`col:val`), parentheses, wildcards, and punctuation
/// can never trigger FTS5 syntax errors. Returns `None` for empty or whitespace-only input.
pub fn build_fts5_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|tok| {
            let cleaned = tok.replace('\0', "");
            if cleaned.is_empty() {
                None
            } else {
                Some(format!("\"{}\"", cleaned.replace('"', "\"\"")))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

/// Returns `true` when callers should fall back from FTS5 `MATCH` to a `LIKE` query.
///
/// - Under [`FtsTokenizer::Trigram`], any query containing a token shorter than 3 Unicode
///   scalar values cannot be satisfied by the 3-gram index and returns `true`.
/// - Under [`FtsTokenizer::Unicode61`], short 1–2 character CJK queries (or queries
///   containing a 1–2 char CJK token) return `true`.
/// - Empty or whitespace-only queries return `false`.
pub fn should_use_like_fallback(query: &str, tokenizer: FtsTokenizer) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    match tokenizer {
        FtsTokenizer::Trigram => trimmed
            .split_whitespace()
            .any(|tok| tok.chars().count() < 3),
        FtsTokenizer::Unicode61 => {
            contains_cjk(trimmed)
                && trimmed
                    .split_whitespace()
                    .any(|tok| contains_cjk(tok) && tok.chars().count() < 3)
        }
    }
}

/// Builds a UTF-8 char-boundary safe contextual snippet centered around the first
/// case-insensitive match of `query` (or its earliest matching whitespace token) in `text`.
///
/// Whitespace runs are normalized to single spaces. Adds leading/trailing `'…'` markers when
/// the excerpt is truncated on either side.
pub fn build_contextual_snippet(text: &str, query: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    // `text` is only walked lazily below: a large document body is never copied or
    // lowercased as a whole, only the `max_chars` window around the match is built.
    let mut probe = normalized_chars(text);
    let head: String = probe.by_ref().take(max_chars).collect();
    if probe.next().is_none() {
        return head;
    }

    let match_byte = find_anchor(text, &query.trim().to_lowercase())
        .unwrap_or(text.len() - text.trim_start().len());

    // Up to `max_chars` normalized chars on each side of the match (`lead` nearest first).
    let (before, after) = text.split_at(match_byte);
    let lead: Vec<char> = normalized_chars_rev(before).take(max_chars).collect();
    let tail: Vec<char> = normalized_chars(after).take(max_chars + 1).collect();

    let mut left = (max_chars / 2).min(lead.len());
    let right = (max_chars - left).min(tail.len());
    if left + right < max_chars {
        left = (max_chars - right).min(lead.len());
    }

    let window: String = lead[..left].iter().rev().chain(&tail[..right]).collect();
    let mut out = String::with_capacity(window.len() + 8);
    if left < lead.len() {
        out.push('…');
    }
    out.push_str(window.trim());
    if right < tail.len() {
        out.push('…');
    }
    out
}

/// Chars of `text` with every whitespace run collapsed to one space and the ends trimmed.
fn normalized_chars(text: &str) -> impl Iterator<Item = char> + '_ {
    let mut rest = text.trim_start().chars();
    std::iter::from_fn(move || {
        let ch = rest.next()?;
        if !ch.is_whitespace() {
            return Some(ch);
        }
        rest = rest.as_str().trim_start().chars();
        (!rest.as_str().is_empty()).then_some(' ')
    })
}

/// The normalized chars that precede a match starting right after `before`, nearest first.
fn normalized_chars_rev(before: &str) -> impl Iterator<Item = char> + '_ {
    let mut rest = before.chars();
    // Whitespace right before the match separates it from the previous word; whitespace
    // with nothing in front of it is the trimmed start of the text.
    std::iter::from_fn(move || {
        let ch = rest.next_back()?;
        if !ch.is_whitespace() {
            return Some(ch);
        }
        rest = rest.as_str().trim_end().chars();
        (!rest.as_str().is_empty()).then_some(' ')
    })
}

/// Byte offset in `text` the snippet centers on: the first case-insensitive match of the
/// whole `query_lower` in the whitespace-normalized text, else the earliest match of any of
/// its whitespace-separated tokens.
fn find_anchor(text: &str, query_lower: &str) -> Option<usize> {
    let tokens: Vec<(char, &str)> = query_lower
        .split_whitespace()
        .filter_map(|token| Some((token.chars().next()?, token)))
        .collect();
    // The query is trimmed, so it starts with its first token.
    let (query_head, _) = *tokens.first()?;
    let matches_at = |offset: usize, needle: &str| {
        let mut hay = normalized_chars(&text[offset..]).flat_map(char::to_lowercase);
        needle.chars().all(|ch| hay.next() == Some(ch))
    };

    let mut token_match = None;
    for (offset, ch) in text.char_indices() {
        let head = if ch.is_ascii() {
            ch.to_ascii_lowercase()
        } else {
            ch.to_lowercase().next().unwrap_or(ch)
        };
        if head == query_head && matches_at(offset, query_lower) {
            return Some(offset);
        }
        if tokens.len() > 1
            && token_match.is_none()
            && tokens
                .iter()
                .any(|&(first, token)| first == head && matches_at(offset, token))
        {
            token_match = Some(offset);
        }
    }
    token_match
}
