//! A folder can drop a message when it moves. Check the cached body, action targets, failed
//! outbox row and cursor across the engine's incremental and full-inventory paths.

use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::{Engine, Harness, body_of, engine, harness, state, stored};
use crate::ops::Action;
use crate::provider::graph::GRAPH_PAGES_PER_CALL;
use crate::provider::graph::fixtures::{Graph, ROOT, folder, message, recent, removed};
use crate::store::Store;
use crate::store::outbox::{Failure, NewAction, OutboxOutcome, OutboxWrite};

const INBOX: &str = "f-inbox";
const ARCHIVE: &str = "f-arch";

fn mail(id: &str, folder: &str) -> Value {
    message(id, &format!("conversation-{id}"), folder, &recent(60))
}

async fn folders(g: &Graph) {
    g.mount_root(json!([
        folder(INBOX, "Inbox", 0),
        folder(ARCHIVE, "Archive", 0)
    ]))
    .await;
    g.mount_well_known(&[("inbox", INBOX), ("archive", ARCHIVE)])
        .await;
}

async fn inventory(g: &Graph, round: &str, inbox: Vec<Value>, archive: Vec<Value>) {
    for (folder, items) in [(INBOX, inbox), (ARCHIVE, archive)] {
        let link = format!("{round}-{folder}");
        g.mount_initial(folder, g.page(items, None, Some(&link)))
            .await;
    }
}

async fn links(g: &Graph, from: &str, to: &str, inbox: Vec<Value>, archive: Vec<Value>) {
    for (folder, items) in [(INBOX, inbox), (ARCHIVE, archive)] {
        let link = format!("{to}-{folder}");
        g.mount_link(
            &format!("{from}-{folder}"),
            g.page(items, None, Some(&link)),
        )
        .await;
    }
}

/// Cached messages. The first has a body, its original local thread id and a
/// permanently failed star. Subsequent passes have no endpoint from which to fetch that body.
struct Cached {
    graph: Graph,
    h: Harness,
    thread: i64,
    now: i64,
    days: u32,
}

impl Cached {
    async fn start(days: u32) -> Self {
        Self::with_mail(days, &["m1", "m2"], &[]).await
    }

    async fn with_mail(days: u32, inbox: &[&str], archive: &[&str]) -> Self {
        let graph = Graph::start().await;
        folders(&graph).await;
        let incoming = inbox.iter().map(|id| mail(id, INBOX)).collect();
        let archived = archive.iter().map(|id| mail(id, ARCHIVE)).collect();
        inventory(&graph, "old", incoming, archived).await;
        let body = json!({"id": "m1", "hasAttachments": false,
            "body": {"contentType": "text", "content": "cached body"}});
        Mock::given(method("GET"))
            .and(path(format!("{ROOT}/me/messages/m1")))
            .and(query_param("$select", crate::provider::graph::BODY_FIELDS))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&graph.server)
            .await;
        let h = harness();
        let now = crate::auth::unix_now();
        engine(&h, graph.provider_with_days(days), days, now)
            .pass()
            .await
            .unwrap();
        let thread = fail_star(&h).await;
        let cached = Self {
            graph,
            h,
            thread,
            now,
            days,
        };
        let original_folder = if inbox.contains(&"m1") {
            INBOX
        } else {
            ARCHIVE
        };
        cached.assert_kept(original_folder, 1);
        cached.reset().await;
        cached
    }

    async fn reset(&self) {
        self.graph.reset().await;
        folders(&self.graph).await;
    }

    fn engine(&self, elapsed: i64) -> Engine {
        engine(
            &self.h,
            self.graph.provider_with_days(self.days),
            self.days,
            self.now + elapsed,
        )
    }

    async fn refused(&self, code: &str, inbox_changes: Vec<Value>) {
        links(&self.graph, "old", "next", inbox_changes, vec![]).await;
        let denied = json!({"error": {"code": code, "message": "Access is denied."}});
        self.graph
            .batch
            .answer("GET", "/me/messages/m1", 403, denied);
    }

    fn store(&self) -> Store {
        Store::open_reader(&self.h.db).unwrap()
    }

    fn assert_kept(&self, folder: &str, failed: usize) {
        assert_eq!(body_of(&self.h, "m1").as_deref(), Some("cached body"));
        let store = self.store();
        let targets = store.thread_targets(1, &[self.thread]).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].thread_id, "conversation-m1");
        let messages = &targets[0].messages;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "m1");
        assert_eq!(messages[0].folder_remote.as_deref(), Some(folder));
        assert_eq!(store.failed_rows(1).unwrap().len(), failed);
    }

    fn cursor(&self) -> Value {
        serde_json::from_str(&state(&self.h).cursor.unwrap()).unwrap()
    }

    /// The old format had only folders, a version and (for a windowed account) a cutoff.
    fn write_v1(&self, inbox_next_page: Option<&str>) {
        let saved = self.cursor();
        let mut old = json!({"v": 1, "folders": saved["folders"]});
        if let Some(cutoff) = saved.get("after") {
            old["after"] = cutoff.clone();
        }
        if let Some(page) = inbox_next_page {
            old["folders"][INBOX] = json!({"state": "running", "link": self.graph.link_to(page)});
        }
        let load_started = inbox_next_page.map(|_| self.now + 1);
        Store::open(&self.h.db)
            .unwrap()
            .conn()
            .execute(
                "UPDATE accounts SET sync_cursor = ?1, backfill_started_at = ?2 WHERE id = 1",
                rusqlite::params![old.to_string(), load_started],
            )
            .unwrap();
    }

    fn assert_links(&self, round: &str) {
        let cursor = self.cursor();
        for folder in [INBOX, ARCHIVE] {
            let expected = self.graph.link_to(&format!("{round}-{folder}"));
            assert_eq!(cursor["folders"][folder]["link"], expected);
        }
    }
}

