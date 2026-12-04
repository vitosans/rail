//! The rules a new event's values and a change's new values follow, with the words each
//! refusal gives. The daemon and the event file apply the same functions, so a hand-written
//! request gets the refusals the editor gives. No refusal quotes a title, place, description or
//! name.

use std::collections::HashSet;

use jiff::Timestamp;
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};

use super::event::{EventDraft, EventTimes, Guest, Repeat, RepeatEnd, RepeatEvery};
use super::model::Role;
use crate::ops::calendar::{UNKNOWN_ZONE, out_of_range, parse_date};
use crate::ops::drafts::parse_recipient;

/// The most characters a title or a place has.
pub const MAX_FIELD_CHARS: usize = 1_024;
/// The most UTF-8 bytes a description has.
pub const MAX_DESCRIPTION_BYTES: usize = 64 * 1024;
/// The most guests an event may have once Rail adds one: rooms and the account itself are not
/// counted.
pub const MAX_GUESTS: usize = 200;
/// The most occurrences a repeat given as a count may have.
pub const MAX_REPEAT_COUNT: u16 = 999;

/// A change to a whole series that moves its times.
pub const SERIES_TIMES: &str =
    "A change to the whole series cannot move it; change one occurrence instead.";
/// A change to a stored event that sets how it repeats.
pub const NO_REPEAT_CHANGE: &str = "Rail cannot change how an existing event repeats.";
/// A meeting asked for on an event that already has a join link.
pub const LINK_KEPT: &str = "This event already has a meeting link, and a link cannot be removed.";
/// An empty title on a new event, or a title changed to empty.
pub const NO_TITLE: &str = "An event needs a title.";
/// A Start and an End of which one has a time and the other is a date.
pub const MIXED_TIMES: &str = "Start and End must both have a time, or both be dates.";
/// A change that turns one occurrence of a series all-day, or timed.
pub const OCCURRENCE_SWITCH: &str =
    "One occurrence of a series cannot switch between a time and all day.";
/// An End at or before its Start.
pub const END_BEFORE_START: &str = "End must come after Start.";
/// A weekdays repeat whose Start falls on a Saturday or a Sunday.
pub const WEEKEND_START: &str = "A weekdays repeat must start on a weekday.";
/// A monthly repeat whose Start is the 29th, 30th or 31st.
pub const MONTH_END_START: &str = "Google and Microsoft 365 handle months without that day \
    differently; start the series on the 28th or earlier.";
/// A yearly repeat whose Start is 29 February.
pub const LEAP_DAY_START: &str = "Google and Microsoft 365 handle years without 29 February \
    differently; start the series on another day.";
/// A repeat whose last day comes before its Start's.
pub const UNTIL_BEFORE_START: &str = "The repeat ends before the event starts.";
/// A repeat given as a count outside 1 to `MAX_REPEAT_COUNT`.
pub const REPEAT_COUNT: &str = "A repeat runs 1 to 999 times.";
/// A title of more than `MAX_FIELD_CHARS` characters.
pub const LONG_TITLE: &str = "The title is longer than 1,024 characters.";
/// A place of more than `MAX_FIELD_CHARS` characters.
pub const LONG_PLACE: &str = "Where is longer than 1,024 characters.";
/// A description of more than `MAX_DESCRIPTION_BYTES` bytes.
pub const LONG_DESCRIPTION: &str = "The description is longer than 64 KiB.";
/// Guests added past `MAX_GUESTS`.
pub const TOO_MANY_GUESTS: &str = "Rail keeps an event to 200 guests, so it cannot add more.";
/// A guest added with the role of a room or a piece of equipment.
pub const ROOM_GUEST: &str = "Rail does not add rooms or equipment as guests.";

/// How the date rules name each date in their words.
const START: &str = "Start";
const END: &str = "End";
pub(crate) const REPEAT_END: &str = "The repeat's end";
/// The last day of the month every month has.
const LAST_DAY_OF_EVERY_MONTH: i8 = 28;
const FEBRUARY: i8 = 2;
const LEAP_DAY: i8 = 29;
/// Mail's words for an address it reads as another one.
const MALFORMED: &str = "an address is malformed";
/// What ends a description and is trimmed from it.
const TRAILING_BLANKS: [char; 3] = [' ', '\t', '\n'];

