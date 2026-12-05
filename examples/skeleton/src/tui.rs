use anyhow::Result;
use bitefoundry_runtime::sanitize_terminal_inline;
use bitefoundry_theme::{catppuccin_mocha, SemanticStyles};
use bitefoundry_tui_chrome::{
    draw_surface_frame, fill_surface, open_resilient_terminal, paint_accent_row,
    render_confirm_modal, ConfirmOutcome, ConfirmSpec, FrameHeader, FrameHint, FrameStyles,
    FrameTab, TerminalGuard, TerminalOptions, ToastLevel, ToastQueue,
};
use bitefoundry_tui_mouse::HitMap;
use ratatui::{
    crossterm::event::{self, Event, KeyCode, KeyEvent},
    Frame,
};

use crate::demo::{DemoStore, Item};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Tab(usize),
    Hint(u8),
    Item(usize),
}

pub struct TuiState {
    store: DemoStore,
    pub items: Vec<Item>,
    pub selected: usize,
    pub confirm: Option<ConfirmSpec>,
    pub toasts: ToastQueue,
    pub hits: HitMap<HitTarget>,
    pub should_quit: bool,
}

impl TuiState {
    pub fn new(store: DemoStore) -> Result<Self> {
        let items = store.list()?;
        let mut toasts = ToastQueue::new();
        toasts.info("Zero-auth demo store loaded");
        Ok(Self {
            store,
            items,
            selected: 0,
            confirm: None,
            toasts,
            hits: HitMap::new(),
            should_quit: false,
        })
    }

    pub fn draw(&mut self, frame: &mut Frame<'_>) {
        let area = frame.area();
        let styles = SemanticStyles::new(catppuccin_mocha());
        let fs = FrameStyles::from_semantic(&styles);
        let tabs = [FrameTab {
            index: 0,
            label: "Items".into(),
            active: true,
        }];
        let hints = [
            FrameHint {
                key: "d".into(),
                label: "Delete".into(),
                button: 0u8,
                active: self.confirm.is_some(),
            },
            FrameHint {
                key: "q".into(),
                label: "Quit".into(),
                button: 1u8,
                active: false,
            },
        ];
        let header = FrameHeader {
            title_prefix: "Skeleton",
            mode_badge: None,
            tabs: &tabs,
            hints: &hints,
        };

        self.hits.clear();
        let buf = frame.buffer_mut();
        fill_surface(buf, area, styles.canvas_style());
        let inner = draw_surface_frame(
            buf,
            area,
            &header,
            &fs,
            None,
            &mut self.hits,
            HitTarget::Tab,
            HitTarget::Hint,
        );
        let rows = usize::from(inner.height.saturating_sub(1));
        for (idx, item) in self.items.iter().take(rows).enumerate() {
            let y = inner.y + idx as u16;
            let selected = idx == self.selected;
            paint_accent_row(buf, inner, y, selected, true, &fs);
            let style = if selected { fs.selected } else { fs.body };
            let line = format!(
                "#{} {} — {}",
                item.id,
                sanitize_terminal_inline(&item.title),
                sanitize_terminal_inline(&item.body)
            );
            let tx = inner.x.saturating_add(2);
            let tw = usize::from(inner.width.saturating_sub(3));
            buf.set_stringn(tx, y, &line, tw, style);
            self.hits
                .add_line(inner.x, y, inner.width, HitTarget::Item(idx));
        }

        if inner.height > 0 {
            let status_row =
                ratatui::layout::Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            fill_surface(buf, status_row, fs.bar);
            if let Some(toast) = self.toasts.current() {
                let style = match toast.level {
                    ToastLevel::Success => styles.ok_pill_style(),
                    ToastLevel::Warning | ToastLevel::Error => styles.warn_pill_style(),
                    ToastLevel::Info => styles.brand_pill_style(false),
                };
                buf.set_stringn(
                    status_row.x.saturating_add(2),
                    status_row.y,
                    &toast.message,
                    usize::from(status_row.width.saturating_sub(4)),
                    style,
                );
            }
        }

        if let Some(spec) = &self.confirm {
            render_confirm_modal(buf, area, spec, &styles);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if let Some(spec) = &self.confirm {
            match spec.handle_key(key) {
                ConfirmOutcome::Confirmed => {
                    if let Some(item) = self.items.get(self.selected) {
                        if self.store.delete(item.id).unwrap_or(false) {
                            self.toasts.success(format!("Deleted #{}", item.id));
                            self.items = self.store.list().unwrap_or_default();
                            self.selected = self.selected.min(self.items.len().saturating_sub(1));
                        }
                    }
                    self.confirm = None;
                }
                ConfirmOutcome::Cancelled => {
                    self.confirm = None;
                    self.toasts.info("Delete cancelled");
                }
                ConfirmOutcome::Ignored => {}
            }
            return;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('j') | KeyCode::Down if self.selected + 1 < self.items.len() => {
                self.selected += 1
            }
            KeyCode::Char('k') | KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('d') => {
                if let Some(item) = self.items.get(self.selected) {
                    self.confirm = Some(
                        ConfirmSpec::destructive("Delete item", format!("Delete #{}?", item.id))
                            .with_blast_radius("Title", &item.title),
                    );
                }
            }
            _ => {}
        }
    }
}

pub fn run_tui(store: DemoStore) -> Result<()> {
    let _guard = TerminalGuard::enter_with_options(TerminalOptions::default())?;
    let mut terminal = open_resilient_terminal(std::io::stdout())?;
    let mut state = TuiState::new(store)?;
    while !state.should_quit {
        terminal.draw(|frame| state.draw(frame))?;
        if let Event::Key(key) = event::read()? {
            state.handle_key(key);
        }
    }
    Ok(())
}
