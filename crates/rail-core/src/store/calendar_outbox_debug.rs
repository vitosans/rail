//! The calendar outbox writes' `Debug`, which never shows a client token: a token proves a
//! front end queued a row, so undo and retry take it. Ids, the new row's own `Debug` (which
//! hides the event's text) and the failure stand in its place.

use std::fmt;

use super::calendar_outbox::CalendarOutboxWrite;

impl fmt::Debug for CalendarOutboxWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undo { rows } => {
                let rows: Vec<i64> = rows.iter().map(|row| row.row).collect();
                f.debug_struct("Undo").field("rows", &rows).finish()
            }
            Self::Retry { id, .. } => f
                .debug_struct("Retry")
                .field("id", id)
                .finish_non_exhaustive(),
            Self::Replace { new, replaces } => f
                .debug_struct("Replace")
                .field("new", new)
                .field("replaces", &replaces.row)
                .finish(),
            _ => self.fmt_untokened(f),
        }
    }
}

impl CalendarOutboxWrite {
    /// The writes that carry no token, field by field.
    fn fmt_untokened(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enqueue(new) => f.debug_tuple("Enqueue").field(new).finish(),
            Self::Claim { account_id } => f
                .debug_struct("Claim")
                .field("account_id", account_id)
                .finish(),
            Self::Recover { account_id } => f
                .debug_struct("Recover")
                .field("account_id", account_id)
                .finish(),
            Self::Sent { id, found } => f
                .debug_struct("Sent")
                .field("id", id)
                .field("found", found)
                .finish(),
            Self::Fail {
                id,
                failure,
                found,
                doubt,
            } => f
                .debug_struct("Fail")
                .field("id", id)
                .field("failure", failure)
                .field("found", found)
                .field("doubt", doubt)
                .finish(),
            Self::Release { id, found, doubt } => f
                .debug_struct("Release")
                .field("id", id)
                .field("found", found)
                .field("doubt", doubt)
                .finish(),
            Self::Undo { .. } | Self::Retry { .. } | Self::Replace { .. } => f.write_str(".."),
        }
    }
}
