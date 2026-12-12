//! A new event's lookups and its own refusals when they fail: a lookup that cannot run leaves
//! the row as the try left it and never posts again on its own; a refused login releases the
//! row with no attempt counted; a conflict may come after the provider made the event, so it
//! leaves the row in doubt.

use super::calendar_send::NO_EVENT;
use super::calendar_send_event_tests::{key, send_due};
use super::calendar_send_lookup_tests::{
    DUPLICATE, assert_failed_in_doubt, assert_sent, google, graph, in_doubt_after_a_back_off,
    keys_posted, row,
};
use super::calendar_send_tests::{Rig, Watch};
use crate::config::AccountKind;
use crate::provider::ProviderError;
use crate::provider::calendar::{Created, KeyLookup};
use crate::store::Store;
use crate::store::calendar_outbox::{CalendarOutboxRow, CalendarOutboxState, CalendarOutboxWrite};
use crate::store::outbox::Failure;

/// Microsoft 365's answer that the key made an event before.
fn duplicate() -> ProviderError {
    let refused = ProviderError::permanent("Microsoft 365 refused the request (HTTP 400)");
    refused.with_detail(DUPLICATE.into())
}

/// Row `id` claimed and failed in doubt, then retried by the user: due now, with no first
/// claim.
fn retried_after_a_doubtful_failure(rig: &Rig, id: i64) {
    rig.claim();
    let fail = CalendarOutboxWrite::Fail {
        id,
        failure: Failure::Permanent("busy".into()),
        found: None,
        doubt: true,
    };
    rig.write(fail, rig.now());
    let again = CalendarOutboxWrite::Retry {
        id,
        client_token: "t1".into(),
    };
    rig.write(again, rig.now());
}

/// Run the task for an account of `kind` until it asks for a login; row `id` as it is then.
async fn after_a_login_refusal(rig: &Rig, kind: AccountKind, id: i64) -> CalendarOutboxRow {
    let mut board = Watch::new(&rig.h.board);
    let running = rig.spawn_as(kind);
    board.until(0, |c| c.needs_auth).await;
    running.stop().await;
    row(rig, id)
}

/// The 2xx made the event; the lookup that could name it failed. The row is sent with no id
/// and is never posted again.
#[tokio::test(start_paused = true)]
async fn a_graph_2xx_without_a_usable_id_whose_lookup_fails_is_sent_and_not_resent() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    rig.h.mock.queue_create(Created::Made(None));
    let busy = ProviderError::transient("Microsoft 365 is unavailable");
    rig.h.mock.fail_created(busy);

    send_due(&rig, AccountKind::M365).await;
    let sent = row(&rig, id);
    send_due(&rig, AccountKind::M365).await;

    assert_sent(&sent, None);
    assert_eq!(keys_posted(&rig), [key(1)], "never posted again");
}

#[tokio::test(start_paused = true)]
async fn a_login_refusal_of_the_lookup_of_a_create_in_doubt_releases_it_without_a_post() {
    let rig = Rig::new();
    let id = in_doubt_after_a_back_off(&rig, google());
    rig.h
        .mock
        .fail_created(ProviderError::NeedsAuth { detail: None });

    let row = after_a_login_refusal(&rig, AccountKind::Gmail, id).await;

    let released = (row.state, row.in_doubt, row.attempts);
    assert_eq!(released, (CalendarOutboxState::Pending, true, 1), "{row:?}");
    assert!(rig.h.mock.creates().is_empty(), "nothing is posted");
}

/// Microsoft 365 says the key made an event, and the lookup that could find it failed: the row
/// fails in doubt, and no second create goes.
#[tokio::test(start_paused = true)]
async fn a_duplicate_transaction_answer_whose_lookup_fails_fails_in_doubt_without_a_second_post() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    let refused = ProviderError::permanent("Microsoft 365 refused the request (HTTP 400)");
    let duplicate = refused.with_detail(DUPLICATE.into());
    rig.h.mock.queue_create(Created::Taken(duplicate));
    let busy = ProviderError::transient("Microsoft 365 is unavailable");
    rig.h.mock.fail_created(busy);

    send_due(&rig, AccountKind::M365).await;

    let words = format!("Microsoft 365 refused the request (HTTP 400): {DUPLICATE}");
    assert_failed_in_doubt(&row(&rig, id), &words);
    assert_eq!(keys_posted(&rig), [key(1)]);
}