async fn fail_star(h: &Harness) -> i64 {
    let thread = Store::open_reader(&h.db)
        .unwrap()
        .conn()
        .query_row(
            "SELECT thread_id FROM messages WHERE remote_id = 'm1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let new = NewAction {
        account_id: 1,
        action: Action::Star { on: true },
        threads: vec![thread],
        not_before: 0,
        client_token: "star-m1".into(),
    };
    h.writer.outbox(OutboxWrite::Enqueue(new)).await.unwrap();
    let claim = OutboxWrite::Claim { account_id: 1 };
    let OutboxOutcome::Claimed(Some(row)) = h.writer.outbox(claim).await.unwrap() else {
        panic!("the star is due");
    };
    let fail = OutboxWrite::Fail {
        id: row.id,
        failure: Failure::Permanent("Microsoft 365 refused access".into()),
    };
    h.writer.outbox(fail).await.unwrap();
    thread
}

/// A fresh folder link is polled once. Returning the same link makes a second poll detectable.
async fn confirmation(g: &Graph, folder: &str, changes: Vec<Value>) {
    let name = format!("fresh-{folder}");
    let page = g.page(changes, None, Some(&name));
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/links/{name}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(page))
        .expect(1)
        .mount(&g.server)
        .await;
}

#[tokio::test]
async fn a_complete_inventory_removes_an_absent_message_and_its_failed_star_in_the_same_second() {
    let cached = Cached::start(0).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    inventory(&cached.graph, "fresh", vec![mail("m2", INBOX)], vec![]).await;
    for folder in [INBOX, ARCHIVE] {
        confirmation(&cached.graph, folder, vec![]).await;
    }
    cached.engine(0).pass().await.unwrap();
    cached.assert_links("fresh");
    assert_eq!(stored(&cached.h), ["m2"]);
    assert!(cached.store().failed_rows(1).unwrap().is_empty());
}

