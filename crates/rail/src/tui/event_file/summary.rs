//! What saving an event file would do, as rows of plain text for a review: the calendar, then
//! each header given, in the file's own forms. The rows are unescaped, so each front end
//! escapes them its own way. The description is counted, never shown: it can be long.

use rail_core::calendar::event_rules::guest_count;
use rail_core::calendar::model::Role;
use rail_core::ops::{EventDraft, EventTimes, EventWhen, Guest, MeetingKind, Repeat, RepeatEnd};

use super::guests::quoted;
use super::values::{REPEAT_WORDS, file_times};

/// The most entries a list row names before it says how many more there are. The box cuts each
/// row to its width, so a long list can still end in `…` there; the note keeps the guests' count.
pub const REVIEW_LIST: usize = 6;

/// The rows for a new event on `calendar` (its label, `Work (work)`), times written in the
/// zone named `zone`.
#[must_use]
pub fn create_rows(calendar: &str, draft: &EventDraft, zone: &str) -> Vec<String> {
    let mut rows = vec![format!("Calendar: {calendar}")];
    let mut given = |name: &str, value: &str| {
        if !value.is_empty() {
            rows.push(format!("{name}: {value}"));
        }
    };
    given("Title", &draft.title);
    if let Some((start, end)) = file_times(&when(&draft.times), zone) {
        given("Start", &start.to_string());
        given("End", &end.to_string());
    }
    given("Where", &draft.place);
    given("Guests", &listed(&draft.guests, Role::Required));
    given("Optional", &listed(&draft.guests, Role::Optional));
    given("Meeting", draft.meeting.map_or("", meeting_name));
    given(
        "Repeat",
        &draft.repeat.as_ref().map(repeat_words).unwrap_or_default(),
    );
    let lines = draft.description.lines().count();
    given(
        "Description",
        &counted(lines, "line", "lines").unwrap_or_default(),
    );
    rows
}

/// "Saving emails an invitation to N guests.", counting the guests and optional guests but
/// rooms and the account's own address `own`; `None` when there are none.
#[must_use]
pub fn create_note(draft: &EventDraft, own: &str) -> Option<String> {
    let entries = (draft.guests.iter()).map(|guest| (guest.address.as_str(), guest.role));
    let guests = counted(guest_count(entries, own), "guest", "guests")?;
    Some(format!("Saving emails an invitation to {guests}."))
}

/// `1 guest` or `N guests`; `None` for none.
fn counted(count: usize, one: &str, many: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {many}")),
    }
}

/// `times` as a stored event holds them, for the file's own forms.
fn when(times: &EventTimes) -> EventWhen {
    match times.clone() {
        EventTimes::Timed { starts_at, ends_at } => EventWhen::Timed {
            starts_at,
            ends_at,
            time_zone: None,
        },
        EventTimes::AllDay {
            start_date,
            end_date,
        } => EventWhen::AllDay {
            start_date,
            end_date,
        },
    }
}

/// The guests of `role` as the file lists them, at most `REVIEW_LIST`, then how many more.
fn listed(guests: &[Guest], role: Role) -> String {
    let of_role: Vec<&Guest> = guests.iter().filter(|guest| guest.role == role).collect();
    let shown: Vec<String> = (of_role.iter().take(REVIEW_LIST))
        .map(|guest| entry(guest))
        .collect();
    let more = of_role.len().saturating_sub(REVIEW_LIST);
    let list = shown.join(", ");
    if more == 0 {
        list
    } else {
        format!("{list} and {more} more")
    }
}

/// A guest as the file writes one: the address, or `Name <address>`, the name quoted as the
/// file quotes it.
fn entry(guest: &Guest) -> String {
    match guest.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("{} <{}>", quoted(name), guest.address),
        _ => guest.address.clone(),
    }
}

fn meeting_name(kind: MeetingKind) -> &'static str {
    match kind {
        MeetingKind::Meet => "Google Meet",
        MeetingKind::Teams => "Microsoft Teams",
    }
}

/// `weekly`, then `, until 2025-12-31` or `, 5 times` when the repeat ends.
fn repeat_words(repeat: &Repeat) -> String {
    let every = (REPEAT_WORDS.iter())
        .find(|(_, every)| *every == repeat.every)
        .map_or("", |(word, _)| *word);
    match &repeat.end {
        RepeatEnd::Never => every.to_string(),
        RepeatEnd::Until { date } => format!("{every}, until {date}"),
        RepeatEnd::Times { count } => {
            let times = counted(usize::from(*count), "time", "times").unwrap_or_default();
            format!("{every}, {times}")
        }
    }
}
