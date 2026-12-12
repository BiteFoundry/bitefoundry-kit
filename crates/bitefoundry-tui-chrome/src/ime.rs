//! Korean 2-beolsik IME shortcut normalizer and cross-platform key-event classification.
//!
//! Maps physical Hangul jamo emitted when the user's OS IME is left in Korean mode back
//! to their QWERTY ASCII keycaps so command-mode navigation and toggles (`q`, `c`, `j`,
//! `k`, `Ctrl+t`, `Alt+m`, etc.) work seamlessly without switching input sources.
//! Also filters Windows `KeyEventKind::Release` duplicate events and preserves Windows
//! European AltGr (`CONTROL | ALT`) printable symbols.
//!
//! [`HangulComposer`] goes the other way for text input: it composes QWERTY keys into Hangul
//! syllables in-app, and [`edit_line`] applies it to a single-line input buffer.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// Maps a Korean 2-beolsik Hangul jamo character to its physical QWERTY ASCII equivalent.
///
/// Non-jamo characters (ASCII, composed syllables, punctuation, etc.) are returned unchanged.
#[must_use]
pub const fn normalize_ime_char(ch: char) -> char {
    match ch {
        // Top row (qwertyuiop / QWERT O P)
        'ㅂ' => 'q',
        'ㅃ' => 'Q',
        'ㅈ' => 'w',
        'ㅉ' => 'W',
        'ㄷ' => 'e',
        'ㄸ' => 'E',
        'ㄱ' => 'r',
        'ㄲ' => 'R',
        'ㅅ' => 't',
        'ㅆ' => 'T',
        'ㅛ' => 'y',
        'ㅕ' => 'u',
        'ㅑ' => 'i',
        'ㅐ' => 'o',
        'ㅒ' => 'O',
        'ㅔ' => 'p',
        'ㅖ' => 'P',
        // Home row (asdfghjkl)
        'ㅁ' => 'a',
        'ㄴ' => 's',
        'ㅇ' => 'd',
        'ㄹ' => 'f',
        'ㅎ' => 'g',
        'ㅗ' => 'h',
        'ㅓ' => 'j',
        'ㅏ' => 'k',
        'ㅣ' => 'l',
        // Bottom row (zxcvbnm)
        'ㅋ' => 'z',
        'ㅌ' => 'x',
        'ㅊ' => 'c',
        'ㅍ' => 'v',
        'ㅠ' => 'b',
        'ㅜ' => 'n',
        'ㅡ' => 'm',
        other => other,
    }
}

/// Normalizes a [`KeyEvent`] for command/navigation mode by translating 2-beolsik Hangul
/// jamo `KeyCode::Char` values to their physical ASCII equivalents while preserving
/// modifiers, event kind, and state.
///
/// When `KeyModifiers::SHIFT` is held on a Hangul jamo that maps to a lowercase ASCII
/// letter (for example `Shift+ㅛ` -> `'Y'`, `Shift+ㅓ` -> `'J'`, `Shift+ㅏ` -> `'K'`,
/// `Shift+ㅎ` -> `'G'`, `Shift+ㅋ` -> `'Z'`), the mapped character is promoted to ASCII
/// uppercase so shifted shortcuts behave identically to English QWERTY.
#[must_use]
pub fn normalize_ime_key(mut key: KeyEvent) -> KeyEvent {
    if let KeyCode::Char(c) = key.code {
        let mapped = normalize_ime_char(c);
        let resolved = if mapped != c
            && key.modifiers.contains(KeyModifiers::SHIFT)
            && mapped.is_ascii_lowercase()
        {
            mapped.to_ascii_uppercase()
        } else {
            mapped
        };
        key.code = KeyCode::Char(resolved);
    }
    key
}

/// Returns `true` when `key` represents a press or key-repeat event (`key.kind != KeyEventKind::Release`).
///
/// On Windows, `crossterm` emits both `Press` and `Release` for every physical keystroke;
/// ignoring `Release` prevents double-firing navigation, toggles, and text input.
#[must_use]
pub const fn is_actionable_key(key: KeyEvent) -> bool {
    !matches!(key.kind, KeyEventKind::Release)
}

