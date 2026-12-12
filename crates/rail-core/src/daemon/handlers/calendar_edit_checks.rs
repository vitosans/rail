//! The checks the event writes make once the request's tokens, a token already queued and what
//! the account can see are settled: the calendar, the shared-calendar rule, the event, the row
//! a save takes the place of, and the values. Each runs on what the store holds as a read shows
//! it, so a hand-written request meets the refusals the front ends give. The provider's own
//! rules for a new event come after `checked_draft`, and for a change after its values, before
//! the size of the kept change.

use super::calendar_edit_guests::{guest_cap, guest_changes};
use super::reply_budget::REPLY_BUDGET_BYTES;
use crate::calendar::event::{EventChanges, EventDraft, EventTimes, MeetingKind, TextChange};
use crate::calendar::event_rules::{
    LINK_KEPT, OCCURRENCE_SWITCH, ROOM_GUEST, check_description, check_guest, check_place,
    check_times, check_title, checked_draft, event_zone,
};
use crate::calendar::model::{Attendee, EventTime, Role};
use crate::config::{AccountConfig, AccountKind};
use crate::ops::calendar::UNKNOWN_ZONE;
use crate::ops::{
    CalendarChangeResponse, CalendarCreateRequest, CalendarInfo, CalendarUpdateRequest, CutField,
    EventSummary, MAX_LINE_CHARS, OpError, TEAMS_DESCRIPTION, WriteKind, WriteScope, WriteState,
    calendar_label, cut_body, cut_refusal, edit_refusal, edit_words, meeting_refusal,
    microsoft_zone_refusal, scope_refusal,
};
use crate::store::calendar::{CalendarRow, shared_with_account};
use crate::store::calendar_outbox::{CalendarOutboxRow, EditBy, edit_rule};
use crate::store::calendar_overlay::ShownDetail;

/// A change or a deletion of an event on another person's Google calendar.
const SHARED_EVENT: &str =
    "This event is on a calendar shared with you, so Rail does not change it for its owner.";
/// A change whose `calendar.change` answer would not fit a reply.
const TOO_LARGE: &str =
    "This change is too large for Rail to keep; make the description shorter or add fewer guests.";

/// What a new event is checked against: the account and its calendar as a read lists it and as
/// stored, and the queued new event the request takes the place of, if any.
pub(super) struct NewIn<'a> {
    pub(super) account: &'a AccountConfig,
    pub(super) account_id: i64,
    pub(super) calendar: CalendarInfo,
    pub(super) stored: CalendarRow,
    pub(super) replaced: Option<CalendarOutboxRow>,
}

/// What a change or a deletion is checked against: the account, the event's calendar, the
/// event as a read shows it (whole, with its overlay), whether a deletion of it waits, its
/// iCalendar UID, and the failed change the request takes the place of, if any.
pub(super) struct Edited<'a> {
    pub(super) account: &'a AccountConfig,
    pub(super) account_id: i64,
    pub(super) calendar: CalendarInfo,
    pub(super) stored: CalendarRow,
    pub(super) shown: ShownDetail,
    pub(super) delete_waiting: bool,
    pub(super) ical_uid: Option<String>,
    pub(super) replaced: Option<CalendarOutboxRow>,
}

/// A new event's checks in their order: a calendar the account cannot write to, another
/// person's Google calendar, the queued new event it takes the place of, the draft's own rules,
/// then the provider's. The draft as the rules read it, and the zone in its database spelling.
///
/// # Errors
/// `InvalidInput`, with the first refusal's words.
pub(super) fn checked_create(
    target: &NewIn<'_>,
    request: &CalendarCreateRequest,
) -> Result<(EventDraft, String), OpError> {
    if let Some(words) = edit_refusal(&target.calendar, None, false) {
        return Err(invalid(words));
    }
    if shared(target.account, &target.stored) {
        let label = calendar_label(&target.calendar);
        return Err(invalid(format!(
            "{label} is shared with you, so Rail does not add events to it for its owner."
        )));
    }
    if let Some(row) = &target.replaced {
        let by = EditBy::ReplaceCreate {
            account_id: target.account_id,
            calendar_remote: &target.stored.remote_id,
        };
        taken(row, by, target.account)?;
    }
    let zone = queued_zone(&request.zone)?;
    let draft = checked_draft(&request.draft, &zone, &target.account.address).map_err(invalid)?;
    let microsoft = || microsoft_zone_refusal(&draft.times, draft.repeat.is_some(), &zone);
    provider_refusal(target.account, &target.calendar, draft.meeting, microsoft)?;
    kept_size(&CalendarChangeResponse {
        kind: WriteKind::Create,
        state: WriteState::Queued,
        calendar: target.calendar.id,
        event: None,
        scope: WriteScope::One,
        text: Some(request.text.clone()),
        changes: None,
    })?;
    Ok((draft, zone))
}

