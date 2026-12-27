//! Removals the delta cannot settle in the call that read them. On an incremental cursor a
//! removal whose lookup answers "not found" is held in the cursor while folders of the round
//! still wait, so an add in a later call pairs with it; it is deleted only once the round has
//! asked every folder. A removal kept because its lookup could not say where the message is
//! (a refusal, or a folder listing with gaps) is recorded and looked up again at the end of
//! each round.

use serde_json::{Value, json};

use super::cursor::GraphCursor;
use super::fixtures::{Graph, folder, message, removed};
use crate::provider::{ChangeSet, Provider, SyncCursor};

const AT: &str = "2026-10-12T08:30:15Z";

async fn mailbox(g: &Graph) {
    g.mount_root(json!([
        folder("f-inbox", "Inbox", 0),
        folder("f-arch", "Archive", 0)
    ]))
    .await;
    g.mount_well_known(&[("inbox", "f-inbox"), ("archive", "f-arch")])
        .await;
}

/// An incremental cursor: Inbox due at `d-f-inbox`, Archive in `archive` state at `d-f-arch`.
fn cursor(g: &Graph, archive: &str, extra: Value) -> SyncCursor {
    let mut doc = json!({"v": 2, "folders": {
        "f-inbox": {"link": g.link_to("d-f-inbox"), "state": "due"},
        "f-arch": {"link": g.link_to("d-f-arch"), "state": archive},
    }});
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        doc[key] = value;
    }
    SyncCursor(doc.to_string())
}

/// Inbox's round: ten pages (a call's budget) whose first holds `changes`.
async fn long_inbox(g: &Graph, changes: Vec<Value>) {
    let mut changes = Some(changes);
    for n in 0..super::GRAPH_PAGES_PER_CALL {
        let from = match n {
            0 => "d-f-inbox".to_string(),
            n => format!("inbox-{n}"),
        };
        let items = changes.take().unwrap_or_default();
        let page = if n + 1 == super::GRAPH_PAGES_PER_CALL {
            g.page(items, None, Some("d2-f-inbox"))
        } else {
            g.page(items, Some(&format!("inbox-{}", n + 1)), None)
        };
        g.mount_link(&from, page).await;
    }
}

async fn archive_answers(g: &Graph, items: Vec<Value>) {
    g.mount_link("d-f-arch", g.page(items, None, Some("d2-f-arch")))
        .await;
}

fn set_of(cursor: &SyncCursor, key: &str) -> Vec<String> {
    let doc: Value = serde_json::from_str(&cursor.0).unwrap();
    let ids = doc.get(key).and_then(Value::as_array).cloned();
    ids.unwrap_or_default()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect()
}

fn lookups(g: &Graph) -> usize {
    g.batch.requests().len()
}

fn added(set: &ChangeSet) -> Vec<(&str, &str)> {
    set.added
        .iter()
        .map(|e| {
            let folder = e.folders.first().map_or("", String::as_str);
            (e.remote_id.as_str(), folder)
        })
        .collect()
}

#[tokio::test]
async fn a_not_found_removal_is_held_until_its_add_arrives_in_a_later_call() {
    let g = Graph::start().await;
    mailbox(&g).await;
    long_inbox(&g, vec![removed("m1")]).await;
    archive_answers(&g, vec![message("m1", "c1", "f-arch", AT)]).await;
    let provider = g.provider();
    let one = provider
        .changes(&cursor(&g, "due", json!({})))
        .await
        .unwrap();
    assert!(one.more, "Archive still waits");
    assert!(one.deleted.is_empty(), "not found is not yet gone");
    assert_eq!(set_of(&one.cursor, "held"), ["m1"]);
    let two = provider.changes(&one.cursor).await.unwrap();
    assert_eq!(added(&two), [("m1", "f-arch")]);
    assert!(two.deleted.is_empty() && !two.more);
    assert!(set_of(&two.cursor, "held").is_empty());
    assert_eq!(lookups(&g), 1, "the paired removal is not looked up again");
}

#[tokio::test]
async fn a_held_removal_is_deleted_when_the_round_ends_without_its_add() {
    let g = Graph::start().await;
    mailbox(&g).await;
    long_inbox(&g, vec![removed("m1")]).await;
    archive_answers(&g, vec![]).await;
    let provider = g.provider();
    let one = provider
        .changes(&cursor(&g, "due", json!({})))
        .await
        .unwrap();
    assert!(one.deleted.is_empty());
    let two = provider.changes(&one.cursor).await.unwrap();
    assert_eq!(two.deleted, ["m1"]);
    assert!(set_of(&two.cursor, "held").is_empty());
    assert_eq!(lookups(&g), 2, "asked once more before it is deleted");
}

#[tokio::test]
async fn a_held_removal_found_at_the_end_of_the_round_is_upserted_where_it_is() {
    let g = Graph::start().await;
    mailbox(&g).await;
    g.mount_link("d-f-inbox", g.page(vec![], None, Some("d2-f-inbox")))
        .await;
    archive_answers(&g, vec![]).await;
    let found = message("m1", "c1", "f-arch", AT);
    g.batch.answer("GET", "/me/messages/m1", 200, found);
    let start = cursor(&g, "due", json!({"held": ["m1"]}));
    let set = g.provider().changes(&start).await.unwrap();
    assert_eq!(added(&set), [("m1", "f-arch")]);
    assert!(set.deleted.is_empty());
    assert!(set_of(&set.cursor, "held").is_empty());
}

#[tokio::test]
async fn a_removal_not_found_in_a_call_that_ends_the_round_is_deleted_at_once() {
    let g = Graph::start().await;
    mailbox(&g).await;
    let gone = g.page(vec![removed("m1")], None, Some("d2-f-inbox"));
    g.mount_link("d-f-inbox", gone).await;
    archive_answers(&g, vec![]).await;
    let set = g
        .provider()
        .changes(&cursor(&g, "due", json!({})))
        .await
        .unwrap();
    assert_eq!(set.deleted, ["m1"]);
    assert!(set_of(&set.cursor, "held").is_empty());
}

#[tokio::test]
async fn more_held_removals_than_the_cursor_carries_ask_for_a_new_inventory() {
    let g = Graph::start().await;
    mailbox(&g).await;
    let gone = (0..=super::MAX_HELD_REMOVALS)
        .map(|n| removed(&format!("m{n}")))
        .collect();
    long_inbox(&g, gone).await;
    let result = g.provider().changes(&cursor(&g, "due", json!({}))).await;
    assert_eq!(
        result.unwrap_err(),
        crate::provider::ProviderError::CursorExpired
    );
}

#[tokio::test]
async fn a_cursor_with_a_bad_or_oversized_held_list_expires() {
    let g = Graph::start().await;
    let many: Vec<String> = (0..=super::MAX_HELD_REMOVALS)
        .map(|n| format!("m{n}"))
        .collect();
    for extra in [json!({"held": ["../x"]}), json!({"held": many})] {
        assert_eq!(
            GraphCursor::decode(&cursor(&g, "due", extra)),
            Err(crate::provider::ProviderError::CursorExpired)
        );
    }
}
