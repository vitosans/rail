//! The stored event an invitation is for, what its answer is now, and the hints before an
//! answer: one store, two accounts, calendars and events written by hand.

use super::Store;
use super::calendar::{CalendarOutcome, CalendarWrite};
use super::calendar_outbox::{CalendarOutboxOutcome, CalendarOutboxWrite, NewCalendarWrite};
use super::invitation_answer::{InvitationHints, InvitationHit, invitation_hints};
use super::invitation_read_tests::{
    CORP, GRAPH_REQUEST, Invite, NOW, REQUEST, WORK, invite, mailbox, read,
};
use super::invitations::StoredInvitation;
use super::outbox::Failure;
use crate::calendar::change::{CalendarChange, ChangeScope, InvitationReply};
use crate::calendar::model::{Answer, Response};
use crate::ops::{
    AnsweredBy, InvitationAnswer, InvitationWarning, RowToken, WriteKind, WriteMark, WriteState,
};

const HALF_HOUR: i64 = 1_800;
const PRIMARY: &str = "w@example.com";

/// A calendar of `account`; its id.
fn calendar(store: &Store, account: i64, remote: &str, is_primary: bool) -> i64 {
    store
        .conn()
        .execute(
            "INSERT INTO calendars (account_id, remote_id, name, is_primary)
             VALUES (?1, ?2, ?2, ?3)",
            rusqlite::params![account, remote, is_primary],
        )
        .unwrap();
    store.conn().last_insert_rowid()
}

/// The columns of an event a test sets.
#[derive(Clone, Copy)]
struct Event<'a> {
    remote: &'a str,
    series: Option<&'a str>,
    uid: Option<&'a str>,
    start: i64,
    response: &'a str,
    status: &'a str,
    organizer: Option<&'a str>,
}

/// Organized by `REQUEST`'s organizer.
const STANDUP: Event = Event {
    remote: "e1",
    series: None,
    uid: Some("budget@example.com"),
    start: NOW + HALF_HOUR,
    response: "needs_action",
    status: "confirmed",
    organizer: Some("sam@example.com"),
};

/// `event` in calendar `calendar`; its id.
fn event(store: &Store, calendar: i64, event: Event) -> i64 {
    store
        .conn()
        .execute(
            "INSERT INTO events (calendar_id, remote_id, series_remote, ical_uid, summary,
               all_day, starts_at, ends_at, status, my_response, organizer_address)
             VALUES (?1, ?2, ?3, ?4, 'Budget sync', 0, ?5, ?5 + 1800, ?7, ?6, ?8)",
            rusqlite::params![
                calendar,
                event.remote,
                event.series,
                event.uid,
                event.start,
                event.response,
                event.status,
                event.organizer
            ],
        )
        .unwrap();
    store.conn().last_insert_rowid()
}

/// The work account's primary calendar.
fn primary(store: &Store) -> i64 {
    calendar(store, WORK, PRIMARY, true)
}

fn hit(store: &Store, invitation: &StoredInvitation) -> Option<InvitationHit> {
    store.invitation_hit(invitation, &[]).unwrap()
}

/// The hit's event id and scope.
fn hit_of(store: &Store, invitation: &StoredInvitation) -> Option<(i64, ChangeScope)> {
    hit(store, invitation).map(|hit| (hit.event.id, hit.scope))
}

#[test]
fn a_google_invitation_is_for_the_event_with_its_uid_on_the_primary_calendar_first() {
    let store = mailbox();
    let group = calendar(&store, WORK, "team@group.calendar.google.com", false);
    let own = primary(&store);
    event(&store, group, STANDUP);
    let on_primary = event(&store, own, STANDUP);
    let invitation = invite(&store, "g1", REQUEST);

    let found = hit(&store, &invitation);

    let found = found.map(|hit| (hit.event.id, hit.scope, hit.calendar_remote));
    assert_eq!(found, Some((on_primary, ChangeScope::One, PRIMARY.into())));
}

/// Another person's calendar is passed over; among the rest the lowest id comes first.
#[test]
fn a_google_invitation_passes_over_another_persons_calendar() {
    let store = mailbox();
    let shared = calendar(&store, WORK, "sam@example.com", false);
    let group = calendar(&store, WORK, "team@group.calendar.google.com", false);
    let later_group = calendar(&store, WORK, "ops@group.calendar.google.com", false);
    event(&store, shared, STANDUP);
    let in_group = event(&store, group, STANDUP);
    event(&store, later_group, STANDUP);
    let invitation = invite(&store, "g1", REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((in_group, ChangeScope::One))
    );
}

