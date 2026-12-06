//! What a saved event file changes, a failed change written over the event again, and a new
//! event read from its file.

use rail_core::calendar::event_rules::{MIXED_TIMES, OCCURRENCE_SWITCH, both_roles};
use rail_core::calendar::model::Role;
use rail_core::ops::{
    CutField, EventChanges, EventDetail, EventDraft, EventSummary, EventTimes, EventWhen, Guest,
    MeetingKind, RoleChange, TextChange, TimesChange, Untrusted, check_description, check_guest,
    check_guest_count, check_place, check_times, check_title, checked_draft, cut_refusal,
    event_zone, guest_list,
};

use super::guests::{GuestEdits, added_guest, guest_edits, with_guests};
use super::values::event_times;
use super::{
    FileContext, FileError, FileMode, FileTime, NEEDS_TIMES, Outcome, ParsedFile, parse, render,
    render_with,
};

/// An address in both lists that Rail cannot quote, because mail would not take it as written.
const IN_BOTH: &str = "An address is in Guests and Optional; keep it in one.";

/// What differs between the file Rail opened and the one the user saved, before any rule: the
/// new text of each changed text field, whether the times differ, the guest lists' edits and
/// the meeting asked for.
struct Edits {
    title: Option<String>,
    place: Option<String>,
    description: Option<String>,
    times: bool,
    guests: GuestEdits,
    meeting: Option<MeetingKind>,
}

impl Edits {
    fn between(shown: &EventDetail, opened: &ParsedFile, file: &ParsedFile, own: &str) -> Self {
        let differs = |before: &Option<String>, after: &Option<String>| {
            (before != after).then(|| after.clone().unwrap_or_default())
        };
        let lists = [
            (Role::Required, file.guests.as_deref().unwrap_or_default()),
            (Role::Optional, file.optional.as_deref().unwrap_or_default()),
        ];
        Self {
            title: differs(&opened.title, &file.title),
            place: differs(&opened.place, &file.place),
            description: (opened.description != file.description).then(|| file.description.clone()),
            times: opened.start != file.start || opened.end != file.end,
            guests: guest_edits(&shown.attendees, lists, own),
            meeting: file.meeting,
        }
    }

    fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.place.is_none()
            && self.description.is_none()
            && !self.times
            && self.guests.is_empty()
            && self.meeting.is_none()
    }
}

/// `file` with each header it left out taken from `opened`, so a left-out header keeps the
/// event's value.
fn merged(file: ParsedFile, opened: &ParsedFile) -> ParsedFile {
    ParsedFile {
        title: file.title.or_else(|| opened.title.clone()),
        start: file.start.or(opened.start),
        end: file.end.or(opened.end),
        place: file.place.or_else(|| opened.place.clone()),
        guests: file.guests.or_else(|| opened.guests.clone()),
        optional: file.optional.or_else(|| opened.optional.clone()),
        ..file
    }
}

/// The fields `saved` changes in the file Rail rendered from `shown`, each with the value
/// `shown` holds.
///
/// # Errors
/// The first header or value the saved file gets wrong.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the calendar's edit flow opens edit files through it"
    )
)]
pub fn changes(shown: &EventDetail, saved: &str, ctx: &FileContext) -> Result<Outcome, FileError> {
    let has_link = shown.event.join_url.is_some();
    let opened = parse(&render(shown, ctx), ctx, has_link)?;
    let file = merged(parse(saved, ctx, has_link)?, &opened);
    let edits = Edits::between(shown, &opened, &file, &ctx.own_address);
    if edits.is_empty() {
        return Ok(Outcome::Unchanged);
    }
    event_zone(&ctx.zone).map_err(FileError::value)?;
    let changes = checked(shown, &opened, &file, edits, ctx).map_err(FileError::value)?;
    Ok(Outcome::Changed(Box::new(changes)))
}

