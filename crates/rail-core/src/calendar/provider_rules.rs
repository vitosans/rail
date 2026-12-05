//! The rules a new event follows because of what its provider can take, with the words each
//! refusal gives. The daemon checks them before it queues a change, and the provider again
//! before it sends one, so both give the same words.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};

use super::event::EventTimes;
use super::event_rules::{event_zone, plain_description};
use crate::provider::graph::windows_zones::windows_name;

/// The refusal of a description change on a Microsoft 365 event with a meeting link.
pub const TEAMS_DESCRIPTION: &str = "Microsoft 365 keeps a Teams meeting's join details in its \
    description, so Rail cannot change the description of an event with a meeting link.";

/// Whether the description `after` is already the start of the event's description `fresh`,
/// with Microsoft 365's join text for the meeting `join_url` after it: `after` is not empty,
/// `fresh` starts with it, and the rest begins with a line break and holds `join_url`. Both
/// texts are compared as `plain_description` gives them. Anything else is false, so a caller
/// that refuses on false fails closed: Rail cannot tell join text from text someone else wrote,
/// least of all after an empty `after`.
#[must_use]
pub fn after_with_join_text(fresh: &str, after: &str, join_url: Option<&str>) -> bool {
    let after = plain_description(after);
    let fresh = plain_description(fresh);
    let (Some(join_url), false) = (join_url, after.is_empty()) else {
        return false;
    };
    fresh
        .strip_prefix(after.as_str())
        .is_some_and(|rest| rest.starts_with('\n') && rest.contains(join_url))
}

/// Why Microsoft 365 cannot take an event with `times` in `zone` (`repeats`: the event repeats),
/// in the words to show; `None` when it can. The checks, in order:
/// - a zone jiff cannot load gives the words `calendar.events` gives, so no later words name a
///   zone jiff refuses;
/// - an all-day or repeating event needs the zone's Windows name, which Rail's table may lack;
/// - a timed repeating event whose local start, then whose local end, happens twice (the day
///   the clocks go back): Microsoft 365 takes a series' times as wall times in a named zone and
///   does not say which of the two it would use. A one-off goes in UTC, which pins the instant.
///
/// The daemon checks it before it queues a create, and the Microsoft 365 provider again before
/// it sends one, because the machine's tz database may change in between.
#[must_use]
pub fn microsoft_zone_refusal(times: &EventTimes, repeats: bool, zone: &str) -> Option<String> {
    let tz = match event_zone(zone) {
        Ok(tz) => tz,
        Err(words) => return Some(words),
    };
    let all_day = matches!(times, EventTimes::AllDay { .. });
    if (all_day || repeats) && windows_name(zone).is_none() {
        return Some(no_microsoft_zone(zone));
    }
    let EventTimes::Timed { starts_at, ends_at } = times else {
        return None;
    };
    if !repeats {
        return None;
    }
    if let Some(wall) = twice_at(*starts_at, &tz) {
        return Some(happens_twice_words(wall, zone, "start"));
    }
    twice_at(*ends_at, &tz).map(|wall| happens_twice_words(wall, zone, "end"))
}

/// The refusal of an all-day or repeating event in `zone`, which has no Windows name.
#[must_use]
pub fn no_microsoft_zone(zone: &str) -> String {
    format!(
        "Rail has no Microsoft 365 name for the time zone {zone}, so it cannot add all-day or \
         repeating events in it."
    )
}

/// The refusal of a series whose `edge` ("start" or "end") reads `wall`, a wall time that
/// happens twice in `zone`.
fn happens_twice_words(wall: DateTime, zone: &str, edge: &str) -> String {
    format!(
        "{:02}:{:02} on {} happens twice in {zone}, and Microsoft 365 does not say which one a \
         series would {edge} at; {edge} it at another time or on another day.",
        wall.hour(),
        wall.minute(),
        wall.date()
    )
}

/// The wall time the instant `second` reads in `zone`, when that wall time happens twice there.
fn twice_at(second: i64, zone: &TimeZone) -> Option<DateTime> {
    let wall = zone.to_datetime(Timestamp::from_second(second).ok()?);
    happens_twice(wall, zone).then_some(wall)
}

/// Whether the wall time `wall` happens twice in `zone`, as when the clocks go back. A wall time
/// the clocks skip, when they go forward, does not.
pub(crate) fn happens_twice(wall: DateTime, zone: &TimeZone) -> bool {
    matches!(
        zone.to_ambiguous_timestamp(wall).offset(),
        AmbiguousOffset::Fold { .. }
    )
}
