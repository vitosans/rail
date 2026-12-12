//! What saving an event file would do, as rows of plain text for a review: for a new event the
//! calendar, then each header given, in the file's own forms; for a change, the event, then
//! each changed field; and what deleting an event would do. The rows are unescaped, so each
//! front end escapes them its own way. The description is counted, never shown: it can be long.

use std::collections::HashSet;

use rail_core::calendar::event_rules::guest_count;
use rail_core::calendar::model::Role;
use rail_core::ops::{
    EventChanges, EventDraft, EventTimes, EventWhen, Guest, MeetingKind, Repeat, RepeatEnd,
    TextChange, TimesChange,
};

use super::guests::quoted;
use super::values::{REPEAT_WORDS, file_times};

/// The most entries a list row names before it says how many more there are. The box cuts each
/// row to its width, so a long list can still end in `…` there; the note keeps the guests' count.
pub const REVIEW_LIST: usize = 6;
/// The note on a change to the description.
pub const PLAIN_TEXT: &str =
    "The description is saved as plain text: formatting and links made elsewhere are lost.";
/// The note on Teams added with a change to the description.
pub const TWO_UPDATES: &str =
    "Microsoft 365 takes this as two updates, so guests may get two emails.";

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

/// A review row in two parts, both plain text: what is drawn as text, then what is drawn muted
/// after it (a change's ` (was …)`, or the whole when line). No `Debug`: the parts hold
/// titles, places and guests.
pub struct ReviewRow {
    pub text: String,
    pub muted: String,
}

impl ReviewRow {
    fn text(text: String) -> Self {
        Self {
            text,
            muted: String::new(),
        }
    }

    /// `text`, then ` (was before)` muted.
    fn was(text: String, before: &str) -> Self {
        Self {
            text,
            muted: format!(" (was {before})"),
        }
    }

    /// Both parts as one plain line, `text` then `muted`, for a front end that draws no
    /// muted text; escaping is the caller's.
    #[must_use]
    pub fn joined(&self) -> String {
        format!("{}{}", self.text, self.muted)
    }
}

/// The rows for a change to an event called `summary`: its title, the when line `when` muted,
/// `For: the whole series` when `series`, a blank row, then one row per changed field, times
/// written in the zone named `zone`. Lists stop at `REVIEW_LIST`; the description is counted.
#[must_use]
pub fn update_rows(
    summary: &str,
    when: Option<&str>,
    series: bool,
    changes: &EventChanges,
    zone: &str,
) -> Vec<ReviewRow> {
    let mut rows = vec![ReviewRow::text(summary.to_string())];
    rows.extend(when.map(|when| ReviewRow {
        text: String::new(),
        muted: when.to_string(),
    }));
    if series {
        rows.push(ReviewRow::text("For: the whole series".into()));
    }
    rows.push(ReviewRow::text(String::new()));
    rows.extend(changes.title.as_ref().map(|c| text_row("Title", c)));
    rows.extend(
        changes
            .times
            .as_ref()
            .map_or_else(Vec::new, |c| time_rows(c, zone)),
    );
    rows.extend(changes.place.as_ref().map(|c| text_row("Where", c)));
    rows.extend(guest_rows(changes).into_iter().map(ReviewRow::text));
    if let Some(kind) = changes.meeting {
        rows.push(ReviewRow::text(format!(
            "Meeting: adds {}",
            meeting_name(kind)
        )));
    }
    rows.extend((changes.description.as_ref()).map(|c| ReviewRow::text(described(&c.after))));
    rows
}

/// What a change does to the description: `changed, 4 lines`, or `removed`.
fn described(after: &str) -> String {
    match counted(after.lines().count(), "line", "lines") {
        Some(lines) => format!("Description: changed, {lines}"),
        None => "Description: removed".into(),
    }
}

/// `Title: after (was before)`; `Title: after` for a field that was empty, and `Title: removed
/// (was before)` for one emptied.
fn text_row(name: &str, change: &TextChange) -> ReviewRow {
    let (before, after) = (change.before.get().as_str(), change.after.as_str());
    match (before.is_empty(), after.is_empty()) {
        (true, _) => ReviewRow::text(format!("{name}: {after}")),
        (false, true) => ReviewRow::was(format!("{name}: removed"), before),
        (false, false) => ReviewRow::was(format!("{name}: {after}"), before),
    }
}