/// The refusal of a wall time the clocks skip in `zone` on `date`.
#[must_use]
pub fn skipped_time(date: Date, time: Time, zone: &str) -> String {
    format!(
        "{:02}:{:02} on {date} does not exist in {zone}: the clocks go forward then.",
        time.hour(),
        time.minute()
    )
}

/// The refusal of an address in both Guests and Optional. It quotes the address, so pass only
/// one that `check_guest` took.
#[must_use]
pub fn both_roles(address: &str) -> String {
    format!("{address} is in Guests and Optional; keep it in one.")
}

/// The refusal of a guest added in the list for `role`, with mail's words `why` for its
/// address, which never quote it.
#[must_use]
pub fn refused_guest(role: Role, why: &str) -> String {
    let list = match role {
        Role::Optional => "Optional",
        Role::Required | Role::Resource => "Guests",
    };
    format!("Rail cannot add a guest in {list}: {why}")
}

/// A new title, or a title changed: not blank, and at most `MAX_FIELD_CHARS` characters.
///
/// # Errors
/// A blank or too long title, in its words.
pub fn check_title(title: &str) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err(NO_TITLE.to_string());
    }
    within(title, MAX_FIELD_CHARS, LONG_TITLE)
}

/// A new or changed place: at most `MAX_FIELD_CHARS` characters; empty is none.
///
/// # Errors
/// A place too long, in its words.
pub fn check_place(place: &str) -> Result<(), String> {
    within(place, MAX_FIELD_CHARS, LONG_PLACE)
}

/// A new or changed description: at most `MAX_DESCRIPTION_BYTES` bytes; empty is none.
///
/// # Errors
/// A description too long, in its words.
pub fn check_description(description: &str) -> Result<(), String> {
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err(LONG_DESCRIPTION.to_string());
    }
    Ok(())
}

/// One guest to add: not a room, and an address (and name) mail would take as written, which
/// is what `parse_recipient` reads back from `"name" <address>`, or from the bare address. The
/// guest comes back as mail reads it: the address and role as given, the name trimmed, and
/// none for a blank one.
///
/// # Errors
/// A room, or mail's refusal, in words that never quote the guest.
pub fn check_guest(guest: &Guest) -> Result<Guest, String> {
    if guest.role == Role::Resource {
        return Err(ROOM_GUEST.to_string());
    }
    let written = match &guest.name {
        Some(name) => format!("\"{name}\" <{}>", guest.address),
        None => guest.address.clone(),
    };
    match parse_recipient(&written) {
        Ok(read) if read.address == guest.address => Ok(Guest {
            name: read.name,
            ..guest.clone()
        }),
        Ok(_) => Err(refused_guest(guest.role, MALFORMED)),
        Err(why) => Err(refused_guest(guest.role, &why)),
    }
}

/// A new event's or an event file's guests, each as `check_guest` returned it: the account's
/// own address left out, an address given again in the same list kept once as first written
/// (ASCII case ignored in both), and an address in both Guests and Optional refused. The
/// refusal quotes that address.
///
/// # Errors
/// The first address in both lists, in the words of `both_roles`.
pub fn guest_list(guests: &[Guest], own: &str) -> Result<Vec<Guest>, String> {
    let mut seen = HashSet::new();
    let kept: Vec<Guest> = (guests.iter())
        .filter(|guest| !guest.address.eq_ignore_ascii_case(own))
        .filter(|guest| seen.insert((guest.role.as_str(), guest.address.to_ascii_lowercase())))
        .cloned()
        .collect();
    let optional: HashSet<String> = (kept.iter())
        .filter(|guest| guest.role == Role::Optional)
        .map(|guest| guest.address.to_ascii_lowercase())
        .collect();
    let in_both = kept.iter().find(|guest| {
        guest.role == Role::Required && optional.contains(&guest.address.to_ascii_lowercase())
    });
    match in_both {
        Some(guest) => Err(both_roles(&guest.address)),
        None => Ok(kept),
    }
}

