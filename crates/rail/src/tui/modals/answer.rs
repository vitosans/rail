//! The answer box: the chosen event, the account's answer, and keys to accept, answer tentative
//! or decline, with or without a note to the organizer, for one occurrence or a repeating
//! event's whole series; or, from mail, an invitation in its own form (`InvitationForm`). Its
//! keys are fixed literals, as every modal's are.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rail_core::calendar::model::Answer;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::confirm::ellipsise;
use super::{Command, ModalOutcome, boxed};
use crate::tui::text::fit;
use crate::tui::theme::Theme;

#[path = "answer_invitation.rs"]
mod invitation;

pub use invitation::{InvitationForm, RecipientBlock};

/// The box's width, its border included.
const ANSWER_WIDTH: u16 = 56;
/// The border's two rows, the blank row above the hint, and the hint.
const FRAME_ROWS: usize = 4;
const TITLE: &str = "Answer";
const HINT: &str = "Esc cancel";
/// The scope row's words for each setting of `series`.
const ONE: &str = "this occurrence";
const SERIES: &str = "the whole series";

/// Which theme role a part of a row is drawn in.
#[derive(Clone, Copy)]
pub(super) enum Role {
    Text,
    Muted,
    Key,
}

/// A row as parts of text, each with its role. The text is already escaped.
pub(super) type Row = Vec<(String, Role)>;

/// Asks how to answer the chosen event or invitation.
pub struct AnswerBox {
    form: Form,
    series: bool,
}

/// What the box answers.
enum Form {
    Event(EventForm),
    Invitation(InvitationForm),
}

/// A calendar event: its summary, the details drawn muted below it (when, calendar, the
/// account's answer), and whether it repeats, which offers the scope switch.
struct EventForm {
    summary: String,
    details: Vec<String>,
    recurring: bool,
}

impl AnswerBox {
    /// `summary` and `details` are already escaped: the summary first, then the details
    /// (when, calendar, the account's answer) drawn muted below it. A repeating event offers
    /// the scope switch, which starts at this occurrence.
    pub fn new(summary: String, details: Vec<String>, recurring: bool) -> Self {
        let event = EventForm {
            summary,
            details,
            recurring,
        };
        Self {
            form: Form::Event(event),
            series: false,
        }
    }

    /// The box for an invitation from mail. The invitation sets what it answers, so there is
    /// no scope switch.
    pub fn invitation(form: InvitationForm) -> Self {
        Self {
            form: Form::Invitation(form),
            series: false,
        }
    }

    /// With Ctrl or Alt held, a key stays: Ctrl-d is the calendar's next period, not a decline.
    /// Shift is how `A`, `T` and `D` come, so it is let through.
    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return ModalOutcome::Stay;
        }
        let KeyCode::Char(c) = key.code else {
            return match key.code {
                KeyCode::Esc => ModalOutcome::Close,
                _ => ModalOutcome::Stay,
            };
        };
        let series = self.series;
        let recurring = matches!(&self.form, Form::Event(event) if event.recurring);
        match c {
            'a' | 't' | 'd' => ModalOutcome::Run(Command::Answer {
                answer: answer_of(c),
                series,
                note: None,
            }),
            'A' | 'T' | 'D' => ModalOutcome::Run(Command::AnswerNote {
                answer: answer_of(c.to_ascii_lowercase()),
                series,
            }),
            's' if recurring => {
                self.series = !self.series;
                ModalOutcome::Stay
            }
            'q' => ModalOutcome::Close,
            _ => ModalOutcome::Stay,
        }
    }

    /// The hint is always the last row inside the box. When the rows do not fit above it, the
    /// blank row before the hint goes first, then rows from the bottom, the last row shown
    /// ending in `…`, as a confirmation cuts. The invitation form cuts in its own order.
    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let mut rows = match &self.form {
            Form::Event(event) => event.rows(self.series),
            Form::Invitation(form) => return form.render(frame, area, theme),
        };
        let height = u16::try_from(rows.len() + FRAME_ROWS).unwrap_or(u16::MAX);
        let inner = boxed(frame, area, ANSWER_WIDTH, height, TITLE, theme);
        let cols = usize::from(inner.width);
        let above = usize::from(inner.height.saturating_sub(1));
        let cut = rows.len() > above;
        rows.truncate(above);
        let last = rows.len().saturating_sub(1);
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| line(row, cols, cut && i == last, theme))
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        render_hint(frame, inner, theme);
    }
}

