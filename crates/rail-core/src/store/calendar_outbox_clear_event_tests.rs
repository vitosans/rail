//! A re-read clears the sent new events, changes and deletions it shows. A change goes when the
//! stored copy shows every field it changed, or its event is gone; a deletion when its event is
//! gone or cancelled; a new event when an event of its calendar holds its id, as its own or as
//! its series'. A new event with no id yet only counts re-reads.

use jiff::civil::date;

use super::Store;
use super::calendar_events_tests::{at, full, store_with_two_calendars, timed, write_events};
use super::calendar_outbox::{
    CLEAR_AFTER_REREADS, CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite,
};
use super::calendar_outbox_claim_tests::{column, enqueue, write};
use super::calendar_outbox_event_tests::{create, delete, draft, half_hour, key, update};
use super::calendar_outbox_undo_tests::exists;
use super::calendar_tests::NOW;
use crate::calendar::change::ChangeScope;
use crate::calendar::event::{
    EventChanges, Guest, MeetingKind, RoleChange, TextChange, TimesChange,
};
use crate::calendar::model::{Attendee, EventStatus, EventTime, RemoteEvent, Response, Role};
use crate::ops::Untrusted;

/// `new` queued, claimed and sent, the provider having named no event for it; its row.
fn send(store: &mut Store, new: NewCalendarWrite) -> i64 {
    let id = enqueue(store, new);
    let claimed = write(store, CalendarOutboxWrite::Claim { account_id: 1 }, NOW);
    assert!(
        matches!(&claimed, CalendarOutboxOutcome::Claimed(Some(row)) if row.id == id),
        "{claimed:?}"
    );
    write(store, CalendarOutboxWrite::Sent { id, found: None }, NOW);
    id
}

fn text(before: &str, after: &str) -> TextChange {
    TextChange {
        before: Untrusted::new(before.into()),
        after: after.into(),
    }
}

fn guest(address: &str, role: Role) -> Attendee {
    Attendee {
        address: address.into(),
        name: None,
        role,
        response: Response::NeedsAction,
    }
}

/// A change to occurrence `e1` of the weekly series: every field, and each kind of guest
/// change.
fn every_change() -> EventChanges {
    EventChanges {
        title: Some(text("Planning", "Budget sync")),
        place: Some(text("Room 4", "")),
        times: Some(TimesChange {
            before: half_hour(NOW),
            after: half_hour(NOW + 600),
        }),
        description: Some(text("Agenda\nfirst", "Agenda\nNotes")),
        added: vec![Guest {
            address: "lee@example.com".into(),
            name: None,
            role: Role::Required,
        }],
        removed: vec![Untrusted::new("dana@example.com".into())],
        role_changed: vec![RoleChange {
            address: Untrusted::new("w@example.com".into()),
            role: Role::Required,
        }],
        meeting: None,
    }
}

/// Occurrence `e1` as a provider shows it once it holds `every_change`.
fn changed_e1() -> RemoteEvent {
    RemoteEvent {
        summary: "Budget sync".into(),
        location: None,
        time: EventTime::Timed {
            start: at(NOW + 600),
            end: at(NOW + 2400),
            zone: Some("Europe/Berlin".into()),
        },
        body: Some("Agenda\nNotes".into()),
        attendees: vec![
            guest("W@example.com", Role::Required),
            guest("lee@example.com", Role::Required),
        ],
        ..full("e1")
    }
}

fn changed(store: &mut Store, changes: EventChanges) -> i64 {
    let one = ("e1", Some("weekly"));
    send(store, update("t1", one, ChangeScope::One, changes))
}

#[test]
fn a_change_clears_when_the_re_read_shows_every_field_it_changed() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let id = changed(&mut store, every_change());

    write_events(&mut store, primary, vec![changed_e1()]);

    assert!(!exists(&store, id));
}

