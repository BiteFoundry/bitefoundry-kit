//! Single-owner input state machine.
//!
//! Every text mutation comes from exactly one winit event: `WindowEvent::Ime` for composed text,
//! or a pressed `KeyboardInput` for everything else. Pure data, no window or GPU access.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use winit::event::Ime;
use winit::keyboard::{Key, NamedKey};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImeTarget {
    #[default]
    Composer,
    Terminal,
}

/// Committed composer text with a grapheme-aware caret. `anchor == cursor` means no selection.
#[derive(Default)]
pub struct TextArea {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
}

impl TextArea {
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    /// Replaces the selection (or inserts at the caret) and puts the caret after `s`.
    /// Returns the byte range that was replaced.
    pub fn insert(&mut self, s: &str) -> Range<usize> {
        let selection = self.selection();
        self.cursor = selection.start + s.len();
        self.anchor = self.cursor;
        self.text.replace_range(selection.clone(), s);
        selection
    }

    /// Deletes the selection, or the whole grapheme cluster before the caret (a Hangul syllable,
    /// a ZWJ emoji sequence, a base letter with its combining marks). Returns the deleted range.
    pub fn backspace(&mut self) -> Range<usize> {
        if self.anchor == self.cursor {
            self.anchor = self.previous_boundary();
        }
        self.insert("")
    }

    /// Arrow keys: collapse a selection to its edge, else move one grapheme cluster.
    pub fn step(&mut self, forward: bool) {
        let selection = self.selection();
        self.cursor = match (selection.is_empty(), forward) {
            (false, true) => selection.end,
            (false, false) => selection.start,
            (true, true) => {
                let next = self.text[self.cursor..].graphemes(true).next();
                self.cursor + next.map_or(0, str::len)
            }
            (true, false) => self.previous_boundary(),
        };
        self.anchor = self.cursor;
    }

    /// Shift+arrow: moves the caret one grapheme cluster and keeps the anchor.
    pub fn step_extend(&mut self, forward: bool) {
        self.cursor = if forward {
            self.next_boundary()
        } else {
            self.previous_boundary()
        };
    }

    /// Home: the caret goes to the start of its line (lines are broken by `\n` only);
    /// `extend` keeps the anchor.
    pub fn home(&mut self, extend: bool) {
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        self.place(start, extend);
    }

    /// End: the caret goes to the end of its line; `extend` keeps the anchor.
    pub fn end(&mut self, extend: bool) {
        let rest = self.text[self.cursor..].find('\n');
        let end = rest.map_or(self.text.len(), |i| self.cursor + i);
        self.place(end, extend);
    }

    /// Deletes the selection, or the whole grapheme cluster after the caret. Returns the
    /// deleted range.
    pub fn delete_forward(&mut self) -> Range<usize> {
        if self.anchor == self.cursor {
            self.anchor = self.next_boundary();
        }
        self.insert("")
    }

    /// Removes `spans` (ordered, disjoint) and inserts `text` at `at`, a position at or in
    /// front of the first of them, whatever was typed, pasted or selected since the spans were
    /// taken. A caret or selection end inside a removed span moves to where the span was; one
    /// at or behind `at` ends up behind the inserted text.
    pub fn replace_spans(&mut self, spans: &[Range<usize>], at: usize, text: &str) {
        for span in spans.iter().rev() {
            for offset in [&mut self.cursor, &mut self.anchor] {
                if *offset > span.start {
                    *offset = (*offset).max(span.end) - span.len();
                }
            }
            self.text.replace_range(span.clone(), "");
        }
        for offset in [&mut self.cursor, &mut self.anchor] {
            if *offset >= at {
                *offset += text.len();
            }
        }
        self.text.insert_str(at, text);
    }

    /// Caret placement from a pointer hit-test; `extend` keeps the anchor (drag selection).
    /// The offset comes from the view, so it is snapped to a char boundary of the current text.
    pub fn place(&mut self, offset: usize, extend: bool) {
        let offset = snap(&self.text, offset);
        self.cursor = offset;
        if !extend {
            self.anchor = offset;
        }
    }

    fn previous_boundary(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self) -> usize {
        let next = self.text[self.cursor..].graphemes(true).next();
        self.cursor + next.map_or(0, str::len)
    }
}

/// The bytes `edit` of a text were just replaced by `inserted` bytes: keeps `spans` (ordered,
/// disjoint, non-empty) on the same bytes of it. Bytes the edit removed leave their span;
/// inserted bytes are never part of one, so an insertion inside a span splits it. `anchor` is
/// the start of the first span, or once nothing of them is left a plain position that stays in
/// front of text inserted at it.
pub fn track_edit(
    spans: &mut Vec<Range<usize>>,
    anchor: &mut usize,
    edit: Range<usize>,
    inserted: usize,
) {
    // Where an offset at or behind the end of the edit is now.
    let behind = |offset: usize| offset - edit.end + edit.start + inserted;
    let mut kept: Vec<Range<usize>> = Vec::with_capacity(spans.len() + 1);
    for span in spans.iter() {
        // What is left of the span before the edit and behind it.
        let before = span.start..span.end.min(edit.start);
        let after = span.start.max(edit.end)..span.end;
        for left in [
            before,
            behind(after.start)..behind(after.end.max(after.start)),
        ] {
            match kept.last_mut() {
                _ if left.is_empty() => {}
                // A pure deletion leaves its two sides touching: one span again.
                Some(last) if last.end == left.start => last.end = left.end,
                _ => kept.push(left),
            }
        }
    }
    *anchor = match kept.first() {
        Some(first) => first.start,
        // Nothing pinned is left: the anchor is a plain position that stays in front of
        // text inserted at it.
        None if *anchor < edit.start => *anchor,
        None if *anchor > edit.end => behind(*anchor),
        None => edit.start,
    };
    *spans = kept;
}

/// One `KeyboardInput`, reduced to what the state machine needs.
pub struct KeyInput<'a> {
    pub key: &'a Key,
    pub text: Option<&'a str>,
    pub pressed: bool,
    /// Generated by winit on focus changes, not typed by the user.
    pub synthetic: bool,
    /// Ctrl (Windows/Linux) or Ctrl/Cmd (macOS).
    pub command: bool,
}

/// What the window layer must do after a key.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// The key was ignored: no state changed, nothing to redraw.
    None,
    /// Input state changed; redraw.
    Changed,
    Copy(String),
    /// Put the text on the clipboard, then call `InputState::complete_cut` only if the
    /// clipboard accepted it.
    Cut(String),
    Paste,
}

