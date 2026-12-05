//! Events written from the terminal: a new event (`calendar.create`), a change to a stored one
//! (`calendar.update`), its deletion (`calendar.delete`), and a queued change given back to be
//! edited again (`calendar.change`), with the words both front ends show for them.
//! Terminal-only: no MCP tool reaches them. A type that holds a title, a description, the saved
//! file or an address derives no `Debug`; its own prints ids, kinds and lengths, never a token.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::actions::RowToken;
use super::calendar::{CalendarInfo, EventSummary, MAX_LINE_CHARS};
use super::calendar_write::{WriteKind, WriteScope, WriteState};
use crate::calendar::change::CREATE_GONE;
use crate::calendar::event::{EventChanges, EventDraft};
use crate::calendar::event_rules::SERIES_TIMES;
use crate::calendar::model::Response;
use crate::config::AccountKind;
use crate::provider::gmail::metadata::one_line_capped;
use crate::store::calendar_outbox::EditRefusal;

/// A change asked of an event Rail is still adding, whose id is the provisional `-row`.
pub const PROVISIONAL: &str =
    "Rail is still adding this event; undo or edit its create, or wait for the next sync.";
/// A change for the whole series of an event that does not repeat.
pub const NO_SERIES: &str = "This event does not repeat, so it has no series.";
/// A guest named more than once among a change's added, removed and moved guests. It quotes
/// no address: the removed and moved ones are the provider's text.
pub const NAMED_TWICE: &str = "A guest is named more than once in these changes; name each once.";
/// A queued change that is being sent, or was.
pub const SENT_OR_SENDING: &str = "Rail has sent that change, or is sending it now; edit the \
    event again once the next sync shows it.";
/// What follows taking back a new event an earlier try may have added.
pub const UNDO_DOUBT: &str =
    "An earlier try may have added this event; if it shows after the next sync, delete it there.";
/// How the refusal of a change to an event the account does not organize starts.
const NOT_ORGANIZER: &str = "You did not organize this event, so Rail cannot change or delete it";
const DELETE_WAITING: &str = "This event is waiting to be deleted; undo the delete first.";

/// `calendar.create`: add a new event to a calendar the account can write to. It is queued in
/// the calendar outbox, and the account's calendar task sends it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarCreateRequest {
    /// `CalendarInfo::id`.
    pub calendar: i64,
    pub draft: EventDraft,
    /// The IANA zone the event file's times were read in, such as `America/Los_Angeles`.
    pub zone: String,
    /// The event file as the user saved it, kept so a change that failed can be opened again.
    pub text: String,
    /// A queued new event of the same calendar that this one takes the place of, keeping its
    /// key: one waiting or failed that no earlier try may have added.
    #[serde(default)]
    pub replaces: Option<RowToken>,
    /// Wait `UNDO_GRACE` before sending, so the change can be taken back.
    #[serde(default)]
    pub grace: bool,
    /// Made by the client; a replay answers the row it made.
    pub client_token: String,
}

/// `calendar.update`: change a stored event the account organizes, or its whole series. Only
/// the fields the user changed are sent, each with the value the event showed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarUpdateRequest {
    /// `EventSummary::id` of a stored event.
    pub event: i64,
    pub scope: WriteScope,
    /// The version the change was made from (`EventDetail::etag`). A change to a whole series
    /// keeps none, whatever is sent.
    #[serde(default)]
    pub base_etag: Option<String>,
    pub changes: EventChanges,
    /// The IANA zone the changed times were read in.
    pub zone: String,
    /// A failed change to the same event that this one takes the place of.
    #[serde(default)]
    pub replaces: Option<RowToken>,
    #[serde(default)]
    pub grace: bool,
    pub client_token: String,
}

/// `calendar.delete`: delete a stored event the account organizes, or its whole series.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarDeleteRequest {
    /// `EventSummary::id` of a stored event.
    pub event: i64,
    pub scope: WriteScope,
    #[serde(default)]
    pub grace: bool,
    pub client_token: String,
}

