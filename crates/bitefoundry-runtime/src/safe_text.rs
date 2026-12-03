//! Terminal and agent safe-output sanitization for untrusted external text.
//!
//! External messages, pages, issues, emails, vault notes, user names, and filenames may contain:
//! - ANSI / VT100 escape sequences (CSI cursor/screen manipulation, OSC 52 clipboard writes,
//!   OSC 8 deceptive hyperlinks, DCS/APC payloads, or 8-bit C1 equivalents),
//! - C0 / C1 control characters (including bare `\r` line-overwrite spoofing),
//! - Unicode bidirectional (Bidi) override/isolate controls (Trojan Source),
//! - Unicode Tag block characters (`U+E0000..=U+E007F`, invisible prompt-injection carriers).
//!
//! Call [`sanitize_terminal_text`] for multi-line bodies and [`sanitize_terminal_inline`] for
//! single-line headings, titles, names, previews, and table cells. Clean inputs return
//! `Cow::Borrowed` without allocating.

use std::borrow::Cow;

/// Composes decomposed Hangul Jamo (Unicode NFD) into precomposed Hangul Syllables (NFC)
/// per Unicode Standard §3.12.
///
/// Handles Leading (`U+1100..=U+1112`) + Vowel (`U+1161..=U+1175`) + optional Trailing
/// (`U+11A8..=U+11C2`) Jamo sequences, as well as already-composed LV Hangul syllables
/// followed by a Trailing Jamo. Useful for normalizing macOS HFS+/APFS filenames and
/// external Korean text without pulling in a Unicode normalization table crate.
///
/// Inputs without any characters in `U+1100..=U+11C2` return `Cow::Borrowed` without allocating.
///
/// ```
/// use bitefoundry_runtime::safe_text::compose_hangul_nfd;
///
/// assert_eq!(compose_hangul_nfd("\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}"), "한글");
/// ```
pub fn compose_hangul_nfd(input: &str) -> Cow<'_, str> {
    const S_BASE: u32 = 0xAC00;
    const S_END: u32 = 0xD7A3;
    const L_BASE: u32 = 0x1100;
    const L_END: u32 = 0x1112;
    const V_BASE: u32 = 0x1161;
    const V_END: u32 = 0x1175;
    const T_BASE: u32 = 0x11A7;
    const T_START: u32 = 0x11A8;
    const T_END: u32 = 0x11C2;
    const V_COUNT: u32 = 21;
    const T_COUNT: u32 = 28;

    if !input
        .chars()
        .any(|c| ('\u{1100}'..='\u{11C2}').contains(&c))
    {
        return Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        let cp = ch as u32;
        if (L_BASE..=L_END).contains(&cp) {
            if let Some(&next) = chars.peek() {
                let next_cp = next as u32;
                if (V_BASE..=V_END).contains(&next_cp) {
                    chars.next();
                    let l_index = cp - L_BASE;
                    let v_index = next_cp - V_BASE;
                    let mut syllable = S_BASE + (l_index * V_COUNT + v_index) * T_COUNT;
                    if let Some(&trail) = chars.peek() {
                        let trail_cp = trail as u32;
                        if (T_START..=T_END).contains(&trail_cp) {
                            chars.next();
                            syllable += trail_cp - T_BASE;
                        }
                    }
                    if let Some(composed) = char::from_u32(syllable) {
                        out.push(composed);
                    }
                    continue;
                }
            }
            out.push(ch);
        } else if (S_BASE..=S_END).contains(&cp) && (cp - S_BASE).is_multiple_of(T_COUNT) {
            if let Some(&trail) = chars.peek() {
                let trail_cp = trail as u32;
                if (T_START..=T_END).contains(&trail_cp) {
                    chars.next();
                    if let Some(composed) = char::from_u32(cp + (trail_cp - T_BASE)) {
                        out.push(composed);
                    }
                    continue;
                }
            }
            out.push(ch);
        } else {
            out.push(ch);
        }
    }

    Cow::Owned(out)
}

/// Escapes `%`, `_`, and `\` for SQL `LIKE ... ESCAPE '\'`.
pub fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Returns `true` for the only link kinds a TUI/CLI should hand to the OS opener:
/// `http`, `https`, and `mailto` with a non-empty target and no control characters.
pub fn is_openable_url(raw: &str) -> bool {
    if is_http_url(raw) {
        return true;
    }
    let Some((scheme, rest)) = raw.trim().split_once(':') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("mailto") || raw.chars().any(char::is_control) {
        return false;
    }
    let recipients = rest.split(['?', '#']).next().unwrap_or_default();
    recipients.split(',').all(|address| {
        let Some((local, domain)) = address.split_once('@') else {
            return false;
        };
        !local.is_empty()
            && !address.contains(['/', '\\'])
            && !address.chars().any(char::is_whitespace)
            && url::Host::parse(domain).is_ok()
    })
}