/// Where a composition started.
struct Pin {
    target: ImeTarget,
    /// Composer bytes the commit removes: what is left of the selection at composition start.
    /// Ordered, disjoint, non-empty spans; normally none (caret) or one. Bytes inserted later
    /// are never inside a span - an insertion in the middle of one splits it.
    spans: Vec<Range<usize>>,
    /// Where the commit inserts its text: the start of the first span, or the place where the
    /// selection used to be once nothing of it is left.
    anchor: usize,
    /// The window lost focus while the preedit was visible. Only the OS can end such a
    /// composition (`Commit`, `Disabled`, its own `Preedit`); keys and clicks cannot.
    blurred: bool,
}

#[derive(Default)]
pub struct InputState {
    pub focus: ImeTarget,
    pub composer: TextArea,
    /// Mock PTY byte log. Only committed bytes ever land here; preedit never does.
    pub pty: Vec<u8>,
    /// Mock sends (Ctrl/Cmd+Enter in the composer).
    pub sent: Vec<String>,
    /// Visible composition. Drawn as an overlay, never stored in `composer.text` or `pty`.
    preedit: String,
    /// Where the IME has its caret and its selection in `preedit`, if it shows any.
    preedit_cursor: Option<(usize, usize)>,
    /// Survives `Preedit("", None)` so the `Commit` that follows still lands where the
    /// composition started.
    pin: Option<Pin>,
}

impl InputState {
    /// Applies one IME event. Returns whether anything visible changed.
    pub fn on_ime(&mut self, ime: &Ime) -> bool {
        let was_visible = !self.preedit.is_empty();
        match ime {
            // IME allowed; this is not "composing". Coming after a window blur with the focus
            // moved elsewhere, it starts over: what follows belongs to the focused target.
            Ime::Enabled => {
                self.pin
                    .take_if(|pin| pin.blurred && pin.target != self.focus);
            }
            Ime::Preedit(text, cursor) if !text.is_empty() => {
                match &mut self.pin {
                    // Same composition: still visible, or hidden by a window blur and resumed
                    // on the target it started on. With the focus moved elsewhere meanwhile,
                    // new preedit text is a new composition for the focused target.
                    Some(pin) if was_visible || (pin.blurred && pin.target == self.focus) => {
                        pin.blurred = false;
                    }
                    pin => {
                        let selection = self.composer.selection();
                        *pin = Some(Pin {
                            target: self.focus,
                            anchor: selection.start,
                            spans: Vec::from_iter((!selection.is_empty()).then_some(selection)),
                            blurred: false,
                        });
                    }
                }
                self.preedit.clone_from(text);
                // In order and on character boundaries of the text, whatever the IME sent.
                let on = |at: usize| {
                    let mut at = at.min(text.len());
                    while !text.is_char_boundary(at) {
                        at -= 1;
                    }
                    at
                };
                self.preedit_cursor =
                    cursor.map(|(start, end)| (on(start.min(end)), on(start.max(end))));
            }
            // The OS ended the visible composition; its Commit, if any, is the next event.
            Ime::Preedit(..) => {
                self.preedit.clear();
                if let Some(pin) = &mut self.pin {
                    pin.blurred = false;
                }
            }
            Ime::Commit(text) => {
                self.preedit.clear();
                match self.pin.take() {
                    Some(Pin {
                        target: ImeTarget::Composer,
                        spans,
                        anchor,
                        ..
                    }) => {
                        // What is left of the pinned selection goes, and the text lands at
                        // the anchor.
                        self.composer.replace_spans(&spans, anchor, text);
                    }
                    Some(_) => self.pty.extend_from_slice(text.as_bytes()),
                    None => self.insert_text(text),
                }
                return was_visible || !text.is_empty();
            }
            Ime::Disabled => {
                self.preedit.clear();
                self.pin = None;
            }
        }
        was_visible || !self.preedit.is_empty()
    }

    /// The visible composition: its target, the composer byte range it is drawn in place of,
    /// and its text. The range is the first pinned span (the whole pinned selection unless a
    /// later insertion split it), or empty at the insertion point when nothing is pinned.
    pub fn preedit(&self) -> Option<(ImeTarget, Range<usize>, &str)> {
        let pin = self.pin.as_ref().filter(|_| !self.preedit.is_empty())?;
        let range = pin.spans.first().cloned().unwrap_or(pin.anchor..pin.anchor);
        Some((pin.target, range, &self.preedit))
    }

    /// Where the IME has its caret (the second) and its selection in the visible composition,
    /// in bytes of its text. `None`: it shows no caret, or nothing is composed.
    pub fn preedit_cursor(&self) -> Option<(usize, usize)> {
        self.preedit_cursor.filter(|_| !self.preedit.is_empty())
    }

    /// Pointer focus switch. A composition that is visible, or was hidden by a window blur,
    /// stays pinned to where it started.
    pub fn set_focus(&mut self, target: ImeTarget) {
        self.focus = target;
        self.drop_cancelled_pin();
    }

    /// The window lost focus (Alt+Tab / Cmd+Tab): nothing stays on screen, and the pin is held
    /// until the OS finishes the composition, so a late `Commit` still lands where it started.
    pub fn on_window_blur(&mut self) {
        if let Some(pin) = self.pin.as_mut().filter(|_| !self.preedit.is_empty()) {
            pin.blurred = true;
        }
        self.preedit.clear();
    }

    pub fn on_key(&mut self, input: KeyInput) -> Effect {
        if !input.pressed || input.synthetic {
            return Effect::None;
        }
        self.drop_cancelled_pin();
        let terminal = self.focus == ImeTarget::Terminal;
        match input.key {
            // Owned by the IME / OS input source: never text, never an app command.
            Key::Named(NamedKey::Process | NamedKey::HangulMode | NamedKey::HanjaMode) => {
                return Effect::None;
            }
            Key::Named(NamedKey::Enter) if terminal => self.pty.push(b'\r'),
            Key::Named(NamedKey::Enter) if input.command => {
                let sent = std::mem::take(&mut self.composer).text;
                self.track_edit(0..sent.len(), 0);
                self.sent.push(sent);
            }
            Key::Named(NamedKey::Enter) => self.edit_composer("\n"),
            Key::Named(NamedKey::Backspace) if terminal => self.pty.push(0x7f),
            Key::Named(NamedKey::Backspace) => {
                let deleted = self.composer.backspace();
                self.track_edit(deleted, 0);
            }
            Key::Named(NamedKey::Escape) if terminal => self.pty.push(0x1b),
            Key::Named(NamedKey::Escape) => self.composer.anchor = self.composer.cursor,
            Key::Named(NamedKey::ArrowLeft) if !terminal => self.composer.step(false),
            Key::Named(NamedKey::ArrowRight) if !terminal => self.composer.step(true),
            Key::Character(c) if input.command => return self.command(&c.to_lowercase()),
            _ => match input.text.filter(|t| !t.chars().any(char::is_control)) {
                Some(text) => self.insert_text(text),
                None => return Effect::None,
            },
        }
        Effect::Changed
    }

