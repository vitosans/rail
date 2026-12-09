//! The one optional modal over the mail screen: confirmations, the link number prompt, the
//! attachment list, the filter line, the palette, the label and theme pickers, help and `:errors`;
//! the answer box, over the calendar and over an invitation in mail's reader.
//! Modal keys are fixed (Enter, Esc, `y`/`n`, arrows): they are not keymap actions.

pub mod answer;
#[cfg(test)]
mod answer_invitation_tests;
#[cfg(test)]
mod answer_tests;
pub mod attachments;
mod command_debug;
#[cfg(test)]
mod command_debug_tests;
pub mod confirm;
pub mod errors;
#[cfg(test)]
mod errors_tests;
pub mod event_boxes;
#[cfg(test)]
mod event_boxes_tests;
pub mod event_review;
#[cfg(test)]
mod event_tests;
pub mod filter;
pub mod help;
pub mod note_choice;
#[cfg(test)]
mod note_choice_tests;
pub mod palette;
pub mod picker;
pub mod prompt;
mod scroll;
pub mod sign_in;
mod split_cleanup;
#[cfg(test)]
mod split_cleanup_tests;
#[cfg(test)]
mod tests;

use crossterm::event::KeyEvent;
use rail_core::config::FieldKeys;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::widgets::{Block, Borders, Clear};
use url::Url;

pub use answer::{AnswerBox, InvitationForm, RecipientBlock};
pub use attachments::{AttachmentList, AttachmentRow, AttachmentTarget};
pub use confirm::{Confirm, LinkPrompt, link_confirm, refused_link};
pub use errors::{Check, ErrorList, ErrorRow};
pub use event_boxes::{DeleteBox, ScopeBox};
pub use event_review::{EventReview, ReviewKey};
pub use filter::FilterLine;
pub use help::Help;
pub use note_choice::{DayRow, KeptRow, NoteChoice};
pub use palette::{Palette, PaletteEntry, Target};
#[cfg(test)]
pub use picker::PICKER_WIDTH;
pub use picker::{AccentAnswer, Picker, PickerItem, PickerKind, TrustChoice};
pub use prompt::TextPrompt;
pub use sign_in::{SignIn, SignInKey};
pub use split_cleanup::SplitCleanup;

use crate::tui::theme::Theme;