/// Accepts HTTP and HTTPS URLs with an explicit authority and no control characters.
pub fn is_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.is_empty()
        && !rest.starts_with(['/', '\\', '?', '#'])
        && !raw.chars().any(char::is_control)
        && url::Url::parse(trimmed).is_ok_and(|url| url.has_host())
}

/// Returns `true` if `ch` is a Unicode Bidi override/isolate control character.
#[inline]
fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Returns `true` if `ch` belongs to the invisible Unicode Tag block (`U+E0000..=U+E007F`).
#[inline]
fn is_unicode_tag(ch: char) -> bool {
    matches!(ch, '\u{E0000}'..='\u{E007F}')
}

/// Returns `true` if `ch` needs sanitization in multi-line (`inline == false`) or single-line
/// (`inline == true`) terminal output.
#[inline]
fn needs_sanitization(ch: char, inline: bool) -> bool {
    if is_bidi_control(ch) || is_unicode_tag(ch) {
        return true;
    }
    let code = ch as u32;
    if inline {
        code < 0x20 || (0x7F..=0x9F).contains(&code)
    } else {
        (code < 0x20 && ch != '\n' && ch != '\t') || (0x7F..=0x9F).contains(&code)
    }
}

/// Sanitizes untrusted multi-line text for terminal and agent display.
///
/// - Strips ANSI/VT100 CSI, OSC, DCS/SOS/PM/APC, 2-byte ESC, and 8-bit C1 sequences.
/// - Normalizes `\r\n` to `\n` and removes standalone `\r`.
/// - Strips remaining C0/C1 control characters (preserving `\n` and `\t`).
/// - Strips Unicode Bidi override/isolate controls and Unicode Tag characters (`U+E0000..=U+E007F`).
pub fn sanitize_terminal_text(input: &str) -> Cow<'_, str> {
    sanitize_impl(input, false)
}

/// Sanitizes untrusted single-line text for terminal tables, headers, titles, and cards.
///
/// Applies the full sanitization of [`sanitize_terminal_text`] and replaces `\n`, `\r\n`, and
/// `\t` with a single ASCII space so untrusted fields cannot forge extra lines.
pub fn sanitize_terminal_inline(input: &str) -> Cow<'_, str> {
    sanitize_impl(input, true)
}

fn sanitize_impl(input: &str, inline: bool) -> Cow<'_, str> {
    if !input.chars().any(|ch| needs_sanitization(ch, inline)) {
        return Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            // 7-bit ESC sequence
            '\x1B' => skip_esc_sequence(&mut chars),
            // 8-bit C1 CSI
            '\u{009B}' => skip_csi_body(&mut chars),
            // 8-bit C1 string sequences: DCS, SOS, OSC, PM, APC
            '\u{0090}' | '\u{0098}' | '\u{009D}' | '\u{009E}' | '\u{009F}' => {
                skip_st_or_bel_terminated(&mut chars, ch == '\u{009D}');
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    out.push(if inline { ' ' } else { '\n' });
                }
                // Bare '\r' is dropped to block carriage-return overwrite spoofing.
            }
            '\n' | '\t' => {
                out.push(if inline { ' ' } else { ch });
            }
            c if is_bidi_control(c) || is_unicode_tag(c) => {}
            c if (c as u32) < 0x20 || (0x7F..=0x9F).contains(&(c as u32)) => {}
            c => out.push(c),
        }
    }

    Cow::Owned(out)
}

