//! `calendar.create`'s and `calendar.delete`'s refusals through a real daemon, each set up in
//! the store, in the order they are judged: the tokens, a token already queued, what the
//! account can see, the calendar, the event, the row a new event takes the place of, and the
//! draft's own rules. A refusal queues nothing.

use super::calendar_edit_tests::{
    CORP_ACCOUNT, Edits, Held, NOW, Seed, create, create_request, delete, delete_request, edits,
    new_event, organized, rows, token, weekly, work_with, written,
};
use super::calendar_read_tests::{WORK, account};
use crate::calendar::change::{CalendarChange, ChangeScope};
use crate::calendar::event::{EventChanges, TextChange};
use crate::calendar::model::{Answer, RemoteCalendar, RemoteEvent, Response};
use crate::config::AccountKind;
use crate::error::ErrorClass;
use crate::ops::{
    CalendarCreateRequest, CalendarWriteResponse, ErrorCode, EventDraft, MAX_CLIENT_TOKEN_CHARS,
    OpError, RowToken, Untrusted, WriteScope, doubt_unsettled, may_have_added,
};
use crate::provider::mock::calendar::own_calendar;
use crate::store::calendar_outbox::NewCalendarWrite;
use crate::store::outbox::Failure;

const HOME: &str = "home@example.com";
const SENT_OR_SENDING: &str = "Rail has sent that change, or is sending it now; edit the event \
    again once the next sync shows it.";
const NOT_ORGANIZER: &str = "You did not organize this event, so Rail cannot change or delete it.";
const INVITED: &str =
    "You did not organize this event, so Rail cannot change or delete it; answer it instead.";
const DELETE_WAITING: &str = "This event is waiting to be deleted; undo the delete first.";
const SHARED_EVENT: &str =
    "This event is on a calendar shared with you, so Rail does not change it for its owner.";
const PROVISIONAL: &str =
    "Rail is still adding this event; undo or edit its create, or wait for the next sync.";
const UNKNOWN_ZONE: &str =
    "the time zone is not an IANA name Rail knows, such as America/Los_Angeles";
const BAD_ROW: &str = "a row id is a positive number";

/// A refusal's code and words; a request that was answered fails the test with its answer.
fn refusal(result: Result<CalendarWriteResponse, OpError>) -> (ErrorCode, String) {
    let error = result.expect_err("the request is refused");
    (error.code, error.message)
}

fn invalid(words: &str) -> (ErrorCode, String) {
    (ErrorCode::InvalidInput, words.to_string())
}

fn not_found(words: &str) -> (ErrorCode, String) {
    (ErrorCode::NotFound, words.to_string())
}

fn bad_token() -> String {
    format!("a client token is 1 to {MAX_CLIENT_TOKEN_CHARS} letters, digits, '-' or '_'")
}

/// `create_request` taking the place of `replaces`.
fn replacing(calendar: i64, replaces: RowToken) -> CalendarCreateRequest {
    CalendarCreateRequest {
        replaces: Some(replaces),
        ..create_request(calendar, "tok-new")
    }
}

#[tokio::test]
async fn the_tokens_are_checked_before_anything_else() {
    let (d, _) = work_with(Vec::new()).await;
    let cases = [
        (create_request(999, "a token"), bad_token()),
        (replacing(999, token(0, "tok-old")), BAD_ROW.to_string()),
        (replacing(999, token(5, "")), bad_token()),
    ];

    for (request, words) in cases {
        let refused = refusal(create(&d.client, &request).await);
        assert_eq!(refused, invalid(&words));
    }
}

#[tokio::test]
async fn a_token_already_queued_answers_its_row_before_the_calendar_is_looked_at() {
    let (d, held) = work_with(Vec::new()).await;
    let first = create(&d.client, &create_request(held.calendar, "tok-1")).await;
    let request = CalendarCreateRequest {
        replaces: Some(token(4242, "tok-gone")),
        ..create_request(999, "tok-1")
    };

    let again = create(&d.client, &request).await;

    assert_eq!(again, first);
    assert_eq!(rows(&d, held.account).len(), 1);
}

