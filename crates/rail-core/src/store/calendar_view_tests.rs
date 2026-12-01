//! The calendar store's span read: which stored events overlap a span of local days, in which
//! order, and what each row carries.

use jiff::Timestamp;
use jiff::civil::{Date, date};
use jiff::tz::TimeZone;

use super::Store;
use super::calendar::EventRow;
use super::calendar_events_tests::{
    all_day, at, full, store_with_two_calendars, timed, write_events,
};
use super::calendar_tests::NOW;
use crate::calendar::model::{EventStatus, EventTime, RemoteEvent, Response, Role};

/// `America/Los_Angeles` as a POSIX rule, so no time zone database is needed.
const LOS_ANGELES: &str = "PST8PDT,M3.2.0,M11.1.0";

fn los_angeles() -> TimeZone {
    TimeZone::posix(LOS_ANGELES).unwrap()
}

/// The days from `first` up to `end` (exclusive) in `zone`: their local starts as instants, as
/// the caller computes them, and the dates.
fn days(zone: &TimeZone, first: Date, end: Date) -> (Timestamp, Timestamp, Date, Date) {
    let start = |day: Date| day.to_zoned_datetime(zone.clone()).unwrap().timestamp();
    (start(first), start(end), first, end)
}

/// The rows of `calendars` that overlap the days from `first` up to `end` in `zone`.
fn overlapping(
    store: &Store,
    zone: &TimeZone,
    first: Date,
    end: Date,
    calendars: &[i64],
) -> Vec<EventRow> {
    let (from, to, from_date, to_date) = days(zone, first, end);
    store
        .events_overlapping(from, to, from_date, to_date, calendars)
        .unwrap()
}

/// The remote ids of `calendars`' events on the local `day` in `zone`, in the read's order.
fn on_day(store: &Store, zone: &TimeZone, day: Date, calendars: &[i64]) -> Vec<String> {
    overlapping(store, zone, day, day.tomorrow().unwrap(), calendars)
        .into_iter()
        .map(|row| row.remote_id)
        .collect()
}

/// The instant, in Unix seconds, of `hour`:`minute` on `day` in `zone`.
fn local(zone: &TimeZone, day: Date, hour: i8, minute: i8) -> i64 {
    day.at(hour, minute, 0, 0)
        .to_zoned_datetime(zone.clone())
        .unwrap()
        .timestamp()
        .as_second()
}

#[test]
fn a_timed_event_across_midnight_shows_on_both_days() {
    let zone = los_angeles();
    let (mut store, [cal, _]) = store_with_two_calendars();
    let (mon, tue, wed) = (date(2026, 9, 21), date(2026, 9, 22), date(2026, 9, 23));
    let across = timed("across", local(&zone, mon, 23, 0), local(&zone, tue, 1, 0));
    let to_midnight = timed(
        "to-midnight",
        local(&zone, mon, 22, 0),
        local(&zone, tue, 0, 0),
    );
    assert_eq!(
        write_events(&mut store, cal, vec![across, to_midnight]),
        (2, 0)
    );

    assert_eq!(
        on_day(&store, &zone, mon, &[cal]),
        ["to-midnight", "across"]
    );
    assert_eq!(
        on_day(&store, &zone, tue, &[cal]),
        ["across"],
        "one that ends at midnight is not on the next day"
    );
    assert!(on_day(&store, &zone, wed, &[cal]).is_empty());
}

#[test]
fn a_zero_length_event_shows_on_its_day_and_only_there() {
    let zone = los_angeles();
    let (mut store, [cal, _]) = store_with_two_calendars();
    let (mon, tue) = (date(2026, 9, 21), date(2026, 9, 22));
    let midnight = local(&zone, tue, 0, 0);
    let noon = local(&zone, tue, 12, 0);
    let events = vec![
        timed("at-midnight", midnight, midnight),
        timed("at-noon", noon, noon),
    ];
    assert_eq!(write_events(&mut store, cal, events), (2, 0));

    assert_eq!(
        on_day(&store, &zone, tue, &[cal]),
        ["at-midnight", "at-noon"]
    );
    assert!(
        on_day(&store, &zone, mon, &[cal]).is_empty(),
        "one at a day's first instant is not on the day before"
    );
}

