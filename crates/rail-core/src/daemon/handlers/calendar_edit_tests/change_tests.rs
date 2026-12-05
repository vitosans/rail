//! `calendar.change` gives back a new event no try may have added, or a failed change, and
//! refuses every other row with the rule's words; `calendar.writes` says which rows it gives
//! back, so the two never disagree.

use super::super::calendar_read_tests::{LOS_ANGELES, WORK, account};
use super::{Edits, NOW, Seed, TEXT, edits, new_event, organized, token};
use crate::calendar::change::CalendarChange;
use crate::calendar::event::{EventChanges, TextChange};
use crate::calendar::model::Answer;
use crate::config::AccountKind;
use crate::error::ErrorClass;
use crate::ops::op::{CalendarChangeRead, CalendarWrites};
use crate::ops::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarWritesRequest, ErrorCode, OpError,
    RowToken, Untrusted, WriteKind, WriteScope, WriteState, doubt_unsettled, may_have_added,
};
use crate::provider::mock::calendar::own_calendar;
use crate::store::calendar::CalendarWrite;
use crate::store::calendar_outbox::{CalendarOutboxWrite, MAX_WRITE_AGE, NewCalendarWrite};
use crate::store::outbox::Failure;

const HOME: &str = "home@example.com";
const SENT_OR_SENDING: &str = "Rail has sent that change, or is sending it now; edit the event \
    again once the next sync shows it.";

async fn change(
    client: &crate::daemon::DaemonClient,
    row: RowToken,
) -> Result<CalendarChangeResponse, OpError> {
    client
        .call::<CalendarChangeRead>(&CalendarChangeRequest { row })
        .await
}

fn retitle() -> EventChanges {
    EventChanges {
        title: Some(TextChange {
            before: Untrusted::new("Event standup".into()),
            after: "Standup".into(),
        }),
        ..EventChanges::default()
    }
}

/// Account `account_id`'s `change` to the stand-up, `event`, queued with `token`.
fn about(account_id: i64, event: i64, change: CalendarChange, token: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        change,
        event_id: Some(event),
        event_remote: Some("standup".into()),
        create_key: None,
        ..new_event(account_id, "primary", token, "unused")
    }
}

/// Queue `new`, claim it and settle the claim with `settle` (none leaves it inflight).
fn tried(
    s: &mut Seed,
    account: i64,
    new: NewCalendarWrite,
    settle: Option<(Failure, bool)>,
) -> i64 {
    let id = s.queue(new);
    assert_eq!(s.claim(account), Some(id));
    if let Some((failure, doubt)) = settle {
        s.fail(id, failure, doubt);
    }
    id
}

/// A refusal that settles a try out of doubt.
fn refused() -> (Failure, bool) {
    (Failure::Permanent("refused".into()), false)
}

/// Account `work`'s new event on `primary` queued with `token` and the `n`th key.
fn new_on_primary(work: i64, token: &str, n: u32) -> NewCalendarWrite {
    new_event(work, "primary", token, &format!("k{n:025}"))
}

/// "work"'s new events, each tried into another state: expired unclaimed, refused, pending in
/// doubt, failed in doubt, inflight and sent.
fn tried_creates(s: &mut Seed, work: i64) -> [i64; 6] {
    let expired = s.queue(new_on_primary(work, "t-expired", 1));
    let week = i64::try_from(MAX_WRITE_AGE.as_secs()).unwrap();
    let claim = CalendarWrite::Outbox(CalendarOutboxWrite::Claim { account_id: work });
    s.store.calendar_write(&claim, NOW + week).unwrap();
    let refused_create = tried(
        s,
        work,
        new_on_primary(work, "t-refused", 2),
        Some(refused()),
    );
    let later = Failure::Transient {
        error: "busy".into(),
        retry_at: NOW + 3600,
    };
    let waiting = Some((later, true));
    let waiting_doubt = tried(s, work, new_on_primary(work, "t-wait", 3), waiting);
    let timed_out = Some((Failure::Permanent("timed out".into()), true));
    let failed_doubt = tried(s, work, new_on_primary(work, "t-doubt", 4), timed_out);
    let inflight = tried(s, work, new_on_primary(work, "t-inflight", 5), None);
    let sent = tried(s, work, new_on_primary(work, "t-sent", 6), None);
    s.write(CalendarOutboxWrite::Sent {
        id: sent,
        found: None,
    });
    [
        expired,
        refused_create,
        waiting_doubt,
        failed_doubt,
        inflight,
        sent,
    ]
}

