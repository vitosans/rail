//! `:errors`: the session's recent errors, newest first (their text already escaped),
//! wrapped to the box and scrolled with the keys help uses. While some entry can be retried
//! an entry is highlighted and `Enter` sends its action again.

use crossterm::event::{KeyCode, KeyEvent};
use rail_core::config::Icons;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::event_boxes::held;
use super::scroll::ScrollBox;
use super::{Command, ModalOutcome, boxed};
use crate::tui::text::wrap;
use crate::tui::theme::Theme;

/// One `:errors` entry, on the mail and the calendar screen alike: its escaped text, and the
/// outbox row `Enter` retries, if any (a mail action's, or a calendar change's).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorRow {
    pub text: String,
    pub retry: Option<rail_core::ops::RowToken>,
    /// The failed calendar change `e` opens again.
    pub edit: Option<rail_core::ops::RowToken>,
    /// A new event Rail could not confirm: what its retry checks first.
    pub checks: Option<Check>,
}

/// What `Enter` on a new event Rail could not confirm does before anything is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The retry looks the event up, and sends it again only if the calendar does not have it.
    SendsAgain,
    /// An earlier try added it, and it was deleted or moved since: the retry sends nothing.
    Again,
}

pub struct ErrorList {
    rows: Vec<ErrorRow>,
    scroll: ScrollBox,
    /// The highlighted entry; used only while some entry can be retried.
    selected: usize,
}

impl ErrorList {
    #[cfg(test)]
    pub fn new(rows: Vec<String>, icons: Icons) -> Self {
        Self::with_retries(
            rows.into_iter()
                .map(|text| ErrorRow {
                    text,
                    ..ErrorRow::default()
                })
                .collect(),
            icons,
        )
    }

    pub fn with_retries(rows: Vec<ErrorRow>, icons: Icons) -> Self {
        Self {
            rows,
            scroll: ScrollBox::new(icons),
            selected: 0,
        }
    }

    fn retryable(&self) -> bool {
        self.rows.iter().any(|r| r.retry.is_some())
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if !self.retryable() {
            return match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => ModalOutcome::Close,
                _ => {
                    self.scroll.key(key);
                    ModalOutcome::Stay
                }
            };
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => ModalOutcome::Close,
            KeyCode::Enter => match self.rows.get(self.selected).and_then(|r| r.retry.clone()) {
                Some(row) => ModalOutcome::Run(Command::Retry(row)),
                None => ModalOutcome::Close,
            },
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
                ModalOutcome::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                ModalOutcome::Stay
            }
            KeyCode::Char('e') if !held(key) => {
                match self.rows.get(self.selected).and_then(|r| r.edit.clone()) {
                    Some(row) => ModalOutcome::Run(Command::EditChange(row)),
                    None => ModalOutcome::Stay,
                }
            }
            _ => ModalOutcome::Stay,
        }
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let height = area.height.saturating_sub(4);
        let inner = boxed(frame, area, 86, height, "Recent errors", theme);
        if self.rows.is_empty() {
            let none = Line::styled("No errors this session.", theme.muted);
            frame.render_widget(Paragraph::new(none), inner);
            return;
        }
        let cols = usize::from(inner.width);
        let (mut lines, mut span) = (Vec::new(), (0, 0));
        for (i, row) in self.rows.iter().enumerate() {
            let selected = self.retryable() && i == self.selected;
            let style = if selected { theme.selected } else { theme.text };
            let start = lines.len();
            let text = match hint(row) {
                Some(hint) => format!("{} {hint}", row.text),
                None => row.text.clone(),
            };
            lines.extend(
                wrap(&text, cols)
                    .into_iter()
                    .map(|l| Line::styled(l, style)),
            );
            if selected {
                span = (start, lines.len().saturating_sub(1));
            }
        }
        if self.retryable() {
            self.scroll
                .render_revealing(frame, inner, lines, theme, span.0, span.1);
        } else {
            self.scroll.render(frame, inner, lines, theme);
        }
    }
}

/// What `Enter`, and `e` where it works, do on `row`; nothing when it offers neither.
fn hint(row: &ErrorRow) -> Option<&'static str> {
    row.retry.as_ref()?;
    Some(match (row.checks, &row.edit) {
        (Some(Check::SendsAgain), _) => "(Enter checks and sends again)",
        (Some(Check::Again), _) => "(Enter checks again)",
        (None, Some(_)) => "(Enter retries, e edits)",
        (None, None) => "(Enter retries)",
    })
}
