use super::*;

impl HtmlPreviewState {
    pub fn pending_script_url(&self) -> Option<&str> {
        self.pending_script_url.as_deref()
    }
    pub fn take_pending_script_url(&mut self) -> Option<String> {
        let url = self.pending_script_url.take()?;
        if self
            .session
            .last_status
            .as_deref()
            .is_some_and(|msg| msg.starts_with("Script requested "))
        {
            self.session.last_status = None;
        }
        Some(url)
    }
    pub fn clear_pending_script_url(&mut self) {
        self.take_pending_script_url();
    }

    #[must_use]
    pub const fn with_footer_hint(mut self, show: bool) -> Self {
        self.show_footer_hint = show;
        self
    }
    #[must_use]
    pub const fn with_compact_close_pill(mut self, compact: bool) -> Self {
        self.close_pill_compact = compact;
        self
    }

    pub(super) fn apply_effects(&mut self, effects: Vec<HtmlEffect>) -> HtmlPreviewOutcome {
        let mut open_url: Option<String> = None;
        let mut toast: Option<String> = None;
        let mut dom_changed = false;

        for effect in effects {
            match effect {
                HtmlEffect::None => {}
                HtmlEffect::DomChanged => {
                    dom_changed = true;
                    self.graphic_cache.clear();
                }
                HtmlEffect::OpenUrl(url) => {
                    if open_url.is_none() {
                        open_url = Some(url);
                    }
                }
                HtmlEffect::Toast(msg) => {
                    self.session.last_status = Some(msg.clone());
                    toast = Some(msg);
                }
                HtmlEffect::FormSubmitted { fields, .. } => {
                    let summary = self.session.submission_summary(&fields);
                    self.session.last_status = Some(summary.clone());
                    toast = Some(summary);
                }
            }
        }

        if let Some((url, msg)) = self.session.take_script_url() {
            self.pending_script_url = Some(url);
            self.session.last_status = Some(msg.clone());
            toast = Some(msg);
        }
        if let Some(url) = open_url {
            HtmlPreviewOutcome::OpenUrl(url)
        } else if let Some(msg) = toast {
            HtmlPreviewOutcome::Toast(msg)
        } else if dom_changed {
            HtmlPreviewOutcome::RequestReRender
        } else {
            HtmlPreviewOutcome::Continue
        }
    }
}

/// W3C `KeyboardEvent` `(key, code)` of the navigation keys forwarded to page scripts.
pub(super) fn dom_nav_key(code: KeyCode) -> Option<(&'static str, &'static str)> {
    Some(match code {
        KeyCode::Left => ("ArrowLeft", "ArrowLeft"),
        KeyCode::Right => ("ArrowRight", "ArrowRight"),
        KeyCode::Up => ("ArrowUp", "ArrowUp"),
        KeyCode::Down => ("ArrowDown", "ArrowDown"),
        KeyCode::PageUp => ("PageUp", "PageUp"),
        KeyCode::PageDown => ("PageDown", "PageDown"),
        KeyCode::Home => ("Home", "Home"),
        KeyCode::End => ("End", "End"),
        KeyCode::Char(' ') => (" ", "Space"),
        _ => return None,
    })
}
