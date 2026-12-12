//! The details once `calendar.event` answered: the attendee counts' fixed order and the
//! attendee lines, the description's lines, every provider string escaped, and the muted lines
//! for what the reply left out. The summary lines are `details_tests.rs`'.

use rail_core::calendar::model::{Response, Role};
use rail_core::ops::{CalendarInfo, EventDetail, EventSummary, Organizer};

use super::details::{ChangeKeys, DetailLine, Read, Source, detail_lines};
use super::details_tests::{COLS, PLAIN_WHEN, from, line, muted, plain, texts, utc};
use super::fixtures::{BLUE, WIDE, attendee, calendar, detail};

/// The lines of a read `detail` in UTC, with no calendar.
fn held(detail: &EventDetail) -> Vec<DetailLine> {
    let clock = utc();
    detail_lines(&Source {
        event: &detail.event,
        read: Read::Held(detail),
        calendar: None,
        clock: &clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    })
}

#[test]
fn the_counts_keep_a_fixed_order_and_the_attendees_the_daemons() {
    let person = |name: &str, response| {
        attendee(
            &format!("{name}@example.com"),
            Some(name),
            response,
            Role::Required,
        )
    };
    let attendees = vec![
        person("Noa", Response::None),
        person("Dee", Response::Declined),
        person("Ola", Response::Organizer),
        person("Ned", Response::NeedsAction),
        person("Tia", Response::Tentative),
        person("Ada", Response::Accepted),
        person("Abe", Response::Accepted),
    ];

    let lines = texts(&held(&detail(plain(), None, attendees)));

    assert_eq!(
        from(&lines, 2),
        [
            "Attendees: 7 (1 organizer, 2 accepted, 1 tentative, 1 declined, 1 needs reply, 1 \
             no answer)",
            "no answer   Noa",
            "declined    Dee",
            "organizer   Ola",
            "needs reply Ned",
            "tentative   Tia",
            "accepted    Ada",
            "accepted    Abe",
        ]
    );
}

#[test]
fn an_attendee_without_a_name_shows_the_address_and_roles_are_marked() {
    let attendees = vec![
        attendee(
            "room4@example.com",
            None,
            Response::Accepted,
            Role::Resource,
        ),
        attendee(
            "kim@example.com",
            Some(""),
            Response::Tentative,
            Role::Optional,
        ),
    ];

    let lines = texts(&held(&detail(plain(), None, attendees)));

    assert_eq!(
        from(&lines, 3),
        [
            "accepted    room4@example.com (resource)",
            "tentative   kim@example.com (optional)",
        ]
    );
}

#[test]
fn every_provider_string_comes_out_escaped() {
    const RED: &str = "\x1b[31m";
    let event = EventSummary {
        summary: format!("{RED}Budget").into(),
        location: Some(format!("{RED}Room").into()),
        organizer: Some(Organizer {
            address: format!("{RED}dana@example.com").into(),
            name: Some(format!("{RED}Dana").into()),
        }),
        join_url: Some(format!("https://x.example.com/{RED}").into()),
        ..plain()
    };
    let guest = format!("{RED}Kim");
    let attendees = vec![attendee(
        &format!("{RED}kim@example.com"),
        Some(&guest),
        Response::Accepted,
        Role::Required,
    )];
    let detail = detail(event, Some(&format!("first\n{RED}second")), attendees);
    let work = CalendarInfo {
        name: format!("{RED}Work").into(),
        ..calendar(1, "work", Some(BLUE), WIDE)
    };
    let clock = utc();

    let lines = texts(&detail_lines(&Source {
        event: &detail.event,
        read: Read::Held(&detail),
        calendar: Some(&work),
        clock: &clock,
        cols: COLS,
        answer_key: "y".into(),
        change_keys: ChangeKeys::default(),
        note: None,
    }));

    assert!(lines.iter().all(|line| !line.contains('\x1b')), "{lines:?}");
    assert_eq!(line(&lines, 0), Some("\\u{1b}[31mBudget"));
    assert_eq!(lines.last().map(String::as_str), Some("\\u{1b}[31msecond"));
    // The summary, calendar, location, organizer, join link, guest and body line.
    let escaped = lines.iter().filter(|line| line.contains("\\u{1b}[31m"));
    assert_eq!(escaped.count(), 7, "{lines:?}");
}

#[test]
fn the_body_keeps_its_lines_after_a_blank_line() {
    let body = "Q4 numbers\r\n\nthen\thiring\n";

    let lines = texts(&held(&detail(plain(), Some(body), Vec::new())));

    assert_eq!(
        lines,
        vec![
            "Budget sync",
            PLAIN_WHEN,
            "",
            "Q4 numbers",
            "",
            "then    hiring"
        ]
    );
}

#[test]
fn a_cut_description_and_left_out_attendees_each_add_a_muted_line() {
    const LEFT_OUT: &str = "and 3 more attendees Rail does not show";
    const CUT: &str = "(the description goes on; Rail shows the first 256 KiB)";
    let ana = attendee(
        "ana@example.com",
        Some("Ana Diaz"),
        Response::Accepted,
        Role::Required,
    );
    let cut = EventDetail {
        body_cut: true,
        attendees_left_out: 3,
        ..detail(plain(), Some("Q4"), vec![ana])
    };

    let lines = held(&cut);

    assert_eq!(
        texts(&lines),
        vec![
            "Budget sync",
            PLAIN_WHEN,
            "Attendees: 1 (1 accepted)",
            "accepted    Ana Diaz",
            LEFT_OUT,
            "",
            "Q4",
            CUT,
        ]
    );
    assert_eq!(muted(&lines), vec![LEFT_OUT, CUT]);
    let one = EventDetail {
        attendees_left_out: 1,
        ..cut
    };
    let lines = texts(&held(&one));
    assert!(lines.contains(&"and 1 more attendee Rail does not show".to_string()));
}