/// The guests `MAX_GUESTS` counts among `entries` (address and role): every entry but a room
/// and the account's own address, ASCII case ignored. Entries count as given, repeats included,
/// so a list a user typed (the event file's Guests and Optional) goes through `guest_list`
/// first, and a repeat counts once.
#[must_use]
pub fn guest_count<'a>(entries: impl IntoIterator<Item = (&'a str, Role)>, own: &str) -> usize {
    (entries.into_iter())
        .filter(|(address, role)| *role != Role::Resource && !address.eq_ignore_ascii_case(own))
        .count()
}

/// The guest cap, for a list that guests are added to: `entries` is the whole list after the
/// change, as `guest_count` counts it.
///
/// # Errors
/// More than `MAX_GUESTS`, in its words.
pub fn check_guest_count<'a>(
    entries: impl IntoIterator<Item = (&'a str, Role)>,
    own: &str,
) -> Result<(), String> {
    if guest_count(entries, own) > MAX_GUESTS {
        return Err(TOO_MANY_GUESTS.to_string());
    }
    Ok(())
}

/// A description as Rail compares and saves it: every run of `\r` right before a `\n` removed
/// (a lone `\r` stays), then the spaces, tabs and blank lines that end it.
#[must_use]
pub fn plain_description(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut returns = 0;
    for c in text.chars() {
        match c {
            '\r' => returns += 1,
            '\n' => {
                returns = 0;
                plain.push('\n');
            }
            _ => {
                plain.extend(std::iter::repeat_n('\r', returns));
                returns = 0;
                plain.push(c);
            }
        }
    }
    plain.extend(std::iter::repeat_n('\r', returns));
    plain.truncate(plain.trim_end_matches(TRAILING_BLANKS).len());
    plain
}

/// A new event, checked by every rule in this order: the zone, the times, the title, the
/// place, the description, the repeat, each guest, and the guest list. The draft comes back
/// with each guest as `check_guest` read it, and without the account's own address
/// `own_address` among them.
///
/// # Errors
/// The first rule the draft breaks, in its words.
pub fn checked_draft(
    draft: &EventDraft,
    zone: &str,
    own_address: &str,
) -> Result<EventDraft, String> {
    let tz = event_zone(zone)?;
    check_times(&draft.times)?;
    check_title(&draft.title)?;
    check_place(&draft.place)?;
    check_description(&draft.description)?;
    if let Some(repeat) = &draft.repeat {
        check_repeat(repeat, local_start_date(&draft.times, &tz)?)?;
    }
    let read: Vec<Guest> = draft
        .guests
        .iter()
        .map(check_guest)
        .collect::<Result<_, _>>()?;
    let guests = guest_list(&read, own_address)?;
    let entries = guests
        .iter()
        .map(|guest| (guest.address.as_str(), guest.role));
    check_guest_count(entries, own_address)?;
    Ok(EventDraft {
        guests,
        ..draft.clone()
    })
}

/// The zone a request's wall times, repeat and dates are read in.
///
/// # Errors
/// A name jiff does not know, with the words `calendar.events` gives for it.
pub fn event_zone(zone: &str) -> Result<TimeZone, String> {
    TimeZone::get(zone).map_err(|_| UNKNOWN_ZONE.to_string())
}

/// The instant, in Unix seconds, of the wall time `time` on `date` in `zone`. A time that
/// happens twice, when the clocks go back, is the earlier instant. Build `time` with
/// `Time::new`, which refuses a bad hour or minute.
///
/// # Errors
/// An unknown zone, a time the clocks skip, or a day outside the dates Rail handles.
pub fn wall_instant(date: Date, time: Time, zone: &str) -> Result<i64, String> {
    let tz = event_zone(zone)?;
    let wall = date.to_datetime(time);
    let offset = match tz.to_ambiguous_timestamp(wall).offset() {
        AmbiguousOffset::Gap { .. } => return Err(skipped_time(date, time, zone)),
        AmbiguousOffset::Fold { before, .. } => before,
        AmbiguousOffset::Unambiguous { offset } => offset,
    };
    offset
        .to_timestamp(wall)
        .map(Timestamp::as_second)
        .map_err(|_| out_of_range().message)
}