#[test]
fn an_all_day_events_end_date_is_exclusive_in_any_zone() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    let (mon, tue, wed, thu) = (
        date(2026, 9, 21),
        date(2026, 9, 22),
        date(2026, 9, 23),
        date(2026, 9, 24),
    );
    let events = vec![all_day("one-day", tue, wed), all_day("two-days", tue, thu)];
    assert_eq!(write_events(&mut store, cal, events), (2, 0));

    let kiritimati = TimeZone::posix("<+14>-14").unwrap();
    for zone in [los_angeles(), TimeZone::UTC, kiritimati] {
        assert!(on_day(&store, &zone, mon, &[cal]).is_empty(), "{zone:?}");
        assert_eq!(
            on_day(&store, &zone, tue, &[cal]),
            ["one-day", "two-days"],
            "{zone:?}"
        );
        assert_eq!(on_day(&store, &zone, wed, &[cal]), ["two-days"], "{zone:?}");
        assert!(on_day(&store, &zone, thu, &[cal]).is_empty(), "{zone:?}");
    }
}

/// Events just before, at the start of, at the end of and just after `day`, named `name-…`.
fn around(zone: &TimeZone, name: &str, day: Date) -> Vec<RemoteEvent> {
    let (before, after) = (day.yesterday().unwrap(), day.tomorrow().unwrap());
    let quarter = |remote: &str, on: Date, hour: i8, minute: i8| {
        let start = local(zone, on, hour, minute);
        timed(&format!("{name}-{remote}"), start, start + 900)
    };
    vec![
        quarter("eve", before, 23, 30),
        quarter("early", day, 0, 30),
        quarter("late", day, 23, 30),
        quarter("next", after, 0, 30),
    ]
}

#[test]
fn days_of_23_and_25_hours_in_los_angeles_neither_lose_nor_repeat_an_event() {
    let zone = los_angeles();
    let (mut store, [cal, _]) = store_with_two_calendars();
    let (spring, fall) = (date(2026, 3, 8), date(2026, 11, 1));
    let mut events = around(&zone, "spring", spring);
    events.extend(around(&zone, "fall", fall));
    // 01:30 comes twice on 2026-11-01: first in PDT (08:30 UTC), then in PST (09:30 UTC).
    let utc = |text: &str| text.parse::<Timestamp>().unwrap().as_second();
    let pdt = utc("2026-11-01T08:30:00Z");
    let pst = utc("2026-11-01T09:30:00Z");
    events.push(timed("fall-pdt", pdt, pdt + 900));
    events.push(timed("fall-pst", pst, pst + 900));
    assert_eq!(write_events(&mut store, cal, events), (10, 0));

    let hours = |day: Date| {
        let (from, to, _, _) = days(&zone, day, day.tomorrow().unwrap());
        (to.as_second() - from.as_second()) / 3600
    };
    assert_eq!((hours(spring), hours(fall)), (23, 25));
    let on = |day: Date| on_day(&store, &zone, day, &[cal]);
    assert_eq!(on(spring.yesterday().unwrap()), ["spring-eve"]);
    assert_eq!(on(spring), ["spring-early", "spring-late"]);
    assert_eq!(on(spring.tomorrow().unwrap()), ["spring-next"]);
    assert_eq!(on(fall.yesterday().unwrap()), ["fall-eve"]);
    assert_eq!(
        on(fall),
        ["fall-early", "fall-pdt", "fall-pst", "fall-late"]
    );
    assert_eq!(on(fall.tomorrow().unwrap()), ["fall-next"]);
}

#[test]
fn only_the_listed_calendars_events_are_returned() {
    let zone = los_angeles();
    let (mut store, [cal, team]) = store_with_two_calendars();
    let tue = date(2026, 9, 22);
    let noon = local(&zone, tue, 12, 0);
    assert_eq!(
        write_events(&mut store, cal, vec![timed("mine", noon, noon + 3600)]),
        (1, 0)
    );
    assert_eq!(
        write_events(
            &mut store,
            team,
            vec![timed("team", noon + 60, noon + 3600)]
        ),
        (1, 0)
    );

    assert_eq!(on_day(&store, &zone, tue, &[team]), ["team"]);
    assert_eq!(on_day(&store, &zone, tue, &[cal, team]), ["mine", "team"]);
    assert!(
        on_day(&store, &zone, tue, &[]).is_empty(),
        "no calendar listed, no events"
    );
}

