//! Issue #314: the pass's removal step, for a provider whose delta cannot report removals.

use super::engine_tests::{engine, harness, stored};
use crate::ops::Action;
use crate::provider::ProviderError;
use crate::provider::mock::{Call, MockProvider, envelope};
use crate::store::Store;
use crate::store::outbox::{NewAction, OutboxWrite};

const NOW_MS: i64 = 20_000 * crate::config::DAY_SECS * 1000;

/// A mock that, like IMAP, cannot report removals in its delta, holding these messages.
fn imap_like(ids: &[&str]) -> MockProvider {
    let mock = MockProvider::new();
    mock.with(|m| m.removal_prefix = Some("INBOX:1:".into()));
    for id in ids {
        mock.seed(envelope(id, &format!("t-{id}"), NOW_MS));
    }
    mock
}

/// Removed on the server by another mail client: gone, with no history record.
fn expunge(mock: &MockProvider, ids: &[&str]) {
    mock.with(|m| ids.iter().for_each(|id| drop(m.messages.remove(*id))));
}

/// The held ids the provider was last asked about, sorted.
fn last_asked(mock: &MockProvider) -> Vec<String> {
    let mut asked = mock.with(|m| m.removals_asked.last().cloned()).unwrap();
    asked.sort();
    asked
}

/// An action on the message's thread that waits in the outbox.
fn enqueue_star(store: &mut Store, remote_id: &str) {
    let thread: i64 = (store.conn())
        .query_row(
            "SELECT thread_id FROM messages WHERE remote_id = ?1",
            [remote_id],
            |r| r.get(0),
        )
        .unwrap();
    let action = OutboxWrite::Enqueue(NewAction {
        account_id: 1,
        action: Action::Star { on: true },
        threads: vec![thread],
        not_before: 0,
        client_token: "waiting".into(),
    });
    store.outbox_write(&action, 0).unwrap();
}

fn removal_calls(mock: &MockProvider) -> usize {
    (mock.calls().iter())
        .filter(|call| **call == Call::Removed)
        .count()
}

#[tokio::test]
async fn mail_the_provider_says_is_gone_leaves_the_store() {
    let h = harness(&["a@example.com"]);
    let mock = imap_like(&["INBOX:1:4", "INBOX:1:5", "INBOX:10:7", "Archive:1:9"]);
    let engine = engine(&h, &mock, 0);
    engine.pass().await.unwrap();
    assert_eq!(stored(&h).len(), 4);

    expunge(&mock, &["INBOX:1:5", "INBOX:10:7", "Archive:1:9"]);
    engine.pass().await.unwrap();

    // Only ids under the prefix are the provider's to judge: the rest stay.
    assert_eq!(stored(&h), ["Archive:1:9", "INBOX:10:7", "INBOX:1:4"]);
    assert_eq!(last_asked(&mock), ["INBOX:1:4", "INBOX:1:5"]);
}

#[tokio::test]
async fn a_provider_whose_delta_reports_removals_is_never_asked() {
    let h = harness(&["a@example.com"]);
    let mock = imap_like(&["INBOX:1:4"]);
    mock.with(|m| m.removal_prefix = None);
    let engine = engine(&h, &mock, 0);
    engine.pass().await.unwrap();
    expunge(&mock, &["INBOX:1:4"]);
    engine.pass().await.unwrap();
    assert_eq!(removal_calls(&mock), 0);
    assert_eq!(stored(&h), ["INBOX:1:4"]);
}

/// A check the provider could not finish removes nothing and shows as the pass's error; a
/// mailbox reset meanwhile removes nothing either and is left to the next pass's resync.
#[tokio::test]
async fn a_check_that_fails_removes_nothing() {
    let h = harness(&["a@example.com"]);
    let mock = imap_like(&["INBOX:1:4", "INBOX:1:5"]);
    let engine = engine(&h, &mock, 0);
    engine.pass().await.unwrap();
    expunge(&mock, &["INBOX:1:5"]);

    mock.fail_next(Call::Removed, ProviderError::transient("gap"));
    assert!(engine.pass().await.is_err());
    assert_eq!(stored(&h), ["INBOX:1:4", "INBOX:1:5"]);

    mock.fail_next(Call::Removed, ProviderError::CursorExpired);
    engine.pass().await.unwrap();
    assert_eq!(stored(&h), ["INBOX:1:4", "INBOX:1:5"]);

    engine.pass().await.unwrap();
    assert_eq!(stored(&h), ["INBOX:1:4"]);
}

/// A message with an action still in the outbox may be gone because Rail is moving it: its
/// row stays for the outbox, and a later pass removes it if it is still gone.
#[tokio::test]
async fn mail_gone_while_its_action_waits_is_left_until_the_action_settles() {
    let h = harness(&["a@example.com"]);
    let mock = imap_like(&["INBOX:1:4", "INBOX:1:5"]);
    let engine = engine(&h, &mock, 0);
    engine.pass().await.unwrap();

    let mut store = Store::open(&h.db).unwrap();
    enqueue_star(&mut store, "INBOX:1:5");

    expunge(&mock, &["INBOX:1:4", "INBOX:1:5"]);
    engine.pass().await.unwrap();
    assert_eq!(stored(&h), ["INBOX:1:5"]);

    store.conn().execute("DELETE FROM outbox", []).unwrap();
    engine.pass().await.unwrap();
    assert_eq!(stored(&h), Vec::<String>::new());
}

/// A server that moves mail without a usable COPYUID leaves the moved row its INBOX id. Once
/// that archive has settled nothing in the outbox names the row, and the listing does not
/// find its id: it is still the user's only copy, and it stays. The provider is not asked
/// about it either, so its answer is "nothing gone" and the quiet pass comes back.
#[tokio::test]
async fn mail_rail_moved_out_of_the_inbox_is_not_removed_or_asked_about() {
    let h = harness(&["a@example.com"]);
    let mock = imap_like(&["INBOX:1:4", "INBOX:1:5"]);
    let engine = engine(&h, &mock, 0);
    engine.pass().await.unwrap();

    let mut store = Store::open(&h.db).unwrap();
    let archived = (store.conn())
        .execute(
            "DELETE FROM message_folders WHERE message_id =
               (SELECT id FROM messages WHERE remote_id = 'INBOX:1:5')",
            [],
        )
        .unwrap();
    assert_eq!(archived, 1);

    expunge(&mock, &["INBOX:1:4", "INBOX:1:5"]);
    engine.pass().await.unwrap();
    assert_eq!(last_asked(&mock), ["INBOX:1:4"]);
    assert_eq!(stored(&h), ["INBOX:1:5"]);

    engine.pass().await.unwrap();
    assert_eq!(last_asked(&mock), Vec::<String>::new());
    assert_eq!(stored(&h), ["INBOX:1:5"]);

    // While an action on it waits it is asked about: the action may fail and put it back in
    // the inbox, and a listing remembered as clean would then never look at it.
    enqueue_star(&mut store, "INBOX:1:5");
    engine.pass().await.unwrap();
    assert_eq!(last_asked(&mock), ["INBOX:1:5"]);
    assert_eq!(stored(&h), ["INBOX:1:5"]);
}