/// What a modal asks the screen to do once it closes. Its `Debug` (`command_debug.rs`) shows
/// an answer's note as present or not, never its words.
#[derive(Clone, PartialEq, Eq)]
pub enum Command {
    CleanSplits {
        expected_revision: rail_core::splits::ConfigRevision,
        delete_key: bool,
        delete_data: bool,
    },
    OpenLink(Url),
    /// Show the address of link `number` (of `links`) for confirmation.
    ChooseLink {
        links: Vec<String>,
        number: usize,
    },
    /// Open the message with this id in the browser, once confirmed.
    OpenHtml(i64),
    /// `Esc` in the filter line: drop the filter.
    ClearFilter,
    /// Run what a palette entry stands for.
    Palette(Target),
    /// A thread-action confirmation was answered yes: apply the pending action.
    Trash,
    /// Send this failed outbox row again.
    Retry(rail_core::ops::RowToken),
    /// The label picker's answer: labels to add and to remove.
    Labels {
        add: Vec<i64>,
        remove: Vec<i64>,
    },
    /// The move picker's answer: the label folder to move to.
    MoveTo(i64),
    /// `:theme`'s answer: an index into `theme::scheme::schemes()`, or `None` for Rail's default.
    Theme(Option<usize>),
    /// `:accent`'s answer.
    Accent(AccentAnswer),
    /// `:keymap`'s answer: an index into `KeymapPreset::ALL`.
    Keymap(usize),
    /// The `I` chooser's answer: the sender or their domain.
    Trust(TrustChoice),
    /// "Keep these keys?" was answered yes: save the preset being tried.
    KeepKeymap,
    /// The account picker's answer: write a new message from account `n` (its position).
    Account(usize),
    /// The drafts picker's answer: open the row at this position.
    DraftRow(usize),
    /// The Drafts folder's discard question was answered yes.
    DiscardDraftRow,
    /// "Keep what you wrote?" was answered yes: use the text the editor left.
    KeepText,
    /// "Discard the unsaved changes?" was answered yes: close the composer.
    DiscardUnsaved,
    /// The snooze chooser's answer: snooze its threads until `until` (Unix seconds); `said` is
    /// the text typed for it, which the chooser offers again as "Last used".
    Snooze {
        until: i64,
        said: Option<String>,
    },
    /// The snooze chooser's "Return to inbox now": put its snoozed threads back.
    SnoozeReturn,
    /// Open this attachment with the system opener, asking first once a session. From the
    /// list's `Enter`/`o`, and from the question's own yes.
    OpenAttachment(AttachmentTarget),
    /// Save this attachment alone (the list's `s`, and an `Enter` on a type Rail does not
    /// open).
    SaveAttachment(AttachmentTarget),
    /// Save every attachment of this part's message (the list's `S`).
    SaveAllAttachments(AttachmentTarget),
    /// The name prompt's answer: save the filter in force as a search called `name`.
    SaveSearch {
        name: String,
    },
    /// The name prompt's answer: the saved search `old` — at `index` when the prompt opened —
    /// is renamed to `name`. The old name travels with the index because the list can be
    /// replaced under an open prompt, and an index resolved at `Enter` time would then name a
    /// different search.
    RenameSearch {
        index: usize,
        old: String,
        name: String,
    },
    /// The removal question was answered yes for the saved search `name`, at `index` when the
    /// question was asked. Both are carried for the reason `RenameSearch` gives.
    RemoveSearch {
        index: usize,
        name: String,
    },
    /// The calendar's off question was answered yes for `account`.
    CalendarOff {
        account: String,
    },
    /// The calendar's go-to prompt's answer: the day `text` names, read again at `Enter`.
    CalendarGoTo {
        text: String,
    },
    /// The calendar picker's answer: add the new event to calendar `n` (its position).
    NewEventIn(usize),
    /// The answer box's answer for the chosen event, or the note prompt's after it: `series`
    /// answers a repeating event's whole series; `note` goes to the organizer.
    Answer {
        answer: rail_core::calendar::model::Answer,
        series: bool,
        note: Option<String>,
    },
    /// The answer box's `A`, `T` or `D`: ask for the note to send with this answer.
    AnswerNote {
        answer: rail_core::calendar::model::Answer,
        series: bool,
    },
    /// The scope box's answer: edit the event it was opened on, for this scope.
    EditScope(rail_core::ops::WriteScope),
    /// The delete box's answer: delete the event it was opened on, for this scope.
    DeleteEvent(rail_core::ops::WriteScope),
    /// The box over a new event not sent yet was answered yes: take that event back.
    RemoveNew,
    /// `e` on a `:errors` entry: open this failed change again.
    EditChange(rail_core::ops::RowToken),
    /// A note box's yes, or the note chooser's row.
    Note(NoteAnswer),
}

