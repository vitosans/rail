//! Where the cursor sits in a message, kept across a re-read: in its head (the title or card
//! line, the header fields, the rule and the gap), on its invitation's rows, or in what follows
//! them (the body on), each as an offset from where that part starts. A re-read that adds or
//! drops an invitation row so leaves a cursor in the body on the same body line, and one on the
//! rows on the rows.

use super::lines::{LineKind, ReaderLine};
use super::{start_of, starts};

/// The cursor's place in its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Spot {
    /// Lines from the message's start line.
    Head(usize),
    /// Rows from the invitation's first row.
    Rows(usize),
    /// Lines from the first line after the head and the rows.
    Body(usize),
}

/// The lines of `message` in `lines`: where it starts, where its invitation's rows start, where
/// they end (the body's start; both the same without rows), and where the next message starts.
struct Parts {
    start: usize,
    rows: usize,
    body: usize,
    end: usize,
}

impl Parts {
    fn of(lines: &[ReaderLine], message: usize) -> Option<Self> {
        let start = start_of(lines, message)?;
        let end = (starts(lines).into_iter())
            .find(|&at| at > start)
            .unwrap_or(lines.len());
        let rows = start + lines[start..end].iter().take_while(|l| in_head(l)).count();
        let body = rows + lines[rows..end].iter().take_while(|l| in_rows(l)).count();
        Some(Self {
            start,
            rows,
            body,
            end,
        })
    }
}

/// A line of a message's head: its title or card line, its preview, a header field, the rule
/// under the title block, the gap.
fn in_head(line: &ReaderLine) -> bool {
    matches!(
        line.kind,
        LineKind::Title { .. }
            | LineKind::Card { .. }
            | LineKind::Preview { .. }
            | LineKind::Field { .. }
            | LineKind::Rule
            | LineKind::Gap
    )
}

fn in_rows(line: &ReaderLine) -> bool {
    matches!(line.kind, LineKind::Invitation { .. })
}

impl Spot {
    /// Where line `at` of `message` sits in it; `None` when the message is not drawn.
    pub(super) fn of(lines: &[ReaderLine], message: usize, at: usize) -> Option<Self> {
        let parts = Parts::of(lines, message)?;
        Some(if at < parts.rows {
            Self::Head(at.saturating_sub(parts.start))
        } else if at < parts.body {
            Self::Rows(at - parts.rows)
        } else {
            Self::Body(at - parts.body)
        })
    }

    /// The line this place is on in `message` now, kept inside the message's lines, and a row
    /// kept on the rows while there are any; `None` when the message is not drawn.
    pub(super) fn line(self, lines: &[ReaderLine], message: usize) -> Option<usize> {
        let parts = Parts::of(lines, message)?;
        let last = parts.end.saturating_sub(1).max(parts.start);
        let at = match self {
            Self::Head(offset) => parts.start + offset,
            Self::Rows(offset) if parts.body > parts.rows => {
                (parts.rows + offset).min(parts.body - 1)
            }
            Self::Rows(_) => parts.rows,
            Self::Body(offset) => parts.body + offset,
        };
        Some(at.min(last))
    }
}