impl EventForm {
    /// The rows above the blank row and the hint; the scope row, for a repeating event, says
    /// what `series` answers.
    fn rows(&self, series: bool) -> Vec<Row> {
        let mut rows = vec![vec![(self.summary.clone(), Role::Text)]];
        rows.extend(self.details.iter().map(|d| vec![(d.clone(), Role::Muted)]));
        rows.push(Vec::new());
        rows.push(answer_keys());
        rows.push(note_keys());
        if self.recurring {
            let scope = if series { SERIES } else { ONE };
            rows.push(keyed(&[("s", &format!(" answer for: {scope}"))]));
        }
        rows
    }
}

/// `a accept   t tentative   d decline`.
fn answer_keys() -> Row {
    keyed(&[
        ("a", " accept   "),
        ("t", " tentative   "),
        ("d", " decline"),
    ])
}

/// `A, T or D: the same, with a note`.
fn note_keys() -> Row {
    keyed(&[("A", ", "), ("T", " or "), ("D", ": the same, with a note")])
}

/// The hint on the last row of `inner`.
fn render_hint(frame: &mut Frame, inner: Rect, theme: &Theme) {
    let hint = Rect {
        y: inner.y + inner.height.saturating_sub(1),
        height: inner.height.min(1),
        ..inner
    };
    let hint_row = vec![(HINT.to_string(), Role::Muted)];
    let hint_line = line(&hint_row, usize::from(inner.width), false, theme);
    frame.render_widget(Paragraph::new(hint_line), hint);
}

/// The answer a lower-case key letter stands for.
fn answer_of(c: char) -> Answer {
    match c {
        't' => Answer::Tentative,
        'd' => Answer::Declined,
        _ => Answer::Accepted,
    }
}

/// A row of key letters, each followed by its words.
pub(super) fn keyed(pairs: &[(&str, &str)]) -> Row {
    pairs
        .iter()
        .flat_map(|(letter, words)| {
            [
                ((*letter).to_string(), Role::Key),
                ((*words).to_string(), Role::Text),
            ]
        })
        .collect()
}

/// `row` in `cols` columns, cut as `text::fit` cuts it, or ending in `…` when rows below it
/// were left out; each part keeps its role's style, the `…` its last drawn part's, or the
/// row's first role, muted for an empty row, when no part was drawn.
pub(super) fn line(
    row: &[(String, Role)],
    cols: usize,
    more: bool,
    theme: &Theme,
) -> Line<'static> {
    let whole: String = row.iter().map(|(text, _)| text.as_str()).collect();
    let shown = if more {
        ellipsise(&whole, cols)
    } else {
        fit(&whole, cols)
    };
    let kept = if shown == whole {
        whole.len()
    } else {
        shown.len().saturating_sub("…".len())
    };
    let mut spans = Vec::new();
    let mut at = 0;
    let mut last = row
        .first()
        .map_or(theme.muted, |(_, role)| style_of(*role, theme));
    for (text, role) in row {
        let style = style_of(*role, theme);
        let (start, end) = (at.min(kept), (at + text.len()).min(kept));
        if start < end {
            spans.push(Span::styled(shown[start..end].to_string(), style));
            last = style;
        }
        at += text.len();
    }
    if kept < shown.len() {
        spans.push(Span::styled(shown[kept..].to_string(), last));
    }
    Line::from(spans)
}

fn style_of(role: Role, theme: &Theme) -> Style {
    match role {
        Role::Text => theme.text,
        Role::Muted => theme.muted,
        Role::Key => theme.accent,
    }
}