/// Each field left as it was keeps the row, counting the re-read.
#[test]
fn a_change_stays_and_counts_while_any_field_it_changed_does_not_show() {
    let unshown = [
        RemoteEvent {
            summary: "Planning".into(),
            ..changed_e1()
        },
        RemoteEvent {
            location: Some("Room 4".into()),
            ..changed_e1()
        },
        RemoteEvent {
            time: full("e1").time,
            ..changed_e1()
        },
        RemoteEvent {
            body: Some("Agenda\nfirst".into()),
            ..changed_e1()
        },
        RemoteEvent {
            attendees: vec![guest("w@example.com", Role::Required)],
            ..changed_e1()
        },
        RemoteEvent {
            attendees: full("e1").attendees,
            ..changed_e1()
        },
    ];
    for (n, reread) in unshown.into_iter().enumerate() {
        let (mut store, [primary, _]) = store_with_two_calendars();
        write_events(&mut store, primary, vec![full("e1")]);
        let id = changed(&mut store, every_change());

        write_events(&mut store, primary, vec![reread]);

        assert!(exists(&store, id), "case {n}");
        assert_eq!(column::<i64>(&store, id, "rereads"), 1, "case {n}");
    }
}

/// What `changes` to `e1` leaves after one `reread`: the row's re-reads, or None once cleared.
fn after_one_reread(changes: EventChanges, reread: RemoteEvent) -> Option<i64> {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let id = changed(&mut store, changes);
    write_events(&mut store, primary, vec![reread]);
    exists(&store, id).then(|| column::<i64>(&store, id, "rereads"))
}

/// Each guest change the re-read does not show keeps the row on its own: a removed guest
/// still listed, a moved one in their old role, an added one in another role.
#[test]
fn a_change_stays_while_any_one_guest_change_does_not_show() {
    let lee = |role| guest("lee@example.com", role);
    let w = |role| guest("W@example.com", role);
    let dana = guest("dana@example.com", Role::Required);
    let unshown = [
        vec![lee(Role::Required), w(Role::Required), dana],
        vec![lee(Role::Required), w(Role::Optional)],
        vec![lee(Role::Optional), w(Role::Required)],
    ];
    for (n, attendees) in unshown.into_iter().enumerate() {
        let reread = RemoteEvent {
            attendees,
            ..changed_e1()
        };
        let left = after_one_reread(every_change(), reread);
        assert_eq!(left, Some(1), "case {n}");
    }
}

/// A guest moved to a new role who is gone from the event counts as shown: there is no role
/// left to give them.
#[test]
fn a_change_moving_a_guest_clears_when_the_re_read_no_longer_lists_them() {
    let moved = EventChanges {
        role_changed: vec![RoleChange {
            address: Untrusted::new("w@example.com".into()),
            role: Role::Required,
        }],
        ..EventChanges::default()
    };
    let without_w = RemoteEvent {
        attendees: vec![guest("dana@example.com", Role::Required)],
        ..full("e1")
    };

    assert_eq!(after_one_reread(moved, without_w), None);
}

/// A meeting asked for shows once a re-read carries its link.
#[test]
fn a_change_asking_for_a_meeting_stays_until_a_re_read_carries_a_link() {
    let asked = || EventChanges {
        meeting: Some(MeetingKind::Meet),
        ..every_change()
    };
    let no_link = RemoteEvent {
        join_url: None,
        ..changed_e1()
    };

    assert_eq!(after_one_reread(asked(), no_link), Some(1));
    assert_eq!(after_one_reread(asked(), changed_e1()), None);
}

#[test]
fn a_change_clears_when_its_event_is_gone() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let id = changed(&mut store, every_change());

    write_events(&mut store, primary, vec![full("e2")]);

    assert!(!exists(&store, id));
}

/// A provider that sends a description back with CRLF line ends and a final newline shows the
/// description the change wrote.
#[test]
fn a_description_shown_with_crlf_and_a_final_newline_counts_as_shown() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(&mut store, primary, vec![full("e1")]);
    let changes = EventChanges {
        description: Some(text("Agenda\nfirst", "Agenda\nNotes")),
        ..EventChanges::default()
    };
    let id = changed(&mut store, changes);
    let crlf = RemoteEvent {
        body: Some("Agenda\r\nNotes\r\n".into()),
        ..full("e1")
    };

    write_events(&mut store, primary, vec![crlf]);

    assert!(!exists(&store, id));
}

