//! New events in doubt: a try that ended without an answer may have made the event, so the next
//! one looks it up by its create key first, and so does a failure about to give up on it. A
//! found event settles the row as sent. Google's absence is trusted and the event is posted
//! again under the same key; Microsoft 365's is not, so it is posted again only after the user
//! retries it.

use super::calendar_send_event_tests::{
    ZONE, draft, google_create, graph_create, key, send_due, set_attempts,
};
use super::calendar_send_tests::{HOUR, PRIMARY, Rig, Watch};
use super::calendar_tests::NOW;
use crate::calendar::change::{CREATE_GONE, NOT_RESENT, TAKEN_UNSEEN};
use crate::calendar::event::{EventDraft, Repeat, RepeatEnd, RepeatEvery};
use crate::config::AccountKind;
use crate::provider::ProviderError;
use crate::provider::calendar::{CalendarProvider, Created, KeyLookup};
use crate::provider::mock::calendar_edit::LookupCall;
use crate::store::calendar_outbox::{
    CalendarOutboxRow, CalendarOutboxState, CalendarOutboxWrite, NewCalendarWrite,
};
use crate::store::outbox::{Failure, MAX_ATTEMPTS};

/// The words Microsoft 365 gives a key it has seen.
pub(super) const DUPLICATE: &str =
    "ErrorDuplicateTransactionId: the transaction id is already in use";
/// The words Google gives an id an event holds already.
const TAKEN: &str = "Google Calendar refused the request (HTTP 409): the id is already used";

/// A new Google event, half an hour from an hour on, under key 1.
pub(super) fn google() -> NewCalendarWrite {
    google_create("t1", &key(1), draft(NOW + HOUR))
}

/// The same on Microsoft 365.
pub(super) fn graph() -> NewCalendarWrite {
    graph_create("t1", &key(1), draft(NOW + HOUR))
}

/// Settle row `id` with `failure` now, the try leaving the new event in doubt or not.
fn settle(rig: &Rig, id: i64, failure: Failure, doubt: bool) {
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure,
        found: None,
        doubt,
    };
    rig.write(fail, rig.now());
}

/// `new` tried once, the try ending in doubt; due again now, as after a back-off.
pub(super) fn in_doubt_after_a_back_off(rig: &Rig, new: NewCalendarWrite) -> i64 {
    let id = rig.seed(new);
    rig.claim();
    let busy = Failure::Transient {
        error: "busy".into(),
        retry_at: rig.now(),
    };
    settle(rig, id, busy, true);
    id
}

/// `new` tried and failed with `words`, in doubt; then retried by the user.
fn retried_in_doubt(rig: &Rig, new: NewCalendarWrite, words: &str) -> i64 {
    let id = rig.seed(new);
    rig.claim();
    settle(rig, id, Failure::Permanent(words.into()), true);
    retry(rig, id);
    id
}

fn retry(rig: &Rig, id: i64) {
    let again = CalendarOutboxWrite::Retry {
        id,
        client_token: "t1".into(),
    };
    rig.write(again, rig.now());
}

/// Row `id`, asserted to be there still.
pub(super) fn row(rig: &Rig, id: i64) -> CalendarOutboxRow {
    let row = rig.row(id);
    assert!(row.is_some(), "the row stays");
    row.unwrap()
}

pub(super) fn keys_posted(rig: &Rig) -> Vec<String> {
    (rig.h.mock.creates().into_iter())
        .map(|call| call.key)
        .collect()
}

#[track_caller]
pub(super) fn assert_sent(row: &CalendarOutboxRow, event: Option<&str>) {
    let sent = (row.state, row.event_remote.as_deref());
    assert_eq!(sent, (CalendarOutboxState::Sent, event), "{row:?}");
}

#[track_caller]
pub(super) fn assert_failed_in_doubt(row: &CalendarOutboxRow, words: &str) {
    let failed = (row.state, row.in_doubt, row.last_error.as_deref());
    assert_eq!(
        failed,
        (CalendarOutboxState::Failed, true, Some(words)),
        "{row:?}"
    );
}

/// The try would give up on a new event it left in doubt; one lookup finds the event first.
#[tokio::test(start_paused = true)]
async fn a_create_in_doubt_that_fails_is_looked_up_and_settles_as_sent_when_found() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    set_attempts(&rig, id, MAX_ATTEMPTS - 1);
    rig.h
        .mock
        .fail_create(ProviderError::transient("Microsoft 365 is unavailable"));
    rig.h
        .mock
        .set_lookup(&key(1), KeyLookup::Live("AAMkFound".into()));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_eq!(keys_posted(&rig), [key(1)]);
    assert_sent(&row(&rig, id), Some("AAMkFound"));
}