/// The changes `edits` make, each new value held to its rule, in this order: the times' form, a
/// description Rail cut, the title, the place, the description, the times, then the guests.
fn checked(
    shown: &EventDetail,
    opened: &ParsedFile,
    file: &ParsedFile,
    edits: Edits,
    ctx: &FileContext,
) -> Result<EventChanges, String> {
    let event = &shown.event;
    let saved_times = (edits.times)
        .then(|| times_form(shown, file, ctx.mode))
        .transpose()?;
    if shown.body_cut && edits.description.is_some() {
        return Err(cut_refusal(CutField::Description, ctx.provider));
    }
    let title = text_change(Some(&event.summary), edits.title, check_title)?;
    let place = text_change(event.location.as_ref(), edits.place, check_place)?;
    let description = text_change(shown.body.as_ref(), edits.description, check_description)?;
    let times = (saved_times)
        .map(|(start, end)| times_change(shown, opened, start, end, &ctx.zone))
        .transpose()?;
    Ok(EventChanges {
        title,
        place,
        times,
        description,
        meeting: edits.meeting,
        ..guest_changes(edits.guests, &ctx.own_address)?
    })
}

/// A changed text field: `after` held to `rule`, beside the value the event showed.
fn text_change(
    before: Option<&Untrusted<String>>,
    after: Option<String>,
    rule: fn(&str) -> Result<(), String>,
) -> Result<Option<TextChange>, String> {
    let Some(after) = after else {
        return Ok(None);
    };
    rule(&after)?;
    let before = before.map_or_else(|| Untrusted::new(String::new()), Clone::clone);
    Ok(Some(TextChange { before, after }))
}

/// The saved Start and End, when both are there in one form, and an occurrence (one event of a
/// series, in a file of `mode`) keeps the form `shown` has.
fn times_form(
    shown: &EventDetail,
    file: &ParsedFile,
    mode: FileMode,
) -> Result<(FileTime, FileTime), String> {
    let (Some(start), Some(end)) = (file.start, file.end) else {
        return Err(NEEDS_TIMES.to_string());
    };
    if start.is_day() != end.is_day() {
        return Err(MIXED_TIMES.to_string());
    }
    let was_day = matches!(shown.event.when, EventWhen::AllDay { .. });
    let occurrence = mode == FileMode::EditOne && shown.event.recurring;
    if occurrence && start.is_day() != was_day {
        return Err(OCCURRENCE_SWITCH.to_string());
    }
    Ok((start, end))
}

/// The saved times beside the event's, in the zone named `zone`. A half the user left as Rail
/// wrote it (the `opened` file's) keeps the event's instant, seconds included.
fn times_change(
    shown: &EventDetail,
    opened: &ParsedFile,
    start: FileTime,
    end: FileTime,
    zone: &str,
) -> Result<TimesChange, String> {
    let before = EventTimes::from(&shown.event.when);
    let written = event_times(start, end, zone)?;
    let after = kept_halves(
        written,
        &before,
        opened.start == Some(start),
        opened.end == Some(end),
    );
    check_times(&after)?;
    Ok(TimesChange { before, after })
}

/// `after` with the start (when `start_kept`) and the end (when `end_kept`) of timed `before`.
fn kept_halves(
    after: EventTimes,
    before: &EventTimes,
    start_kept: bool,
    end_kept: bool,
) -> EventTimes {
    match (after, before) {
        (
            EventTimes::Timed { starts_at, ends_at },
            EventTimes::Timed {
                starts_at: shown_start,
                ends_at: shown_end,
            },
        ) => EventTimes::Timed {
            starts_at: if start_kept { *shown_start } else { starts_at },
            ends_at: if end_kept { *shown_end } else { ends_at },
        },
        (after, _) => after,
    }
}

/// The guest changes of `guests`: each added guest held to the one-guest rule, no address in
/// both lists, and, when guests are added, the cap over the lists the file now holds.
fn guest_changes(guests: GuestEdits, own: &str) -> Result<EventChanges, String> {
    let read = (guests.added.iter())
        .map(|(role, entry)| added_guest(entry, *role))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(address) = guests.in_both.first() {
        return Err(in_both(address));
    }
    let added = guest_list(&read, own)?;
    if !added.is_empty() {
        let kept = (guests.kept.iter()).map(|(address, role)| (address.as_str(), *role));
        let new = (added.iter()).map(|guest| (guest.address.as_str(), guest.role));
        check_guest_count(kept.chain(new), own)?;
    }
    let moved = |(address, role)| RoleChange {
        address: Untrusted::new(address),
        role,
    };
    Ok(EventChanges {
        added,
        removed: guests.removed.into_iter().map(Untrusted::new).collect(),
        role_changed: guests.moved.into_iter().map(moved).collect(),
        ..EventChanges::default()
    })
}

