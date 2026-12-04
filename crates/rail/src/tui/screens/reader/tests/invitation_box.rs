//! The answer box `y` opens in mail's reader, in its invitation form, read from the store: the
//! organizer in place of the calendar and the answer without its hint, then where an emailed
//! answer goes (Google), the warning when the invitation does not list the account (Google)
//! or no event is stored for it yet (Microsoft 365), no block with a stored event, and the
//! stored event's line and the unverified warning as notes; the summary and the organizer
//! escaped; snapshots at both sizes.

use crossterm::event::KeyCode;
use rail_core::calendar::invitation::InvitationFacts;
use rail_core::store::Store;

use super::super::{SIZES, STARTS, store_event};
use super::{Fixture, Thread, box_rows, box_rows_at, draw, open, press};
use crate::tui::test_util::invitation_facts;

/// Rows 1 to 7 of every box here: Budget sync, an hour after the fixed clock's now.
const HEAD: [&str; 7] = [
    "Budget sync",
    "Fri 10 Oct 2025, 13:40 to 14:10",
    "Organizer: sam@example.com",
    "Your answer: none in Rail yet",
    "",
    "a accept   t tentative   d decline",
    "A, T or D: the same, with a note",
];
const EMAILED: [&str; 3] = [
    "If Google Calendar does not have this event, Rail",
    "emails your answer to:",
    "sam@example.com",
];
const NOT_LISTED: [&str; 3] = [
    "You were invited through a group or another address.",
    "Rail can answer only if Google Calendar has this",
    "event.",
];
const NO_EVENT: [&str; 2] = [
    "Microsoft 365 has not put this invitation on your",
    "calendar. Rail may not be able to answer it.",
];
/// The stored event (an hour later, as Q3 budget review), then the unverified warning.
const NOTES: [&str; 4] = [
    "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  Q3",
    "budget review",
    "The organizer's address was not verified by the",
    "receiving server; check the meeting before answering.",
];
/// The blank row and the hint at the foot of every box.
const FOOT: [&str; 2] = ["", "Esc cancel"];
const MEETING_SECS: i64 = 1_800;

/// Each case's thread: work's one invitation to Budget sync, the calendar on.
fn case(facts: InvitationFacts, vouched: bool, prepare: fn(&Store)) -> Thread {
    Thread {
        mails: vec![Some(facts)],
        calendar_on: true,
        config: "",
        vouched,
        prepare,
    }
}

fn google() -> Thread {
    case(invitation_facts("Budget sync", STARTS), true, |_| {})
}

/// The invitation does not list the account's address among its guests.
fn not_listed() -> Thread {
    let facts = InvitationFacts {
        attendees: vec!["team@example.com".into()],
        ..invitation_facts("Budget sync", STARTS)
    };
    case(facts, true, |_| {})
}

fn m365_no_event() -> Thread {
    case(invitation_facts("Budget sync", STARTS), true, m365)
}

/// Microsoft 365, the request pointing to the meeting stored as the email has it, so nothing
/// reads otherwise.
fn m365_with_event() -> Thread {
    let prepare = |store: &Store| {
        m365(store);
        store_same_event(store);
    };
    let facts = InvitationFacts {
        event_remote: Some("e1".into()),
        ..invitation_facts("Budget sync", STARTS)
    };
    case(facts, true, prepare)
}

/// Google, the organizer not vouched for, and the meeting stored an hour later.
fn notes() -> Thread {
    case(invitation_facts("Budget sync", STARTS), false, store_event)
}

/// A summary and an organizer that each carry a terminal control sequence.
fn control_sequences() -> Thread {
    let facts = InvitationFacts {
        organizer: Some("sam\u{1b}[2J@example.com".into()),
        ..invitation_facts("Budget \u{1b}[2J sync", STARTS)
    };
    case(facts, true, |_| {})
}

/// An organizer address longer than the box's row, with a right-to-left override after `sam`.
fn hostile_organizer() -> Thread {
    let organizer = "sam\u{202e}-quarterly-planning-and-budget-review-group@calendar.example.com";
    let facts = InvitationFacts {
        organizer: Some(organizer.into()),
        ..invitation_facts("Budget sync", STARTS)
    };
    case(facts, true, |_| {})
}

fn m365(store: &Store) {
    let sql = "UPDATE accounts SET kind = 'm365' WHERE name = 'work'";
    store.conn().execute(sql, []).unwrap();
}

