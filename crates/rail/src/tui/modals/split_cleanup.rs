//! Optional cleanup after hosted split sorting has been turned off.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rail_core::splits::ConfigRevision;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};

use super::{Command, ModalOutcome, boxed};
use crate::tui::theme::Theme;

const WIDTH: u16 = 72;
const HEIGHT: u16 = 13;

pub struct SplitCleanup {
    expected_revision: ConfigRevision,
    delete_key: bool,
    delete_data: bool,
}

impl SplitCleanup {
    pub(crate) fn new(expected_revision: ConfigRevision) -> Self {
        Self {
            expected_revision,
            delete_key: false,
            delete_data: false,
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if key.kind != KeyEventKind::Press || key.modifiers != KeyModifiers::NONE {
            return ModalOutcome::Stay;
        }
        match key.code {
            KeyCode::Esc => return ModalOutcome::Close,
            KeyCode::Char('k') => self.delete_key = !self.delete_key,
            KeyCode::Char('d') => self.delete_data = !self.delete_data,
            KeyCode::Char('y') if self.delete_data || self.delete_key => {
                return ModalOutcome::Run(Command::CleanSplits {
                    expected_revision: self.expected_revision.clone(),
                    delete_key: self.delete_key,
                    delete_data: self.delete_data,
                });
            }
            _ => {}
        }
        ModalOutcome::Stay
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let inner = boxed(frame, area, WIDTH, HEIGHT, "Clean up split inboxes", theme);
        let mark = |selected| if selected { "[x]" } else { "[ ]" };
        let key = format!(
            "k {} Delete saved Jev key from credential storage",
            mark(self.delete_key)
        );
        let data = format!(
            "d {} Delete local split data for all accounts",
            mark(self.delete_data)
        );
        let lines = vec![
            Line::styled("Hosted sorting is off.", theme.text),
            Line::default(),
            Line::styled(key, theme.text),
            Line::styled(data, theme.text),
            Line::styled(
                "     Includes split rules, predictions and learned examples.",
                theme.muted,
            ),
            Line::default(),
            Line::styled("Deleted items cannot be restored by Rail.", theme.text),
        ];
        let body = Rect {
            height: inner.height.saturating_sub(1),
            ..inner
        };
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        let hint = Rect {
            y: body.bottom(),
            height: inner.height.min(1),
            ..inner
        };
        let keys = if self.delete_key || self.delete_data {
            "y delete selected   Esc keep everything"
        } else {
            "k/d select   Esc keep everything"
        };
        frame.render_widget(Paragraph::new(Line::styled(keys, theme.muted)), hint);
    }
}