#[tokio::test]
async fn a_calendar_the_account_cannot_be_read_by_is_not_found() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (d, (work, home)) = edits(&accounts, |s| {
        let work = s.account("work");
        let home = s.account("home");
        let work_calendar = s.calendars(work, vec![own_calendar("primary")])[0];
        let home_calendar = s.calendars(home, vec![own_calendar("primary")])[0];
        (work_calendar, home_calendar)
    })
    .await;

    for calendar in [work + home + 1, home] {
        let refused = refusal(create(&d.client, &create_request(calendar, "tok-1")).await);
        assert_eq!(refused, not_found(&format!("no calendar #{calendar}")));
    }
}

#[tokio::test]
async fn a_row_the_account_cannot_see_is_not_found_once_the_calendar_is_seen() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (d, (calendar, mine, theirs)) = edits(&accounts, |s| {
        let work = s.account("work");
        let home = s.account("home");
        let calendar = s.calendars(work, vec![own_calendar("primary")])[0];
        let mine = s.queue(new_event(work, "primary", "tok-mine", &"m".repeat(26)));
        let theirs = s.queue(new_event(home, "primary", "tok-home", &"h".repeat(26)));
        (calendar, mine, theirs)
    })
    .await;
    let cases = [
        (token(mine + theirs, "tok-mine"), mine + theirs),
        (token(mine, "tok-home"), mine),
        (token(theirs, "tok-home"), theirs),
    ];

    for (replaces, row) in cases {
        let refused = refusal(create(&d.client, &replacing(calendar, replaces)).await);
        assert_eq!(refused, not_found(&format!("no queued change r{row}")));
    }
    let unseen_calendar = refusal(create(&d.client, &replacing(999, token(theirs, "x"))).await);
    assert_eq!(unseen_calendar, not_found("no calendar #999"));
}

/// The calendar `remote` named `name`, which the account can write to or not.
fn calendar(remote: &str, name: &str, can_write: bool) -> RemoteCalendar {
    RemoteCalendar {
        name: name.into(),
        can_write,
        ..own_calendar(remote)
    }
}

/// The Google account "work" with `calendars`; their ids.
async fn work_calendars(calendars: Vec<RemoteCalendar>) -> (Edits, (i64, Vec<i64>)) {
    edits(&[account("work", WORK, true)], |s| {
        let work = s.account("work");
        (work, s.calendars(work, calendars))
    })
    .await
}

#[tokio::test]
async fn a_read_only_calendar_is_refused_with_its_name_on_one_line() {
    let calendars = vec![
        calendar("team", "Team\nPlans\tQ1", false),
        calendar("boss@example.com", "Boss", false),
    ];
    let (d, (work, ids)) = work_calendars(calendars).await;
    let read_only = "Team Plans Q1 (work) is read-only, so Rail cannot add or change its events.";

    let refused = refusal(create(&d.client, &create_request(ids[0], "tok-1")).await);
    let shared_too = refusal(create(&d.client, &create_request(ids[1], "tok-2")).await);

    assert_eq!(refused, invalid(read_only));
    let boss = "Boss (work) is read-only, so Rail cannot add or change its events.";
    assert_eq!(shared_too, invalid(boss), "read-only comes first");
    assert_eq!(rows(&d, work), []);
}

/// Google names a person's calendar by the person's address; Microsoft 365 does not.
#[tokio::test]
async fn another_persons_google_calendar_is_refused_with_its_label() {
    let accounts = [account("work", WORK, true), CORP_ACCOUNT.to_string()];
    let (d, (work, shared, corp)) = edits(&accounts, |s| {
        let work = s.account("work");
        let corp = s.account("corp");
        let shared = s.calendars(work, vec![own_calendar("boss@example.com")])[0];
        let corp_calendar = s.calendars(corp, vec![own_calendar("boss@example.com")])[0];
        (work, shared, corp_calendar)
    })
    .await;
    let words = "Calendar boss@example.com (work) is shared with you, so Rail does not add events \
                 to it for its owner.";

    let refused = refusal(create(&d.client, &create_request(shared, "tok-1")).await);
    let queued = create(&d.client, &create_request(corp, "tok-2")).await;

    assert_eq!(refused, invalid(words));
    assert!(queued.is_ok(), "{queued:?}");
    assert_eq!(rows(&d, work), []);
}

/// What `seed` queued on "work"'s calendar `primary` (and "corp"'s), with the event `standup`
/// and "corp"'s store id.
struct Queued {
    held: Held,
    rows: Vec<i64>,
    corp: i64,
}