#[test]
fn another_accounts_event_is_never_the_hit() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    event(&store, corp, STANDUP);
    let invitation = invite(&store, "g1", REQUEST);
    assert_eq!(hit_of(&store, &invitation), None);
}

/// The earliest occurrence stands for the series, whatever order the store holds them in.
#[test]
fn a_recurring_google_invitation_is_for_the_series_from_its_earliest_occurrence() {
    let store = mailbox();
    let own = primary(&store);
    let later = Event {
        remote: "w2",
        series: Some("weekly"),
        start: NOW + 7 * 86_400,
        ..STANDUP
    };
    event(&store, own, later);
    let earliest = Event {
        remote: "w1",
        start: NOW,
        ..later
    };
    let first = event(&store, own, earliest);
    let recurring = Invite {
        recurring: true,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", recurring);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((first, ChangeScope::Series))
    );
}

/// Two events with the invitation's UID that start together: the lower id is the hit.
#[test]
fn of_two_events_that_start_together_the_lower_id_is_the_hit() {
    let store = mailbox();
    let own = primary(&store);
    let first = event(&store, own, STANDUP);
    let twin = Event {
        remote: "e2",
        ..STANDUP
    };
    event(&store, own, twin);
    let invitation = invite(&store, "g1", REQUEST);
    assert_eq!(hit_of(&store, &invitation), Some((first, ChangeScope::One)));
}

/// The same for two occurrences of the series a Microsoft 365 request points to.
#[test]
fn of_two_occurrences_of_a_graph_series_that_start_together_the_lower_id_is_the_hit() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let occurrence = Event {
        remote: "AAMk-1-a",
        series: Some("AAMk-1"),
        uid: None,
        ..STANDUP
    };
    let first = event(&store, corp, occurrence);
    let twin = Event {
        remote: "AAMk-1-b",
        ..occurrence
    };
    event(&store, corp, twin);
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((first, ChangeScope::Series))
    );
}

#[test]
fn a_recurring_google_invitation_whose_event_has_no_series_is_a_miss() {
    let store = mailbox();
    event(&store, primary(&store), STANDUP);
    let recurring = Invite {
        recurring: true,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", recurring);
    assert_eq!(hit_of(&store, &invitation), None);
}

#[test]
fn a_google_invitation_for_one_occurrence_or_without_a_uid_is_a_miss() {
    let store = mailbox();
    event(&store, primary(&store), STANDUP);
    let one_occurrence = Invite {
        recurrence_id: Some(";VALUE=DATE:20251008"),
        ..REQUEST
    };
    let occurrence = invite(&store, "g1", one_occurrence);
    let no_uid = Invite {
        uid: None,
        ..REQUEST
    };
    let nameless = invite(&store, "g2", no_uid);
    assert_eq!(hit_of(&store, &occurrence), None);
    assert_eq!(hit_of(&store, &nameless), None);
}

/// Anyone can send an email carrying a meeting's UID, so the event must also be the
/// invitation's organizer's.
#[test]
fn a_google_invitation_with_the_uid_of_another_organizers_event_is_a_miss() {
    for organizer in [Some("mallory@example.net"), None] {
        let store = mailbox();
        let own = primary(&store);
        event(
            &store,
            own,
            Event {
                organizer,
                ..STANDUP
            },
        );
        let invitation = invite(&store, "g1", REQUEST);

        let found = hit_of(&store, &invitation);

        assert_eq!(found, None, "an event organized by {organizer:?}");
    }
}

#[test]
fn a_google_invitations_organizer_matches_the_events_in_any_letter_case() {
    let store = mailbox();
    let own = primary(&store);
    let shouted = Event {
        organizer: Some("sam@EXAMPLE.com"),
        ..STANDUP
    };
    let standup = event(&store, own, shouted);
    let capitalised = Invite {
        organizer: Some("Sam@Example.com"),
        ..REQUEST
    };
    let invitation = invite(&store, "g1", capitalised);

    let found = hit_of(&store, &invitation);

    assert_eq!(found, Some((standup, ChangeScope::One)));
}

#[test]
fn a_google_invitation_without_an_organizer_is_a_miss() {
    let store = mailbox();
    event(&store, primary(&store), STANDUP);
    let no_organizer = Invite {
        organizer: None,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", no_organizer);

    let found = hit_of(&store, &invitation);

    assert_eq!(found, None);
}

/// A cancelled occurrence never stands for a series while one is not cancelled, though it
/// starts first.
#[test]
fn a_recurring_google_invitation_passes_over_a_cancelled_occurrence() {
    let store = mailbox();
    let own = primary(&store);
    let cancelled = Event {
        remote: "w1",
        series: Some("weekly"),
        start: NOW,
        status: "cancelled",
        ..STANDUP
    };
    event(&store, own, cancelled);
    let later = Event {
        remote: "w2",
        start: NOW + 7 * 86_400,
        status: "confirmed",
        ..cancelled
    };
    let standing = event(&store, own, later);
    let recurring = Invite {
        recurring: true,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", recurring);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((standing, ChangeScope::Series))
    );
}

/// The same for a Microsoft 365 request that points to its series.
#[test]
fn a_microsoft_365_series_passes_over_a_cancelled_occurrence() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let cancelled = Event {
        remote: "AAMk-1-a",
        series: Some("AAMk-1"),
        uid: None,
        start: NOW,
        status: "cancelled",
        ..STANDUP
    };
    event(&store, corp, cancelled);
    let later = Event {
        remote: "AAMk-1-b",
        start: NOW + 7 * 86_400,
        status: "confirmed",
        ..cancelled
    };
    let standing = event(&store, corp, later);
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((standing, ChangeScope::Series))
    );
}