/// Extracts a printable character from `key` for text-input contexts.
///
/// Returns `Some(ch)` for:
/// - Normal typing (`NONE` or `SHIFT` modifiers, non-control `KeyCode::Char(ch)`).
/// - Windows European AltGr compositions, which arrive with `CONTROL | ALT` modifiers and
///   a non-alphanumeric, non-whitespace symbol (such as `@`, `€`, `{`, `}`, `[`, `]`, `\`).
///
/// Returns `None` for `KeyEventKind::Release`, control characters, non-`Char` keys,
/// `SUPER`/`HYPER`/`META` combinations, single-modifier `CONTROL` or `ALT` shortcuts, and
/// `CONTROL | ALT` alphanumeric shortcuts (e.g. `Ctrl+Alt+A`).
#[must_use]
pub fn printable_text_char(key: KeyEvent) -> Option<char> {
    if !is_actionable_key(key) {
        return None;
    }
    let KeyCode::Char(ch) = key.code else {
        return None;
    };
    if ch.is_control() {
        return None;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META)
    {
        return None;
    }

    let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let has_alt = key.modifiers.contains(KeyModifiers::ALT);
    match (has_ctrl, has_alt) {
        (false, false) => Some(ch),
        (true, true) if !ch.is_alphanumeric() && !ch.is_whitespace() => Some(ch),
        _ => None,
    }
}

const CHOSEONG: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ',
    'ㅌ', 'ㅍ', 'ㅎ',
];
const JUNGSEONG: [char; 21] = [
    'ㅏ', 'ㅐ', 'ㅑ', 'ㅒ', 'ㅓ', 'ㅔ', 'ㅕ', 'ㅖ', 'ㅗ', 'ㅘ', 'ㅙ', 'ㅚ', 'ㅛ', 'ㅜ', 'ㅝ', 'ㅞ',
    'ㅟ', 'ㅠ', 'ㅡ', 'ㅢ', 'ㅣ',
];
const JONGSEONG: [char; 28] = [
    '\0', 'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ',
    'ㅁ', 'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];

/// In-app Korean 2-beolsik composer: turns QWERTY ASCII keys into Hangul syllables for
/// terminals and prompts where the OS IME cannot show a preedit.
///
/// Holds the one syllable being composed (initial, medial, final). Feed keys with
/// [`HangulComposer::push_ascii`], or let [`edit_line`] drive it against a text buffer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HangulComposer {
    l: Option<usize>,
    v: Option<usize>,
    t: Option<usize>,
}

/// What one key did to a [`HangulComposer`]: the text it finished, and the syllable still
/// being composed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ComposeResult {
    /// Finished text to append before the preedit; empty while the syllable is still growing.
    pub committed: String,
    /// The syllable (or lone jamo) still being composed.
    pub preedit: Option<char>,
}

impl HangulComposer {
    /// Returns `true` while a syllable is being composed.
    #[must_use]
    pub const fn is_composing(&self) -> bool {
        self.l.is_some() || self.v.is_some()
    }

    /// The syllable (or lone jamo) being composed, if any.
    #[must_use]
    pub fn current_char(&self) -> Option<char> {
        match (self.l, self.v, self.t) {
            (Some(l), Some(v), t) => {
                let code = 0xAC00 + (l * 21 + v) * 28 + t.unwrap_or(0);
                u32::try_from(code).ok().and_then(char::from_u32)
            }
            (Some(l), None, _) => Some(CHOSEONG[l]),
            (None, Some(v), _) => Some(JUNGSEONG[v]),
            _ => None,
        }
    }

    /// Ends the composition and returns the syllable that was being composed.
    pub fn flush(&mut self) -> Option<char> {
        let ch = self.current_char();
        *self = Self::default();
        ch
    }

    /// Removes one jamo from the syllable being composed. Returns `false` when nothing was
    /// being composed.
    pub fn backspace(&mut self) -> bool {
        if !self.is_composing() {
            return false;
        }
        if let Some(t) = self.t {
            self.t = split_jong(t).map(|(a, _)| a);
        } else if let Some(v) = self.v {
            self.v = split_jung(v).map(|(a, _)| a);
        } else {
            self.l = None;
        }
        true
    }