fn skip_esc_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    let Some(&next) = chars.peek() else {
        return;
    };
    match next {
        // CSI: ESC [ ... <0x40..=0x7E>
        '[' => {
            chars.next();
            skip_csi_body(chars);
        }
        // OSC: ESC ] ... (BEL | ST)
        ']' => {
            chars.next();
            skip_st_or_bel_terminated(chars, true);
        }
        // DCS / SOS / PM / APC: ESC (P|X|^|_) ... ST
        'P' | 'X' | '^' | '_' => {
            chars.next();
            skip_st_or_bel_terminated(chars, false);
        }
        // nF sequences: ESC <0x20..=0x2F>+ <0x30..=0x7E>
        ' '..='/' => {
            while let Some(&c) = chars.peek() {
                if (' '..='/').contains(&c) {
                    chars.next();
                } else {
                    break;
                }
            }
            if let Some(&final_ch) = chars.peek() {
                if ('0'..='~').contains(&final_ch) {
                    chars.next();
                }
            }
        }
        // Standard 2-byte ESC sequence: ESC <0x30..=0x7E>
        '0'..='~' => {
            chars.next();
        }
        _ => {}
    }
}

fn skip_csi_body(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for c in chars.by_ref() {
        let code = c as u32;
        // Final byte of CSI sequence is in 0x40..=0x7E
        if (0x40..=0x7E).contains(&code) {
            break;
        }
        // Abort cleanly if an unexpected non-parameter/non-intermediate char appears
        if !(0x20..=0x3F).contains(&code) {
            break;
        }
    }
}