/// A change of the stand-up's title, from `primary`, queued with `token`.
fn retitle(account_id: i64, event: i64, token: &str) -> NewCalendarWrite {
    let changes = EventChanges {
        title: Some(TextChange {
            before: Untrusted::new("Event standup".into()),
            after: "Standup".into(),
        }),
        ..EventChanges::default()
    };
    let change = CalendarChange::Update {
        base_etag: None,
        changes,
        zone: "America/Los_Angeles".into(),
    };
    change_of(account_id, event, change, token)
}

/// Account `account_id`'s `change` to the stand-up, `event`, queued with `token`.
fn change_of(account_id: i64, event: i64, change: CalendarChange, token: &str) -> NewCalendarWrite {
    NewCalendarWrite {
        change,
        event_id: Some(event),
        event_remote: Some("standup".into()),
        create_key: None,
        label: "Event standup".into(),
        ..new_event(account_id, "primary", token, "unused")
    }
}

/// The `n`th key a new event is queued with.
fn key(n: u32) -> String {
    format!("k{n:025}")
}

/// "work"'s new events on `primary` that a try reached: claimed, sent, failed in doubt and
/// pending in doubt.
fn tried_creates(s: &mut Seed, work: i64) -> Vec<i64> {
    let claimed = s.queue(new_event(work, "primary", "t-claimed", &key(1)));
    assert_eq!(s.claim(work), Some(claimed));
    let sent = s.queue(new_event(work, "primary", "t-sent", &key(2)));
    assert_eq!(s.claim(work), Some(sent));
    s.write(crate::store::calendar_outbox::CalendarOutboxWrite::Sent {
        id: sent,
        found: None,
    });
    let doubt = s.queue(new_event(work, "primary", "t-doubt", &key(3)));
    assert_eq!(s.claim(work), Some(doubt));
    s.fail(doubt, Failure::Permanent("timed out".into()), true);
    let waiting_doubt = s.queue(new_event(work, "primary", "t-wait", &key(4)));
    assert_eq!(s.claim(work), Some(waiting_doubt));
    let later = Failure::Transient {
        error: "busy".into(),
        retry_at: NOW + 3600,
    };
    s.fail(waiting_doubt, later, true);
    vec![claimed, sent, doubt, waiting_doubt]
}

/// Each kind of row a new event must not take the place of, and its words.
async fn rows_not_taken() -> (Edits, Queued) {
    let accounts = [account("work", WORK, true), CORP_ACCOUNT.to_string()];
    edits(&accounts, |s| {
        let work = s.account("work");
        let corp = s.account("corp");
        let ids = s.calendars(work, vec![own_calendar("primary"), own_calendar("team")]);
        s.calendars(corp, vec![own_calendar("primary")]);
        let event = s.events(ids[0], vec![organized("standup")])[0];
        let tried = tried_creates(s, work);
        let update = s.queue(retitle(work, event, "t-update"));
        let team = s.queue(new_event(work, "team", "t-team", &key(5)));
        let respond = CalendarChange::Respond {
            answer: Answer::Accepted,
            comment: None,
            notify: true,
            invitation: None,
        };
        let answer = s.queue(change_of(work, event, respond, "t-answer"));
        let corp_row = s.queue(new_event(corp, "primary", "t-corp", &key(6)));
        let held = Held {
            account: work,
            calendar: ids[0],
            events: vec![event],
        };
        let rows = [tried, vec![update, team, answer, corp_row]].concat();
        Queued { held, rows, corp }
    })
    .await
}

#[tokio::test]
async fn a_new_event_takes_the_place_of_no_other_row_and_changes_none() {
    let (d, queued) = rows_not_taken().await;
    let [claimed, sent, doubt, waiting, update, team, answer, corp] = queued.rows[..] else {
        panic!("eight rows");
    };
    let here = |row: i64| format!("Change r{row} cannot be edited here.");
    let tokens = [
        "t-claimed",
        "t-sent",
        "t-doubt",
        "t-wait",
        "t-update",
        "t-team",
        "t-answer",
        "t-corp",
    ];
    let words = [
        SENT_OR_SENDING.to_string(),
        SENT_OR_SENDING.to_string(),
        may_have_added(doubt),
        doubt_unsettled(AccountKind::Gmail),
        here(update),
        here(team),
        here(answer),
        here(corp),
    ];
    let both = || (rows(&d, queued.held.account), rows(&d, queued.corp));
    let before = both();

    for ((row, client_token), words) in [claimed, sent, doubt, waiting, update, team, answer, corp]
        .into_iter()
        .zip(tokens)
        .zip(words)
    {
        let request = replacing(queued.held.calendar, token(row, client_token));
        let refused = refusal(create(&d.client, &request).await);
        assert_eq!(refused, invalid(&words), "r{row}");
    }

    assert_eq!(both(), before, "no row of either account changed");
}