#[test]
fn a_deletion_clears_when_its_event_is_gone_or_cancelled_and_not_before() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    write_events(
        &mut store,
        primary,
        vec![full("e1"), full("e2"), full("e3")],
    );
    let rows = ["e1", "e2", "e3"].map(|event| {
        send(
            &mut store,
            delete(event, (event, Some("weekly")), ChangeScope::One),
        )
    });
    let cancelled = RemoteEvent {
        status: EventStatus::Cancelled,
        ..full("e2")
    };

    write_events(&mut store, primary, vec![cancelled, full("e3")]);

    let left = rows.map(|id| exists(&store, id));
    assert_eq!(left, [false, false, true], "gone, cancelled, still there");
}

/// A new Google event queued under key `n` (its chosen id), sent.
fn new_event(store: &mut Store, n: u32) -> i64 {
    send(store, create("t1", &key(n), draft(half_hour(NOW + 600))))
}

#[test]
fn a_new_event_clears_when_a_re_read_shows_its_id() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = new_event(&mut store, 1);

    write_events(
        &mut store,
        primary,
        vec![timed(&key(1), NOW + 600, NOW + 2400)],
    );

    assert!(!exists(&store, id));
}

/// A repeating new event's occurrences carry the new series' id, which is the create's.
#[test]
fn a_repeating_new_event_clears_when_its_occurrences_carry_its_id_as_their_series() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = new_event(&mut store, 1);
    let occurrence = RemoteEvent {
        series_remote: Some(key(1)),
        ..timed("first", NOW + 600, NOW + 2400)
    };

    write_events(&mut store, primary, vec![occurrence]);

    assert!(!exists(&store, id));
}

/// A Microsoft 365 new event the provider named no id for: as sent, kept until re-reads clear
/// it, since none can show it.
fn unnamed(store: &mut Store) -> i64 {
    let graph = NewCalendarWrite {
        event_remote: None,
        ..create("t1", &key(1), draft(half_hour(NOW + 600)))
    };
    send(store, graph)
}

#[test]
fn a_sent_new_event_that_names_no_event_is_kept_as_sent() {
    let (mut store, _) = store_with_two_calendars();

    let id = unnamed(&mut store);

    assert!(exists(&store, id), "kept");
    assert_eq!(column::<String>(&store, id, "state"), "sent");
    assert_eq!(column::<Option<String>>(&store, id, "event_remote"), None);
}

#[test]
fn a_new_event_with_no_id_only_counts_re_reads() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = unnamed(&mut store);
    let lookalike = vec![timed("made", NOW + 600, NOW + 2400)];

    write_events(&mut store, primary, lookalike.clone());
    assert!(exists(&store, id), "kept after one re-read");
    let first = column::<i64>(&store, id, "rereads");
    write_events(&mut store, primary, lookalike);

    assert_eq!(first, 1);
    assert!(
        !exists(&store, id),
        "gone after {CLEAR_AFTER_REREADS} re-reads"
    );
}

#[test]
fn a_sent_graph_create_with_no_id_clears_from_the_overlay() {
    let (mut store, [primary, _]) = store_with_two_calendars();
    let id = unnamed(&mut store);
    let drawn = |store: &Store| -> Vec<i64> {
        let year = (date(2026, 1, 1), date(2027, 1, 1));
        let shown = store.events_shown(at(NOW - 3600), at(NOW + 3600), year.0, year.1, &[primary]);
        shown
            .unwrap()
            .into_iter()
            .map(|shown| shown.event.id)
            .collect()
    };
    let before = drawn(&store);

    for _ in 0..CLEAR_AFTER_REREADS {
        write_events(&mut store, primary, Vec::new());
    }

    assert_eq!(before, [-id], "drawn while sent");
    assert!(!exists(&store, id));
    assert!(drawn(&store).is_empty(), "nothing drawn once it clears");
}