#[tokio::test(start_paused = true)]
async fn a_resend_of_a_create_in_doubt_looks_up_before_posting_and_makes_no_create_call_when_found()
{
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, google());
    rig.h.mock.set_lookup(&key(1), KeyLookup::Live(key(1)));

    send_due(&rig, AccountKind::Gmail).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert!(rig.h.mock.creates().is_empty(), "nothing is posted");
    assert_sent(&row(&rig, id), Some(&key(1)));
}

#[tokio::test(start_paused = true)]
async fn a_resend_of_a_google_create_in_doubt_posts_with_the_same_key_when_the_lookup_finds_nothing()
 {
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, google());
    rig.h.mock.queue_create(Created::Made(Some(key(1))));

    send_due(&rig, AccountKind::Gmail).await;

    let looked: Vec<String> = (rig.h.mock.lookups().into_iter()).map(|c| c.key).collect();
    assert_eq!((looked, keys_posted(&rig)), (vec![key(1)], vec![key(1)]));
    assert_sent(&row(&rig, id), Some(&key(1)));
}

#[tokio::test(start_paused = true)]
async fn a_microsoft_365_create_in_doubt_whose_lookup_reads_absent_after_a_back_off_fails_in_doubt_and_makes_no_create_call()
 {
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, graph());

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert!(rig.h.mock.creates().is_empty(), "nothing is posted");
    assert_failed_in_doubt(&row(&rig, id), NOT_RESENT);
}

/// A restart finds the create sending: it may have reached Microsoft 365.
#[tokio::test(start_paused = true)]
async fn a_recovered_microsoft_365_create_whose_lookup_reads_absent_fails_in_doubt_and_makes_no_create_call()
 {
    let rig = Rig::new();
    let id = rig.seed(graph());
    rig.claim();

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert!(rig.h.mock.creates().is_empty(), "nothing is posted");
    assert_failed_in_doubt(&row(&rig, id), NOT_RESENT);
}

#[tokio::test(start_paused = true)]
async fn an_explicit_retry_of_it_looks_up_and_posts_the_same_key() {
    let rig = Rig::new();
    let id = retried_in_doubt(&rig, graph(), NOT_RESENT);
    rig.h
        .mock
        .queue_create(Created::Made(Some("AAMkNew".into())));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_eq!(keys_posted(&rig), [key(1)]);
    assert_sent(&row(&rig, id), Some("AAMkNew"));
}

#[tokio::test(start_paused = true)]
async fn an_unedited_retry_whose_lookup_finds_the_event_settles_as_sent() {
    let rig = Rig::new();
    let id = retried_in_doubt(&rig, graph(), "busy");
    rig.h
        .mock
        .set_lookup(&key(1), KeyLookup::Live("AAMkFound".into()));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_sent(&row(&rig, id), Some("AAMkFound"));
}

#[tokio::test(start_paused = true)]
async fn a_resend_whose_lookup_fails_backs_off_without_a_create_call() {
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, google());
    rig.h
        .mock
        .fail_created(ProviderError::transient("Google Calendar is unavailable"));

    send_due(&rig, AccountKind::Gmail).await;

    assert!(rig.h.mock.creates().is_empty(), "nothing is posted");
    let row = row(&rig, id);
    let waiting = (row.state, row.in_doubt, row.attempts);
    assert_eq!(waiting, (CalendarOutboxState::Pending, true, 2), "{row:?}");
    assert!(row.not_before > rig.now(), "it backs off");
}

#[tokio::test(start_paused = true)]
async fn a_duplicate_transaction_answer_whose_lookup_finds_the_event_settles_as_sent() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    let duplicate = ProviderError::permanent("Microsoft 365 refused the request (HTTP 400)");
    rig.h
        .mock
        .queue_create(Created::Taken(duplicate.with_detail(DUPLICATE.into())));
    rig.h
        .mock
        .set_lookup(&key(1), KeyLookup::Live("AAMkFound".into()));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_sent(&row(&rig, id), Some("AAMkFound"));
}