fn skip_st_or_bel_terminated(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    allow_bel: bool,
) {
    while let Some(c) = chars.next() {
        if allow_bel && c == '\x07' {
            break;
        }
        if c == '\u{009C}' {
            break;
        }
        if c == '\x1B' && chars.peek() == Some(&'\\') {
            chars.next();
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_borrows_without_allocating() {
        let s = "한국어 메시지 요약 🚀 — General\n\tindented line";
        let out = sanitize_terminal_text(s);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(out.as_ref(), s);

        let single = "한국어 메시지 요약 🚀 — General";
        let out_inline = sanitize_terminal_inline(single);
        assert!(matches!(out_inline, Cow::Borrowed(_)));
        assert_eq!(out_inline.as_ref(), single);
    }

    #[test]
    fn strips_csi_osc_dcs_and_c1_escape_sequences() {
        assert_eq!(
            sanitize_terminal_text("\x1b[31mALERT\x1b[0m \x1b[2J\x1b[Hok"),
            "ALERT ok"
        );
        assert_eq!(
            sanitize_terminal_text(
                "hi \x1b]52;c;c2VjcmV0\x07and \x1b]8;;https://evil.example\x1b\\click\x1b]8;;\x1b\\"
            ),
            "hi and click"
        );
        assert_eq!(
            sanitize_terminal_text("pre\x1bPq#0;2;0;0;0\x1b\\post"),
            "prepost"
        );
        assert_eq!(
            sanitize_terminal_text("a\u{009B}31mb\u{009D}0;spoof\u{009C}c"),
            "abc"
        );
    }

    #[test]
    fn strips_control_chars_bidi_overrides_and_unicode_tags() {
        assert_eq!(
            sanitize_terminal_text("safe\rspoof\r\nline2\x00\x07\x08\x7f\tend"),
            "safespoof\nline2\tend"
        );
        assert_eq!(
            sanitize_terminal_text("file\u{202E}gpj.exe\u{202C}\u{2066}iso\u{2069}\u{200F}"),
            "filegpj.exeiso"
        );
        let injected = format!("Normal title{}{}{}!", '\u{E0001}', '\u{E0069}', '\u{E007F}');
        assert_eq!(sanitize_terminal_text(&injected), "Normal title!");
    }

    #[test]
    fn inline_flattens_newlines_and_tabs_while_stripping_escapes() {
        assert_eq!(
            sanitize_terminal_inline("\x1b[31mTitle\x1b[0m\r\nForged: Approved\t\u{202E}ok"),
            "Title Forged: Approved ok"
        );
    }

    #[test]
    fn http_urls_require_a_host_and_reject_controls_before_trimming() {
        for url in [
            "http://localhost:80",
            "HtTpS://[::1]/a?b=c",
            "https://example.com",
        ] {
            assert!(is_http_url(url), "{url:?}");
        }
        assert!(!is_http_url("mailto:alice@example.com"));
        for url in [
            "https:///path",
            "https://?q",
            "https://",
            "https:no-host",
            "\thttps://example.com",
            "https://example.com\n",
            "file:///a",
            "mailto:no-domain",
            "mailto:@example.com",
            "mailto:a@",
        ] {
            assert!(!is_http_url(url) && !is_openable_url(url), "{url:?}");
        }
    }

    #[test]
    fn openable_url_allows_only_safe_schemes() {
        assert!(is_openable_url("https://example.com/path?a=1"));
        assert!(is_openable_url("HTTP://EXAMPLE.COM"));
        assert!(is_openable_url("mailto:alice@example.com"));
        assert!(!is_openable_url("mailto:"));
        assert!(!is_openable_url("javascript:alert(1)"));
        assert!(!is_openable_url("file:///etc/passwd"));
        assert!(!is_openable_url("https://example.com/\nnewline"));
        assert!(!is_openable_url("https:example.com"));
        assert!(!is_openable_url("https://"));
    }

    #[test]
    fn escape_like_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like(r"100%_done\now"), r"100\%\_done\\now");
        assert_eq!(escape_like("plain text"), "plain text");
    }

    #[test]
    fn compose_hangul_nfd_borrows_ascii_and_nfc_korean_without_allocating() {
        let empty = compose_hangul_nfd("");
        assert!(matches!(empty, Cow::Borrowed("")));

        let ascii = "report_2026-final.txt";
        let out_ascii = compose_hangul_nfd(ascii);
        assert!(matches!(out_ascii, Cow::Borrowed(_)));
        assert_eq!(out_ascii.as_ref(), ascii);

        let nfc = "신청서_입력내용.txt";
        let out_nfc = compose_hangul_nfd(nfc);
        assert!(matches!(out_nfc, Cow::Borrowed(_)));
        assert_eq!(out_nfc.as_ref(), nfc);
    }

    #[test]
    fn compose_hangul_nfd_composes_macos_nfd_filename() {
        // NFD decomposition of "신청서_입력내용.txt" as produced by macOS HFS+/APFS
        let nfd = concat!(
            "\u{1109}\u{1175}\u{11AB}", // 신
            "\u{110E}\u{1165}\u{11BC}", // 청
            "\u{1109}\u{1165}",         // 서
            "_",
            "\u{110B}\u{1175}\u{11B8}", // 입
            "\u{1105}\u{1167}\u{11A8}", // 력
            "\u{1102}\u{1162}",         // 내
            "\u{110B}\u{116D}\u{11BC}", // 용
            ".txt"
        );
        let out = compose_hangul_nfd(nfd);
        assert!(matches!(out, Cow::Owned(_)));
        assert_eq!(out.as_ref(), "신청서_입력내용.txt");
    }

    #[test]
    fn compose_hangul_nfd_handles_boundaries_and_lv_plus_trailing() {
        // First and last Hangul syllables in U+AC00..=U+D7A3
        assert_eq!(compose_hangul_nfd("\u{1100}\u{1161}"), "가");
        assert_eq!(compose_hangul_nfd("\u{1100}\u{1161}\u{11A8}"), "각");
        assert_eq!(compose_hangul_nfd("\u{1112}\u{1175}"), "히");
        assert_eq!(compose_hangul_nfd("\u{1112}\u{1175}\u{11C2}"), "힣");

        // Already-composed LV syllable + Trailing Jamo
        assert_eq!(compose_hangul_nfd("가\u{11A8}"), "각");
        assert_eq!(compose_hangul_nfd("히\u{11C2}"), "힣");
        assert_eq!(compose_hangul_nfd("서\u{11BC}"), "성");

        // Already-composed LVT syllable + Trailing Jamo must NOT compose further
        assert_eq!(compose_hangul_nfd("각\u{11A8}"), "각\u{11A8}");
    }

    #[test]
    fn compose_hangul_nfd_preserves_isolated_and_non_composable_jamo() {
        // Isolated L, V, T Jamo
        assert_eq!(compose_hangul_nfd("\u{1100}"), "\u{1100}");
        assert_eq!(compose_hangul_nfd("\u{1161}"), "\u{1161}");
        assert_eq!(compose_hangul_nfd("\u{11A8}"), "\u{11A8}");

        // L followed by L+V preserves first L and composes second L+V
        assert_eq!(compose_hangul_nfd("\u{1100}\u{1102}\u{1161}"), "\u{1100}나");

        // L+V+T followed by extra T composes LVT and preserves trailing T
        assert_eq!(
            compose_hangul_nfd("\u{1100}\u{1161}\u{11A8}\u{11AB}"),
            "각\u{11AB}"
        );

        // Non-adjacent Jamo and archaic Jamo outside modern L/V/T ranges
        assert_eq!(compose_hangul_nfd("\u{1100}a\u{1161}"), "\u{1100}a\u{1161}");
        assert_eq!(compose_hangul_nfd("\u{1113}\u{1161}"), "\u{1113}\u{1161}");
    }
}
