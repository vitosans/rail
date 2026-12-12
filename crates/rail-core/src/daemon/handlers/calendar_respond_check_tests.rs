//! `calendar.respond`'s checks through a real daemon, in their order: the token and the note,
//! the event readable, the refusals, another person's calendar, and an answer already given.

use serde_json::json;

use super::calendar_outbox_tests::{daemon, standup};
use super::calendar_read_tests::{WORK, account, reads};
use super::calendar_respond_tests::{
    DAY, HALF_HOUR, answer_to, event_id, for_series, ids, invitation, nine, respond, rows, weekly,
};
use crate::calendar::model::{Answer, EventStatus, RemoteCalendar, RemoteEvent, Response};
use crate::ops::{CalendarRespondRequest, ErrorCode, RespondOutcome};
use crate::provider::mock::calendar::{own_calendar, timed_event};

const HOME: &str = "home@example.com";
const CORP: &str = "corp@example.com";
/// A Microsoft 365 account with its calendar on.
const CORP_ACCOUNT: &str = "\n[[accounts]]\nname = \"corp\"\nkind = \"m365\"\naddress = \
                            \"corp@example.com\"\nclient_id = \"cid\"\ncalendar = true\n";
const SHARED: &str =
    "This event is on a calendar shared with you, so Rail does not answer it for its owner.";
const BAD_NOTE: &str = "A note is one line of at most 500 characters.";
const ORGANIZER: &str = "You organize this event, so there is nothing to answer.";
const CANCELLED: &str = "This event was cancelled.";

#[tokio::test]
async fn each_refusal_has_its_words_and_queues_nothing() {
    let at = nine() + DAY;
    let organized = RemoteEvent {
        my_response: Response::Organizer,
        ..timed_event("own", at, at + HALF_HOUR)
    };
    let watched = RemoteEvent {
        my_response: Response::None,
        ..timed_event("watch", at, at + HALF_HOUR)
    };
    let cancelled = RemoteEvent {
        status: EventStatus::Cancelled,
        ..weekly("gone", 2, Response::NeedsAction)
    };
    let held = vec![standup(Vec::new()), organized, watched, cancelled];
    let (d, (account_id, events)) = daemon(held, |store, seeded| {
        let events = ["own", "watch", "gone", "standup"].map(|remote| event_id(store, remote));
        (seeded.account_id, events)
    })
    .await;
    let cases = [
        (answer_to(events[0], Answer::Accepted), ORGANIZER),
        (
            answer_to(events[1], Answer::Accepted),
            "You are not a guest of this event, so there is nothing to answer.",
        ),
        (answer_to(events[2], Answer::Declined), CANCELLED),
        (
            for_series(answer_to(events[2], Answer::Declined)),
            CANCELLED,
        ),
        (
            for_series(answer_to(events[3], Answer::Accepted)),
            "This event does not repeat.",
        ),
    ];

    for (request, words) in cases {
        let refused = respond(&d.client, &request).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{words}");
        assert_eq!(refused.message, words);
    }

    assert_eq!(rows(&d, account_id), [], "a refusal queues nothing");
}

/// Google names a person's calendar by the person's address, and its own calendars (groups,
/// resources) by an address under `calendar.google.com`, in any case.
#[tokio::test]
async fn an_event_on_another_persons_google_calendar_is_refused_and_others_are_answered() {
    let accounts = [account("work", WORK, true), CORP_ACCOUNT.to_string()];
    let remotes = [
        "boss@example.com",
        "Me@Example.com",
        "team@group.calendar.google.com",
        "Team@Group.Calendar.Google.com",
        "primary",
    ];
    let (r, (shared, answered)) = reads(&accounts, |s| {
        let work = s.account("work", WORK);
        let calendars = s.calendars(work, remotes.map(own_calendar).to_vec());
        for (calendar, remote) in calendars.iter().zip(remotes) {
            s.events(*calendar, vec![invitation(remote)]);
        }
        let corp = s.calendar_of(("corp", CORP), "boss@example.com", vec![invitation("c")]);
        let mut answered: Vec<i64> = (calendars.iter().zip(remotes).skip(1))
            .map(|(calendar, remote)| s.event_id(*calendar, remote))
            .collect();
        answered.push(s.event_id(corp, "c"));
        (s.event_id(calendars[0], remotes[0]), answered)
    })
    .await;

    let refused = respond(&r.client, &answer_to(shared, Answer::Accepted))
        .await
        .unwrap_err();

    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert_eq!(refused.message, SHARED);
    for id in answered {
        let request = CalendarRespondRequest {
            client_token: format!("tok-{id}"),
            ..answer_to(id, Answer::Accepted)
        };
        let outcome = respond(&r.client, &request).await;
        assert!(
            matches!(outcome, Ok(RespondOutcome::Queued { .. })),
            "#{id}: {outcome:?}"
        );
    }
}

/// The account's own primary calendar is named by the address Google knows the account by,
/// which may be another spelling or an alias of the address in `config.toml`.
#[tokio::test]
async fn the_accounts_primary_calendar_is_answered_whatever_address_names_it() {
    let primary = RemoteCalendar {
        is_primary: true,
        ..own_calendar("someone.else@example.com")
    };
    let (r, id) = reads(&[account("work", WORK, true)], |s| {
        let work = s.account("work", WORK);
        let calendar = s.calendars(work, vec![primary])[0];
        s.events(calendar, vec![invitation("e")]);
        s.event_id(calendar, "e")
    })
    .await;

    let outcome = respond(&r.client, &answer_to(id, Answer::Accepted)).await;

    assert!(
        matches!(outcome, Ok(RespondOutcome::Queued { .. })),
        "{outcome:?}"
    );
}