/// The lookup misses the event Microsoft 365 says the key made: the row fails in doubt, and
/// its retry looks again, then posts under the same key.
#[tokio::test(start_paused = true)]
async fn a_duplicate_transaction_answer_whose_lookup_misses_stays_in_doubt() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    let duplicate = ProviderError::permanent("Microsoft 365 refused the request (HTTP 400)");
    rig.h
        .mock
        .queue_create(Created::Taken(duplicate.with_detail(DUPLICATE.into())));

    send_due(&rig, AccountKind::M365).await;
    let failed = row(&rig, id);
    retry(&rig, id);
    rig.h
        .mock
        .queue_create(Created::Made(Some("AAMkNew".into())));
    send_due(&rig, AccountKind::M365).await;

    let words = format!("Microsoft 365 refused the request (HTTP 400): {DUPLICATE}");
    assert_failed_in_doubt(&failed, &words);
    assert_eq!(rig.h.mock.lookups().len(), 2, "one each try");
    assert_eq!(keys_posted(&rig), [key(1), key(1)]);
    assert_sent(&row(&rig, id), Some("AAMkNew"));
}

#[tokio::test(start_paused = true)]
async fn a_taken_id_with_an_absent_read_given_up_at_attempt_20_fails_as_maybe_with_the_holds_the_id_words()
 {
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, google());
    set_attempts(&rig, id, MAX_ATTEMPTS - 1);
    rig.h
        .mock
        .queue_create(Created::Taken(ProviderError::transient(TAKEN_UNSEEN)));

    send_due(&rig, AccountKind::Gmail).await;

    let row = row(&rig, id);
    let failed = (row.state, row.in_doubt, row.attempts);
    assert_eq!(failed, (CalendarOutboxState::Failed, true, MAX_ATTEMPTS));
    let error = row.last_error.unwrap_or_default();
    assert!(error.ends_with(TAKEN_UNSEEN), "{error}");
    assert_eq!(rig.h.mock.lookups().len(), 1, "the one before the post");
}

/// A repeating new event is a series: the key found it under the series' own id.
#[tokio::test(start_paused = true)]
async fn a_recurring_create_found_by_the_lookup_settles_with_the_series_master_id() {
    let rig = Rig::new();
    let weekly = Repeat {
        every: RepeatEvery::Weekly,
        end: RepeatEnd::Times { count: 4 },
    };
    let repeating = EventDraft {
        repeat: Some(weekly),
        ..draft(NOW + HOUR)
    };
    rig.h.mock.set_created_id("AAMkSeries");
    let made = rig.h.mock.create(PRIMARY, &repeating, ZONE, &key(1)).await;
    assert_eq!(made, Ok(Created::Made(Some("AAMkSeries".into()))));
    // Not listed yet, so the read after the send leaves the row to be read back.
    rig.h
        .mock
        .with(|book| book.events.remove(PRIMARY).map(|_| ()));
    let new = graph_create("t1", &key(1), repeating);
    let id = in_doubt_after_a_back_off(&rig, new);

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.creates().len(), 1, "only the earlier try");
    assert_sent(&row(&rig, id), Some("AAMkSeries"));
}

/// A 2xx made the event even when it names no id Rail can use: the row is sent, with no id
/// when the lookup cannot name one, and never posted again.
#[tokio::test(start_paused = true)]
async fn a_graph_2xx_without_a_usable_id_settles_as_sent_and_is_not_resent() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    rig.h.mock.queue_create(Created::Made(None));

    send_due(&rig, AccountKind::M365).await;
    let sent = row(&rig, id);
    send_due(&rig, AccountKind::M365).await;

    assert_sent(&sent, None);
    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_eq!(keys_posted(&rig), [key(1)], "never posted again");
}

#[tokio::test(start_paused = true)]
async fn a_gone_create_fails_in_doubt_with_the_gone_words_and_its_retry_sends_nothing() {
    let rig = Rig::new();
    let id = rig.seed(google());
    rig.h.mock.queue_create(Created::Gone);
    rig.h.mock.set_lookup(&key(1), KeyLookup::Gone);

    send_due(&rig, AccountKind::Gmail).await;
    let first = row(&rig, id);
    let looked = rig.h.mock.lookups().len();
    retry(&rig, id);
    send_due(&rig, AccountKind::Gmail).await;

    assert_eq!(looked, 1, "the one before failing");
    assert_failed_in_doubt(&first, CREATE_GONE);
    assert_failed_in_doubt(&row(&rig, id), CREATE_GONE);
    assert_eq!(keys_posted(&rig), [key(1)], "the retry posts nothing");
}

#[tokio::test(start_paused = true)]
async fn a_timeout_on_a_first_try_leaves_the_create_in_doubt() {
    let rig = Rig::new();
    let id = rig.seed(google());
    rig.h.mock.fail_create(ProviderError::transient(
        "Google Calendar did not answer in time",
    ));

    send_due(&rig, AccountKind::Gmail).await;

    let row = row(&rig, id);
    let waiting = (row.state, row.in_doubt, row.attempts);
    assert_eq!(waiting, (CalendarOutboxState::Pending, true, 1));
}