/// The event a Microsoft 365 request points to is its hit though it was cancelled and an
/// occurrence of the series it heads was not: the answer is refused, not moved to the series.
#[test]
fn a_microsoft_365_request_for_a_cancelled_event_still_hits_that_event() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let pointed_to = Event {
        remote: "AAMk-1",
        uid: None,
        start: NOW + 7 * 86_400,
        status: "cancelled",
        ..STANDUP
    };
    let cancelled = event(&store, corp, pointed_to);
    let of_series = Event {
        remote: "AAMk-1-occ",
        series: Some("AAMk-1"),
        start: NOW,
        status: "confirmed",
        ..pointed_to
    };
    event(&store, corp, of_series);
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((cancelled, ChangeScope::One))
    );
}

/// A series every stored occurrence of which was cancelled still has its earliest one as its
/// hit, so its answer is refused as cancelled.
#[test]
fn a_microsoft_365_series_cancelled_in_every_occurrence_hits_the_earliest() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let first = Event {
        remote: "AAMk-1-a",
        series: Some("AAMk-1"),
        uid: None,
        start: NOW,
        status: "cancelled",
        ..STANDUP
    };
    let earliest = event(&store, corp, first);
    let second = Event {
        remote: "AAMk-1-b",
        start: NOW + 7 * 86_400,
        ..first
    };
    event(&store, corp, second);
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((earliest, ChangeScope::Series))
    );
}

#[test]
fn a_microsoft_365_request_is_for_the_event_it_points_to_else_its_series() {
    let store = mailbox();
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let occurrence = Event {
        remote: "AAMk-1-occ",
        series: Some("AAMk-1"),
        uid: None,
        ..STANDUP
    };
    let of_series = event(&store, corp, occurrence);
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    assert_eq!(
        hit_of(&store, &invitation),
        Some((of_series, ChangeScope::Series))
    );
    let itself = Event {
        remote: "AAMk-1",
        series: None,
        uid: None,
        ..STANDUP
    };
    let exact = event(&store, corp, itself);
    assert_eq!(hit_of(&store, &invitation), Some((exact, ChangeScope::One)));
}

/// The account's acceptance of `event` (`remote`) in calendar `calendar_remote`, queued
/// with `token` and due at `NOW`.
fn acceptance(token: &str, event: i64, remote: &str, calendar_remote: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        account_id: WORK,
        change: CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: None,
            notify: true,
            invitation: None,
        },
        scope: ChangeScope::One,
        calendar_remote: calendar_remote.into(),
        event_id: Some(event),
        event_remote: Some(remote.into()),
        series_remote: None,
        label: "Budget sync".into(),
        starts_at: None,
        start_date: None,
        not_before: NOW,
        client_token: token.into(),
        message_id: None,
        ical_uid: None,
        create_key: None,
    }
}

/// Write `write` to the outbox at `NOW`; what it answered.
fn outbox(store: &mut Store, write: CalendarOutboxWrite) -> CalendarOutboxOutcome {
    match store
        .calendar_write(&CalendarWrite::Outbox(write), NOW)
        .unwrap()
    {
        CalendarOutcome::Outbox(outcome) => *outcome,
        other => panic!("an outbox write answers its outcome, not {other:?}"),
    }
}

