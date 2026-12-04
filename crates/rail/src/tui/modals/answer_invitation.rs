//! The answer box's invitation form, for an invitation answered from mail: the event form's
//! rows with the organizer in place of the calendar and no scope switch, then the notes the
//! reader shows about what the answer goes to, and the block saying where an emailed answer
//! goes or why the answer may not reach the organizer. On a screen shorter than the box, rows
//! go in a set order (`Keep`): the block's address or warning and the hint go last of all, so
//! the address is never left out while a row above it is drawn.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::{ANSWER_WIDTH, Role, Row, TITLE, answer_keys, line, note_keys, render_hint};
use crate::tui::modals::boxed;
use crate::tui::text::wrap;
use crate::tui::theme::Theme;

/// The border's two rows and the hint.
const FRAME_ROWS: usize = 3;
/// Leads the address an answer is emailed to.
const EMAIL_LEAD: &str = "If Google Calendar does not have this event, Rail emails your answer \
                          to:";

/// What the box shows for an invitation. Every text is already escaped.
pub struct InvitationForm {
    pub summary: String,
    /// When the meeting takes place, in the calendar's words.
    pub when: Option<String>,
    /// `Organizer: <address>`, wrapped, never cut.
    pub organizer: Option<String>,
    /// `Your answer: <words>`.
    pub answer: String,
    /// What the reader shows about what the answer goes to: the stored event, when it reads
    /// otherwise than the email, and the warning about an organizer the receiving server did
    /// not verify.
    pub notes: Vec<String>,
    pub block: Option<RecipientBlock>,
}

/// Where an answer may go.
pub enum RecipientBlock {
    /// Rail emails the answer to this address when Google Calendar does not have the event.
    Email(String),
    /// Why the answer may not reach the organizer.
    Warning(String),
}

/// How long a part of the box stays on a short screen: the first goes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Keep {
    NoteKeys,
    /// The blank row under the answer.
    Gap,
    Answer,
    When,
    Organizer,
    /// The blank row above the hint.
    HintGap,
    Summary,
    Keys,
    /// The words before the address, dropped from the top.
    Lead,
    Notes,
    /// The address or the warning: cut from the bottom only when nothing else is left.
    Block,
}

/// Rows that come and go together, in the order they are drawn.
struct Part {
    rows: Vec<Row>,
    keep: Keep,
}

impl Part {
    fn one(text: &str, role: Role, keep: Keep) -> Self {
        Self {
            rows: vec![vec![(text.to_string(), role)]],
            keep,
        }
    }

    fn wrapped(texts: &[&str], cols: usize, role: Role, keep: Keep) -> Self {
        let rows = texts.iter().flat_map(|text| wrap(text, cols));
        Self {
            rows: rows.map(|row| vec![(row, role)]).collect(),
            keep,
        }
    }

    fn blank(keep: Keep) -> Self {
        Self {
            rows: vec![Vec::new()],
            keep,
        }
    }
}

impl InvitationForm {
    /// As tall as its rows, `Organizer`, the notes and the block wrapped to the box's width, at
    /// most the screen; the hint is always the last row inside it.
    pub(super) fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        let wrap_cols = usize::from(area.width.min(ANSWER_WIDTH).saturating_sub(2)).max(1);
        let parts = self.parts(wrap_cols);
        let rows: usize = parts.iter().map(|part| part.rows.len()).sum();
        let height = u16::try_from(rows + FRAME_ROWS).unwrap_or(u16::MAX);
        let inner = boxed(frame, area, ANSWER_WIDTH, height, TITLE, theme);
        let cols = usize::from(inner.width);
        let room = usize::from(inner.height.saturating_sub(1));
        let lines: Vec<Line> = (cut_to(parts, room).iter())
            .map(|(row, more)| line(row, cols, *more, theme))
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
        render_hint(frame, inner, theme);
    }

    /// Every part above the hint, in drawing order, wrapped to `cols`.
    fn parts(&self, cols: usize) -> Vec<Part> {
        let mut parts = vec![Part::one(&self.summary, Role::Text, Keep::Summary)];
        parts.extend((self.when.as_deref()).map(|when| Part::one(when, Role::Muted, Keep::When)));
        let organizer = self.organizer.as_deref();
        parts.extend(organizer.map(|o| Part::wrapped(&[o], cols, Role::Muted, Keep::Organizer)));
        parts.push(Part::one(&self.answer, Role::Muted, Keep::Answer));
        parts.push(Part::blank(Keep::Gap));
        let keys = |row: Row, keep| Part {
            rows: vec![row],
            keep,
        };
        parts.push(keys(answer_keys(), Keep::Keys));
        parts.push(keys(note_keys(), Keep::NoteKeys));
        let notes: Vec<&str> = self.notes.iter().map(String::as_str).collect();
        parts.push(Part::wrapped(&notes, cols, Role::Muted, Keep::Notes));
        match &self.block {
            Some(RecipientBlock::Email(address)) => {
                parts.push(Part::wrapped(&[EMAIL_LEAD], cols, Role::Text, Keep::Lead));
                parts.push(Part::wrapped(&[address], cols, Role::Text, Keep::Block));
            }
            Some(RecipientBlock::Warning(words)) => {
                parts.push(Part::wrapped(&[words], cols, Role::Text, Keep::Block));
            }
            None => {}
        }
        parts.push(Part::blank(Keep::HintGap));
        parts
    }
}

/// `parts` cut to `room` rows, each with whether it ends in `…`. Rows go part by part in
/// `Keep` order. A part that keeps some of its rows loses its last ones, the last it keeps
/// ending in `…`; the lead-in loses its first ones, so what is left runs into the address.
fn cut_to(parts: Vec<Part>, room: usize) -> Vec<(Row, bool)> {
    let total: usize = parts.iter().map(|part| part.rows.len()).sum();
    let mut over = total.saturating_sub(room);
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| parts[i].keep);
    let mut cuts = vec![0; parts.len()];
    for i in order {
        cuts[i] = over.min(parts[i].rows.len());
        over -= cuts[i];
    }
    (parts.into_iter().zip(cuts))
        .flat_map(|(part, cut)| shown(part, cut))
        .collect()
}

/// What is left of `part` with `cut` of its rows gone.
fn shown(part: Part, cut: usize) -> Vec<(Row, bool)> {
    if part.keep == Keep::Lead {
        return part
            .rows
            .into_iter()
            .skip(cut)
            .map(|row| (row, false))
            .collect();
    }
    let kept = part.rows.len() - cut;
    (part.rows.into_iter().take(kept).enumerate())
        .map(|(i, row)| (row, cut > 0 && i + 1 == kept))
        .collect()
}