    /// Clipboard text enters here. Line endings are normalized to `\n` (the composer's only
    /// line break, and what copy puts back on the clipboard); the terminal gets `\r` per line.
    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.focus {
            ImeTarget::Composer => self.edit_composer(&text),
            ImeTarget::Terminal => self.pty.extend(text.replace('\n', "\r").bytes()),
        }
    }

    /// The clipboard accepted the text of an `Effect::Cut`: only now is the selection removed.
    pub fn complete_cut(&mut self) {
        self.edit_composer("");
    }

    fn command(&mut self, c: &str) -> Effect {
        if self.focus == ImeTarget::Terminal {
            return match c.as_bytes() {
                b"v" => Effect::Paste,
                // Ctrl+letter is a C0 control byte for the PTY (Ctrl+C = 0x03).
                [b @ b'a'..=b'z'] => {
                    self.pty.push(b & 0x1f);
                    Effect::Changed
                }
                _ => Effect::None,
            };
        }
        let composer = &mut self.composer;
        let selection = composer.selection();
        match c {
            "a" => {
                (composer.anchor, composer.cursor) = (0, composer.text.len());
                Effect::Changed
            }
            "c" if !selection.is_empty() => Effect::Copy(composer.text[selection].to_owned()),
            "x" if !selection.is_empty() => Effect::Cut(composer.text[selection].to_owned()),
            "v" => Effect::Paste,
            _ => Effect::None,
        }
    }

    fn insert_text(&mut self, text: &str) {
        match self.focus {
            ImeTarget::Composer => self.edit_composer(text),
            ImeTarget::Terminal => self.pty.extend_from_slice(text.as_bytes()),
        }
    }

    /// Replaces the composer selection with `text`, keeping a pinned composition in step.
    fn edit_composer(&mut self, text: &str) {
        let replaced = self.composer.insert(text);
        self.track_edit(replaced, text.len());
    }

    /// The committed composer bytes `edit` were just replaced by `inserted` bytes: keeps the
    /// pinned spans on the same committed bytes (`track_edit`).
    fn track_edit(&mut self, edit: Range<usize>, inserted: usize) {
        if let Some(pin) = &mut self.pin {
            track_edit(&mut pin.spans, &mut pin.anchor, edit, inserted);
        }
    }

    /// A Commit always follows its `Preedit("")` immediately. Once a key or click arrives
    /// with nothing visible, that composition was cancelled and its pin must not catch a later,
    /// unrelated Commit - unless a window blur is what hid it.
    fn drop_cancelled_pin(&mut self) {
        self.pin
            .take_if(|pin| !pin.blurred && self.preedit.is_empty());
    }
}