/// "work"'s other rows: a failed change to the stand-up `event`, a pending new event and
/// change, an answer and a deletion.
fn other_rows(s: &mut Seed, work: i64, event: i64) -> [i64; 5] {
    let update = || CalendarChange::Update {
        base_etag: None,
        changes: retitle(),
        zone: LOS_ANGELES.into(),
    };
    let failed = about(work, event, update(), "t-failed-update");
    let failed_update = tried(s, work, failed, Some(refused()));
    let pending_create = s.queue(new_on_primary(work, "t-pending", 7));
    let pending_update = s.queue(about(work, event, update(), "t-pending-update"));
    let respond = CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: None,
        notify: true,
        invitation: None,
    };
    let answer = s.queue(about(work, event, respond, "t-answer"));
    let deletion = s.queue(about(work, event, CalendarChange::Delete, "t-delete"));
    [
        failed_update,
        pending_create,
        pending_update,
        answer,
        deletion,
    ]
}

/// Every kind and state of row on "work"'s calendar `primary`, in the order `ROWS` names them;
/// the calendar's id, the stand-up's, and the rows.
fn every_row(s: &mut Seed) -> (i64, i64, [i64; 11]) {
    let work = s.account("work");
    let calendar = s.calendars(work, vec![own_calendar("primary")])[0];
    let event = s.events(calendar, vec![organized("standup")])[0];
    let creates = tried_creates(s, work);
    let others = other_rows(s, work, event);
    let rows: Vec<i64> = creates.into_iter().chain(others).collect();
    (calendar, event, rows.try_into().expect("eleven rows"))
}

/// The tokens `every_row` queued its rows with, in order.
const ROWS: [&str; 11] = [
    "t-expired",
    "t-refused",
    "t-wait",
    "t-doubt",
    "t-inflight",
    "t-sent",
    "t-failed-update",
    "t-pending",
    "t-pending-update",
    "t-answer",
    "t-delete",
];

async fn every_row_daemon() -> (Edits, (i64, i64, [i64; 11])) {
    edits(&[account("work", WORK, true)], every_row).await
}

fn given(
    kind: WriteKind,
    state: WriteState,
    calendar: i64,
    event: Option<i64>,
) -> CalendarChangeResponse {
    let (text, changes) = match kind {
        WriteKind::Create => (Some(TEXT.to_string()), None),
        _ => (None, Some(retitle())),
    };
    CalendarChangeResponse {
        kind,
        state,
        calendar,
        event,
        scope: WriteScope::One,
        text,
        changes,
    }
}

#[tokio::test]
async fn a_new_event_not_in_doubt_and_a_failed_change_are_given_back() {
    let (d, (calendar, event, rows)) = every_row_daemon().await;
    let create = |state| Ok(given(WriteKind::Create, state, calendar, None));
    let cases = [
        (0, create(WriteState::Failed)),
        (1, create(WriteState::Failed)),
        (
            6,
            Ok(given(
                WriteKind::Update,
                WriteState::Failed,
                calendar,
                Some(event),
            )),
        ),
        (7, create(WriteState::Queued)),
    ];

    for (n, expected) in cases {
        let answer = change(&d.client, token(rows[n], ROWS[n])).await;
        assert_eq!(answer, expected, "{}", ROWS[n]);
    }
}

#[tokio::test]
async fn every_other_row_is_refused_with_the_rules_words() {
    let (d, (_, _, rows)) = every_row_daemon().await;
    let here = |n: usize| format!("Change r{} cannot be edited here.", rows[n]);
    let cases = [
        (2, doubt_unsettled(AccountKind::Gmail)),
        (3, may_have_added(rows[3])),
        (4, SENT_OR_SENDING.to_string()),
        (5, SENT_OR_SENDING.to_string()),
        (8, here(8)),
        (9, here(9)),
        (10, here(10)),
    ];

    for (n, words) in cases {
        let refused = change(&d.client, token(rows[n], ROWS[n])).await.err();
        let refused = refused.map(|error| (error.code, error.message));
        assert_eq!(
            refused,
            Some((ErrorCode::InvalidInput, words)),
            "{}",
            ROWS[n]
        );
    }
}

#[tokio::test]
async fn calendar_writes_reports_editable_for_each_state() {
    let (d, (_, _, rows)) = every_row_daemon().await;
    let request = CalendarWritesRequest { account: None };

    let listed = d.client.call::<CalendarWrites>(&request).await.unwrap();

    let editable: Vec<(i64, bool)> = (listed.writes.iter())
        .map(|w| (w.row.row, w.editable))
        .collect();
    let expected = [
        true, true, false, false, false, false, true, true, false, false, false,
    ];
    assert_eq!(editable, rows.into_iter().zip(expected).collect::<Vec<_>>());
}

