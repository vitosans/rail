//! The small boxes the calendar's `e` and `x` open: the scope box, which asks whether an edit
//! of a repeating event is for this occurrence or the whole series, and the delete box, which
//! asks before an event is deleted, or before a new event Rail has not sent yet is taken back.
//! They take plain text and escape it as they draw. Their keys are fixed literals, as every
//! modal's are.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::ops::WriteScope;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::answer::{Role, Row, keyed, line};
use super::{Command, ModalOutcome, boxed};
use crate::tui::text::escape;
use crate::tui::theme::Theme;

/// The boxes' width, their border included: the answer box's.
const BOX_WIDTH: u16 = 56;
/// The border's two rows, the blank row above the hint, and the hint.
const FRAME_ROWS: usize = 4;
/// The scope row's words for each setting of `series`.
const ONE: &str = "this occurrence";
const SERIES: &str = "the whole series";

/// Asks whether `e` on a repeating event edits this occurrence or the whole series.
pub struct ScopeBox {
    summary: String,
    details: Vec<String>,
    series: bool,
}

impl ScopeBox {
    /// A box over the event called `summary`, with `details` (its when line) muted below it,
    /// both plain text. It starts at this occurrence.
    pub fn new(summary: String, details: Vec<String>) -> Self {
        Self {
            summary,
            details,
            series: false,
        }
    }

    /// `Enter` or `e` edits for the scope shown, `s` switches it, and `Esc` or `q` close. A key
    /// with Ctrl or Alt held stays.
    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if held(key) {
            return ModalOutcome::Stay;
        }
        match key.code {
            KeyCode::Enter | KeyCode::Char('e') => {
                ModalOutcome::Run(Command::EditScope(scope_of(self.series)))
            }
            KeyCode::Char('s') => {
                self.series = !self.series;
                ModalOutcome::Stay
            }
            KeyCode::Esc | KeyCode::Char('q') => ModalOutcome::Close,
            _ => ModalOutcome::Stay,
        }
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let mut rows = head(&self.summary, &self.details);
        rows.push(Vec::new());
        rows.push(scope_row("edit", self.series));
        let hint = keyed(&[("Enter", " edit   "), ("Esc", " cancel")]);
        draw(frame, area, "Edit a repeating event", rows, &hint, theme);
    }
}

/// Asks before `x` deletes an event, or takes back a new event Rail has not sent yet.
pub struct DeleteBox {
    summary: String,
    details: Vec<String>,
    form: DeleteForm,
    series: bool,
}

/// What the delete box would remove.
#[derive(Clone, Copy)]
enum DeleteForm {
    /// A stored event; a repeating one offers the scope switch.
    Stored { recurring: bool },
    /// A new event not sent yet: there is no scope, and yes takes it back.
    New,
}

impl DeleteBox {
    /// A box over the stored event called `summary`, with `details` (when, calendar, who is
    /// told) muted below it, all plain text. A repeating event offers the scope switch, which
    /// starts at this occurrence.
    pub fn new(summary: String, details: Vec<String>, recurring: bool) -> Self {
        Self {
            summary,
            details,
            form: DeleteForm::Stored { recurring },
            series: false,
        }
    }

    /// A box over a new event Rail has not sent yet, with `details` muted below it.
    pub fn provisional(summary: String, details: Vec<String>) -> Self {
        Self {
            summary,
            details,
            form: DeleteForm::New,
            series: false,
        }
    }

    /// `y`, `Y` or `Enter` delete (or take back the new event), `n`, `N`, `q` or `Esc` keep it,
    /// and `s` switches the scope of a repeating event. A key with Ctrl or Alt held stays.
    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if held(key) {
            return ModalOutcome::Stay;
        }
        match key.code {
            KeyCode::Enter | KeyCode::Char('y' | 'Y') => ModalOutcome::Run(self.command()),
            KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => ModalOutcome::Close,
            KeyCode::Char('s') if self.switches() => {
                self.series = !self.series;
                ModalOutcome::Stay
            }
            _ => ModalOutcome::Stay,
        }
    }

    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let mut rows = head(&self.summary, &self.details);
        if self.switches() {
            rows.push(Vec::new());
            rows.push(scope_row("delete", self.series));
        }
        let (title, yes) = match self.form {
            DeleteForm::Stored { .. } => ("Delete event", " delete   "),
            DeleteForm::New => ("Remove the new event", " remove   "),
        };
        let hint = keyed(&[("y", yes), ("n", " or "), ("Esc", " keep")]);
        draw(frame, area, title, rows, &hint, theme);
    }

    /// Only a stored repeating event has the scope switch.
    fn switches(&self) -> bool {
        matches!(self.form, DeleteForm::Stored { recurring: true })
    }

    fn command(&self) -> Command {
        match self.form {
            DeleteForm::Stored { .. } => Command::DeleteEvent(scope_of(self.series)),
            DeleteForm::New => Command::RemoveNew,
        }
    }
}

/// Ctrl or Alt is held: such a key belongs to the screen, not the box.
pub(super) fn held(key: KeyEvent) -> bool {
    key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn scope_of(series: bool) -> WriteScope {
    if series {
        WriteScope::Series
    } else {
        WriteScope::One
    }
}

/// The summary as text, then each detail muted, both escaped.
fn head(summary: &str, details: &[String]) -> Vec<Row> {
    let mut rows = vec![vec![(escape(summary), Role::Text)]];
    rows.extend(
        details
            .iter()
            .map(|detail| vec![(escape(detail), Role::Muted)]),
    );
    rows
}

/// `s edit: this occurrence`, or `s delete: the whole series`.
fn scope_row(verb: &str, series: bool) -> Row {
    let scope = if series { SERIES } else { ONE };
    keyed(&[("s", &format!(" {verb}: {scope}"))])
}

/// The box over `rows`, a blank row, and `hint`, which is always the last row inside. When the
/// rows do not fit above the hint, the blank row goes first, then rows from the bottom, the
/// last row shown ending in `…`, as the answer box cuts.
fn draw(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    mut rows: Vec<Row>,
    hint: &[(String, Role)],
    theme: &Theme,
) {
    let height = u16::try_from(rows.len() + FRAME_ROWS).unwrap_or(u16::MAX);
    let inner = boxed(frame, area, BOX_WIDTH, height, title, theme);
    let cols = usize::from(inner.width);
    let above = usize::from(inner.height.saturating_sub(1));
    let cut = rows.len() > above;
    rows.truncate(above);
    let last = rows.len().saturating_sub(1);
    let lines: Vec<Line> = (rows.iter().enumerate())
        .map(|(i, row)| line(row, cols, cut && i == last, theme))
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
    let hint_area = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: inner.height.min(1),
        ..inner
    };
    frame.render_widget(Paragraph::new(line(hint, cols, false, theme)), hint_area);
}