#[tokio::test(start_paused = true)]
async fn a_400_on_a_first_try_leaves_it_editable() {
    let rig = Rig::new();
    let id = rig.seed(google());
    let refused = ProviderError::permanent("Google Calendar refused the request (HTTP 400)");
    rig.h.mock.fail_create(refused);

    send_due(&rig, AccountKind::Gmail).await;

    let row = row(&rig, id);
    assert_eq!(
        (row.state, row.in_doubt),
        (CalendarOutboxState::Failed, false)
    );
    assert_eq!(rig.h.mock.lookups(), Vec::<LookupCall>::new());
}

/// Google's read of the id it says is taken was refused for a login: the post may have made the
/// event, so the row goes back to wait for the login, in doubt.
#[tokio::test(start_paused = true)]
async fn a_needs_auth_answer_to_the_read_of_a_taken_id_releases_the_create_in_doubt() {
    let rig = Rig::new();
    let id = rig.seed(google());
    let login = ProviderError::NeedsAuth { detail: None };
    rig.h.mock.queue_create(Created::Taken(login));
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn_as(AccountKind::Gmail);

    board.until(0, |c| c.needs_auth).await;
    running.stop().await;

    let row = row(&rig, id);
    let released = (row.state, row.in_doubt, row.attempts);
    assert_eq!(released, (CalendarOutboxState::Pending, true, 0));
}

/// The lookup after a 2xx that named no usable id names the event when it finds it.
#[tokio::test(start_paused = true)]
async fn a_graph_2xx_without_a_usable_id_takes_the_id_its_lookup_finds() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    rig.h.mock.queue_create(Created::Made(None));
    rig.h
        .mock
        .set_lookup(&key(1), KeyLookup::Live("AAMkFound".into()));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_eq!(keys_posted(&rig), [key(1)]);
    assert_sent(&row(&rig, id), Some("AAMkFound"));
}

/// A first try of `google()`, nothing in doubt before it, answered `answer`; its row.
async fn first_google_try(rig: &Rig, answer: Created) -> i64 {
    let id = rig.seed(google());
    rig.h.mock.queue_create(answer);
    send_due(rig, AccountKind::Gmail).await;
    id
}

/// The try leaves the new event in doubt and would fail it: one lookup first finds it.
#[tokio::test(start_paused = true)]
async fn a_first_try_taken_id_is_looked_up_once_and_settles_as_sent_when_found() {
    let rig = Rig::new();
    rig.h.mock.set_lookup(&key(1), KeyLookup::Live(key(1)));

    let taken = Created::Taken(ProviderError::permanent(TAKEN));
    let id = first_google_try(&rig, taken).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_sent(&row(&rig, id), Some(&key(1)));
}

#[tokio::test(start_paused = true)]
async fn a_first_try_gone_answer_is_looked_up_once_and_settles_as_sent_when_found() {
    let rig = Rig::new();
    rig.h.mock.set_lookup(&key(1), KeyLookup::Live(key(1)));

    let id = first_google_try(&rig, Created::Gone).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_sent(&row(&rig, id), Some(&key(1)));
}

/// The lookup before failing could not run: the failure stands, in doubt, with its words.
#[tokio::test(start_paused = true)]
async fn a_first_try_taken_id_whose_lookup_fails_fails_in_doubt_with_the_taken_words() {
    let rig = Rig::new();
    let busy = ProviderError::transient("Google Calendar is unavailable");
    rig.h.mock.fail_created(busy);

    let taken = Created::Taken(ProviderError::permanent(TAKEN));
    let id = first_google_try(&rig, taken).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    assert_failed_in_doubt(&row(&rig, id), TAKEN);
}

/// A 404 on a first try is about the calendar: nothing was made, so nothing is looked up.
#[tokio::test(start_paused = true)]
async fn a_404_on_a_first_try_makes_no_lookup() {
    let rig = Rig::new();
    let id = rig.seed(google());
    rig.h.mock.fail_create(ProviderError::NotFound);

    send_due(&rig, AccountKind::Gmail).await;

    let row = row(&rig, id);
    let failed = (row.state, row.in_doubt);
    assert_eq!(failed, (CalendarOutboxState::Failed, false), "{row:?}");
    assert_eq!(rig.h.mock.lookups(), Vec::<LookupCall>::new());
}
