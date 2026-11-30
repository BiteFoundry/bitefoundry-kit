//! Standard Unicode and 7-bit ASCII icon sets for terminal UIs.
//!
//! Avoids Nerd Fonts Private Use Area glyphs by default and degrades cleanly to pure
//! 7-bit ASCII under `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, or `TERM=dumb`.

/// Semantic UI glyph table supporting both standard Unicode and pure 7-bit ASCII terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconSet {
    pub doc: &'static str,
    pub folder: &'static str,
    pub folder_open: &'static str,
    pub bullet: &'static str,
    pub active_dot: &'static str,
    pub spinner: &'static [&'static str],
    pub warning: &'static str,
    pub error: &'static str,
    pub success: &'static str,
    pub info: &'static str,
    pub search: &'static str,
    pub comment: &'static str,
    pub attachment: &'static str,
    pub link: &'static str,
    pub chevron_right: &'static str,
    pub chevron_down: &'static str,
    pub check_on: &'static str,
    pub check_off: &'static str,
    pub zoom: &'static str,
    pub lock: &'static str,
}

/// Crisp, single-width standard Unicode icon set (zero Nerd Font PUA codepoints).
pub const UNICODE_ICONS: IconSet = IconSet {
    doc: "▤",
    folder: "▸",
    folder_open: "▾",
    bullet: "◆",
    active_dot: "●",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
    warning: "⚠",
    error: "✖",
    success: "✓",
    info: "ℹ",
    search: "⌕",
    comment: "◈",
    attachment: "⊕",
    link: "↗",
    chevron_right: "▸",
    chevron_down: "▾",
    check_on: "☑",
    check_off: "☐",
    zoom: "⤢",
    lock: "⊘",
};

/// Strictly 7-bit ASCII icon set for `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, and `TERM=dumb`.
pub const ASCII_ICONS: IconSet = IconSet {
    doc: "[D]",
    folder: ">",
    folder_open: "v",
    bullet: "*",
    active_dot: "@",
    spinner: &["-", "\\", "|", "/"],
    warning: "!",
    error: "x",
    success: "+",
    info: "i",
    search: "/",
    comment: "#",
    attachment: "&",
    link: "->",
    chevron_right: ">",
    chevron_down: "v",
    check_on: "[x]",
    check_off: "[ ]",
    zoom: "[Z]",
    lock: "[RO]",
};

impl IconSet {
    /// Returns the default standard Unicode [`IconSet`].
    #[must_use]
    pub const fn unicode() -> Self {
        UNICODE_ICONS
    }

    /// Returns the strictly 7-bit ASCII [`IconSet`].
    #[must_use]
    pub const fn ascii() -> Self {
        ASCII_ICONS
    }

    /// Resolves the appropriate [`IconSet`] from CLI flag `no_nerd_fonts` and the current
    /// process environment (`BITEFOUNDRY_ASCII` and `TERM`).
    #[must_use]
    pub fn resolve(no_nerd_fonts: bool) -> Self {
        let ascii_env = std::env::var("BITEFOUNDRY_ASCII").ok();
        let term_env = std::env::var("TERM").ok();
        Self::resolve_with_env(no_nerd_fonts, ascii_env.as_deref(), term_env.as_deref())
    }

    /// Pure, deterministic resolver for [`IconSet`] given `no_nerd_fonts`, `BITEFOUNDRY_ASCII`,
    /// and `TERM` values.
    #[must_use]
    pub fn resolve_with_env(
        no_nerd_fonts: bool,
        ascii_env: Option<&str>,
        term_env: Option<&str>,
    ) -> Self {
        if no_nerd_fonts {
            return ASCII_ICONS;
        }
        if ascii_env.is_some_and(is_truthy_env) {
            return ASCII_ICONS;
        }
        if term_env.is_some_and(|t| t.trim().eq_ignore_ascii_case("dumb")) {
            return ASCII_ICONS;
        }
        UNICODE_ICONS
    }

    /// Returns the spinner glyph for animation frame `tick`, wrapping cleanly.
    #[must_use]
    pub const fn spinner_frame(&self, tick: usize) -> &'static str {
        if self.spinner.is_empty() {
            return "";
        }
        self.spinner[tick % self.spinner.len()]
    }

    /// Returns `true` when every icon string and spinner frame in this set is strictly 7-bit ASCII.
    #[must_use]
    pub fn is_ascii(&self) -> bool {
        let fields = [
            self.doc,
            self.folder,
            self.folder_open,
            self.bullet,
            self.active_dot,
            self.warning,
            self.error,
            self.success,
            self.info,
            self.search,
            self.comment,
            self.attachment,
            self.link,
            self.chevron_right,
            self.chevron_down,
            self.check_on,
            self.check_off,
            self.zoom,
            self.lock,
        ];
        fields.iter().all(|s| s.is_ascii()) && self.spinner.iter().all(|s| s.is_ascii())
    }
}

fn is_truthy_env(val: &str) -> bool {
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_icons_are_strictly_seven_bit_ascii() {
        let icons = IconSet::ascii();
        assert!(icons.is_ascii());
        assert!(!icons.spinner.is_empty());
        for frame in icons.spinner {
            assert!(frame.is_ascii(), "spinner frame `{frame}` must be ASCII");
        }
        assert_eq!(icons.spinner_frame(0), "-");
        assert_eq!(icons.spinner_frame(1), "\\");
        assert_eq!(icons.spinner_frame(2), "|");
        assert_eq!(icons.spinner_frame(3), "/");
        assert_eq!(icons.spinner_frame(4), "-");
    }

    #[test]
    fn unicode_icons_are_non_empty_and_not_ascii() {
        let icons = IconSet::unicode();
        assert!(!icons.is_ascii());
        assert!(!icons.spinner.is_empty());
        assert_eq!(icons.spinner_frame(0), "⠋");
        assert_eq!(icons.spinner_frame(10), "⠋");
    }

    #[test]
    fn resolve_with_env_honors_flag_env_and_dumb_term() {
        assert_eq!(IconSet::resolve_with_env(false, None, None), UNICODE_ICONS);
        assert_eq!(
            IconSet::resolve_with_env(false, Some("0"), Some("xterm-256color")),
            UNICODE_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(true, None, Some("xterm-256color")),
            ASCII_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(false, Some("1"), None),
            ASCII_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(false, Some("TRUE"), None),
            ASCII_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(false, Some(" yes "), None),
            ASCII_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(false, None, Some("dumb")),
            ASCII_ICONS
        );
        assert_eq!(
            IconSet::resolve_with_env(false, None, Some("DUMB")),
            ASCII_ICONS
        );
    }
}