/// A row for each end that moved, in the file's own form.
fn time_rows(change: &TimesChange, zone: &str) -> Vec<ReviewRow> {
    let Some((start, end)) = file_times(&when(&change.after), zone) else {
        return Vec::new();
    };
    let before = file_times(&when(&change.before), zone);
    let (was_start, was_end) = before.map_or((None, None), |(s, e)| (Some(s), Some(e)));
    let row = |name: &str, after: String, before: Option<String>| match before {
        Some(before) if before == after => None,
        Some(before) => Some(ReviewRow::was(format!("{name}: {after}"), &before)),
        None => Some(ReviewRow::text(format!("{name}: {after}"))),
    };
    let start = row("Start", start.to_string(), was_start.map(|t| t.to_string()));
    let end = row("End", end.to_string(), was_end.map(|t| t.to_string()));
    start.into_iter().chain(end).collect()
}

/// `Adds:`, `Removes:`, `Makes optional:` and `Makes required:`, each when it names anyone.
fn guest_rows(changes: &EventChanges) -> Vec<String> {
    let moved = |role: Role| -> Vec<String> {
        let to_role = changes.role_changed.iter().filter(|c| c.role == role);
        to_role.map(|c| c.address.get().clone()).collect()
    };
    let removed = changes.removed.iter().map(|a| a.get().clone()).collect();
    let lists = [
        ("Adds", changes.added.iter().map(entry).collect()),
        ("Removes", removed),
        ("Makes optional", moved(Role::Optional)),
        ("Makes required", moved(Role::Required)),
    ];
    let given = lists.into_iter().filter(|(_, list)| !list.is_empty());
    given
        .map(|(name, list)| format!("{name}: {}", capped(&list)))
        .collect()
}

/// The notes after a change's rows: "Saving sends the change to N guests.", counting each guest
/// of `before` (address and role) and each added one once, without rooms or the account's own
/// address `own`, and left out at none; `PLAIN_TEXT` when the description changed; and
/// `TWO_UPDATES` when Teams is added with it.
#[must_use]
pub fn update_notes<'a>(
    before: impl IntoIterator<Item = (&'a str, Role)>,
    changes: &'a EventChanges,
    own: &str,
) -> Vec<String> {
    let added = (changes.added.iter()).map(|guest| (guest.address.as_str(), guest.role));
    let told = guests_told(before.into_iter().chain(added), own);
    let count = counted(told, "guest", "guests");
    let described = changes.description.is_some();
    let teams = changes.meeting == Some(MeetingKind::Teams);
    let notes = [
        count.map(|guests| format!("Saving sends the change to {guests}.")),
        described.then(|| PLAIN_TEXT.to_string()),
        (described && teams).then(|| TWO_UPDATES.to_string()),
    ];
    notes.into_iter().flatten().collect()
}

/// The rows asking before an event called `summary` is deleted: its title, the when line
/// `when`, `Calendar: <calendar>`, and how many guests are told, left out at none.
#[must_use]
pub fn delete_rows(
    summary: &str,
    when: Option<&str>,
    calendar: &str,
    guests: usize,
) -> Vec<String> {
    let told =
        counted(guests, "guest is", "guests are").map(|g| format!("{g} told it is cancelled."));
    let rows = [
        Some(summary.to_string()),
        when.map(str::to_string),
        Some(format!("Calendar: {calendar}")),
        told,
    ];
    rows.into_iter().flatten().collect()
}

/// The guests a change or a cancellation reaches among `entries` (address and role): each
/// address once, ASCII case ignored, without rooms or the account's own address `own`.
#[must_use]
pub fn guests_told<'a>(entries: impl IntoIterator<Item = (&'a str, Role)>, own: &str) -> usize {
    let mut seen = HashSet::new();
    let once =
        (entries.into_iter()).filter(|(address, _)| seen.insert(address.to_ascii_lowercase()));
    guest_count(once, own)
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
    let of_role = guests.iter().filter(|guest| guest.role == role);
    let entries: Vec<String> = of_role.map(entry).collect();
    capped(&entries)
}

/// `items` joined with commas, at most `REVIEW_LIST`, then how many more.
fn capped(items: &[String]) -> String {
    let more = items.len().saturating_sub(REVIEW_LIST);
    let list = items[..items.len() - more].join(", ");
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
