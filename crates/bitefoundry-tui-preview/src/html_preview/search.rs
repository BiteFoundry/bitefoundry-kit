use super::HtmlPreviewState;
use ratatui::{
    style::Modifier,
    text::{Line, Span},
};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Search {
    query: String,
    hits: Vec<(usize, Range<usize>)>,
    active: Option<usize>,
    jump: bool,
}

impl HtmlPreviewState {
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search.query = query.into();
        self.search.reset();
    }
    pub fn search_query(&self) -> &str {
        &self.search.query
    }
    pub fn search_match_count(&self) -> usize {
        self.search.hits.len()
    }
    /// Zero-based index within the current document's matches.
    pub fn active_search_match(&self) -> Option<usize> {
        self.search.active
    }
    pub fn jump_to_next_match(&mut self) -> bool {
        self.search.advance(false)
    }
    pub fn jump_to_prev_match(&mut self) -> bool {
        self.search.advance(true)
    }
}

impl Search {
    pub(super) fn reset(&mut self) {
        self.active = None;
        self.hits.clear();
        self.jump = false;
    }
    fn advance(&mut self, back: bool) -> bool {
        let Some(i) = self.active else { return false };
        let n = self.hits.len();
        self.active = Some(if back { (i + n - 1) % n } else { (i + 1) % n });
        self.jump = true;
        true
    }
    /// Byte offsets within the joined line keep matches crossing styled spans intact.
    pub(crate) fn locate(&mut self, lines: &[Line<'_>]) -> Option<u16> {
        if self.query.is_empty() {
            return None;
        }
        self.hits.clear();
        for (row, line) in lines.iter().enumerate() {
            let text = line.to_string();
            self.hits.extend(
                text.match_indices(&self.query)
                    .map(|(at, m)| (row, at..at + m.len())),
            );
        }
        if self.hits.is_empty() {
            self.reset();
            return None;
        }
        let jump = self.active.is_none() || self.jump;
        self.jump = false;
        let i = self.active.unwrap_or(0).min(self.hits.len() - 1);
        self.active = Some(i);
        jump.then(|| u16::try_from(self.hits[i].0).unwrap_or(u16::MAX))
    }

    pub(crate) fn highlight(&self, top: usize, lines: &mut [Line<'static>]) {
        let mut matches = self
            .hits
            .iter()
            .enumerate()
            .skip_while(|(_, (row, _))| *row < top)
            .peekable();
        for (i, line) in lines.iter_mut().enumerate() {
            let row = top + i;
            if !matches.peek().is_some_and(|(_, (y, _))| *y == row) {
                continue;
            }
            let mut pos = 0;
            for span in std::mem::take(&mut line.spans) {
                let end = pos + span.content.len();
                let mut cursor = pos;
                while let Some(&(index, (y, range))) = matches.peek() {
                    if *y != row || range.start >= end {
                        break;
                    }
                    let start = range.start.max(pos);
                    if cursor < start {
                        line.spans.push(Span::styled(
                            span.content[cursor - pos..start - pos].to_owned(),
                            span.style,
                        ));
                    }
                    let mut style = span.style.add_modifier(Modifier::REVERSED);
                    if self.active == Some(index) {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    cursor = range.end.min(end);
                    line.spans.push(Span::styled(
                        span.content[start - pos..cursor - pos].to_owned(),
                        style,
                    ));
                    if range.end > end {
                        break;
                    }
                    matches.next();
                }
                if cursor < end {
                    line.spans.push(Span::styled(
                        span.content[cursor - pos..].to_owned(),
                        span.style,
                    ));
                }
                pos = end;
            }
        }
    }
}