#[test]
fn a_span_lists_all_day_events_by_date_then_timed_ones_by_start_each_with_its_columns() {
    let zone = los_angeles();
    let (mut store, [cal, _]) = store_with_two_calendars();
    let (tue, wed, thu) = (date(2026, 9, 22), date(2026, 9, 23), date(2026, 9, 24));
    let noon = local(&zone, tue, 12, 0);
    let meeting_time = EventTime::Timed {
        start: at(noon),
        end: at(noon + 1800),
        zone: Some("Europe/Berlin".into()),
    };
    let meeting = RemoteEvent {
        time: meeting_time.clone(),
        ..full("meeting")
    };
    let events = vec![
        meeting,
        timed("early", noon - 3600, noon - 1800),
        all_day("holiday", wed, thu),
        all_day("trip", tue, thu),
    ];
    assert_eq!(write_events(&mut store, cal, events), (4, 0));

    let rows = overlapping(&store, &zone, tue, thu, &[cal]);

    let order: Vec<&str> = rows.iter().map(|row| row.remote_id.as_str()).collect();
    assert_eq!(order, ["trip", "holiday", "early", "meeting"]);
    assert_eq!(rows[0].time, all_day("trip", tue, thu).time);
    assert_eq!(
        rows[3],
        EventRow {
            id: rows[3].id,
            calendar_id: cal,
            remote_id: "meeting".into(),
            series_remote: Some("weekly".into()),
            summary: "Planning".into(),
            location: Some("Room 4".into()),
            time: meeting_time,
            status: EventStatus::Tentative,
            my_response: Response::NeedsAction,
            organizer_name: Some("Dana".into()),
            organizer_address: Some("dana@example.com".into()),
            join_url: Some("https://meet.example.com/abc".into()),
        }
    );
}

/// The store id of the calendar's event `remote`.
fn event_id(store: &Store, calendar_id: i64, remote: &str) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT id FROM events WHERE calendar_id = ?1 AND remote_id = ?2",
            rusqlite::params![calendar_id, remote],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_detail_read_carries_the_body_and_the_attendees_in_the_order_written() {
    let (mut store, [cal, _]) = store_with_two_calendars();
    let events = vec![full("meeting"), timed("plain", NOW, NOW + 60)];
    assert_eq!(write_events(&mut store, cal, events), (2, 0));
    let (meeting, plain) = (
        event_id(&store, cal, "meeting"),
        event_id(&store, cal, "plain"),
    );

    let detail = store
        .event_detail(meeting)
        .unwrap()
        .expect("a stored event");
    assert_eq!(detail.event.id, meeting);
    assert_eq!(detail.event.calendar_id, cal);
    assert_eq!(detail.event.series_remote.as_deref(), Some("weekly"));
    assert_eq!(detail.body.as_deref(), Some("Agenda\nfirst"));
    let guests = store.event_attendees(meeting).unwrap();
    let seen: Vec<_> = guests
        .iter()
        .map(|g| (g.address.as_str(), g.name.as_deref(), g.role, g.response))
        .collect();
    let expected = [
        (
            "dana@example.com",
            Some("DANA@EXAMPLE.COM"),
            Role::Required,
            Response::Organizer,
        ),
        (
            "w@example.com",
            Some("W@EXAMPLE.COM"),
            Role::Optional,
            Response::NeedsAction,
        ),
    ];
    assert_eq!(seen, expected);

    assert_eq!(store.event_detail(plain).unwrap().unwrap().body, None);
    assert_eq!(store.event_attendees(plain).unwrap(), Vec::new());
    let never = meeting.max(plain) + 1;
    assert_eq!(store.event_detail(never).unwrap(), None);
    assert_eq!(store.event_attendees(never).unwrap(), Vec::new());
}