    /// Feeds one QWERTY ASCII key into the 2-beolsik automaton. Returns `None`, leaving the
    /// composition untouched, when `ch` is not a Hangul key.
    pub fn push_ascii(&mut self, ch: char) -> Option<ComposeResult> {
        let jamo = ascii_to_jamo(ch)?;
        let mut committed = String::new();
        if let Some(v_idx) = JUNGSEONG.iter().position(|&c| c == jamo) {
            match (self.l, self.v, self.t) {
                (_, None, _) => self.v = Some(v_idx),
                (_, Some(prev_v), None) | (None, Some(prev_v), _) => {
                    if let Some(comb) = combine_jung(prev_v, v_idx) {
                        self.v = Some(comb);
                    } else {
                        committed.extend(self.flush());
                        self.v = Some(v_idx);
                    }
                }
                (Some(_), Some(_), Some(t_idx)) => {
                    // The final consonant (or the second half of a compound one) moves on to
                    // start the next syllable.
                    let (stay_t, moved) = match split_jong(t_idx) {
                        Some((stay, moved)) => (Some(stay), JONGSEONG[moved]),
                        None => (None, JONGSEONG[t_idx]),
                    };
                    self.t = stay_t;
                    committed.extend(self.flush());
                    self.l = CHOSEONG.iter().position(|&c| c == moved);
                    self.v = Some(v_idx);
                }
            }
        } else if let Some(l_idx) = CHOSEONG.iter().position(|&c| c == jamo) {
            let final_idx = match (self.l, self.v, self.t) {
                (Some(_), Some(_), None) => JONGSEONG.iter().position(|&c| c == jamo),
                (Some(_), Some(_), Some(prev_t)) => combine_jong(prev_t, jamo),
                _ => None,
            };
            if final_idx.is_some() {
                self.t = final_idx;
            } else {
                committed.extend(self.flush());
                self.l = Some(l_idx);
            }
        }
        Some(ComposeResult {
            committed,
            preedit: self.current_char(),
        })
    }
}

const fn ascii_to_jamo(ch: char) -> Option<char> {
    Some(match ch {
        'q' => 'ㅂ',
        'Q' => 'ㅃ',
        'w' => 'ㅈ',
        'W' => 'ㅉ',
        'e' => 'ㄷ',
        'E' => 'ㄸ',
        'r' => 'ㄱ',
        'R' => 'ㄲ',
        't' => 'ㅅ',
        'T' => 'ㅆ',
        'y' | 'Y' => 'ㅛ',
        'u' | 'U' => 'ㅕ',
        'i' | 'I' => 'ㅑ',
        'o' => 'ㅐ',
        'O' => 'ㅒ',
        'p' => 'ㅔ',
        'P' => 'ㅖ',
        'a' | 'A' => 'ㅁ',
        's' | 'S' => 'ㄴ',
        'd' | 'D' => 'ㅇ',
        'f' | 'F' => 'ㄹ',
        'g' | 'G' => 'ㅎ',
        'h' | 'H' => 'ㅗ',
        'j' | 'J' => 'ㅓ',
        'k' | 'K' => 'ㅏ',
        'l' | 'L' => 'ㅣ',
        'z' | 'Z' => 'ㅋ',
        'x' | 'X' => 'ㅌ',
        'c' | 'C' => 'ㅊ',
        'v' | 'V' => 'ㅍ',
        'b' | 'B' => 'ㅠ',
        'n' | 'N' => 'ㅜ',
        'm' | 'M' => 'ㅡ',
        _ => return None,
    })
}

fn combine_jung(a: usize, b: usize) -> Option<usize> {
    Some(match (JUNGSEONG[a], JUNGSEONG[b]) {
        ('ㅗ', 'ㅏ') => 9,  // ㅘ
        ('ㅗ', 'ㅐ') => 10, // ㅙ
        ('ㅗ', 'ㅣ') => 11, // ㅚ
        ('ㅜ', 'ㅓ') => 14, // ㅝ
        ('ㅜ', 'ㅔ') => 15, // ㅞ
        ('ㅜ', 'ㅣ') => 16, // ㅟ
        ('ㅡ', 'ㅣ') => 19, // ㅢ
        _ => return None,
    })
}

const fn split_jung(v: usize) -> Option<(usize, usize)> {
    Some(match v {
        9 => (8, 0),
        10 => (8, 1),
        11 => (8, 20),
        14 => (13, 4),
        15 => (13, 5),
        16 => (13, 20),
        19 => (18, 20),
        _ => return None,
    })
}

