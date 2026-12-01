//! A change the user makes to a calendar, as the calendar outbox queues it until the account's
//! calendar task sends it. The change is stored as its JSON, so its serde form is the outbox's
//! `payload` column.

use serde::{Deserialize, Serialize};

use super::model::Answer;

/// One queued change. Its JSON names the kind in a `kind` field, as the outbox's `kind` column
/// does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CalendarChange {
    /// Answer an invitation.
    Respond {
        answer: Answer,
        /// The note sent with the answer, as the user wrote it.
        comment: Option<String>,
        /// Tell the organizer.
        notify: bool,
    },
}

/// What a change covers: the one occurrence acted on, or every occurrence of its series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeScope {
    One,
    Series,
}

impl ChangeScope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Series => "series",
        }
    }

    /// The scope a stored value names; `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "one" => Some(Self::One),
            "series" => Some(Self::Series),
            _ => None,
        }
    }
}