/// Whether `answer`, what `calendar.change` would give back for a change kept so, fits a
/// reply: one that does not could be kept but never read back.
///
/// # Errors
/// `InvalidInput` for one that does not.
fn kept_size(answer: &CalendarChangeResponse) -> Result<(), OpError> {
    let encoded = serde_json::to_vec(answer)
        .map_err(|error| OpError::internal(format!("a queued change did not encode: {error}")))?;
    if encoded.len() > REPLY_BUDGET_BYTES {
        return Err(invalid(TOO_LARGE));
    }
    Ok(())
}

/// A change's checks in their order, after `event_refusal`: the failed change it takes the
/// place of, the guest changes (`guest_changes`), a meeting on an event with a link, one
/// occurrence switched between a time and all day, a change to what a read cut, the values,
/// then the provider's rules. The changes left after the drops, and the zone in its database
/// spelling.
///
/// # Errors
/// `InvalidInput`, with the first refusal's words.
pub(super) fn checked_update(
    target: &Edited<'_>,
    request: &CalendarUpdateRequest,
) -> Result<(EventChanges, String), OpError> {
    event_refusal(target, request.scope, Some(&request.changes))?;
    if let Some(row) = &target.replaced {
        let event_id = target.shown.detail.event.id;
        taken(row, EditBy::ReplaceUpdate { event_id }, target.account)?;
    }
    let own = &target.account.address;
    let attendees = &target.shown.attendees;
    let changes = guest_changes(request.changes.clone(), attendees, own)?;
    shape_refusal(target, request.scope, &changes)?;
    cut_field_refusal(target, &changes)?;
    let (changes, zone) = changed_values(changes, &request.zone, attendees, own)?;
    let moved = changes.times.as_ref();
    let teams = changes.description.is_some() && target.shown.detail.event.join_url.is_some();
    let zone_words = || moved.and_then(|times| microsoft_zone_refusal(&times.after, false, &zone));
    let microsoft = || zone_words().or_else(|| teams.then(|| TEAMS_DESCRIPTION.to_string()));
    provider_refusal(target.account, &target.calendar, changes.meeting, microsoft)?;
    kept_size(&CalendarChangeResponse {
        kind: WriteKind::Update,
        state: WriteState::Queued,
        calendar: target.calendar.id,
        event: Some(target.shown.detail.event.id),
        scope: request.scope,
        text: None,
        changes: Some(changes.clone()),
    })?;
    Ok((changes, zone))
}

/// The provider's refusals in their order: a `meeting` that `calendar` cannot make, then on a
/// Microsoft 365 account the words `microsoft` gives (a zone, then a description by a Teams link).
///
/// # Errors
/// `InvalidInput`, with the first refusal's words.
fn provider_refusal(
    account: &AccountConfig,
    calendar: &CalendarInfo,
    meeting: Option<MeetingKind>,
    microsoft: impl FnOnce() -> Option<String>,
) -> Result<(), OpError> {
    let (kind, label) = (account.kind, calendar_label(calendar));
    let meeting = meeting.and_then(|ask| meeting_refusal(kind, ask, calendar.can_meet, &label));
    let words = meeting.or_else(|| (kind == AccountKind::M365).then(microsoft).flatten());
    words.map(invalid).map_or(Ok(()), Err)
}

/// A meeting asked for on an event that has a join link, which cannot be removed; and one
/// occurrence of a series switched between a time and all day, against its own times.
fn shape_refusal(
    target: &Edited<'_>,
    scope: WriteScope,
    changes: &EventChanges,
) -> Result<(), OpError> {
    let event = &target.shown.detail.event;
    if changes.meeting.is_some() && event.join_url.is_some() {
        return Err(invalid(LINK_KEPT));
    }
    let all_day = matches!(event.time, EventTime::AllDay { .. });
    let switches = (changes.times.as_ref())
        .is_some_and(|times| matches!(times.after, EventTimes::AllDay { .. }) != all_day);
    if switches && scope == WriteScope::One && event.series_remote.is_some() {
        return Err(invalid(OCCURRENCE_SWITCH));
    }
    Ok(())
}