fn enqueue(store: &mut Store, new: NewCalendarWrite) -> i64 {
    match outbox(store, CalendarOutboxWrite::Enqueue(Box::new(new))) {
        CalendarOutboxOutcome::Enqueued { row } => row,
        other => panic!("an enqueue answers its row, not {other:?}"),
    }
}

#[test]
fn a_hit_is_shown_with_the_outbox_drawn_over_it_and_without_rows_left_out() {
    let mut store = mailbox();
    let standup = event(&store, primary(&store), STANDUP);
    let row = enqueue(&mut store, acceptance("t1", standup, "e1", PRIMARY));
    let invitation = invite(&store, "g1", REQUEST);

    let drawn = hit(&store, &invitation);
    let without = store.invitation_hit(&invitation, &[row]).unwrap();

    assert_eq!(
        drawn.map(|hit| hit.event.my_response),
        Some(Response::Accepted)
    );
    assert_eq!(
        without.map(|hit| hit.event.my_response),
        Some(Response::NeedsAction)
    );
}

/// The snapshot an answer from message `remote` carries.
pub(crate) fn reply(remote: &str) -> InvitationReply {
    InvitationReply {
        message_remote: remote.into(),
        thread_remote: Some("tg".into()),
        invitation_id: None,
        uid: Some("budget@example.com".into()),
        sequence: 0,
        recurrence_id: None,
        organizer: Some("sam@example.com".into()),
        attendee: Some(PRIMARY.into()),
        summary: Some("Budget sync".into()),
        event_remote: None,
        reply_id: "<reply@example.com>".into(),
    }
}

/// `answer` to `invitation` with no stored event, queued with `token`, its snapshot naming
/// message `remote`.
fn answer_row(
    invitation: &StoredInvitation,
    token: &str,
    answer: Answer,
    remote: &str,
) -> NewCalendarWrite {
    NewCalendarWrite {
        change: CalendarChange::Respond {
            answer,
            comment: None,
            notify: true,
            invitation: Some(reply(remote)),
        },
        event_id: None,
        event_remote: None,
        message_id: Some(invitation.message_id),
        ical_uid: invitation.ical_uid.clone(),
        ..acceptance(token, 0, "unused", PRIMARY)
    }
}

fn state(store: &Store, invitation: &StoredInvitation) -> InvitationAnswer {
    let hit = hit(store, invitation);
    store.answer_state(invitation, hit.as_ref()).unwrap()
}

#[test]
fn without_a_stored_event_or_an_answer_nothing_is_recorded() {
    let store = mailbox();
    let invitation = invite(&store, "g1", REQUEST);
    assert_eq!(state(&store, &invitation), InvitationAnswer::NotRecorded);
}

#[test]
fn a_stored_event_that_waits_for_an_answer_needs_a_reply() {
    let store = mailbox();
    event(&store, primary(&store), STANDUP);
    let invitation = invite(&store, "g1", REQUEST);
    assert_eq!(state(&store, &invitation), InvitationAnswer::NeedsReply);
}

#[test]
fn a_stored_events_answer_was_given_through_the_calendar() {
    let store = mailbox();
    let accepted = Event {
        response: "accepted",
        ..STANDUP
    };
    event(&store, primary(&store), accepted);
    let invitation = invite(&store, "g1", REQUEST);
    let expected = InvitationAnswer::Answered {
        answer: Answer::Accepted,
        by: AnsweredBy::Calendar,
    };
    assert_eq!(state(&store, &invitation), expected);
}

/// A live row wins over the answer recorded, which wins over the stored event.
#[test]
fn the_newest_row_for_the_message_wins_then_the_recorded_answer_then_the_event() {
    let mut store = mailbox();
    event(&store, primary(&store), STANDUP);
    invite(&store, "g1", REQUEST);
    store
        .conn()
        .execute(
            "UPDATE invitations SET answer = 'declined', answered_at = 5, answered_by = 'mail'",
            [],
        )
        .unwrap();
    let invitation = read(&store, "g1");
    let recorded = InvitationAnswer::Answered {
        answer: Answer::Declined,
        by: AnsweredBy::Mail,
    };
    assert_eq!(state(&store, &invitation), recorded);

    enqueue(
        &mut store,
        answer_row(&invitation, "t1", Answer::Accepted, "g1"),
    );
    let newest = enqueue(
        &mut store,
        answer_row(&invitation, "t2", Answer::Tentative, "g1"),
    );

    let queued = InvitationAnswer::Outbox {
        answer: Answer::Tentative,
        write: WriteMark {
            row: RowToken {
                row: newest,
                client_token: "t2".into(),
            },
            kind: WriteKind::Respond,
            state: WriteState::Queued,
        },
    };
    assert_eq!(state(&store, &invitation), queued);
}