/// Which note box was answered yes: Remove note, The note changed (save over it), The note was
/// removed (save as a new note), Keep what you wrote? and Edit again? (open the same file); or
/// the row of the note chooser that `Enter` chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteAnswer {
    Remove,
    Overwrite,
    SaveAsNew,
    Keep,
    EditAgain,
    Choose(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalOutcome {
    Stay,
    Close,
    /// The filter text changed; the line stays open.
    Typed(String),
    Run(Command),
    /// The highlight moved in a picker that previews: apply `Command` without keeping it.
    Preview(Command),
}

pub enum Modal {
    SplitCleanup(SplitCleanup),
    Confirm(Confirm),
    LinkNumber(LinkPrompt),
    Attachments(AttachmentList),
    Filter(FilterLine),
    Palette(Palette),
    Picker(Picker),
    Help(Help),
    Errors(ErrorList),
    /// The one-line prompt behind `S`, `r` and the calendar's `g d`.
    Prompt(TextPrompt),
    /// The calendar's `y`.
    Answer(AnswerBox),
    /// The calendar's `e` on a repeating event.
    Scope(ScopeBox),
    /// The calendar's `x`.
    Delete(DeleteBox),
    /// The calendar's `a` on a day with kept notes.
    NoteChoice(NoteChoice),
}

impl Modal {
    pub fn key(&mut self, key: KeyEvent) -> ModalOutcome {
        match self {
            Self::Answer(answer) => answer.key(key),
            Self::Scope(scope) => scope.key(key),
            Self::Delete(delete) => delete.key(key),
            Self::NoteChoice(choice) => choice.key(key),
            Self::SplitCleanup(cleanup) => cleanup.key(key),
            Self::Confirm(confirm) => confirm.key(key),
            Self::LinkNumber(prompt) => prompt.key(key),
            Self::Attachments(list) => list.key(key),
            Self::Filter(line) => line.key(key),
            Self::Palette(palette) => palette.key(key),
            Self::Picker(picker) => picker.key(key),
            Self::Help(help) => help.key(key),
            Self::Errors(list) => list.key(key),
            Self::Prompt(prompt) => prompt.key(key),
        }
    }

    /// Hand the modal's text field `general.field_keys`, before a key; the other modals
    /// have no field.
    pub fn use_field_keys(&mut self, keys: FieldKeys) {
        match self {
            Self::Filter(line) => line.use_field_keys(keys),
            Self::Palette(palette) => palette.use_field_keys(keys),
            Self::Picker(picker) => picker.use_field_keys(keys),
            Self::Prompt(prompt) => prompt.use_field_keys(keys),
            Self::Answer(_)
            | Self::Scope(_)
            | Self::Delete(_)
            | Self::NoteChoice(_)
            | Self::SplitCleanup(_)
            | Self::Confirm(_)
            | Self::LinkNumber(_)
            | Self::Attachments(_)
            | Self::Help(_)
            | Self::Errors(_) => {}
        }
    }

    /// True while the modal takes typed text (so `q` is typed, not quit).
    pub fn captures_text(&self) -> bool {
        matches!(
            self,
            Self::LinkNumber(_)
                | Self::Filter(_)
                | Self::Palette(_)
                | Self::Picker(_)
                | Self::Prompt(_)
        )
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, theme: &Theme) {
        match self {
            Self::Answer(answer) => answer.render(frame, area, theme),
            Self::Scope(scope) => scope.render(frame, area, theme),
            Self::Delete(delete) => delete.render(frame, area, theme),
            Self::NoteChoice(choice) => choice.render(frame, area, theme),
            Self::SplitCleanup(cleanup) => cleanup.render(frame, area, theme),
            Self::Confirm(confirm) => confirm.render(frame, area, theme),
            Self::LinkNumber(prompt) => prompt.render(frame, area, theme),
            Self::Attachments(list) => list.render(frame, area, theme),
            Self::Filter(line) => line.render(frame, area, theme),
            Self::Palette(palette) => palette.render(frame, area, theme),
            Self::Picker(picker) => picker.render(frame, area, theme),
            Self::Help(help) => help.render(frame, area, theme),
            Self::Errors(list) => list.render(frame, area, theme),
            Self::Prompt(prompt) => prompt.render(frame, area, theme),
        }
    }
}

/// Give `area` the theme's background (after a `Clear`, which resets it); the default theme has none.
pub(crate) fn paint_background(frame: &mut Frame, area: Rect, theme: &Theme) {
    if let Some(bg) = theme.background {
        frame.render_widget(Block::new().style(Style::new().bg(bg)), area);
    }
}

/// A bordered box of `width` x `height` (at most the area) in the middle of `area`, cleared,
/// with `title`; its inside.
pub(crate) fn boxed(
    frame: &mut Frame,
    area: Rect,
    width: u16,
    height: u16,
    title: &str,
    theme: &Theme,
) -> Rect {
    let [_, row, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height.min(area.height)),
        Constraint::Fill(1),
    ])
    .areas(area);
    let [_, cell, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(width.min(area.width)),
        Constraint::Fill(1),
    ])
    .areas(row);
    frame.render_widget(Clear, cell);
    paint_background(frame, cell, theme);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_style(theme.accent)
        .title(format!(" {title} "));
    let inner = block.inner(cell);
    frame.render_widget(block, cell);
    inner
}