/// A calendar the account cannot write to is refused before the row a new event would take
/// the place of is looked at.
#[tokio::test]
async fn a_read_only_calendar_comes_before_the_row_a_new_event_takes() {
    let (d, (work, team, claimed)) = edits(&[account("work", WORK, true)], |s| {
        let work = s.account("work");
        let held = vec![
            own_calendar("primary"),
            calendar("team", "Team\nPlans\tQ1", false),
        ];
        let ids = s.calendars(work, held);
        let claimed = s.queue(new_event(work, "primary", "t-claimed", &key(1)));
        assert_eq!(s.claim(work), Some(claimed));
        (work, ids[1], claimed)
    })
    .await;
    let read_only = "Team Plans Q1 (work) is read-only, so Rail cannot add or change its events.";
    let before = rows(&d, work);

    let request = replacing(team, token(claimed, "t-claimed"));
    let error = create(&d.client, &request).await;

    let error = error.expect_err("the request is refused");
    assert_eq!(error.class, ErrorClass::Permanent);
    assert_eq!((error.code, error.message), invalid(read_only));
    assert_eq!(rows(&d, work), before);
}

#[tokio::test]
async fn the_rows_rule_comes_before_the_drafts_rules() {
    let (d, queued) = rows_not_taken().await;
    let request = CalendarCreateRequest {
        draft: EventDraft {
            title: String::new(),
            ..super::calendar_edit_tests::draft()
        },
        ..replacing(queued.held.calendar, token(queued.rows[0], "t-claimed"))
    };

    let refused = refusal(create(&d.client, &request).await);

    assert_eq!(refused, invalid(SENT_OR_SENDING));
}

#[tokio::test]
async fn the_drafts_rules_apply_and_an_unknown_zone_is_refused() {
    let (d, held) = work_with(Vec::new()).await;
    let base = || create_request(held.calendar, "tok-1");
    let with_draft = |draft| CalendarCreateRequest { draft, ..base() };
    let in_zone = |zone: &str| CalendarCreateRequest {
        zone: zone.into(),
        ..base()
    };
    let draft = super::calendar_edit_tests::draft;
    let untitled = EventDraft {
        title: "   ".into(),
        ..draft()
    };
    let mut guests = draft().guests;
    guests[0].address = "dana".into();
    let unaddressed = EventDraft { guests, ..draft() };
    let cases = [
        (with_draft(untitled), "An event needs a title."),
        (
            with_draft(unaddressed),
            "Rail cannot add a guest in Guests: an address has no @",
        ),
        (in_zone("Mars/Base"), UNKNOWN_ZONE),
        (in_zone("Etc/Unknown"), UNKNOWN_ZONE),
    ];

    for (request, words) in cases {
        let refused = refusal(create(&d.client, &request).await);
        assert_eq!(refused, invalid(words), "{request:?}");
    }
    assert_eq!(rows(&d, held.account), []);
}

#[tokio::test]
async fn a_deletion_checks_its_token_then_refuses_a_provisional_event() {
    let (d, held) = work_with(vec![organized("standup")]).await;
    let cases = [
        (
            delete_request(-5, WriteScope::One, "a token"),
            invalid(&bad_token()),
        ),
        (
            delete_request(-5, WriteScope::One, "tok-1"),
            invalid(PROVISIONAL),
        ),
        (
            delete_request(0, WriteScope::One, "tok-1"),
            not_found("no calendar event #0"),
        ),
        (
            delete_request(999, WriteScope::One, "tok-1"),
            not_found("no calendar event #999"),
        ),
    ];

    for (request, expected) in cases {
        assert_eq!(
            refusal(delete(&d.client, &request).await),
            expected,
            "{request:?}"
        );
    }
    assert_eq!(rows(&d, held.account), []);
}