/// A changed description, title or place that a read cut, as the event shows it: the event
/// file holds only its start, so saving it would replace the whole with that.
fn cut_field_refusal(target: &Edited<'_>, changes: &EventChanges) -> Result<(), OpError> {
    let detail = &target.shown.detail;
    let long = |text: Option<&str>| text.is_some_and(|t| t.chars().nth(MAX_LINE_CHARS).is_some());
    let body_cut = || (detail.body.clone()).is_some_and(|body| cut_body(body).1);
    let field = if changes.description.is_some() && body_cut() {
        Some(CutField::Description)
    } else if changes.title.is_some() && long(Some(&detail.event.summary)) {
        Some(CutField::Title)
    } else if changes.place.is_some() && long(detail.event.location.as_deref()) {
        Some(CutField::Place)
    } else {
        None
    };
    match field {
        Some(field) => Err(invalid(cut_refusal(field, target.account.kind))),
        None => Ok(()),
    }
}

/// The values a change sets, by the rules a new event's follow, in this order: the zone, a
/// title, a place, a description, the times, each added guest, a guest made a room, then the
/// guest cap. The changes with each added guest as the rules read it, and the zone in its
/// database spelling.
fn changed_values(
    changes: EventChanges,
    zone: &str,
    attendees: &[Attendee],
    own: &str,
) -> Result<(EventChanges, String), OpError> {
    let zone = queued_zone(zone)?;
    let after = |change: &Option<TextChange>, check: fn(&str) -> Result<(), String>| {
        change
            .as_ref()
            .map_or(Ok(()), |change| check(&change.after))
    };
    after(&changes.title, check_title).map_err(invalid)?;
    after(&changes.place, check_place).map_err(invalid)?;
    after(&changes.description, check_description).map_err(invalid)?;
    if let Some(times) = &changes.times {
        check_times(&times.after).map_err(invalid)?;
    }
    let added = (changes.added.iter().map(check_guest))
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    if (changes.role_changed.iter()).any(|moved| moved.role == Role::Resource) {
        return Err(invalid(ROOM_GUEST));
    }
    let changes = EventChanges { added, ..changes };
    guest_cap(&changes, attendees, own)?;
    Ok((changes, zone))
}

/// A deletion's checks in their order (`event_refusal`).
///
/// # Errors
/// `InvalidInput`, with the first refusal's words.
pub(super) fn checked_delete(target: &Edited<'_>, scope: WriteScope) -> Result<(), OpError> {
    event_refusal(target, scope, None)
}

/// The checks a change (`changes`) and a deletion (none) share, in their order: a calendar the
/// account cannot write to, another person's Google calendar, an event the account does not
/// organize, a deletion of it waiting, then a whole series of an event that does not repeat,
/// or a whole series' times.
pub(super) fn event_refusal(
    target: &Edited<'_>,
    scope: WriteScope,
    changes: Option<&EventChanges>,
) -> Result<(), OpError> {
    if let Some(words) = edit_refusal(&target.calendar, None, false) {
        return Err(invalid(words));
    }
    if shared(target.account, &target.stored) {
        return Err(invalid(SHARED_EVENT));
    }
    let event = EventSummary::from(target.shown.detail.event.clone());
    if let Some(words) = edit_refusal(&target.calendar, Some(&event), target.delete_waiting) {
        return Err(invalid(words));
    }
    match scope_refusal(&event, scope, changes) {
        Some(words) => Err(invalid(words)),
        None => Ok(()),
    }
}

/// Whether `by` may take the queued `row` of the account `account`.
///
/// # Errors
/// `InvalidInput`, with the rule's words.
pub(super) fn taken(
    row: &CalendarOutboxRow,
    by: EditBy<'_>,
    account: &AccountConfig,
) -> Result<(), OpError> {
    edit_rule(row, by).map_err(|refusal| invalid(edit_words(refusal, row.id, account.kind)))
}

/// Whether the account's calendar `stored` is another person's Google calendar.
fn shared(account: &AccountConfig, stored: &CalendarRow) -> bool {
    shared_with_account(
        account.kind,
        &account.address,
        &stored.remote_id,
        stored.is_primary,
    )
}

/// `zone` as the providers are sent it: the name the zone database gives it, whatever case it
/// was written in. A zone with no such name is refused as unknown.
///
/// # Errors
/// `InvalidInput`, with the words for an unknown zone.
pub(super) fn queued_zone(zone: &str) -> Result<String, OpError> {
    let known = event_zone(zone).map_err(invalid)?;
    known
        .iana_name()
        .map(str::to_string)
        .ok_or_else(|| invalid(UNKNOWN_ZONE))
}

pub(super) fn invalid(words: impl Into<String>) -> OpError {
    OpError::invalid_input(words)
}