/// The nearest char boundary of `text` at or before `offset`.
fn snap(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧\u{200d}👦";

    fn pre(s: &str) -> Ime {
        Ime::Preedit(s.into(), (!s.is_empty()).then_some((s.len(), s.len())))
    }
    fn commit(s: &str) -> Ime {
        Ime::Commit(s.into())
    }
    fn replay(st: &mut InputState, events: &[Ime]) {
        for event in events {
            st.on_ime(event);
        }
    }
    fn press(st: &mut InputState, key: Key, text: Option<&str>, command: bool) -> Effect {
        st.on_key(KeyInput {
            key: &key,
            text,
            pressed: true,
            synthetic: false,
            command,
        })
    }
    fn named(st: &mut InputState, key: NamedKey) -> Effect {
        press(st, Key::Named(key), None, false)
    }
    fn ctrl(st: &mut InputState, c: &str) -> Effect {
        press(st, Key::Character(c.into()), None, true)
    }
    /// Types like a 두벌식 user on winit: Hangul arrives as Process keys + Preedit, and each
    /// syllable is committed (Preedit("") then Commit) by the keystroke that follows it; ASCII
    /// arrives as plain KeyboardInput text.
    fn type_text(st: &mut InputState, s: &str) {
        let mut composing: Option<String> = None;
        for c in s.chars().map(String::from) {
            if let Some(done) = composing.take() {
                replay(st, &[pre(""), commit(&done)]);
            }
            if c.chars().all(|c| ('가'..='힣').contains(&c)) {
                named(st, NamedKey::Process);
                st.on_ime(&pre(&c));
                composing = Some(c);
            } else if c == " " {
                press(st, Key::Named(NamedKey::Space), Some(" "), false);
            } else {
                press(st, Key::Character(c.as_str().into()), Some(&c), false);
            }
        }
        if let Some(done) = composing {
            replay(st, &[pre(""), commit(&done)]);
        }
    }
    fn terminal() -> InputState {
        InputState {
            focus: ImeTarget::Terminal,
            ..Default::default()
        }
    }

    #[test]
    fn t01_full_sentence_commits_exactly() {
        let sentence = "안녕하세요 StackBite 테스트입니다";
        let mut st = InputState::default();
        st.on_ime(&Ime::Enabled);
        type_text(&mut st, sentence);
        assert_eq!(st.composer.text, sentence);
        assert!(st.preedit().is_none() && st.pty.is_empty());
    }

    #[test]
    fn t03_composition_backspace_keeps_committed_text() {
        let mut st = InputState::default();
        type_text(&mut st, "가");
        for step in ["한", "하", "ㅎ"] {
            named(&mut st, NamedKey::Process); // the IME consumed the key (jamo or Backspace)
            st.on_ime(&pre(step));
            assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, step)));
            assert_eq!(
                st.composer.text, "가",
                "preedit never touches committed text"
            );
        }
        named(&mut st, NamedKey::Process);
        st.on_ime(&pre(""));
        assert!(st.preedit().is_none());
        assert_eq!(st.composer.text, "가");
        // With nothing composing, Backspace reaches the app and deletes the committed syllable.
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.composer.text, "");
    }

    #[test]
    fn t04_enter_policy() {
        let mut st = InputState::default();
        // Enter during composition: the IME commits the syllable once, then Enter is a newline.
        replay(&mut st, &[pre("한"), pre(""), commit("한")]);
        named(&mut st, NamedKey::Enter);
        assert_eq!(st.composer.text, "한\n");
        // Candidate-confirm Enter is consumed by the IME: commit only, no app command.
        replay(&mut st, &[pre("한"), pre("漢")]);
        named(&mut st, NamedKey::Process);
        replay(&mut st, &[pre(""), commit("漢")]);
        assert_eq!(st.composer.text, "한\n漢");
        assert!(st.sent.is_empty());
        // Ctrl/Cmd+Enter: mock send, exactly once.
        press(&mut st, Key::Named(NamedKey::Enter), None, true);
        assert_eq!(st.sent, ["한\n漢"]);
        assert_eq!(st.composer.text, "");
        // Terminal Enter is \r, with or without the command modifier.
        st.set_focus(ImeTarget::Terminal);
        replay(&mut st, &[pre("한"), pre(""), commit("한")]);
        named(&mut st, NamedKey::Enter);
        assert_eq!(st.pty, "한\r".as_bytes());
        assert_eq!(st.sent.len(), 1);
    }

    #[test]
    fn t05_focus_switch_while_composing_keeps_commit_on_the_original_target() {
        let mut st = InputState::default();
        type_text(&mut st, "abc");
        st.on_ime(&pre("한"));
        st.set_focus(ImeTarget::Terminal); // click on the mock terminal mid-composition
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "한")));
        replay(&mut st, &[pre(""), commit("한")]); // delayed commit
        assert_eq!(st.composer.text, "abc한");
        assert!(
            st.pty.is_empty(),
            "composer Korean must not leak into the terminal"
        );
        // The next composition belongs to the newly focused terminal.
        replay(&mut st, &[pre("글"), pre(""), commit("글")]);
        assert_eq!(st.pty, "글".as_bytes());
        assert_eq!(st.composer.text, "abc한");

        // Caret moved inside the composer mid-composition: commit at the original position,
        // caret stays where the user put it, and the next composition starts there.
        st.set_focus(ImeTarget::Composer);
        st.on_ime(&pre("중"));
        st.composer.place(1, false);
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 6..6, "중")));
        replay(&mut st, &[pre(""), commit("중"), pre("간")]);
        assert_eq!(st.composer.text, "abc한중");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..1, "간")));

        // A composition cancelled by the IME leaves no pin behind for an unrelated Commit
        // (emoji picker) after the user moved on.
        replay(
            &mut st,
            &[pre(""), Ime::Disabled, Ime::Enabled, pre("ㅎ"), pre("")],
        );
        st.set_focus(ImeTarget::Terminal);
        st.on_ime(&commit("😀"));
        assert_eq!(st.pty, "글😀".as_bytes());
        assert_eq!(st.composer.text, "abc한중");
    }

    #[test]
    fn t06_select_all_escape_copy_cut_while_composing() {
        let text = format!("한글 {FAMILY} e\u{301} text");
        let mut st = InputState::default();
        st.paste(&text);
        st.on_ime(&pre("한"));
        assert_eq!(ctrl(&mut st, "a"), Effect::Changed);
        assert_eq!(st.composer.selection(), 0..text.len());
        assert_eq!(ctrl(&mut st, "C"), Effect::Copy(text.clone()));
        named(&mut st, NamedKey::Escape);
        assert!(st.composer.selection().is_empty());
        assert_eq!(
            ctrl(&mut st, "c"),
            Effect::None,
            "nothing selected, clipboard untouched"
        );
        ctrl(&mut st, "a");
        assert_eq!(ctrl(&mut st, "x"), Effect::Cut(text.clone()));
        st.complete_cut();
        assert_eq!(st.composer.text, "");
        // The pinned range is gone with the cut text; the late commit still lands, no panic.
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 0..0, "한")));
        replay(&mut st, &[pre(""), commit("한")]);
        assert_eq!(st.composer.text, "한");
        assert_eq!(ctrl(&mut st, "v"), Effect::Paste);

        let mut st = terminal();
        st.on_ime(&pre("한"));
        assert_eq!(ctrl(&mut st, "c"), Effect::Changed);
        ctrl(&mut st, "a");
        named(&mut st, NamedKey::Escape);
        assert_eq!(st.pty, [0x03, 0x01, 0x1b]);
        assert_eq!(ctrl(&mut st, "v"), Effect::Paste);
    }

    #[test]
    fn t08_exact_winit_sequences() {
        // Preedit("한") -> Preedit("") -> Commit("한") -> Disabled: one commit, nothing left.
        let mut st = InputState::default();
        replay(
            &mut st,
            &[
                Ime::Enabled,
                pre("한"),
                pre(""),
                commit("한"),
                Ime::Disabled,
            ],
        );
        assert_eq!(st.composer.text, "한");
        assert!(st.preedit().is_none());

        // Commit -> Preedit continuous typing: the next syllable composes right after the commit.
        let mut st = InputState::default();
        replay(
            &mut st,
            &[
                pre("한"),
                pre(""),
                commit("한"),
                pre("ㄱ"),
                pre("그"),
                pre("글"),
            ],
        );
        assert_eq!(st.composer.text, "한");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "글")));
        replay(&mut st, &[pre(""), commit("글")]);
        assert_eq!(st.composer.text, "한글");

        // Preedit("한") -> Disabled: aborted, nothing is fabricated, nothing stays pinned.
        let mut st = terminal();
        replay(&mut st, &[pre("한"), Ime::Disabled]);
        assert!(st.preedit().is_none() && st.pty.is_empty() && st.composer.text.is_empty());
        st.set_focus(ImeTarget::Composer);
        st.on_ime(&commit("x"));
        assert_eq!(st.composer.text, "x");
        assert!(st.pty.is_empty());
    }

    #[test]
    fn the_preedit_keeps_the_caret_and_the_selection_its_ime_has_in_it() {
        let mut st = InputState::default();
        let pre = |text: &str, cursor| Ime::Preedit(text.into(), cursor);
        // The IME's caret is inside its text, not behind it.
        st.on_ime(&pre("a b", Some((1, 1))));
        assert_eq!(st.preedit_cursor(), Some((1, 1)));
        // One that shows no caret has none.
        st.on_ime(&pre("ab", None));
        assert_eq!((st.preedit().unwrap().2, st.preedit_cursor()), ("ab", None));
        // A selection is kept; whatever is out of the text, inside a character or the wrong
        // way round is brought on the boundaries of the text, in order.
        st.on_ime(&pre("한글", Some((3, 6))));
        assert_eq!(st.preedit_cursor(), Some((3, 6)));
        st.on_ime(&pre("한글", Some((4, 99))));
        assert_eq!(st.preedit_cursor(), Some((3, 6)));
        st.on_ime(&pre("한글", Some((6, 2))));
        assert_eq!(st.preedit_cursor(), Some((0, 6)));
        // Nothing composed, nothing to have a caret in.
        st.on_ime(&pre("", None));
        assert_eq!(st.preedit_cursor(), None);
        st.on_ime(&pre("한", Some((3, 3))));
        st.on_window_blur();
        assert_eq!(st.preedit_cursor(), None);
    }

    #[test]
    fn t10_terminal_gets_zero_preedit_bytes_and_one_commit() {
        let mut st = terminal();
        for step in ["ㅎ", "하", "한"] {
            named(&mut st, NamedKey::Process);
            st.on_ime(&pre(step));
            assert_eq!(st.preedit(), Some((ImeTarget::Terminal, 0..0, step)));
            assert!(st.pty.is_empty(), "preedit must send 0 bytes to the PTY");
        }
        replay(&mut st, &[pre(""), commit("한")]);
        assert_eq!(st.pty, [0xed, 0x95, 0x9c]);
        named(&mut st, NamedKey::Enter);
        assert_eq!(st.pty, [0xed, 0x95, 0x9c, b'\r']);
        type_text(&mut st, "ls 한글");
        assert_eq!(st.pty, "한\rls 한글".as_bytes());
        assert!(st.composer.text.is_empty());
    }

    #[test]
    fn t11_window_focus_out_in_leaves_no_residue_and_no_duplicate() {
        // The OS finishes the composition on focus-out: exactly one commit.
        let mut st = InputState::default();
        st.on_ime(&pre("한"));
        st.on_window_blur();
        assert!(st.preedit().is_none());
        replay(
            &mut st,
            &[pre(""), commit("한"), Ime::Disabled, Ime::Enabled],
        );
        assert_eq!(st.composer.text, "한");
        // Back in focus, the first syllable composes immediately.
        st.on_ime(&pre("글"));
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "글")));

        // The OS drops the composition on focus-out: no commit is made up.
        let mut st = InputState::default();
        st.on_ime(&pre("한"));
        st.on_window_blur();
        replay(&mut st, &[Ime::Disabled, Ime::Enabled]);
        assert!(st.preedit().is_none() && st.composer.text.is_empty());
        type_text(&mut st, "한");
        assert_eq!(st.composer.text, "한");
    }

    #[test]
    fn t12_10kb_paste_copy_round_trip() {
        let line = format!("안녕하세요 StackBite 테스트입니다 {FAMILY}🇰🇷 e\u{301}\n\t들여쓰기\n");
        let fixture = line.repeat(10 * 1024 / line.len() + 1);
        assert!(fixture.len() >= 10 * 1024);
        let mut st = InputState::default();
        st.paste(&fixture);
        assert_eq!(st.composer.text, fixture);
        ctrl(&mut st, "a");
        assert_eq!(ctrl(&mut st, "c"), Effect::Copy(fixture.clone()));
        // Normalization rule: CRLF and lone CR are pasted as LF; copy returns LF.
        st.paste(&fixture.replace('\n', "\r\n"));
        assert_eq!(st.composer.text, fixture);
        ctrl(&mut st, "a");
        st.paste("a\rb\r\nc");
        assert_eq!(st.composer.text, "a\nb\nc");
        // The same paste into the terminal is one byte stream with \r per line.
        let mut st = terminal();
        st.paste("한\r\n글\n");
        assert_eq!(st.pty, "한\r글\r".as_bytes());
    }

    #[test]
    fn zwj_emoji_and_combining_marks_delete_and_step_as_one_grapheme() {
        let mut st = InputState::default();
        let text = format!("가{FAMILY}e\u{301}🇰🇷🇯🇵각");
        st.paste(&text);
        let mut expected: Vec<&str> = text.graphemes(true).collect();
        assert_eq!(expected.len(), 6);
        named(&mut st, NamedKey::ArrowLeft);
        named(&mut st, NamedKey::ArrowLeft);
        assert_eq!(st.composer.cursor, text.len() - "🇯🇵각".len());
        named(&mut st, NamedKey::ArrowRight);
        named(&mut st, NamedKey::ArrowRight);
        while expected.pop().is_some() {
            named(&mut st, NamedKey::Backspace);
            assert_eq!(st.composer.text, expected.concat());
        }
        named(&mut st, NamedKey::Backspace); // empty: nothing to delete, no panic
        assert_eq!(st.composer.text, "");
        // A hit-test offset inside a code point is snapped, never sliced.
        st.paste("한글");
        st.composer.place(4, false);
        assert_eq!(st.composer.cursor, 3);
        st.composer.place(99, true);
        assert_eq!(st.composer.selection(), 3..6);
    }

    #[test]
    fn b01_blurred_composition_keeps_its_late_commit_but_not_new_input() {
        // Blur Composer -> click Terminal -> late Preedit("") + Commit: still the composer's.
        let mut st = InputState::default();
        st.on_ime(&pre("한"));
        st.on_window_blur();
        assert!(st.preedit().is_none());
        st.set_focus(ImeTarget::Terminal);
        named(&mut st, NamedKey::Process);
        replay(&mut st, &[pre(""), commit("한")]);
        assert_eq!(st.composer.text, "한");
        assert!(
            st.pty.is_empty(),
            "the late commit must not leak into the terminal"
        );
        // That commit released the pin: the next composition belongs to the terminal.
        replay(&mut st, &[pre("글"), pre(""), commit("글")]);
        assert_eq!(st.pty, "글".as_bytes());
        assert_eq!(st.composer.text, "한");

        // Same for a bare late Commit.
        let mut st = InputState::default();
        st.on_ime(&pre("한"));
        st.on_window_blur();
        st.set_focus(ImeTarget::Terminal);
        st.on_ime(&commit("한"));
        assert_eq!(st.composer.text, "한");
        assert!(st.pty.is_empty());

        // Blur Composer -> click Terminal -> a NEW composition: it is the terminal's, with or
        // without Ime::Enabled in between, and nothing of it reaches the composer.
        for enabled in [false, true] {
            let mut st = InputState::default();
            st.on_ime(&pre("한"));
            st.on_window_blur();
            st.set_focus(ImeTarget::Terminal);
            if enabled {
                st.on_ime(&Ime::Enabled);
            }
            st.on_ime(&pre("ㄱ"));
            assert_eq!(st.preedit(), Some((ImeTarget::Terminal, 0..0, "ㄱ")));
            replay(&mut st, &[pre("가"), pre(""), commit("가")]);
            assert_eq!(st.pty, "가".as_bytes());
            assert!(st.composer.text.is_empty(), "enabled={enabled}");
        }

        // Reverse: blur Terminal -> click Composer -> the new composition is the composer's,
        // pinned to its current caret, with 0 bytes to the terminal.
        for enabled in [false, true] {
            let mut st = terminal();
            st.composer.text = "abc".into();
            st.on_ime(&pre("한"));
            st.on_window_blur();
            st.set_focus(ImeTarget::Composer);
            st.composer.place(2, false);
            if enabled {
                st.on_ime(&Ime::Enabled);
            }
            st.on_ime(&pre("가"));
            assert_eq!(st.preedit(), Some((ImeTarget::Composer, 2..2, "가")));
            st.on_ime(&commit("가"));
            assert_eq!(st.composer.text, "ab가c");
            assert!(st.pty.is_empty(), "enabled={enabled}");
        }

        // Focus still on the blurred target: the hidden composition resumes where it started,
        // with or without Ime::Enabled, even if the caret was moved meanwhile.
        for enabled in [false, true] {
            let mut st = InputState::default();
            type_text(&mut st, "abc");
            st.on_ime(&pre("한"));
            st.on_window_blur();
            st.set_focus(ImeTarget::Composer);
            st.composer.place(0, false);
            if enabled {
                st.on_ime(&Ime::Enabled);
            }
            st.on_ime(&pre("항"));
            assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "항")));
            replay(&mut st, &[pre(""), commit("항")]);
            assert_eq!(st.composer.text, "abc항");
        }

        // Disabled ends a blurred composition too: afterwards a Commit follows the focus.
        let mut st = InputState::default();
        st.on_ime(&pre("한"));
        st.on_window_blur();
        st.set_focus(ImeTarget::Terminal);
        replay(&mut st, &[Ime::Disabled, Ime::Enabled, commit("x")]);
        assert_eq!(st.pty, b"x");
        assert!(st.composer.text.is_empty());

        // An OS-sent empty preedit is not a blur: a click afterwards drops that pin.
        let mut st = InputState::default();
        replay(&mut st, &[pre("한"), pre("")]);
        st.set_focus(ImeTarget::Terminal);
        st.on_ime(&commit("😀"));
        assert_eq!(st.pty, "😀".as_bytes());
    }

    #[test]
    fn b02_commit_replaces_the_range_pinned_at_composition_start() {
        // Select-all after the composition started must not be replaced by the commit.
        let mut st = InputState::default();
        type_text(&mut st, "abc");
        st.on_ime(&pre("한"));
        ctrl(&mut st, "a");
        replay(&mut st, &[pre(""), commit("한")]);
        assert_eq!(st.composer.text, "abc한");
        assert_eq!(st.composer.selection(), 0.."abc한".len());

        // A selection that existed when the composition started is what the commit replaces,
        // also when the caret is moved away meanwhile.
        for moved in [false, true] {
            let mut st = InputState::default();
            st.paste("abcdef");
            st.composer.place(1, false);
            st.composer.place(4, true);
            st.on_ime(&pre("한"));
            assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..4, "한")));
            assert_eq!(st.composer.text, "abcdef");
            if moved {
                st.composer.place(6, false);
            }
            replay(&mut st, &[pre(""), commit("한")]);
            assert_eq!(st.composer.text, "a한ef");
            let caret = if moved { "a한ef".len() } else { "a한".len() };
            assert_eq!((st.composer.anchor, st.composer.cursor), (caret, caret));
        }

        // Text edited under the composition: the pinned range is clamped to what is left.
        let mut st = InputState::default();
        st.paste("가나다");
        st.on_ime(&pre("한"));
        st.composer.place(3, false);
        st.composer.place(9, true);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "한")));
        replay(&mut st, &[pre(""), commit("한")]);
        assert_eq!(st.composer.text, "가한");
    }

    /// "abcdef" with `selected` selected when the composition "한" starts on it.
    fn composing_over(selected: Range<usize>) -> InputState {
        let mut st = InputState::default();
        st.paste("abcdef");
        st.composer.place(selected.start, false);
        st.composer.place(selected.end, true);
        st.on_ime(&pre("한"));
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, selected, "한")));
        st
    }
    fn finish(mut st: InputState) -> String {
        replay(&mut st, &[pre(""), commit("한")]);
        st.composer.text
    }

    #[test]
    fn b02_cut_during_composition_shrinks_the_pinned_range() {
        // Cutting the very selection the composition would replace: the pin collapses, and the
        // commit must not eat the text that slid into its place.
        let mut st = composing_over(1..3);
        assert_eq!(ctrl(&mut st, "x"), Effect::Cut("bc".into()));
        st.complete_cut();
        assert_eq!(st.composer.text, "adef");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..1, "한")));
        assert_eq!(finish(st), "a한def");

        // A cut that failed changes nothing: the commit still replaces "bc".
        let mut st = composing_over(1..3);
        assert_eq!(ctrl(&mut st, "x"), Effect::Cut("bc".into()));
        assert_eq!(finish(st), "a한def");

        // Cutting text before, behind and across the pinned range.
        let mut st = composing_over(3..5);
        st.composer.place(0, false);
        st.composer.place(2, true);
        ctrl(&mut st, "x");
        st.complete_cut();
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..3, "한")));
        assert_eq!(finish(st), "c한f");

        let mut st = composing_over(1..3);
        st.composer.place(4, false);
        st.composer.place(6, true);
        ctrl(&mut st, "x");
        st.complete_cut();
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..3, "한")));
        assert_eq!(finish(st), "a한d");

        let mut st = composing_over(1..4);
        st.composer.place(2, false);
        st.composer.place(5, true);
        ctrl(&mut st, "x");
        st.complete_cut();
        assert_eq!(st.composer.text, "abf");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..2, "한")));
        assert_eq!(finish(st), "a한f");

        // Mock send empties the composer under the composition.
        let mut st = composing_over(1..3);
        press(&mut st, Key::Named(NamedKey::Enter), None, true);
        assert_eq!(st.sent, ["abcdef"]);
        assert_eq!(finish(st), "한");
    }

    #[test]
    fn b02_backspace_during_composition_keeps_the_pinned_range_on_its_text() {
        // Before the pinned range: it shifts left with its text ("de").
        let mut st = composing_over(3..5);
        st.composer.place(2, false);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.composer.text, "acdef");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 2..4, "한")));
        assert_eq!(finish(st), "ac한f");

        // Behind it: untouched.
        let mut st = composing_over(1..3);
        st.composer.place(6, false);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(finish(st), "a한de");

        // Inside it: one pinned byte less, nothing else is lost.
        let mut st = composing_over(1..4);
        st.composer.place(3, false);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.composer.text, "abdef");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..3, "한")));
        assert_eq!(finish(st), "a한ef");

        // A caret-only composition after a multi-byte grapheme that gets deleted.
        let mut st = InputState::default();
        st.paste(&format!("가{FAMILY}나"));
        st.composer.place("가".len() + FAMILY.len(), false);
        st.on_ime(&pre("한"));
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "한")));
        assert_eq!(finish(st), "가한나");
    }

    #[test]
    fn b02_paste_and_typing_during_composition_never_join_the_pinned_range() {
        // Before the pinned range: it shifts right with its text.
        let mut st = composing_over(3..5);
        st.composer.place(0, false);
        st.paste("XY\r\n");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 6..8, "한")));
        assert_eq!(finish(st), "XY\nabc한f");

        // Directly at its edges: the pasted text stays outside.
        let mut st = composing_over(3..5);
        st.composer.place(3, false);
        st.paste("XY");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 5..7, "한")));
        assert_eq!(finish(st), "abcXY한f");

        let mut st = composing_over(3..5);
        st.composer.place(5, false);
        st.paste("XY");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..5, "한")));
        assert_eq!(finish(st), "abc한XYf");

        // Over the pinned selection itself: the pasted text replaces it and is not deleted.
        let mut st = composing_over(3..5);
        st.paste("XY");
        assert_eq!(st.composer.text, "abcXYf");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "한")));
        assert_eq!(finish(st), "abc한XYf");

        // Typed text and Enter at a caret-only composition stay behind the syllable.
        let mut st = InputState::default();
        type_text(&mut st, "abc");
        st.on_ime(&pre("한"));
        type_text(&mut st, "x");
        named(&mut st, NamedKey::Enter);
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 3..3, "한")));
        assert_eq!(finish(st), "abc한x\n");
    }

    #[test]
    fn b02_insertion_inside_the_pinned_selection_survives_the_commit() {
        // "abcdef", "bc" selected, Preedit("한"), caret to 2, insert X -> "abXcdef".
        // The commit removes what is left of "bc" and nothing else.
        let typed = |st: &mut InputState| type_text(st, "X");
        let pasted = |st: &mut InputState| st.paste("X");
        for insert in [&typed as &dyn Fn(&mut InputState), &pasted] {
            let mut st = composing_over(1..3);
            st.composer.place(2, false);
            insert(&mut st);
            assert_eq!(st.composer.text, "abXcdef");
            // Drawn in place of the first span that is left ("b").
            assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..2, "한")));
            replay(&mut st, &[pre(""), commit("한")]);
            assert_eq!(st.composer.text, "a한Xdef");
            // The caret is still right behind the X.
            let caret = "a한X".len();
            assert_eq!((st.composer.anchor, st.composer.cursor), (caret, caret));
        }

        // Enter inside the pinned selection.
        let mut st = composing_over(1..3);
        st.composer.place(2, false);
        named(&mut st, NamedKey::Enter);
        assert_eq!(finish(st), "a한\ndef");

        // Two insertions, then deleting one of them again: the spans around it rejoin.
        let mut st = composing_over(1..5);
        st.composer.place(2, false);
        st.paste("X");
        st.composer.place(4, false);
        st.paste("YZ");
        assert_eq!(st.composer.text, "abXcYZdef");
        st.composer.place(3, false);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.composer.text, "abcYZdef");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 1..3, "한")));
        assert_eq!(finish(st), "a한YZf");

        // Everything pinned gets deleted around an insertion: nothing is left to remove and
        // the commit lands where the last pinned byte ("c") was.
        let mut st = composing_over(1..3);
        st.composer.place(2, false);
        st.paste("X");
        st.composer.place(1, false);
        st.composer.place(2, true);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 2..3, "한")));
        st.composer.place(2, false);
        st.composer.place(3, true);
        named(&mut st, NamedKey::Backspace);
        assert_eq!(st.composer.text, "aXdef");
        assert_eq!(st.preedit(), Some((ImeTarget::Composer, 2..2, "한")));
        assert_eq!(finish(st), "aX한def");
    }

    /// Matrix over every pinned selection of "abcdef" (carets included), followed by every
    /// possible first edit (delete, cut, type, paste over every range) and every possible
    /// second edit: the commit removes exactly the bytes of the pinned selection that are
    /// still there. No byte inserted after the composition started and no byte that was not
    /// selected is ever deleted, and the committed text lands exactly once.
    #[test]
    fn b02_commit_never_deletes_inserted_or_unselected_bytes() {
        const BASE: &str = "abcdef";
        fn ranges(len: usize) -> impl Iterator<Item = Range<usize>> {
            (0..=len).flat_map(move |start| (start..=len).map(move |end| start..end))
        }
        /// Applies one edit to the state and to the oracle (byte, still owed to the commit).
        fn edit(st: &mut InputState, oracle: &mut Vec<(u8, bool)>, at: Range<usize>, text: &str) {
            st.composer.place(at.start, false);
            st.composer.place(at.end, true);
            let mut replaced = at.clone();
            match text.len() {
                // Backspace: the selection, or the byte in front of a caret.
                0 if at.is_empty() || at.start % 2 == 1 => {
                    replaced.start -= usize::from(at.is_empty() && at.start > 0);
                    named(st, NamedKey::Backspace);
                }
                0 => {
                    assert!(matches!(ctrl(st, "x"), Effect::Cut(_)));
                    st.complete_cut();
                }
                1 => type_text(st, text),
                _ => st.paste(text),
            }
            drop(oracle.splice(replaced, text.bytes().map(|byte| (byte, false))));
        }
        let text_of = |oracle: &[(u8, bool)], kept_only: bool| -> String {
            let kept = oracle.iter().filter(|(_, pinned)| !(kept_only && *pinned));
            kept.map(|&(byte, _)| byte as char).collect()
        };

        let mut cases = 0;
        for pinned in ranges(BASE.len()) {
            for first in ranges(BASE.len()) {
                for first_text in ["", "X", "XY"] {
                    let start = || {
                        let mut st = composing_over(pinned.clone());
                        let mut oracle: Vec<(u8, bool)> = BASE
                            .bytes()
                            .enumerate()
                            .map(|(i, byte)| (byte, pinned.contains(&i)))
                            .collect();
                        edit(&mut st, &mut oracle, first.clone(), first_text);
                        (st, oracle)
                    };
                    let len = start().1.len();
                    for second in ranges(len) {
                        for second_text in ["", "Z", "ZW"] {
                            let (mut st, mut oracle) = start();
                            edit(&mut st, &mut oracle, second.clone(), second_text);
                            let case = format!(
                                "pinned {pinned:?}, {first:?} -> {first_text:?}, {second:?} -> {second_text:?}"
                            );
                            assert_eq!(st.composer.text, text_of(&oracle, false), "{case}");
                            let (_, shown, _) = st.preedit().expect("still composing");
                            assert!(shown.end <= st.composer.text.len(), "{case}");

                            replay(&mut st, &[pre(""), commit("한")]);
                            let composer = &st.composer;
                            assert_eq!(composer.text.matches('한').count(), 1, "{case}");
                            assert_eq!(
                                composer.text.replace('한', ""),
                                text_of(&oracle, true),
                                "{case}"
                            );
                            for offset in [composer.cursor, composer.anchor] {
                                assert!(composer.text.is_char_boundary(offset), "{case}");
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert!(cases > 100_000, "{cases} cases");
    }

    #[test]
    fn b04_cut_removes_the_selection_only_after_the_clipboard_took_it() {
        let mut st = InputState::default();
        st.paste("한글 text");
        st.composer.place(0, false);
        st.composer.place(6, true);
        // The clipboard write failed: complete_cut is never called and nothing is lost.
        assert_eq!(ctrl(&mut st, "x"), Effect::Cut("한글".into()));
        assert_eq!(st.composer.text, "한글 text");
        assert_eq!(st.composer.selection(), 0..6);
        // The clipboard write succeeded.
        assert_eq!(ctrl(&mut st, "x"), Effect::Cut("한글".into()));
        st.complete_cut();
        assert_eq!(st.composer.text, " text");
        assert_eq!((st.composer.anchor, st.composer.cursor), (0, 0));
        assert_eq!(
            ctrl(&mut st, "x"),
            Effect::None,
            "nothing selected, nothing to cut"
        );
    }

    #[test]
    fn s03_only_events_that_change_something_report_a_change() {
        let mut st = InputState::default();
        let a = Key::Character("a".into());
        let key = |pressed, synthetic| KeyInput {
            key: &a,
            text: Some("a"),
            pressed,
            synthetic,
            command: false,
        };
        assert_eq!(st.on_key(key(false, false)), Effect::None);
        assert_eq!(st.on_key(key(true, true)), Effect::None);
        for key in [NamedKey::Process, NamedKey::HangulMode, NamedKey::HanjaMode] {
            assert_eq!(
                press(&mut st, Key::Named(key), Some("x"), false),
                Effect::None
            );
            assert_eq!(
                press(&mut st, Key::Named(key), Some("x"), true),
                Effect::None
            );
        }
        assert_eq!(
            press(&mut st, Key::Named(NamedKey::Tab), Some("\t"), false),
            Effect::None
        );
        assert_eq!(named(&mut st, NamedKey::Shift), Effect::None);
        assert_eq!(ctrl(&mut st, "c"), Effect::None);
        assert!(st.composer.text.is_empty() && st.pty.is_empty() && st.sent.is_empty());
        assert_eq!(st.on_key(key(true, false)), Effect::Changed);
        assert_eq!(named(&mut st, NamedKey::ArrowLeft), Effect::Changed);

        // IME events: only a visible preedit change or committed text is a change.
        assert!(!st.on_ime(&Ime::Enabled));
        assert!(!st.on_ime(&pre("")));
        assert!(!st.on_ime(&Ime::Disabled));
        assert!(!st.on_ime(&commit("")));
        assert!(st.on_ime(&pre("한")));
        assert!(st.on_ime(&pre("")));
        assert!(st.on_ime(&commit("한")));
        assert!(st.on_ime(&pre("글")));
        assert!(st.on_ime(&Ime::Disabled));
    }

    #[test]
    fn home_end_shift_arrows_and_delete_move_by_lines_and_whole_clusters() {
        let text = format!("한글\nab{FAMILY}\n");
        let line_end = text.len() - 1;
        let mut area = TextArea {
            text,
            cursor: 8,
            anchor: 8,
        };
        // Home and End stay on the caret's line; with Shift the anchor stays where it was.
        area.home(false);
        assert_eq!((area.cursor, area.anchor), (7, 7));
        area.end(true);
        assert_eq!(area.selection(), 7..line_end);
        // Shift+Left gives the whole family back at once, and Shift+Right takes it again.
        area.step_extend(false);
        assert_eq!(area.selection(), 7..9);
        area.step_extend(true);
        assert_eq!((area.anchor, area.cursor), (7, line_end));
        // Delete removes the selection, and with a caret the whole cluster after it.
        assert_eq!(area.delete_forward(), 7..line_end);
        assert_eq!((area.text.as_str(), area.cursor), ("한글\n\n", 7));
        area.place(0, false);
        assert_eq!(area.delete_forward(), 0..3);
        assert_eq!(area.text, "글\n\n");
        // At the end of the text there is nothing to delete or to extend over.
        area.place(5, false);
        assert_eq!(area.delete_forward(), 5..5);
        area.step_extend(true);
        area.home(false);
        area.end(false);
        assert_eq!((area.text.as_str(), area.selection()), ("글\n\n", 5..5));
        area.place(3, false);
        area.home(true);
        assert_eq!((area.anchor, area.cursor), (3, 0));
    }

    #[test]
    fn tracked_spans_stay_on_their_bytes_through_edits_at_home_in_the_middle_and_at_the_end() {
        // "hello" is followed (a draft as it was sent) while its text is edited around it.
        let mut area = TextArea::default();
        area.insert("hello");
        let (mut spans, mut anchor) = (Vec::from_iter(Some(0..5)), 0);
        let mut edit = |area: &mut TextArea, at: Range<usize>, text: &str| {
            (area.anchor, area.cursor) = (at.start, at.end);
            let replaced = area.insert(text);
            track_edit(&mut spans, &mut anchor, replaced, text.len());
            let followed: Vec<&str> = spans.iter().map(|span| &area.text[span.clone()]).collect();
            (area.text.clone(), followed.concat(), spans.clone())
        };
        let typed = |text: &str, followed: &str, spans: &[(usize, usize)]| {
            let spans: Vec<Range<usize>> = spans.iter().map(|&(from, to)| from..to).collect();
            (text.to_owned(), followed.to_owned(), spans)
        };
        assert_eq!(
            edit(&mut area, 0..0, "X"),
            typed("Xhello", "hello", &[(1, 6)])
        );
        assert_eq!(
            edit(&mut area, 6..6, "YZ"),
            typed("XhelloYZ", "hello", &[(1, 6)])
        );
        // Typed inside: the span splits around what was typed there.
        assert_eq!(
            edit(&mut area, 3..3, "-"),
            typed("Xhe-lloYZ", "hello", &[(1, 3), (4, 7)])
        );
        // A deletion across the split takes its bytes out of both parts, which join again.
        assert_eq!(edit(&mut area, 2..5, ""), typed("XhloYZ", "hlo", &[(1, 4)]));
        // Only what is left of the followed bytes is removed; the caret stays behind `Z`.
        area.place(6, false);
        area.replace_spans(&spans, anchor, "");
        assert_eq!(
            (area.text.as_str(), area.cursor, area.anchor),
            ("XYZ", 3, 3)
        );
    }
}