#[tokio::test]
async fn a_deletion_of_an_event_whose_calendar_is_off_is_not_found() {
    let accounts = [account("work", WORK, true), account("home", HOME, false)];
    let (d, event) = edits(&accounts, |s| {
        let home = s.account("home");
        let calendar = s.calendars(home, vec![own_calendar("primary")])[0];
        s.events(calendar, vec![organized("standup")])[0]
    })
    .await;

    let refused = refusal(delete(&d.client, &delete_request(event, WriteScope::One, "t")).await);

    assert_eq!(refused, not_found(&format!("no calendar event #{event}")));
}

fn answered(remote: &str, my_response: Response) -> RemoteEvent {
    RemoteEvent {
        my_response,
        ..organized(remote)
    }
}

/// "work"'s events, each on the calendar its refusal needs, with a deletion waiting for the
/// last two; their ids in order.
pub(super) async fn events_not_deleted() -> (Edits, (i64, Vec<i64>)) {
    edits(&[account("work", WORK, true)], |s| {
        let work = s.account("work");
        let calendars = vec![
            own_calendar("primary"),
            calendar("team", "Team\nPlans\tQ1", false),
            own_calendar("boss@example.com"),
        ];
        let ids = s.calendars(work, calendars);
        let mut events = s.events(ids[1], vec![answered("ro", Response::None)]);
        events.extend(s.events(ids[2], vec![answered("shared", Response::Accepted)]));
        let primary = vec![
            answered("none", Response::None),
            answered("invited", Response::NeedsAction),
            organized("lone"),
            organized("standup"),
            weekly("w1", 1),
        ];
        events.extend(s.events(ids[0], primary));
        let deletion = |token: &str, event: i64, remote: &str, scope| NewCalendarWrite {
            change: CalendarChange::Delete,
            scope,
            event_id: Some(event),
            event_remote: Some(remote.into()),
            series_remote: (scope == ChangeScope::Series).then(|| "weekly".to_string()),
            create_key: None,
            ..new_event(work, "primary", token, "unused")
        };
        s.queue(deletion("t-del", events[5], "standup", ChangeScope::One));
        s.queue(deletion("t-series", events[6], "w0", ChangeScope::Series));
        (work, events)
    })
    .await
}

#[tokio::test]
async fn each_refusal_of_a_deletion_has_its_words_and_queues_nothing() {
    let (d, (work, events)) = events_not_deleted().await;
    let read_only = "Team Plans Q1 (work) is read-only, so Rail cannot add or change its events.";
    let cases = [
        (events[0], WriteScope::One, read_only),
        (events[1], WriteScope::One, SHARED_EVENT),
        (events[2], WriteScope::One, NOT_ORGANIZER),
        (events[3], WriteScope::One, INVITED),
        (
            events[4],
            WriteScope::Series,
            "This event does not repeat, so it has no series.",
        ),
        (events[5], WriteScope::Series, DELETE_WAITING),
        (events[5], WriteScope::One, DELETE_WAITING),
        (events[6], WriteScope::One, DELETE_WAITING),
    ];
    let before = rows(&d, work);

    for (event, scope, words) in cases {
        let refused = refusal(delete(&d.client, &delete_request(event, scope, "tok-1")).await);
        assert_eq!(refused, invalid(words), "#{event}");
    }

    assert_eq!(rows(&d, work), before);
}

/// A deletion still goes through once its earlier deletion failed: only a live one waits.
#[tokio::test]
async fn a_failed_deletion_holds_back_no_new_one() {
    let (d, (work, events, failed)) = edits(&[account("work", WORK, true)], |s| {
        let work = s.account("work");
        let calendar = s.calendars(work, vec![own_calendar("primary")])[0];
        let events = s.events(calendar, vec![organized("standup")]);
        let failed = s.queue(change_of(work, events[0], CalendarChange::Delete, "t-del"));
        assert_eq!(s.claim(work), Some(failed));
        s.fail(failed, Failure::Permanent("refused".into()), false);
        (work, events, failed)
    })
    .await;

    let answer = delete(
        &d.client,
        &delete_request(events[0], WriteScope::One, "tok-1"),
    )
    .await;

    let queued: Vec<i64> = rows(&d, work).iter().map(|row| row.id).collect();
    assert_eq!(queued.len(), 2, "{answer:?}");
    assert_eq!(queued[0], failed);
    assert_eq!(answer, Ok(written(queued[1], "tok-1")));
}
