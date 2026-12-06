//! The review box a saved event file opens: what saving would do, for a new event or for
//! changes to a stored one, and keys to save, edit again or discard. The calendar screen holds
//! it, not `Modal`, because a modal closes before its command runs. Its keys are fixed
//! literals, as every modal's are.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::config::Icons;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::answer::{Role, line};
use super::boxed;
use super::scroll::ScrollBox;
use crate::tui::event_file::summary::ReviewRow;
use crate::tui::text::{escape, wrap};
use crate::tui::theme::Theme;

/// The box's width, its border included: a confirmation's.
const REVIEW_WIDTH: u16 = 72;
/// The border's two rows, the blank row above the hint, and the hint.
const FRAME_ROWS: usize = 4;
const SAVING: &str = "Saving…";

/// What the box reviews, which names it and asks its discard question.
#[derive(Clone, Copy)]
enum Form {
    New,
    Changes,
}

impl Form {
    fn title(self) -> &'static str {
        match self {
            Self::New => "New event",
            Self::Changes => "Save changes",
        }
    }

    fn question(self) -> &'static str {
        match self {
            Self::New => "Discard this new event? ",
            Self::Changes => "Discard these changes? ",
        }
    }
}

/// What a key in the review box asks the screen to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewKey {
    /// Nothing for the screen: the key was the box's own, or it waits.
    Stay,
    Save,
    Edit,
    Discard,
}

/// Why the box cannot save, in plain text.
enum ReviewError {
    /// The saved file cannot be used: the box shows only this.
    File(String),
    /// A check or the daemon refused the event: shown below the rows.
    Refused(String),
}

/// The review of a new event or of changes: its rows and notes in plain text, drawn escaped.
pub struct EventReview {
    form: Form,
    rows: Vec<ReviewRow>,
    notes: Vec<String>,
    error: Option<ReviewError>,
    /// `Esc` or `q` asked whether to discard.
    asking: bool,
    saving: bool,
    scroll: ScrollBox,
}

impl EventReview {
    /// A box over a new event's `rows` with `note` below them, both plain text.
    pub fn new(rows: Vec<String>, note: Option<String>, icons: Icons) -> Self {
        let rows = rows.into_iter().map(|text| ReviewRow {
            text,
            muted: String::new(),
        });
        Self {
            form: Form::New,
            rows: rows.collect(),
            notes: note.into_iter().collect(),
            error: None,
            asking: false,
            saving: false,
            scroll: ScrollBox::new(icons),
        }
    }

    /// "Save changes" over a change's `rows`, each part in its role, with `notes` below them.
    pub fn changes(rows: Vec<ReviewRow>, notes: Vec<String>, icons: Icons) -> Self {
        Self {
            form: Form::Changes,
            rows,
            notes,
            ..Self::new(Vec::new(), None, icons)
        }
    }

    /// A box showing only why the saved file cannot be used.
    pub fn file_error(message: &str, icons: Icons) -> Self {
        Self {
            error: Some(ReviewError::File(message.to_string())),
            ..Self::new(Vec::new(), None, icons)
        }
    }

    /// "Save changes" showing only why the saved file cannot be used.
    pub fn changes_error(message: &str, icons: Icons) -> Self {
        Self {
            form: Form::Changes,
            ..Self::file_error(message, icons)
        }
    }

    /// Shows `error` below the rows and note, and ends a save's wait.
    pub fn set_error(&mut self, error: String) {
        self.error = Some(ReviewError::Refused(error));
        self.saving = false;
    }

    /// The save is out: the hint says so and keys wait.
    pub fn set_saving(&mut self) {
        self.saving = true;
    }

    /// While saving every key waits; in the discard question `y` discards and `n`, `Esc` or
    /// `q` keep the box; else `y` saves (unless there is an error), `e` edits, `Esc` or `q`
    /// ask first, and `j`/`k` scroll. A key with Ctrl or Alt held stays.
    pub fn key(&mut self, key: KeyEvent) -> ReviewKey {
        let held = KeyModifiers::CONTROL | KeyModifiers::ALT;
        if self.saving || key.modifiers.intersects(held) {
            return ReviewKey::Stay;
        }
        if self.asking {
            if key.code == KeyCode::Char('y') {
                return ReviewKey::Discard;
            }
            self.asking = !matches!(key.code, KeyCode::Char('n' | 'q') | KeyCode::Esc);
            return ReviewKey::Stay;
        }
        match key.code {
            KeyCode::Char('y') if self.error.is_none() => ReviewKey::Save,
            KeyCode::Char('e') => ReviewKey::Edit,
            KeyCode::Char('q') | KeyCode::Esc => {
                self.asking = true;
                ReviewKey::Stay
            }
            _ => {
                self.scroll.key(key);
                ReviewKey::Stay
            }
        }
    }

    /// As tall as its rows plus `FRAME_ROWS`, at most the screen; below that the rows scroll
    /// and the hint stays the last row inside the box.
    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let cols = usize::from(area.width.min(REVIEW_WIDTH).saturating_sub(2)).max(1);
        let body = self.body(cols, theme);
        let height = u16::try_from(body.len() + FRAME_ROWS).unwrap_or(u16::MAX);
        let title = self.form.title();
        let inner = boxed(frame, area, REVIEW_WIDTH, height, title, theme);
        let rows = Rect {
            height: inner.height.saturating_sub(2),
            ..inner
        };
        self.scroll.render(frame, rows, body, theme);
        let hint = Rect {
            y: inner.y + inner.height.saturating_sub(1),
            height: inner.height.min(1),
            ..inner
        };
        frame.render_widget(Paragraph::new(self.hint(theme)), hint);
    }

    /// The rows above the blank row and the hint: a file error alone; else the rows, each cut
    /// to `cols` with its muted part, the notes after a blank row, and any error after another.
    fn body(&self, cols: usize, theme: &Theme) -> Vec<Line<'static>> {
        let wrapped = |text: &str, style: Style| {
            (wrap(&escape(text), cols).into_iter()).map(move |row| Line::styled(row, style))
        };
        if let Some(ReviewError::File(message)) = &self.error {
            return wrapped(message, theme.error).collect();
        }
        let parts = |row: &ReviewRow| {
            [
                (escape(&row.text), Role::Text),
                (escape(&row.muted), Role::Muted),
            ]
        };
        let mut lines: Vec<Line> = (self.rows.iter())
            .map(|row| line(&parts(row), cols, false, theme))
            .collect();
        if !self.notes.is_empty() {
            lines.push(Line::raw(""));
        }
        for note in &self.notes {
            lines.extend(wrapped(note, theme.muted));
        }
        if let Some(ReviewError::Refused(error)) = &self.error {
            lines.push(Line::raw(""));
            lines.extend(wrapped(error, theme.error));
        }
        lines
    }

    /// `y save   e edit   Esc discard`, without `y save` after an error; the discard question;
    /// or `Saving…`.
    fn hint(&self, theme: &Theme) -> Line<'static> {
        if self.saving {
            return Line::styled(SAVING, theme.muted);
        }
        let question = self.form.question();
        let pairs: &[(&str, &str)] = if self.asking {
            &[("", question), ("y", " discards, "), ("n", " keeps")]
        } else if self.error.is_some() {
            &[("e", " edit   "), ("Esc", " discard")]
        } else {
            &[("y", " save   "), ("e", " edit   "), ("Esc", " discard")]
        };
        let spans = pairs.iter().flat_map(|(key, words)| {
            [
                Span::styled(*key, theme.accent),
                Span::styled(*words, theme.text),
            ]
        });
        Line::from(spans.collect::<Vec<_>>())
    }
}