/// A row is not found when its token is not the row's, when there is no such row, when its
/// account's calendar is off, and when the calendar it was queued for is gone.
#[tokio::test]
async fn a_row_no_read_may_see_is_not_found() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (d, (mine, theirs, orphan)) = edits(&accounts, |s| {
        let work = s.account("work");
        let home = s.account("home");
        s.calendars(work, vec![own_calendar("primary"), own_calendar("team")]);
        let mine = s.queue(new_event(work, "primary", "t-mine", &"m".repeat(26)));
        let theirs = s.queue(new_event(home, "primary", "t-home", &"h".repeat(26)));
        let orphan = s.queue(new_event(work, "team", "t-team", &"o".repeat(26)));
        s.calendars(work, vec![own_calendar("primary")]);
        (mine, theirs, orphan)
    })
    .await;
    let cases = [
        (token(mine, "t-home"), mine),
        (
            token(mine + theirs + orphan, "t-mine"),
            mine + theirs + orphan,
        ),
        (token(theirs, "t-home"), theirs),
        (token(orphan, "t-team"), orphan),
    ];

    for (row, id) in cases {
        let refused = change(&d.client, row)
            .await
            .err()
            .map(|e| (e.code, e.message));
        assert_eq!(
            refused,
            Some((ErrorCode::NotFound, format!("no queued change r{id}")))
        );
    }
}

/// "work"'s rows queued for its calendar `team` before `team` was dropped: a failed answer, a
/// waiting change and a waiting new event not in doubt.
fn orphans(s: &mut Seed) -> [i64; 3] {
    let work = s.account("work");
    let ids = s.calendars(work, vec![own_calendar("primary"), own_calendar("team")]);
    let event = s.events(ids[1], vec![organized("standup")])[0];
    let on_team = |new: NewCalendarWrite| NewCalendarWrite {
        calendar_remote: "team".into(),
        ..new
    };
    let respond = CalendarChange::Respond {
        answer: Answer::Accepted,
        comment: None,
        notify: true,
        invitation: None,
    };
    let answer = tried(
        s,
        work,
        on_team(about(work, event, respond, "t-answer")),
        Some(refused()),
    );
    let update = CalendarChange::Update {
        base_etag: None,
        changes: retitle(),
        zone: LOS_ANGELES.into(),
    };
    let waiting = s.queue(on_team(about(work, event, update, "t-update")));
    let created = s.queue(new_event(work, "team", "t-create", &"c".repeat(26)));
    s.calendars(work, vec![own_calendar("primary")]);
    [answer, waiting, created]
}

/// A row whose calendar is gone is not found, whatever the rule would say of it, and the
/// listing does not offer it for editing.
#[tokio::test]
async fn a_row_whose_calendar_is_gone_is_not_found_and_not_listed_editable() {
    let (d, rows) = edits(&[account("work", WORK, true)], orphans).await;
    let tokens = ["t-answer", "t-update", "t-create"];

    let request = CalendarWritesRequest { account: None };
    let listed = d.client.call::<CalendarWrites>(&request).await.unwrap();

    for (row, client_token) in rows.into_iter().zip(tokens) {
        let refused = change(&d.client, token(row, client_token)).await.err();
        let class = refused.as_ref().map(|error| error.class);
        assert_eq!(class, Some(ErrorClass::Permanent), "{client_token}");
        let refused = refused.map(|error| (error.code, error.message));
        let gone = (ErrorCode::NotFound, format!("no queued change r{row}"));
        assert_eq!(refused, Some(gone), "{client_token}");
    }
    let editable: Vec<(i64, bool)> = (listed.writes.iter())
        .map(|w| (w.row.row, w.editable))
        .collect();
    assert_eq!(editable, rows.map(|row| (row, false)));
}

#[tokio::test]
async fn a_change_checks_its_row_and_token_first() {
    let (d, _) = every_row_daemon().await;
    let bad_token = "a client token is 1 to 64 letters, digits, '-' or '_'";
    let cases = [
        (token(0, "t-pending"), "a row id is a positive number"),
        (token(1, "a token"), bad_token),
    ];

    for (row, words) in cases {
        let refused = change(&d.client, row)
            .await
            .err()
            .map(|e| (e.code, e.message));
        assert_eq!(refused, Some((ErrorCode::InvalidInput, words.to_string())));
    }
}