/// What a write queued: the row, with the token `calendar.undo` must name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarWriteResponse {
    pub row: RowToken,
}

/// `calendar.change`: a queued new event no try may have added, or a failed change, given
/// back so it can be edited again and saved with `replaces`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarChangeRequest {
    /// The row, with the token it was queued with.
    pub row: RowToken,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CalendarChangeResponse {
    pub kind: WriteKind,
    pub state: WriteState,
    /// `CalendarInfo::id` of the calendar the change is for.
    pub calendar: i64,
    /// The stored event a change acts on; none for a new event.
    pub event: Option<i64>,
    pub scope: WriteScope,
    /// A new event's file as the user saved it.
    pub text: Option<String>,
    /// A change's fields, each with the value the event showed.
    pub changes: Option<EventChanges>,
}

/// A field of a stored event that a read may have cut, so the event file holds only its
/// start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutField {
    Title,
    Place,
    Description,
}

/// The calendar as the words name it: its name on one line, then its account's name, as in
/// `Work (work)`.
#[must_use]
pub fn calendar_label(calendar: &CalendarInfo) -> String {
    let name = one_line_capped(calendar.name.get(), MAX_LINE_CHARS);
    format!("{name} ({})", calendar.account)
}

/// The calendar service of an account of `kind`, as Rail names it.
#[must_use]
pub fn calendar_service(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Gmail => "Google Calendar",
        AccountKind::M365 => "Microsoft 365",
    }
}

/// Why an event of `calendar` (with `event`, that event as a read shows it) cannot be added,
/// changed or deleted, in the words both front ends show; `None` when it can. A calendar the
/// account cannot write to, an event it does not organize, and an event whose deletion waits
/// or is being sent (`delete_waiting`) are refused, in that order.
#[must_use]
pub fn edit_refusal(
    calendar: &CalendarInfo,
    event: Option<&EventSummary>,
    delete_waiting: bool,
) -> Option<String> {
    if !calendar.can_write {
        let label = calendar_label(calendar);
        return Some(format!(
            "{label} is read-only, so Rail cannot add or change its events."
        ));
    }
    match event.map(|event| event.my_response) {
        None | Some(Response::Organizer) => {}
        Some(Response::None) => return Some(format!("{NOT_ORGANIZER}.")),
        Some(_) => return Some(format!("{NOT_ORGANIZER}; answer it instead.")),
    }
    delete_waiting.then(|| DELETE_WAITING.to_string())
}

/// Why a change for `scope` cannot be made to `event`, as a read shows it: the whole series of
/// an event that does not repeat, then a whole series' times (`changes`, none for a deletion).
#[must_use]
pub fn scope_refusal(
    event: &EventSummary,
    scope: WriteScope,
    changes: Option<&EventChanges>,
) -> Option<&'static str> {
    if scope == WriteScope::One {
        return None;
    }
    if !event.recurring {
        return Some(NO_SERIES);
    }
    changes
        .is_some_and(|changes| changes.times.is_some())
        .then_some(SERIES_TIMES)
}

/// The refusal of a change to `field`, which a read cut, on an account of `kind`: the file holds
/// only its start, so the change is made in the provider's own client.
#[must_use]
pub fn cut_refusal(field: CutField, kind: AccountKind) -> String {
    let field = match field {
        CutField::Title => "title",
        CutField::Place => "place",
        CutField::Description => "description",
    };
    let elsewhere = match kind {
        AccountKind::Gmail => "Google Calendar",
        AccountKind::M365 => "Outlook",
    };
    format!(
        "This event's {field} is longer than Rail shows, so Rail cannot change it; change it in \
         {elsewhere}."
    )
}

