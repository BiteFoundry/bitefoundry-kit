//! Korean 2-beolsik IME shortcut normalizer and cross-platform key-event classification.
//!
//! Maps physical Hangul jamo emitted when the user's OS IME is left in Korean mode back
//! to their QWERTY ASCII keycaps so command-mode navigation and toggles (`q`, `c`, `j`,
//! `k`, `Ctrl+t`, `Alt+m`, etc.) work seamlessly without switching input sources.
//! Also filters Windows `KeyEventKind::Release` duplicate events and preserves Windows
//! European AltGr (`CONTROL | ALT`) printable symbols.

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

#[cfg(test)]
mod tests {
    use super::*;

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