#[test]
fn a_failed_row_for_the_message_still_shows_marked_as_failed() {
    let mut store = mailbox();
    let invitation = invite(&store, "g1", REQUEST);
    let row = enqueue(
        &mut store,
        answer_row(&invitation, "t1", Answer::Declined, "g1"),
    );
    outbox(&mut store, CalendarOutboxWrite::Claim { account_id: WORK });
    let refused = CalendarOutboxWrite::Fail {
        id: row,
        failure: Failure::Permanent("refused".into()),
        found: None,
        doubt: false,
    };
    outbox(&mut store, refused);
    let failed = InvitationAnswer::Outbox {
        answer: Answer::Declined,
        write: WriteMark {
            row: RowToken {
                row,
                client_token: "t1".into(),
            },
            kind: WriteKind::Respond,
            state: WriteState::Failed,
        },
    };
    assert_eq!(state(&store, &invitation), failed);
}

/// A row whose snapshot names another message answered a message that is gone: its id now
/// names this one.
#[test]
fn a_row_queued_for_a_message_whose_id_was_reused_is_left_out() {
    let mut store = mailbox();
    let invitation = invite(&store, "g1", REQUEST);
    enqueue(
        &mut store,
        answer_row(&invitation, "t1", Answer::Accepted, "gone"),
    );
    assert_eq!(state(&store, &invitation), InvitationAnswer::NotRecorded);
    assert_eq!(store.invitation_rows(&invitation).unwrap(), Vec::new());
}

fn hints(store: &Store, invitation: &StoredInvitation) -> InvitationHints {
    invitation_hints(invitation, hit(store, invitation).as_ref())
}

#[test]
fn google_with_the_account_invited_answers_the_organizer_by_mail() {
    let store = mailbox();
    let invitation = invite(&store, "g1", REQUEST);
    let expected = InvitationHints {
        email_to: Some("sam@example.com".into()),
        warning: None,
    };
    assert_eq!(hints(&store, &invitation), expected);
}

#[test]
fn google_without_the_account_invited_warns_that_it_is_not_listed() {
    let store = mailbox();
    let unlisted = Invite {
        attendee: None,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", unlisted);
    let expected = InvitationHints {
        email_to: None,
        warning: Some(InvitationWarning::NotListed),
    };
    assert_eq!(hints(&store, &invitation), expected);
}

/// An invitation that names no organizer has no one to answer by mail, and no warning says so.
#[test]
fn google_without_an_organizer_has_neither_hint() {
    let store = mailbox();
    let no_organizer = Invite {
        organizer: None,
        ..REQUEST
    };
    let invitation = invite(&store, "g1", no_organizer);
    assert_eq!(hints(&store, &invitation), InvitationHints::default());
}

#[test]
fn microsoft_365_without_a_stored_event_warns_that_there_is_none() {
    let store = mailbox();
    let invitation = invite(&store, "c1", GRAPH_REQUEST);
    let expected = InvitationHints {
        email_to: None,
        warning: Some(InvitationWarning::NoEvent),
    };
    assert_eq!(hints(&store, &invitation), expected);
}

#[test]
fn with_a_stored_event_there_are_no_hints() {
    let store = mailbox();
    event(&store, primary(&store), STANDUP);
    let corp = calendar(&store, CORP, "AAMk-cal", true);
    let pointed_to = Event {
        remote: "AAMk-1",
        uid: None,
        ..STANDUP
    };
    event(&store, corp, pointed_to);
    for remote in ["g1", "c1"] {
        let row = if remote == "g1" {
            REQUEST
        } else {
            GRAPH_REQUEST
        };
        let invitation = invite(&store, remote, row);
        assert!(
            hit(&store, &invitation).is_some(),
            "{remote} has a stored event"
        );
        assert_eq!(
            hints(&store, &invitation),
            InvitationHints::default(),
            "{remote}"
        );
    }
}

/// The hints' `Debug` says whether there is an address to answer by mail, never the address.
#[test]
fn the_hints_debug_holds_no_address() {
    let store = mailbox();
    let invitation = invite(&store, "g1", REQUEST);
    let shown = format!("{:?}", hints(&store, &invitation));
    assert!(!shown.contains("sam@example.com"), "{shown}");
    assert!(shown.contains("has_email_to: true"), "{shown}");
}