/// The refusal of queued change `row` when it is not one the request may edit: an answer, a
/// deletion, a waiting change, or another kind, calendar or event than the request's.
#[must_use]
pub fn cannot_edit_here(row: i64) -> String {
    format!("Change r{row} cannot be edited here.")
}

/// The refusal of a waiting new event an earlier try of which ended without an answer, on an
/// account of `kind`. It claims no send: the try may never have left.
#[must_use]
pub fn doubt_unsettled(kind: AccountKind) -> String {
    format!(
        "Rail could not tell whether an earlier try reached {}, so this change cannot be \
         edited; take it back, or wait while Rail looks for it.",
        calendar_service(kind)
    )
}

/// The refusal of failed new event `row` that an earlier try may have added.
#[must_use]
pub fn may_have_added(row: i64) -> String {
    format!(
        "Rail may already have added this event, so this change cannot be edited; retry it, or \
         take it back with rail calendar undo r{row}."
    )
}

/// The refusal of failed new event `row` that an earlier try added and that was deleted or
/// moved since.
#[must_use]
pub fn added_then_gone(row: i64) -> String {
    format!(
        "An earlier try added this event, and it was deleted or moved since, so a retry sends \
         nothing; take it back with rail calendar undo r{row} and add the event again."
    )
}

/// The words for queued change `row`, of an account of `kind`, that the rule for edits refused.
#[must_use]
pub fn edit_words(refusal: EditRefusal, row: i64, kind: AccountKind) -> String {
    match refusal {
        EditRefusal::NotHere => cannot_edit_here(row),
        EditRefusal::Sending => SENT_OR_SENDING.to_string(),
        EditRefusal::Unsettled => doubt_unsettled(kind),
        EditRefusal::MayHaveAdded => may_have_added(row),
        EditRefusal::Gone => added_then_gone(row),
    }
}

/// A failed new event's error `line`, as a front end shows it, with what Rail could not tell
/// on an account of `kind`. A line that says the event was added and is gone stays as it is,
/// and a full stop ending `line` is not written twice.
#[must_use]
pub fn doubt_line(line: &str, kind: AccountKind) -> String {
    if line.starts_with(CREATE_GONE) {
        return line.to_string();
    }
    let line = line.strip_suffix('.').unwrap_or(line);
    let service = calendar_service(kind);
    format!("{line}. Rail could not tell whether {service} added it.")
}

/// The row's id, never its token.
fn row_id(row: Option<&RowToken>) -> Option<i64> {
    row.map(|row| row.row)
}

impl fmt::Debug for CalendarCreateRequest {
    /// The calendar, the draft's lengths and times, the zone, the file's length, the replaced
    /// row's id and the grace: never the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarCreateRequest")
            .field("calendar", &self.calendar)
            .field("draft", &self.draft)
            .field("zone", &self.zone)
            .field("text_len", &self.text.len())
            .field("replaces", &row_id(self.replaces.as_ref()))
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarUpdateRequest {
    /// The event, the scope, the version, the changes' lengths and times, the zone, the
    /// replaced row's id and the grace: never the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarUpdateRequest")
            .field("event", &self.event)
            .field("scope", &self.scope)
            .field("base_etag", &self.base_etag)
            .field("changes", &self.changes)
            .field("zone", &self.zone)
            .field("replaces", &row_id(self.replaces.as_ref()))
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarDeleteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarDeleteRequest")
            .field("event", &self.event)
            .field("scope", &self.scope)
            .field("grace", &self.grace)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarWriteResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarWriteResponse")
            .field("row", &self.row.row)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarChangeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarChangeRequest")
            .field("row", &self.row.row)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CalendarChangeResponse {
    /// Ids, kinds and states, the file's length, and the changes' lengths and times.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CalendarChangeResponse")
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("calendar", &self.calendar)
            .field("event", &self.event)
            .field("scope", &self.scope)
            .field("text_len", &self.text.as_ref().map(String::len))
            .field("changes", &self.changes)
            .finish()
    }
}