/// A conflict can answer a create the provider made: the row backs off, in doubt.
#[tokio::test(start_paused = true)]
async fn a_conflict_answer_to_a_create_leaves_it_in_doubt() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    rig.h.mock.fail_create(ProviderError::Conflict);

    send_due(&rig, AccountKind::M365).await;

    let row = row(&rig, id);
    let waiting = (row.state, row.in_doubt, row.attempts);
    assert_eq!(waiting, (CalendarOutboxState::Pending, true, 1), "{row:?}");
}

/// A new event that lost its create key cannot be sent safely: it fails with Rail's words,
/// posting nothing and looking nothing up.
#[tokio::test(start_paused = true)]
async fn a_create_with_no_key_fails_unsent_without_a_post_or_a_lookup() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    {
        let store = Store::open(&rig.h.db).unwrap();
        let sql = "UPDATE calendar_outbox SET create_key = NULL WHERE id = ?1";
        store.conn().execute(sql, [id]).unwrap();
    }

    send_due(&rig, AccountKind::M365).await;

    let row = row(&rig, id);
    let failed = (row.state, row.last_error.as_deref());
    let unsent = (CalendarOutboxState::Failed, Some(NO_EVENT));
    assert_eq!(failed, unsent, "{row:?}");
    assert_eq!(keys_posted(&rig), Vec::<String>::new());
    assert_eq!(rig.h.mock.lookups().len(), 0);
}

/// A retried Microsoft 365 create in doubt is looked up before the post, and again when the
/// answer says its key was used. The mock cannot find it the second time, so the row fails in
/// doubt with the answer's words.
#[tokio::test(start_paused = true)]
async fn a_retried_graph_create_answered_key_used_is_looked_up_again_after_the_post() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    retried_after_a_doubtful_failure(&rig, id);
    rig.h.mock.queue_create(Created::Taken(duplicate()));

    send_due(&rig, AccountKind::M365).await;

    let looked = rig.h.mock.lookups().len();
    assert_eq!(looked, 2, "before the post and after it");
    assert_eq!(keys_posted(&rig), [key(1)]);
    let words = format!("Microsoft 365 refused the request (HTTP 400): {DUPLICATE}");
    assert_failed_in_doubt(&row(&rig, id), &words);
}

/// A first try that Microsoft 365 answers "key used", transiently and below the last attempt:
/// one lookup, then the row backs off in doubt.
#[tokio::test(start_paused = true)]
async fn a_first_try_graph_key_used_answer_below_the_last_attempt_is_looked_up_once() {
    let rig = Rig::new();
    let id = rig.seed(graph());
    let busy = ProviderError::transient("Microsoft 365 is unavailable");
    rig.h.mock.queue_create(Created::Taken(busy));

    send_due(&rig, AccountKind::M365).await;

    assert_eq!(rig.h.mock.lookups().len(), 1);
    let row = row(&rig, id);
    let waiting = (row.state, row.in_doubt, row.attempts);
    assert_eq!(waiting, (CalendarOutboxState::Pending, true, 1), "{row:?}");
}

/// A transient refusal of a first try below the last attempt backs off in doubt: it is not
/// the failure the lookup before failing waits for, so nothing is looked up. A Google row
/// names its key as its event from the start.
#[tokio::test(start_paused = true)]
async fn a_transient_first_try_below_the_last_attempt_backs_off_in_doubt_without_a_lookup() {
    let rig = Rig::new();
    let id = rig.seed(google());
    rig.h.mock.set_lookup(&key(1), KeyLookup::Live(key(1)));
    let timeout = ProviderError::transient("Google Calendar did not answer in time");
    rig.h.mock.fail_create(timeout);

    send_due(&rig, AccountKind::Gmail).await;

    assert_eq!(rig.h.mock.lookups().len(), 0);
    let row = row(&rig, id);
    let waiting = (row.state, row.in_doubt, row.attempts);
    assert_eq!(waiting, (CalendarOutboxState::Pending, true, 1), "{row:?}");
    assert_eq!(row.event_remote, Some(key(1)), "the key it was queued with");
}

/// A refused login reached no event: the row waits for the login, not in doubt, with no
/// attempt counted.
#[tokio::test(start_paused = true)]
async fn a_login_refusal_of_a_create_releases_it_not_in_doubt() {
    let rig = Rig::new();
    let id = rig.seed(google());
    rig.h
        .mock
        .fail_create(ProviderError::NeedsAuth { detail: None });

    let row = after_a_login_refusal(&rig, AccountKind::Gmail, id).await;

    let released = (row.state, row.in_doubt, row.attempts);
    let waiting = (CalendarOutboxState::Pending, false, 0);
    assert_eq!(released, waiting, "{row:?}");
}