#[tokio::test]
async fn a_move_between_two_initial_folder_reads_keeps_the_existing_message_and_body() {
    let cached = Cached::with_mail(0, &["m2"], &["m1"]).await;
    let g = &cached.graph;
    // m2's ambiguous removal triggers the scan. m1 moves from Archive into Inbox just
    // after Inbox was scanned. Neither initial folder page contains m1.
    links(g, "old", "next", vec![removed("m2")], vec![]).await;
    let denied = json!({"error": {"code": "ErrorAccessDenied", "message": "Access is denied."}});
    g.batch.answer("GET", "/me/messages/m2", 403, denied);
    inventory(g, "fresh", vec![], vec![]).await;
    confirmation(g, INBOX, vec![mail("m1", INBOX)]).await;
    confirmation(g, ARCHIVE, vec![]).await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_kept(INBOX, 0);
    assert_eq!(
        stored(&cached.h),
        ["m1", "m2"],
        "the changing round did not sweep"
    );
}

#[tokio::test]
async fn a_held_deletion_survives_a_refused_removal_and_a_changing_confirmation() {
    let cached = Cached::with_mail(0, &["m2", "m3"], &["m1"]).await;
    let g = &cached.graph;
    // Call 1: Inbox drops m2, really deleted (404), and Archive still waits: m2 is held.
    inbox_fills_one_call(g, vec![removed("m2")]).await;
    // Call 2: Archive drops m1 and Outlook refuses its lookup, so the folders are listed again.
    let dropped = g.page(vec![removed("m1")], None, Some("next-f-arch"));
    g.mount_link("old-f-arch", dropped).await;
    let denied = json!({"error": {"code": "ErrorAccessDenied", "message": "Access is denied."}});
    g.batch.answer("GET", "/me/messages/m1", 403, denied);
    // m1 is in Inbox now; new mail during the confirming round withholds the sweep.
    let listed = vec![mail("m3", INBOX), mail("m1", INBOX)];
    inventory(g, "fresh", listed, vec![]).await;
    confirmation(g, INBOX, vec![mail("new", INBOX)]).await;
    confirmation(g, ARCHIVE, vec![]).await;
    cached.engine(60).pass().await.unwrap();
    cached.reset().await;
    links(g, "fresh", "fresh", vec![], vec![]).await;
    cached.engine(120).pass().await.unwrap();
    assert_eq!(
        stored(&cached.h),
        ["m1", "m3", "new"],
        "m2 was deleted, sweep or no sweep"
    );
    cached.assert_kept(INBOX, 0);
}

#[tokio::test]
async fn a_message_listed_again_in_its_own_folder_keeps_its_body_and_target() {
    let cached = Cached::start(0).await;
    cached.refused("AccessDenied", vec![removed("m1")]).await;
    inventory(&cached.graph, "fresh", vec![mail("m1", INBOX)], vec![]).await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("fresh");
    cached.assert_kept(INBOX, 0);
}

#[tokio::test]
async fn a_late_move_in_a_batch_with_a_true_deletion_keeps_the_body_and_new_folder_target() {
    let cached = Cached::start(0).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1"), removed("m2")])
        .await;
    let g = &cached.graph;
    g.mount_initial(INBOX, g.page(vec![], None, Some("fresh-f-inbox")))
        .await;
    g.mount_initial(ARCHIVE, g.page(vec![], Some("archive-rest"), None))
        .await;
    g.mount_link(
        "archive-rest",
        g.page(vec![mail("m1", ARCHIVE)], None, Some("fresh-f-arch")),
    )
    .await;
    cached.engine(60).pass().await.unwrap();
    assert_eq!(stored(&cached.h), ["m1"]);
    cached.assert_kept(ARCHIVE, 0);
}

#[tokio::test]
async fn consent_mailbox_and_other_refusals_keep_the_local_copy_and_its_failed_star() {
    for code in [
        "ConsentRequired",
        "Authorization_RequestDenied",
        "MailboxNotEnabledForRESTAPI",
        "ErrorQuotaExceeded",
    ] {
        let cached = Cached::start(0).await;
        cached.refused(code, vec![removed("m1")]).await;
        cached.engine(60).pass().await.unwrap();
        cached.assert_links("next");
        cached.assert_kept(INBOX, 1);
    }
}

