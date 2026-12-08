//! The box the calendar's `a` opens, with nothing chosen, on a day that has kept notes: which
//! note to write, the day's own note first, then each note kept from an event no longer in
//! Rail. It takes plain text and escapes it as it draws. Its keys are fixed literals, as every
//! modal's are.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::event_boxes::held;
use super::{Command, ModalOutcome, NoteAnswer, boxed};
use crate::tui::text::{escape, expand_tabs, fit, pad, width};
use crate::tui::theme::Theme;

/// The box's width, its border included.
pub(super) const NOTE_CHOICE_WIDTH: u16 = 56;
/// The border's two rows, the blank row above the hint, and the hint.
const FRAME_ROWS: usize = 4;
/// The first row's words, before the day's note or what is known of it.
const DAY_NOTE: &str = "The note for this day";
const NONE_YET: &str = " (none yet)";
/// After the first line of a note that has more.
const MORE: &str = " …";
/// After a kept note's title, as the day's list marks it.
const NOT_IN_RAIL: &str = " (not in Rail now)";
const ELLIPSIS: &str = "…";
const HINT: &str = "Enter edit   j/k move   Esc cancel";

/// The first row: what is known of the day's own note.
pub enum DayRow {
    /// The day's note: its first line, and whether more follows it.
    Note { first: String, more: bool },
    /// The day has no note.
    NoneYet,
    /// The notes were not read: whether the day has a note is not known.
    NotRead,
}

/// A kept note's row: when its event started (`11:00`, `all day`) and the event's title.
pub struct KeptRow {
    pub when: String,
    pub title: String,
}

/// Which of a day's notes `a` writes.
pub struct NoteChoice {
    title: String,
    day: DayRow,
    kept: Vec<KeptRow>,
    cursor: usize,
    /// The first row the last drawing showed. Drawing moves it and only borrows the box, so it
    /// is a `Cell`, as `ScrollBox`'s offset is.
    first: Cell<usize>,
}

impl NoteChoice {
    /// A box called `title` over `day`'s row, then `kept`'s rows in their order, all plain
    /// text. It opens on the first row.
    pub fn new(title: String, day: DayRow, kept: Vec<KeptRow>) -> Self {
        Self {
            title,
            day,
            kept,
            cursor: 0,
            first: Cell::new(0),
        }
    }

    /// `j`/`down` and `k`/`up` move, stopping at the ends; `Enter` chooses the cursor's row;
    /// `Esc` or `q` close. Any other key, or one with Ctrl or Alt held, stays.
    pub(super) fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        if held(key) {
            return ModalOutcome::Stay;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                self.cursor = (self.cursor + 1).min(self.kept.len());
                ModalOutcome::Stay
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.cursor = self.cursor.saturating_sub(1);
                ModalOutcome::Stay
            }
            KeyCode::Enter => ModalOutcome::Run(Command::Note(NoteAnswer::Choose(self.cursor))),
            KeyCode::Esc | KeyCode::Char('q') => ModalOutcome::Close,
            _ => ModalOutcome::Stay,
        }
    }

    /// The box is as tall as its rows plus its frame, at most the screen. The hint is always
    /// the last row inside; when the rows do not fit above it, the blank row goes first, then
    /// the rows scroll, as Rail's lists do, only when the cursor would leave them.
    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let count = self.kept.len() + 1;
        let height = u16::try_from(count + FRAME_ROWS).unwrap_or(u16::MAX);
        let inner = boxed(frame, area, NOTE_CHOICE_WIDTH, height, &self.title, theme);
        let cols = usize::from(inner.width);
        let above = usize::from(inner.height.saturating_sub(1));
        let shown = count.min(above);
        let first = self.first_shown(count, shown);
        let mut lines: Vec<Line> = (first..first + shown)
            .map(|row| self.line(row, cols, theme))
            .collect();
        lines.resize(above, Line::default());
        lines.push(Line::styled(fit(HINT, cols), theme.muted));
        frame.render_widget(Paragraph::new(lines), inner);
    }

    /// The first row to show when `shown` of the `count` rows fit: the last drawing's, moved
    /// just enough that the cursor's row shows and no empty row follows the last row, so a
    /// taller area pulls the view back up. With no room for a row it stays as it was.
    fn first_shown(&self, count: usize, shown: usize) -> usize {
        if shown == 0 {
            return self.first.get();
        }
        let lowest = (self.cursor + 1).saturating_sub(shown);
        let moved = self.first.get().max(lowest);
        let first = moved.min(self.cursor).min(count - shown);
        self.first.set(first);
        first
    }

    /// Row `row` in `cols` columns, `selected` across the whole row at the cursor.
    fn line(&self, row: usize, cols: usize, theme: &Theme) -> Line<'static> {
        let text = match row.checked_sub(1) {
            None => day_text(&self.day, cols),
            Some(at) => self
                .kept
                .get(at)
                .map(|kept| kept_text(kept, cols))
                .unwrap_or_default(),
        };
        let style = if row == self.cursor {
            theme.selected
        } else {
            theme.text
        };
        Line::styled(pad(&text, cols), style)
    }
}

/// `The note for this day: <first line>`, ` …` after it when more follows, or what is known
/// of it, escaped and cut to `cols`.
fn day_text(day: &DayRow, cols: usize) -> String {
    let whole = match day {
        DayRow::Note { first, more } => {
            let more = if *more { MORE } else { "" };
            format!("{DAY_NOTE}: {}{more}", escape(&expand_tabs(first)))
        }
        DayRow::NoneYet => format!("{DAY_NOTE}{NONE_YET}"),
        DayRow::NotRead => DAY_NOTE.to_string(),
    };
    fit(&whole, cols)
}

/// `11:00 Vendor sync (not in Rail now)`: the title escaped and cut so the time and the mark
/// stay, or the whole row cut when not one character of the title would show.
fn kept_text(kept: &KeptRow, cols: usize) -> String {
    let lead = format!("{} ", escape(&kept.when));
    let title = escape(&kept.title);
    let room = cols.checked_sub(width(&lead) + width(NOT_IN_RAIL));
    match room.map(|room| fit(&title, room)) {
        Some(cut) if !cut.is_empty() && cut != ELLIPSIS => format!("{lead}{cut}{NOT_IN_RAIL}"),
        _ => fit(&format!("{lead}{title}{NOT_IN_RAIL}"), cols),
    }
}