fn combine_jong(a: usize, b: char) -> Option<usize> {
    Some(match (JONGSEONG[a], b) {
        ('ㄱ', 'ㅅ') => 3,
        ('ㄴ', 'ㅈ') => 5,
        ('ㄴ', 'ㅎ') => 6,
        ('ㄹ', 'ㄱ') => 9,
        ('ㄹ', 'ㅁ') => 10,
        ('ㄹ', 'ㅂ') => 11,
        ('ㄹ', 'ㅅ') => 12,
        ('ㄹ', 'ㅌ') => 13,
        ('ㄹ', 'ㅍ') => 14,
        ('ㄹ', 'ㅎ') => 15,
        ('ㅂ', 'ㅅ') => 18,
        _ => return None,
    })
}

/// Splits a compound final into (the final that stays, the final that leaves).
const fn split_jong(t: usize) -> Option<(usize, usize)> {
    Some(match t {
        3 => (1, 19),
        5 => (4, 22),
        6 => (4, 27),
        9 => (8, 1),
        10 => (8, 16),
        11 => (8, 17),
        12 => (8, 19),
        13 => (8, 25),
        14 => (8, 26),
        15 => (8, 27),
        18 => (17, 19),
        _ => return None,
    })
}

/// Applies one key to a single-line text input and returns `true` when the key was an
/// editing key (a printable character or Backspace).
///
/// With a `composer`, ASCII letters compose 2-beolsik Hangul: the syllable being composed is
/// the last character of `buf`, and Backspace takes one jamo off it. Pass `None` for plain
/// input. Any other key (`Enter`, `Esc`, arrows, `Ctrl` shortcuts) returns `false` with
/// `buf` untouched and ends the composition, so the caller can act on it. Flush the composer
/// when replacing `buf` from outside.
pub fn edit_line(
    buf: &mut String,
    key: KeyEvent,
    mut composer: Option<&mut HangulComposer>,
) -> bool {
    if !is_actionable_key(key) {
        return false;
    }
    if key.code == KeyCode::Backspace {
        buf.pop();
        if let Some(composer) = composer {
            if composer.backspace() {
                buf.extend(composer.current_char());
            }
        }
        return true;
    }
    let Some(ch) = printable_text_char(key) else {
        if let Some(composer) = composer {
            composer.flush();
        }
        return false;
    };
    let composing = composer
        .as_deref()
        .is_some_and(HangulComposer::is_composing);
    let composed = composer
        .as_deref_mut()
        .filter(|_| ch.is_ascii_alphabetic())
        .and_then(|composer| composer.push_ascii(ch));
    if let Some(composed) = composed {
        if composing {
            buf.pop();
        }
        buf.push_str(&composed.committed);
        buf.extend(composed.preedit);
    } else {
        if let Some(composer) = composer {
            composer.flush();
        }
        buf.push(ch);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Types `keys` through [`edit_line`] with Hangul composition on.
    fn type_hangul(buf: &mut String, composer: &mut HangulComposer, keys: &str) {
        for ch in keys.chars() {
            assert!(edit_line(buf, key(KeyCode::Char(ch)), Some(composer)));
        }
    }

    fn composed(keys: &str) -> String {
        let mut buf = String::new();
        type_hangul(&mut buf, &mut HangulComposer::default(), keys);
        buf
    }

    #[test]
    fn hangul_table_round_trips_with_normalize_ime_char() {
        // Every jamo the command-key normalizer knows maps back from its keycap.
        let mut jamo_keys = 0;
        for jamo in 'ㄱ'..='ㅣ' {
            let ascii = normalize_ime_char(jamo);
            if ascii != jamo {
                jamo_keys += 1;
                assert_eq!(ascii_to_jamo(ascii), Some(jamo), "{jamo} <-> {ascii}");
            }
        }
        assert_eq!(jamo_keys, 33);

        // Every letter key composes, and normalizes back to the same keycap. Shift only
        // matters on the seven keys that have a tense consonant or a y-vowel.
        for ascii in ('a'..='z').chain('A'..='Z') {
            let jamo = ascii_to_jamo(ascii).expect("every letter is a 2-beolsik key");
            let back = normalize_ime_char(jamo);
            if "QWERTOP".contains(ascii) {
                assert_eq!(back, ascii);
            } else {
                assert_eq!(back, ascii.to_ascii_lowercase());
            }
        }
        assert_eq!(ascii_to_jamo('1'), None);
        assert_eq!(ascii_to_jamo('ㅂ'), None);
    }

    #[test]
    fn hangul_composer_builds_compound_vowels_and_finals() {
        for (keys, expected) in [
            ("dhk", "와"),
            ("dho", "왜"),
            ("dhl", "외"),
            ("dnj", "워"),
            ("dnp", "웨"),
            ("dnl", "위"),
            ("dml", "의"),
            ("hk", "ㅘ"),
            ("rkt", "갓"),
            ("rkrt", "갃"),
            ("dksw", "앉"),
            ("dksg", "않"),
            ("ekfr", "닭"),
            ("tkfa", "삶"),
            ("sjfq", "넓"),
            ("dhft", "옰"),
            ("gkfx", "핥"),
            ("dmfv", "읊"),
            ("dlfg", "잃"),
            ("djqt", "없"),
            ("Rk", "까"),
            ("RkR", "깎"),
            ("dlT", "있"),
        ] {
            assert_eq!(composed(keys), expected, "keys {keys}");
        }
        // Vowels and consonants that cannot combine start a new syllable.
        assert_eq!(composed("kk"), "ㅏㅏ");
        assert_eq!(composed("rr"), "ㄱㄱ");
        assert_eq!(composed("dkE"), "아ㄸ");
        assert_eq!(composed("dkfrr"), "앍ㄱ");
    }

    #[test]
    fn hangul_composer_moves_final_consonant_to_next_syllable() {
        assert_eq!(composed("gksrmf"), "한글");
        assert_eq!(composed("dkssudgktpdy"), "안녕하세요");
        // A compound final splits: the first half stays, the second starts the next syllable.
        assert_eq!(composed("ekfrl"), "달기");
        assert_eq!(composed("djqtj"), "업서");
        assert_eq!(composed("djqtdj"), "없어");

        let mut composer = HangulComposer::default();
        assert_eq!(
            composer.push_ascii('r'),
            Some(ComposeResult {
                committed: String::new(),
                preedit: Some('ㄱ'),
            })
        );
        composer.push_ascii('k');
        composer.push_ascii('s');
        assert_eq!(composer.current_char(), Some('간'));
        assert_eq!(
            composer.push_ascii('k'),
            Some(ComposeResult {
                committed: "가".to_string(),
                preedit: Some('나'),
            })
        );
        assert_eq!(composer.push_ascii('1'), None);
        assert!(composer.is_composing());
        assert_eq!(composer.flush(), Some('나'));
        assert!(!composer.is_composing());
        assert_eq!(composer, HangulComposer::default());
    }

    #[test]
    fn hangul_composer_backspace_removes_one_jamo_at_a_time() {
        let mut composer = HangulComposer::default();
        for ch in "ekfr".chars() {
            composer.push_ascii(ch);
        }
        let mut seen = vec![composer.current_char()];
        while composer.backspace() {
            seen.push(composer.current_char());
        }
        assert_eq!(seen, [Some('닭'), Some('달'), Some('다'), Some('ㄷ'), None]);

        for ch in "dhk".chars() {
            composer.push_ascii(ch);
        }
        assert_eq!(composer.current_char(), Some('와'));
        assert!(composer.backspace());
        assert_eq!(composer.current_char(), Some('오'));
        assert!(composer.backspace());
        assert_eq!(composer.current_char(), Some('ㅇ'));
        assert!(composer.backspace());
        assert!(!composer.backspace());
    }

    #[test]
    fn edit_line_edits_plain_ascii_without_a_composer() {
        let mut buf = String::new();
        for ch in "gks!".chars() {
            assert!(edit_line(&mut buf, key(KeyCode::Char(ch)), None));
        }
        assert_eq!(buf, "gks!");
        assert!(edit_line(&mut buf, key(KeyCode::Backspace), None));
        assert_eq!(buf, "gks");
        // An OS IME that already composed the syllable passes straight through.
        assert!(edit_line(&mut buf, key(KeyCode::Char('한')), None));
        assert_eq!(buf, "gks한");
    }

    #[test]
    fn edit_line_composes_hangul_and_backspaces_by_jamo() {
        let mut buf = String::from("a ");
        let mut composer = HangulComposer::default();
        type_hangul(&mut buf, &mut composer, "gksrmf");
        assert_eq!(buf, "a 한글");

        for expected in ["a 한그", "a 한ㄱ", "a 한", "a ", "a", ""] {
            assert!(edit_line(
                &mut buf,
                key(KeyCode::Backspace),
                Some(&mut composer)
            ));
            assert_eq!(buf, expected);
        }
        assert!(!composer.is_composing());
        assert!(edit_line(
            &mut buf,
            key(KeyCode::Backspace),
            Some(&mut composer)
        ));
        assert_eq!(buf, "");

        // A non-letter ends the syllable and is typed as is.
        type_hangul(&mut buf, &mut composer, "rk1sk k");
        assert_eq!(buf, "가1나 ㅏ");
    }

    #[test]
    fn edit_line_leaves_non_editing_keys_to_the_caller() {
        let mut buf = String::new();
        let mut composer = HangulComposer::default();
        type_hangul(&mut buf, &mut composer, "gks");
        assert_eq!(buf, "한");

        // Key release (Windows) is ignored and does not disturb the composition.
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('r'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert!(!edit_line(&mut buf, release, Some(&mut composer)));
        assert!(composer.is_composing());

        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert!(!edit_line(&mut buf, ctrl_u, Some(&mut composer)));
        assert_eq!(buf, "한");
        // The syllable is committed, so the next key starts a new one instead of joining it.
        assert!(!composer.is_composing());
        type_hangul(&mut buf, &mut composer, "rk");
        assert_eq!(buf, "한가");

        assert!(!edit_line(
            &mut buf,
            key(KeyCode::Enter),
            Some(&mut composer)
        ));
        assert_eq!(buf, "한가");
        assert!(!composer.is_composing());
        assert!(edit_line(
            &mut buf,
            key(KeyCode::Backspace),
            Some(&mut composer)
        ));
        assert_eq!(buf, "한");
    }

    #[test]
    fn maps_all_2beolsik_jamo_including_shifted_to_qwerty() {
        let basic = [
            ('ㅂ', 'q'),
            ('ㅈ', 'w'),
            ('ㄷ', 'e'),
            ('ㄱ', 'r'),
            ('ㅅ', 't'),
            ('ㅛ', 'y'),
            ('ㅕ', 'u'),
            ('ㅑ', 'i'),
            ('ㅐ', 'o'),
            ('ㅔ', 'p'),
            ('ㅁ', 'a'),
            ('ㄴ', 's'),
            ('ㅇ', 'd'),
            ('ㄹ', 'f'),
            ('ㅎ', 'g'),
            ('ㅗ', 'h'),
            ('ㅓ', 'j'),
            ('ㅏ', 'k'),
            ('ㅣ', 'l'),
            ('ㅋ', 'z'),
            ('ㅌ', 'x'),
            ('ㅊ', 'c'),
            ('ㅍ', 'v'),
            ('ㅠ', 'b'),
            ('ㅜ', 'n'),
            ('ㅡ', 'm'),
        ];
        for (jamo, ascii) in basic {
            assert_eq!(normalize_ime_char(jamo), ascii);
        }

        let shifted = [
            ('ㅃ', 'Q'),
            ('ㅉ', 'W'),
            ('ㄸ', 'E'),
            ('ㄲ', 'R'),
            ('ㅆ', 'T'),
            ('ㅒ', 'O'),
            ('ㅖ', 'P'),
        ];
        for (jamo, ascii) in shifted {
            assert_eq!(normalize_ime_char(jamo), ascii);
        }

        assert_eq!(normalize_ime_char('한'), '한');
        assert_eq!(normalize_ime_char('?'), '?');
        assert_eq!(normalize_ime_char('a'), 'a');
    }

    #[test]
    fn normalize_ime_key_preserves_modifiers_and_non_char_keys() {
        let ctrl_t = KeyEvent::new(KeyCode::Char('ㅅ'), KeyModifiers::CONTROL);
        let norm_t = normalize_ime_key(ctrl_t);
        assert_eq!(norm_t.code, KeyCode::Char('t'));
        assert_eq!(norm_t.modifiers, KeyModifiers::CONTROL);

        let alt_m = KeyEvent::new(KeyCode::Char('ㅡ'), KeyModifiers::ALT);
        let norm_m = normalize_ime_key(alt_m);
        assert_eq!(norm_m.code, KeyCode::Char('m'));
        assert_eq!(norm_m.modifiers, KeyModifiers::ALT);

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(normalize_ime_key(enter), enter);
    }

    #[test]
    fn normalize_ime_key_promotes_shifted_hangul_jamo_to_uppercase_ascii() {
        let shifted_jamo = [
            ('ㅛ', 'Y'),
            ('ㅓ', 'J'),
            ('ㅏ', 'K'),
            ('ㅎ', 'G'),
            ('ㅋ', 'Z'),
        ];
        for (jamo, expected) in shifted_jamo {
            let ev = KeyEvent::new(KeyCode::Char(jamo), KeyModifiers::SHIFT);
            let norm = normalize_ime_key(ev);
            assert_eq!(
                norm.code,
                KeyCode::Char(expected),
                "Shift+{jamo} must normalize to '{expected}'"
            );
            assert_eq!(norm.modifiers, KeyModifiers::SHIFT);
        }

        let unshifted_jamo = [
            ('ㅋ', 'z'),
            ('ㅎ', 'g'),
            ('ㅛ', 'y'),
            ('ㄷ', 'e'),
            ('ㅓ', 'j'),
            ('ㅏ', 'k'),
        ];
        for (jamo, expected) in unshifted_jamo {
            let ev = KeyEvent::new(KeyCode::Char(jamo), KeyModifiers::NONE);
            let norm = normalize_ime_key(ev);
            assert_eq!(
                norm.code,
                KeyCode::Char(expected),
                "{jamo} must normalize to '{expected}'"
            );
            assert_eq!(norm.modifiers, KeyModifiers::NONE);
        }

        // Ctrl+ㅇ -> Ctrl+d, Ctrl+ㅕ -> Ctrl+u
        let ctrl_d = normalize_ime_key(KeyEvent::new(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL));
        assert_eq!(ctrl_d.code, KeyCode::Char('d'));
        assert_eq!(ctrl_d.modifiers, KeyModifiers::CONTROL);

        let ctrl_u = normalize_ime_key(KeyEvent::new(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL));
        assert_eq!(ctrl_u.code, KeyCode::Char('u'));
        assert_eq!(ctrl_u.modifiers, KeyModifiers::CONTROL);

        // Non-jamo lowercase ASCII is untouched even if SHIFT modifier bit is set.
        let non_jamo = normalize_ime_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::SHIFT));
        assert_eq!(non_jamo.code, KeyCode::Char('y'));
    }

    #[test]
    fn actionable_key_filters_release_events() {
        let press =
            KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, KeyEventKind::Press);
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, KeyEventKind::Repeat);
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );

        assert!(is_actionable_key(press));
        assert!(is_actionable_key(repeat));
        assert!(!is_actionable_key(release));
    }

    #[test]
    fn printable_text_char_accepts_normal_and_altgr_and_rejects_shortcuts_and_release() {
        // Normal typing (ASCII, Shift, Korean, space, Repeat)
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some('a')
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some('A')
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('한'), KeyModifiers::NONE)),
            Some('한')
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
            Some(' ')
        );
        assert_eq!(
            printable_text_char(KeyEvent::new_with_kind(
                KeyCode::Char('x'),
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            )),
            Some('x')
        );

        // Windows European AltGr (CONTROL | ALT + non-alphanumeric symbol)
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for ch in ['@', '€', '{', '}', '[', ']', '\\', '|', '~'] {
            assert_eq!(
                printable_text_char(KeyEvent::new(KeyCode::Char(ch), altgr)),
                Some(ch),
                "AltGr char `{ch}` must be accepted"
            );
        }

        // Rejected: Release, Ctrl/Alt shortcuts, Ctrl+Alt+alphanumeric, control chars, non-Char
        assert_eq!(
            printable_text_char(KeyEvent::new_with_kind(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new_with_kind(
                KeyCode::Char('@'),
                altgr,
                KeyEventKind::Release,
            )),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('a'), altgr)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char(' '), altgr)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('\n'), KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            None
        );
        assert_eq!(
            printable_text_char(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::SUPER)),
            None
        );
    }
}