#[tokio::test]
async fn mixed_refusals_keep_both_copies_while_a_confirmed_move_and_deletion_still_apply() {
    for code in [
        "ConsentRequired",
        "MailboxNotEnabledForRESTAPI",
        "ErrorQuotaExceeded",
    ] {
        let cached = Cached::with_mail(0, &["m1", "m2", "m3", "m4"], &[]).await;
        let gone = ["m1", "m2", "m3", "m4"].map(removed).into();
        cached.refused("ErrorAccessDenied", gone).await;
        let g = &cached.graph;
        let denied = json!({"error": {"code": code, "message": "refused"}});
        g.batch.answer("GET", "/me/messages/m2", 403, denied);
        g.batch
            .answer("GET", "/me/messages/m4", 200, mail("m4", ARCHIVE));
        // The unconfigured lookup for m3 returns a 404.
        cached.engine(60).pass().await.unwrap();
        cached.assert_links("next");
        assert_eq!(stored(&cached.h), ["m1", "m2", "m4"]);
        cached.assert_kept(INBOX, 1);
        let store = cached.store();
        let thread = store
            .conn()
            .query_row(
                "SELECT thread_id FROM messages WHERE remote_id = 'm4'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let targets = store.thread_targets(1, &[thread]).unwrap();
        assert_eq!(
            targets[0].messages[0].folder_remote.as_deref(),
            Some(ARCHIVE)
        );
    }
}

#[tokio::test]
async fn a_move_into_a_folder_created_after_the_delta_keeps_its_body_and_target() {
    let cached = Cached::start(0).await;
    let g = &cached.graph;
    g.reset().await;
    let mut hierarchy = vec![folder(INBOX, "Inbox", 0), folder(ARCHIVE, "Archive", 0)];
    Mock::given(method("GET"))
        .and(path(format!("{ROOT}/me/mailFolders")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": hierarchy})))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&g.server)
        .await;
    hierarchy.push(folder("f-new", "Filed", 0));
    g.mount_root(json!(hierarchy)).await;
    g.mount_well_known(&[("inbox", INBOX), ("archive", ARCHIVE)])
        .await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    inventory(g, "fresh", vec![], vec![]).await;
    g.mount_initial(
        "f-new",
        g.page(vec![mail("m1", "f-new")], None, Some("fresh-f-new")),
    )
    .await;
    cached.engine(60).pass().await.unwrap();
    assert_eq!(stored(&cached.h), ["m1"]);
    cached.assert_kept("f-new", 0);
}

#[tokio::test]
async fn a_refused_folder_inventory_keeps_the_body_and_failed_action() {
    let cached = Cached::start(0).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    let g = &cached.graph;
    g.mount_initial(INBOX, g.page(vec![], None, Some("fresh-f-inbox")))
        .await;
    let denied = json!({"error": {"code": "Authorization_RequestDenied", "message": "No consent"}});
    Mock::given(method("GET"))
        .and(path(format!(
            "{ROOT}/me/mailFolders/{ARCHIVE}/messages/delta"
        )))
        .respond_with(ResponseTemplate::new(403).set_body_json(denied))
        .expect(1)
        .mount(&g.server)
        .await;
    assert!(cached.engine(60).pass().await.is_err());
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    cached.assert_kept(INBOX, 1);
}

#[tokio::test]
async fn a_delta_page_without_a_value_array_cannot_sweep_the_cached_mail() {
    let cached = Cached::start(0).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    let g = &cached.graph;
    let broken = json!({"@odata.deltaLink": g.link_to("fresh-f-inbox")});
    g.mount_initial(INBOX, broken).await;
    g.mount_initial(ARCHIVE, g.page(vec![], None, Some("fresh-f-arch")))
        .await;
    assert!(cached.engine(60).pass().await.is_err());
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    cached.assert_kept(INBOX, 1);
}

#[tokio::test]
async fn an_unreadable_item_on_the_fresh_inventory_preserves_unseen_mail_and_actions() {
    let cached = Cached::start(0).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    let mut unreadable = mail("m1", INBOX);
    unreadable["receivedDateTime"] = json!("invalid date");
    inventory(&cached.graph, "fresh", vec![unreadable], vec![]).await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("fresh");
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    cached.assert_kept(INBOX, 1);
}

#[tokio::test]
async fn a_version_one_all_history_cursor_sweeps_a_stale_copy_and_then_uses_the_new_links() {
    let cached = Cached::start(0).await;
    assert!(cached.cursor().get("after").is_none());
    cached.write_v1(None);
    inventory(&cached.graph, "fresh", vec![mail("m2", INBOX)], vec![]).await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("fresh");
    assert_eq!(cached.cursor()["v"], 2);
    assert_eq!(stored(&cached.h), ["m2"]);
    assert!(cached.store().failed_rows(1).unwrap().is_empty());
    cached.reset().await;
    links(&cached.graph, "fresh", "next", vec![], vec![]).await;
    cached.engine(120).pass().await.unwrap();
    cached.assert_links("next");
}

#[tokio::test]
async fn a_version_one_windowed_cursor_keeps_its_cached_mail_and_uses_its_saved_links() {
    let cached = Cached::start(7).await;
    let cutoff = cached.cursor()["after"].as_i64().unwrap();
    cached.write_v1(None);
    links(
        &cached.graph,
        "old",
        "next",
        vec![mail("new", INBOX)],
        vec![],
    )
    .await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("next");
    assert_eq!(cached.cursor()["v"], 2);
    assert_eq!(cached.cursor()["after"], cutoff);
    assert_eq!(stored(&cached.h), ["m1", "m2", "new"]);
    cached.assert_kept(INBOX, 1);
}

#[tokio::test]
async fn a_windowed_walk_started_by_version_one_finishes_without_sweeping_earlier_mail() {
    let cached = Cached::start(7).await;
    cached.write_v1(Some("legacy-continuation"));
    let g = &cached.graph;
    g.mount_link(
        "legacy-continuation",
        g.page(vec![], None, Some("end-of-walk")),
    )
    .await;
    cached.engine(60).pass().await.unwrap();
    let saved = cached.cursor();
    assert_eq!(saved["v"], 2);
    assert_eq!(saved["folders"][INBOX]["link"], g.link_to("end-of-walk"));
    assert!(state(&cached.h).backfill_started_at.is_none());
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    cached.assert_kept(INBOX, 1);
}

#[tokio::test]
async fn a_windowed_tombstone_rechecks_each_folder_with_its_receive_time_filter() {
    let cached = Cached::start(7).await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    let g = &cached.graph;
    for (folder, items) in [(INBOX, vec![mail("m2", INBOX)]), (ARCHIVE, vec![])] {
        let page = g.page(items, None, Some(&format!("fresh-{folder}")));
        Mock::given(method("GET"))
            .and(path(format!(
                "{ROOT}/me/mailFolders/{folder}/messages/delta"
            )))
            .and(|r: &wiremock::Request| {
                r.url.query_pairs().any(|(name, value)| {
                    name == "$filter" && value.starts_with("receivedDateTime ge ")
                })
            })
            .respond_with(ResponseTemplate::new(200).set_body_json(page))
            .expect(1)
            .mount(&g.server)
            .await;
    }
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("fresh");
    assert_eq!(stored(&cached.h), ["m2"]);
    assert!(cached.store().failed_rows(1).unwrap().is_empty());
}

/// Inbox answers its round in a whole call's page budget, `changes` on its first page, so the
/// call that reads them ends before Archive is asked.
async fn inbox_fills_one_call(g: &Graph, changes: Vec<Value>) {
    let mut changes = Some(changes);
    for n in 0..GRAPH_PAGES_PER_CALL {
        let from = match n {
            0 => format!("old-{INBOX}"),
            n => format!("inbox-page-{n}"),
        };
        let items = changes.take().unwrap_or_default();
        let page = if n + 1 == GRAPH_PAGES_PER_CALL {
            g.page(items, None, Some(&format!("next-{INBOX}")))
        } else {
            g.page(items, Some(&format!("inbox-page-{}", n + 1)), None)
        };
        g.mount_link(&from, page).await;
    }
}

#[tokio::test]
async fn a_removal_not_found_before_archive_is_asked_keeps_the_body_and_its_thread() {
    let cached = Cached::start(0).await;
    let g = &cached.graph;
    // Call 1 reads Inbox's removal and the lookup answers 404; call 2 reads Archive's add.
    inbox_fills_one_call(g, vec![removed("m1")]).await;
    let arrived = g.page(vec![mail("m1", ARCHIVE)], None, Some("next-f-arch"));
    g.mount_link("old-f-arch", arrived).await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("next");
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    // The same row, so the same local thread; fresh server state settles the failed star,
    // as for any move.
    cached.assert_kept(ARCHIVE, 0);
    assert!(
        cached.cursor().get("held").is_none(),
        "nothing left to hold"
    );
}

#[tokio::test]
async fn a_removal_not_found_anywhere_is_deleted_once_every_folder_was_asked() {
    let cached = Cached::start(0).await;
    let g = &cached.graph;
    inbox_fills_one_call(g, vec![removed("m1")]).await;
    g.mount_link("old-f-arch", g.page(vec![], None, Some("next-f-arch")))
        .await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("next");
    assert_eq!(stored(&cached.h), ["m2"]);
    assert!(cached.store().failed_rows(1).unwrap().is_empty());
    assert!(cached.cursor().get("held").is_none());
}

#[tokio::test]
async fn a_refused_removal_before_archive_is_asked_still_lists_the_folders_again() {
    let cached = Cached::start(0).await;
    let g = &cached.graph;
    inbox_fills_one_call(g, vec![removed("m1")]).await;
    let denied = json!({"error": {"code": "ErrorAccessDenied", "message": "Access is denied."}});
    g.batch.answer("GET", "/me/messages/m1", 403, denied);
    inventory(
        g,
        "fresh",
        vec![mail("m2", INBOX)],
        vec![mail("m1", ARCHIVE)],
    )
    .await;
    cached.engine(60).pass().await.unwrap();
    cached.assert_links("fresh");
    assert_eq!(stored(&cached.h), ["m1", "m2"]);
    cached.assert_kept(ARCHIVE, 0);
}

/// What the pass asked fake Graph, by kind of request.
async fn asked(g: &Graph) -> std::collections::BTreeMap<&'static str, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for request in g.server.received_requests().await.unwrap() {
        let at = request.url.path();
        let kind = if at.ends_with("/$batch") {
            "lookup batches"
        } else if at.ends_with("/messages/delta") {
            "initial folder deltas"
        } else if at.contains("/links/") {
            "delta links"
        } else if at.ends_with("/me/mailFolders") || at.ends_with("/childFolders") {
            "folder listings"
        } else if at.contains("/me/mailFolders/") {
            "well-known folders"
        } else {
            // A body Rail still wants: asked for by either pass, not part of the measure.
            continue;
        };
        *counts.entry(kind).or_default() += 1;
    }
    counts
}

/// The measure behind #228: with two folders a quiet pass is 9 requests and a pass with one
/// refused removal is 28. The folders are listed three times (the pass, the resync, and before
/// the sweep), each a listing and six well-known lookups; every folder is read from its first
/// page, on a real mailbox one request per hundred messages.
#[tokio::test]
async fn one_refused_removal_costs_three_folder_listings_and_a_read_of_every_folder() {
    let cached = Cached::start(0).await;
    links(&cached.graph, "old", "old", vec![], vec![]).await;
    cached.engine(0).pass().await.unwrap();
    let quiet = asked(&cached.graph).await;
    let expected = [
        ("delta links", 2),
        ("folder listings", 1),
        ("well-known folders", 6),
    ];
    assert_eq!(quiet, expected.into());

    cached.reset().await;
    cached
        .refused("ErrorAccessDenied", vec![removed("m1")])
        .await;
    inventory(&cached.graph, "fresh", vec![mail("m2", INBOX)], vec![]).await;
    for folder in [INBOX, ARCHIVE] {
        confirmation(&cached.graph, folder, vec![]).await;
    }
    cached.engine(60).pass().await.unwrap();
    assert_eq!(stored(&cached.h), ["m2"]);
    let refused = asked(&cached.graph).await;
    let expected = [
        ("delta links", 4),
        ("folder listings", 3),
        ("initial folder deltas", 2),
        ("lookup batches", 1),
        ("well-known folders", 18),
    ];
    assert_eq!(refused, expected.into());
}