/// Work's primary calendar holds Budget sync at the email's time, waiting for an answer.
fn store_same_event(store: &Store) {
    let calendar = "INSERT INTO calendars (account_id, remote_id, name, is_primary)
                    VALUES (1, 'w@example.com', 'w@example.com', 1)";
    store.conn().execute(calendar, []).unwrap();
    let event = "INSERT INTO events (calendar_id, remote_id, ical_uid, summary, all_day,
                   starts_at, ends_at, status, my_response, organizer_address)
                 VALUES (last_insert_rowid(), 'e1', 'uid-1@example.com', 'Budget sync', 0,
                   ?1, ?2, 'confirmed', 'needs_action', 'sam@example.com')";
    let params = [STARTS, STARTS + MEETING_SECS];
    store.conn().execute(event, params).unwrap();
}

/// The thread opened and `y` pressed.
async fn boxed(setup: Thread) -> Fixture {
    let mut f = open(setup).await;
    press(&mut f, KeyCode::Char('y')).await;
    f
}

/// `boxed`, its large future on the heap.
async fn boxed_on_heap(setup: Thread) -> Fixture {
    Box::pin(boxed(setup)).await
}

/// `HEAD` with its answer row as `answer`, then `middle`, then the foot.
fn expected(answer: &str, middle: &[&str]) -> Vec<String> {
    let mut rows = HEAD.to_vec();
    rows[3] = answer;
    rows.extend(middle);
    rows.extend(FOOT);
    rows.into_iter().map(String::from).collect()
}

#[tokio::test]
async fn a_google_box_names_the_organizer_and_where_an_emailed_answer_goes() {
    let f = boxed_on_heap(google()).await;
    assert_eq!(box_rows(&f), expected(HEAD[3], &EMAILED));
}

#[tokio::test]
async fn a_google_invitation_not_listing_the_account_warns_in_the_box() {
    let f = boxed_on_heap(not_listed()).await;
    assert_eq!(box_rows(&f), expected(HEAD[3], &NOT_LISTED));
}

#[tokio::test]
async fn microsoft_365_with_no_event_yet_warns_in_the_box() {
    let f = boxed_on_heap(m365_no_event()).await;
    assert_eq!(box_rows(&f), expected(HEAD[3], &NO_EVENT));
}

/// Eleven rows: rows 1 to 7, the blank row, the hint and the border.
#[tokio::test]
async fn microsoft_365_with_an_event_has_no_block_and_the_box_is_eleven_rows() {
    let f = boxed_on_heap(m365_with_event()).await;
    let rows = box_rows(&f);
    assert_eq!(rows.len() + 2, 11, "{rows:#?}");
    assert_eq!(rows, expected("Your answer: needs reply", &[]));
}

#[tokio::test]
async fn the_stored_event_and_the_unverified_warning_show_as_notes_with_no_block() {
    let f = boxed_on_heap(notes()).await;
    assert_eq!(box_rows(&f), expected("Your answer: needs reply", &NOTES));
}

#[tokio::test]
async fn the_summary_and_the_organizer_are_escaped_before_the_box_draws_them() {
    let f = boxed_on_heap(control_sequences()).await;
    let rows = box_rows(&f);
    assert_eq!(rows[0], "Budget \\u{1b}[2J sync");
    assert_eq!(rows[2], "Organizer: sam\\u{1b}[2J@example.com");
    assert_eq!(rows[9], "sam\\u{1b}[2J@example.com", "the block's address");
    let screen = draw(&f, 90, 24);
    assert!(screen.contains("\\u{1b}[2J sync"), "{screen}");
}

/// An organizer too long for one row, with a right-to-left override: on a screen with room
/// for one row of its address, that row shows the override escaped and is cut with `…`.
#[tokio::test]
async fn a_long_hostile_organizers_cut_address_row_is_escaped() {
    let f = boxed_on_heap(hostile_organizer()).await;
    let rows = box_rows_at(&f, 4);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].starts_with("sam\\u{202e}-quarterly"), "{rows:?}");
    assert!(rows[0].ends_with('…'), "{rows:?}");
    assert!(!rows[0].contains('\u{202e}'), "{rows:?}");
    assert_eq!(rows[1], "Esc cancel");
}

/// A snapshot's name and the thread whose box it draws.
type Case = (&'static str, fn() -> Thread);

#[tokio::test]
async fn answer_box_invitation_snapshots() {
    let cases: [Case; 4] = [
        ("google", google),
        ("not_listed", not_listed),
        ("m365", m365_no_event),
        ("notes", notes),
    ];
    for (width, height) in SIZES {
        for (kind, setup) in cases {
            let f = boxed_on_heap(setup()).await;
            let name = format!("answer_box_invitation_{kind}_{width}x{height}");
            insta::assert_snapshot!(name, draw(&f, width, height));
        }
    }
}