/// An event a read may not see is not found, whatever a refusal would say; the organizer's
/// own event on another person's calendar is refused as the organizer's; and an answer the
/// event on another person's calendar already shows is refused, not taken as given.
#[tokio::test]
async fn the_event_readable_the_refusals_another_persons_calendar_and_already_come_in_order() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let organized = |remote| RemoteEvent {
        my_response: Response::Organizer,
        ..invitation(remote)
    };
    let accepted = RemoteEvent {
        my_response: Response::Accepted,
        ..invitation("held")
    };
    let (r, (own, held, away)) = reads(&accounts, |s| {
        let boss = vec![organized("own"), accepted];
        let boss = s.calendar_of(("work", WORK), "boss@example.com", boss);
        let home = s.calendar_of(("home", HOME), "primary", vec![organized("away")]);
        let id = |calendar, remote| s.event_id(calendar, remote);
        (id(boss, "own"), id(boss, "held"), id(home, "away"))
    })
    .await;
    let cases = [
        (
            away,
            ErrorCode::NotFound,
            format!("no calendar event #{away}"),
        ),
        (own, ErrorCode::InvalidInput, ORGANIZER.to_string()),
        (held, ErrorCode::InvalidInput, SHARED.to_string()),
    ];

    for (id, code, words) in cases {
        let outcome = respond(&r.client, &answer_to(id, Answer::Accepted)).await;
        let refused = outcome.expect_err(&words);
        assert_eq!((refused.code, refused.message), (code, words));
    }
}

#[tokio::test]
async fn an_unknown_event_and_one_of_an_account_with_its_calendar_off_are_not_found() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (r, home_event) = reads(&accounts, |s| {
        s.calendar_of(("work", WORK), "primary", vec![invitation("inv")]);
        let home = s.calendar_of(("home", HOME), "primary", vec![invitation("inv")]);
        s.event_id(home, "inv")
    })
    .await;

    for id in [home_event, 9_999] {
        let refused = respond(&r.client, &answer_to(id, Answer::Accepted))
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
        assert_eq!(refused.message, format!("no calendar event #{id}"));
    }
}

/// A new event still waiting to be sent is the account's own: its provisional id is refused as
/// an event the account organizes.
#[tokio::test]
async fn a_waiting_new_events_provisional_id_is_refused_as_the_accounts_own_event() {
    let (start, end) = (nine() + DAY, nine() + DAY + HALF_HOUR);
    let new = json!({"kind": "create", "zone": "UTC", "text": "", "draft": {
        "title": "Budget sync", "place": "", "description": "", "meeting": null, "repeat": null,
        "times": {"kind": "timed", "starts_at": start, "ends_at": end}, "guests": []}});
    let (r, row) = reads(&[account("work", WORK, true)], |s| {
        s.calendar_of(("work", WORK), "primary", Vec::new());
        let work = s.account("work", WORK);
        s.queue(work, "t1", new, None)
    })
    .await;

    let refused = respond(&r.client, &answer_to(-row, Answer::Accepted)).await;

    let said = refused.err().map(|error| (error.code, error.message));
    let organizer = (ErrorCode::InvalidInput, ORGANIZER.to_string());
    assert_eq!(said, Some(organizer));
}

#[tokio::test]
async fn the_token_and_the_note_are_checked_before_the_event_is_looked_for() {
    let (r, ()) = reads(&[account("work", WORK, true)], |_| ()).await;
    let unknown = || answer_to(9_999, Answer::Accepted);
    let cases = [
        (
            CalendarRespondRequest {
                client_token: "t".repeat(61),
                ..unknown()
            },
            "A client token is at most 60 characters.",
        ),
        (
            CalendarRespondRequest {
                note: Some("late\nagain".into()),
                ..unknown()
            },
            BAD_NOTE,
        ),
        (
            CalendarRespondRequest {
                note: Some("x".repeat(501)),
                ..unknown()
            },
            BAD_NOTE,
        ),
    ];

    for (request, words) in cases {
        let refused = respond(&r.client, &request).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{words}");
        assert_eq!(refused.message, words);
    }

    let longest = CalendarRespondRequest {
        client_token: "t".repeat(60),
        note: Some("x".repeat(500)),
        ..unknown()
    };
    let refused = respond(&r.client, &longest).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::NotFound, "past the checks");
}

/// The daemon names a series answer's second row by the answer's token and this suffix.
#[tokio::test]
async fn a_token_ending_in_the_second_rows_suffix_is_refused_and_queues_nothing() {
    let (d, (account_id, standup)) = daemon(vec![standup(Vec::new())], ids).await;
    let request = CalendarRespondRequest {
        client_token: "tok-1-one".into(),
        ..answer_to(standup, Answer::Accepted)
    };

    let refused = respond(&d.client, &request).await.unwrap_err();

    assert_eq!(refused.code, ErrorCode::InvalidInput);
    assert_eq!(refused.message, "A client token may not end in -one.");
    assert_eq!(rows(&d, account_id), [], "a refusal queues nothing");
}
