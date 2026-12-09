//! A command's `Debug`, written by hand so an answer's note never reaches a log: it shows as
//! present or not, as `CalendarRespondRequest` shows only the note's length. Every other
//! command prints as a derived `Debug` would.

use std::fmt;

use rail_core::calendar::model::Answer;

use super::Command;

/// A variant as a derived `Debug` prints it, from its name and its bound fields: `Name { a: .. }`
/// for a struct variant, `Name(..)` for a one-field tuple variant.
macro_rules! derived {
    ($f:ident, $variant:ident { $($field:ident),* }) => {
        $f.debug_struct(stringify!($variant))$(.field(stringify!($field), $field))*.finish()
    };
    ($f:ident, $variant:ident ( $value:ident )) => {
        $f.debug_tuple(stringify!($variant)).field($value).finish()
    };
}

/// `Answer`'s fields, its note as present or not.
fn shown_answer(
    f: &mut fmt::Formatter<'_>,
    answer: &Answer,
    series: bool,
    note: Option<&String>,
) -> fmt::Result {
    let series = &series;
    let has_note = &note.is_some();
    derived!(
        f,
        Answer {
            answer,
            series,
            has_note
        }
    )
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Answer {
                answer,
                series,
                note,
            } => shown_answer(f, answer, *series, note.as_ref()),
            Self::AnswerNote { answer, series } => derived!(f, AnswerNote { answer, series }),
            Self::OpenLink(url) => derived!(f, OpenLink(url)),
            Self::ChooseLink { links, number } => derived!(f, ChooseLink { links, number }),
            Self::OpenHtml(id) => derived!(f, OpenHtml(id)),
            Self::Palette(target) => derived!(f, Palette(target)),
            Self::Retry(row) => derived!(f, Retry(row)),
            Self::Labels { add, remove } => derived!(f, Labels { add, remove }),
            Self::MoveTo(label) => derived!(f, MoveTo(label)),
            Self::Theme(index) => derived!(f, Theme(index)),
            Self::Accent(accent) => derived!(f, Accent(accent)),
            Self::Keymap(index) => derived!(f, Keymap(index)),
            Self::Trust(choice) => derived!(f, Trust(choice)),
            Self::Account(index) => derived!(f, Account(index)),
            Self::DraftRow(index) => derived!(f, DraftRow(index)),
            Self::Snooze { until, said } => derived!(f, Snooze { until, said }),
            Self::OpenAttachment(target) => derived!(f, OpenAttachment(target)),
            Self::SaveAttachment(target) => derived!(f, SaveAttachment(target)),
            Self::SaveAllAttachments(target) => derived!(f, SaveAllAttachments(target)),
            Self::SaveSearch { name } => derived!(f, SaveSearch { name }),
            Self::RenameSearch { index, old, name } => {
                derived!(f, RenameSearch { index, old, name })
            }
            Self::RemoveSearch { index, name } => derived!(f, RemoveSearch { index, name }),
            Self::CleanSplits {
                expected_revision,
                delete_key,
                delete_data,
            } => derived!(
                f,
                CleanSplits {
                    expected_revision,
                    delete_key,
                    delete_data
                }
            ),
            Self::CalendarOff { account } => derived!(f, CalendarOff { account }),
            Self::CalendarGoTo { text } => derived!(f, CalendarGoTo { text }),
            Self::NewEventIn(index) => derived!(f, NewEventIn(index)),
            Self::EditScope(scope) => derived!(f, EditScope(scope)),
            Self::DeleteEvent(scope) => derived!(f, DeleteEvent(scope)),
            Self::EditChange(row) => derived!(f, EditChange(row)),
            Self::Note(answer) => derived!(f, Note(answer)),
            Self::RemoveNew => f.write_str("RemoveNew"),
            Self::ClearFilter => f.write_str("ClearFilter"),
            Self::Trash => f.write_str("Trash"),
            Self::KeepKeymap => f.write_str("KeepKeymap"),
            Self::DiscardDraftRow => f.write_str("DiscardDraftRow"),
            Self::KeepText => f.write_str("KeepText"),
            Self::DiscardUnsaved => f.write_str("DiscardUnsaved"),
            Self::SnoozeReturn => f.write_str("SnoozeReturn"),
        }
    }
}