/// The local date of a new or changed event's Start in `zone`: the day `starts_at` falls on, or
/// `start_date`.
///
/// # Errors
/// An instant outside the dates Rail handles, or a `start_date` not written `YYYY-MM-DD`.
pub fn local_start_date(times: &EventTimes, zone: &TimeZone) -> Result<Date, String> {
    match times {
        EventTimes::Timed { starts_at, .. } => Ok(zone.to_datetime(instant(*starts_at)?).date()),
        EventTimes::AllDay { start_date, .. } => date(start_date, START),
    }
}

/// A new or changed event's times: instants Rail handles, dates written `YYYY-MM-DD`, and an
/// end after the start (an all-day end is the day after the last).
///
/// # Errors
/// The first rule the times break, in its words.
pub fn check_times(times: &EventTimes) -> Result<(), String> {
    let in_order = match times {
        EventTimes::Timed { starts_at, ends_at } => {
            instant(*starts_at)?;
            instant(*ends_at)?;
            ends_at > starts_at
        }
        EventTimes::AllDay {
            start_date,
            end_date,
        } => date(start_date, START)? < date(end_date, END)?,
    };
    if in_order {
        Ok(())
    } else {
        Err(END_BEFORE_START.to_string())
    }
}

/// A new event's repeat, against its Start's local date: a weekdays repeat starts on a weekday,
/// a monthly one on a day every month has, a yearly one not on 29 February; it ends on or after
/// that date, or after 1 to `MAX_REPEAT_COUNT` occurrences.
///
/// # Errors
/// The first rule the repeat breaks, in its words.
pub fn check_repeat(repeat: &Repeat, start: Date) -> Result<(), String> {
    let weekend = matches!(start.weekday(), Weekday::Saturday | Weekday::Sunday);
    let refusal = match repeat.every {
        RepeatEvery::Weekdays => weekend.then_some(WEEKEND_START),
        RepeatEvery::Monthly => (start.day() > LAST_DAY_OF_EVERY_MONTH).then_some(MONTH_END_START),
        RepeatEvery::Yearly => {
            (start.month() == FEBRUARY && start.day() == LEAP_DAY).then_some(LEAP_DAY_START)
        }
        RepeatEvery::Daily | RepeatEvery::Weekly | RepeatEvery::EveryTwoWeeks => None,
    };
    match refusal {
        Some(words) => Err(words.to_string()),
        None => check_repeat_end(&repeat.end, start),
    }
}

/// A repeat's end: on or after its Start's local date `start`, or a count Rail takes.
fn check_repeat_end(end: &RepeatEnd, start: Date) -> Result<(), String> {
    let refusal = match end {
        RepeatEnd::Never => None,
        RepeatEnd::Until { date: last } => {
            (date(last, REPEAT_END)? < start).then_some(UNTIL_BEFORE_START)
        }
        RepeatEnd::Times { count } => {
            (!(1..=MAX_REPEAT_COUNT).contains(count)).then_some(REPEAT_COUNT)
        }
    };
    refusal.map_or(Ok(()), |words| Err(words.to_string()))
}

/// `text` when it has at most `max` characters, else the refusal `words`.
fn within(text: &str, max: usize, words: &str) -> Result<(), String> {
    match text.chars().nth(max) {
        Some(_) => Err(words.to_string()),
        None => Ok(()),
    }
}

fn instant(second: i64) -> Result<Timestamp, String> {
    Timestamp::from_second(second).map_err(|_| out_of_range().message)
}

fn date(text: &str, which: &str) -> Result<Date, String> {
    parse_date(text, which).map_err(|refused| refused.message)
}