/// The refusal of stored `address` in both lists: quoting it only when mail takes it as
/// written.
fn in_both(address: &str) -> String {
    let guest = Guest {
        address: address.to_string(),
        name: None,
        role: Role::Required,
    };
    if check_guest(&guest).is_ok() {
        both_roles(address)
    } else {
        IN_BOTH.to_string()
    }
}

/// The file of `shown` with each new value of `changes` written over it, and its meeting asked
/// for again. The fields `changes` leaves alone show `shown`'s values.
#[must_use]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the calendar's edit flow opens edit files through it"
    )
)]
pub fn reopen(shown: &EventDetail, changes: &EventChanges, ctx: &FileContext) -> String {
    let after = |change: &Option<TextChange>| {
        (change.as_ref()).map(|change| Untrusted::new(change.after.clone()))
    };
    let event = EventSummary {
        summary: after(&changes.title).unwrap_or_else(|| shown.event.summary.clone()),
        location: match &changes.place {
            Some(place) if place.after.is_empty() => None,
            Some(_) => after(&changes.place),
            None => shown.event.location.clone(),
        },
        when: (changes.times.as_ref()).map_or_else(
            || shown.event.when.clone(),
            |times| when(&reopened_times(times, &EventTimes::from(&shown.event.when))),
        ),
        ..shown.event.clone()
    };
    let written = EventDetail {
        event,
        body: after(&changes.description).or_else(|| shown.body.clone()),
        attendees: with_guests(&shown.attendees, changes, &ctx.own_address),
        ..shown.clone()
    };
    render_with(&written, ctx, changes.meeting)
}

/// The times a failed `change` writes over the event's `fresh` ones, each half judged on its
/// own when all three are timed or all three are whole days: a half the change moved is its
/// `after`, and a half it left is the event's now. In any other case the whole `after`. An End
/// this puts before the Start is left for the save's own rule to refuse.
fn reopened_times(change: &TimesChange, fresh: &EventTimes) -> EventTimes {
    use EventTimes::{AllDay, Timed};
    match (&change.before, &change.after, fresh) {
        (
            Timed { starts_at, ends_at },
            Timed {
                starts_at: start,
                ends_at: end,
            },
            Timed {
                starts_at: fresh_start,
                ends_at: fresh_end,
            },
        ) => Timed {
            starts_at: half(starts_at, start, fresh_start),
            ends_at: half(ends_at, end, fresh_end),
        },
        (
            AllDay {
                start_date,
                end_date,
            },
            AllDay {
                start_date: start,
                end_date: end,
            },
            AllDay {
                start_date: fresh_start,
                end_date: fresh_end,
            },
        ) => AllDay {
            start_date: half(start_date, start, fresh_start),
            end_date: half(end_date, end, fresh_end),
        },
        _ => change.after.clone(),
    }
}

/// One half of the times: `fresh` when the change left it as `before`, else `after`.
fn half<T: PartialEq + Clone>(before: &T, after: &T, fresh: &T) -> T {
    if after == before {
        fresh.clone()
    } else {
        after.clone()
    }
}

/// `times` as an event's, in no zone of its own: the file writes them in its zone.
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

/// The new event a create file describes, checked by every rule a new event follows.
///
/// # Errors
/// The first header or value the file gets wrong.
pub fn draft(text: &str, ctx: &FileContext) -> Result<EventDraft, FileError> {
    let file = parse(text, ctx, false)?;
    let draft = new_event(file, &ctx.zone).map_err(FileError::value)?;
    checked_draft(&draft, &ctx.zone, &ctx.own_address).map_err(FileError::value)
}

/// The new event `file` describes in the zone named `zone`, each guest read as mail reads it.
fn new_event(file: ParsedFile, zone: &str) -> Result<EventDraft, String> {
    let (Some(start), Some(end)) = (file.start, file.end) else {
        return Err(NEEDS_TIMES.to_string());
    };
    let listed = |role: Role, entries: Option<Vec<String>>| {
        (entries.unwrap_or_default().into_iter()).map(move |entry| (role, entry))
    };
    let guests = listed(Role::Required, file.guests)
        .chain(listed(Role::Optional, file.optional))
        .map(|(role, entry)| added_guest(&entry, role))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(EventDraft {
        title: file.title.unwrap_or_default(),
        place: file.place.unwrap_or_default(),
        times: event_times(start, end, zone)?,
        description: file.description,
        guests,
        meeting: file.meeting,
        repeat: file.repeat,
    })
}
