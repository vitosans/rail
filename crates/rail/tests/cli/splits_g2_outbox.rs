//! Real local outbox commands. No provider transport, send success or sent message is fabricated.

use rail_core::ops::{Action, DraftId, OutboxId, RowToken};
use rail_core::provider::{FolderKind, Relabel, RemoteFolder};
use rail_core::splits::canonical_input;
use rail_core::store::drafts::{DraftKind, DraftSaved, DraftWrite, Recipient};
use rail_core::store::outbox::{Failure, NewAction, OutboxOutcome, OutboxWrite};
use rail_core::store::snoozes::SnoozeNew;
use rail_core::store::splits;
use rail_core::sync::Batch;

use super::g2_fixture::{Fixture, NOW};

async fn classified(account: i64) -> Fixture {
    let fixture = Fixture::with_g1_projection().await;
    fixture
        .writer
        .write(Batch {
            folders: Some(vec![
                RemoteFolder {
                    remote_id: "inbox".into(),
                    name: "Inbox".into(),
                    kind: FolderKind::Inbox,
                    parent: None,
                },
                RemoteFolder {
                    remote_id: "archive".into(),
                    name: "Archive".into(),
                    kind: FolderKind::Archive,
                    parent: None,
                },
            ]),
            at: Some(NOW),
            ..Batch::new(account)
        })
        .await
        .unwrap();
    assert!(
        fixture
            .complete(fixture.claim(account, NOW).await, NOW + 1)
            .await
    );
    fixture
}

async fn enqueue(
    fixture: &Fixture,
    account: i64,
    action: Action,
    threads: Vec<i64>,
    token: &str,
) -> OutboxId {
    let OutboxOutcome::Enqueued { rows, .. } = fixture
        .writer
        .outbox_at(
            OutboxWrite::Enqueue(NewAction {
                account_id: account,
                action,
                threads,
                not_before: NOW + 2,
                client_token: token.into(),
            }),
            NOW + 2,
        )
        .await
        .unwrap()
    else {
        panic!("outbox enqueue result")
    };
    assert_eq!(rows.len(), 1);
    rows[0]
}

fn unchanged_evidence(fixture: &Fixture, account: i64, revision: (i64, i64), hash: &str) {
    assert_eq!(fixture.revisions(account), revision);
    assert_eq!(fixture.input_hash(account), hash);
    assert_eq!(
        fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
        1
    );
}

#[tokio::test]
async fn split_qa_g2_s08_local_archive_replay_fail_retry_and_undo_reproject_both_providers() {
    for account in [1, 2] {
        let fixture = classified(account).await;
        let revision = fixture.revisions(account);
        let hash = fixture.input_hash(account);
        let unrelated = fixture.revisions(3 - account);
        let row = archive_and_replay(&fixture, account).await;
        fail_archive(&fixture, account, row).await;
        retry_and_undo_archive(&fixture, account, row).await;
        assert_eq!(fixture.revisions(3 - account), unrelated);
        unchanged_evidence(&fixture, account, revision, &hash);
        fixture.finish().await;
    }
}

fn assert_archive_folders(fixture: &Fixture, account: i64) {
    let folders: i64 = fixture
        .reader
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM message_folders WHERE message_id=?1",
            [account],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        folders,
        if account == 2 { 1 } else { 0 },
        "single-folder versus label archive"
    );
}

async fn archive_and_replay(fixture: &Fixture, account: i64) -> OutboxId {
    let row = enqueue(
        fixture,
        account,
        Action::Archive {},
        vec![account],
        "qa-archive",
    )
    .await;
    assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
    assert_archive_folders(fixture, account);
    fixture
        .writer
        .write(Batch {
            relabels: vec![Relabel {
                remote_id: format!("qa-remote-message-{}", account - 1),
                add_folders: vec!["inbox".into()],
                remove_folders: vec!["archive".into()],
                read: None,
                starred: None,
            }],
            at: Some(NOW + 3),
            ..Batch::new(account)
        })
        .await
        .unwrap();
    assert_eq!(
        fixture.membership(account, 0),
        ("excluded".into(), false),
        "pending local action is replayed"
    );
    row
}

async fn fail_archive(fixture: &Fixture, account: i64, row: OutboxId) {
    let OutboxOutcome::Claimed(Some(claimed)) = fixture
        .writer
        .outbox_at(
            OutboxWrite::Claim {
                account_id: account,
            },
            NOW + 4,
        )
        .await
        .unwrap()
    else {
        panic!("archive claim")
    };
    assert_eq!(claimed.id, row);
    assert!(matches!(
        fixture
            .writer
            .outbox_at(
                OutboxWrite::Fail {
                    id: row,
                    failure: Failure::Permanent("synthetic refusal".into()),
                },
                NOW + 5
            )
            .await
            .unwrap(),
        OutboxOutcome::Failed { gave_up: true, .. }
    ));
    assert_eq!(fixture.membership(account, 0), ("included".into(), true));
}

async fn retry_and_undo_archive(fixture: &Fixture, account: i64, row: OutboxId) {
    assert!(matches!(
        fixture
            .writer
            .outbox_at(
                OutboxWrite::Retry {
                    id: row,
                    client_token: "qa-archive".into(),
                },
                NOW + 6
            )
            .await
            .unwrap(),
        OutboxOutcome::Retried(true)
    ));
    assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
    assert!(matches!(fixture.writer.outbox_at(OutboxWrite::Undo {
            rows: vec![RowToken { row, client_token: "qa-archive".into() }],
        }, NOW + 7).await.unwrap(), OutboxOutcome::Undone { undone, too_late } if undone == vec![row] && too_late.is_empty()));
    assert_eq!(fixture.membership(account, 0), ("included".into(), true));
}

fn snooze(account: i64, token: &str, until: i64) -> OutboxWrite {
    OutboxWrite::Snooze(SnoozeNew {
        account_id: account,
        threads: vec![account],
        until,
        not_before: NOW + 10,
        client_token: token.into(),
    })
}

async fn complete_pending(fixture: &Fixture, account: i64, now: i64) {
    // Exercise completion transactions only; no provider success is inferred.
    for _ in 0..5 {
        let OutboxOutcome::Claimed(row) = fixture
            .writer
            .outbox_at(
                OutboxWrite::Claim {
                    account_id: account,
                },
                now,
            )
            .await
            .unwrap()
        else {
            panic!("outbox claim");
        };
        let Some(row) = row else {
            return;
        };
        fixture
            .writer
            .outbox_at(
                OutboxWrite::Complete {
                    id: row.id,
                    draft_consumed: false,
                },
                now,
            )
            .await
            .unwrap();
    }
    panic!("bounded fixture outbox did not drain");
}

async fn clear_snooze(fixture: &Fixture, account: i64) {
    assert!(matches!(
        fixture
            .writer
            .outbox_at(
                OutboxWrite::Unsnooze {
                    account_id: account,
                    threads: vec![account],
                },
                NOW + 62
            )
            .await
            .unwrap(),
        OutboxOutcome::Unsnoozed { returned: 1 }
    ));
}

#[tokio::test]
async fn split_qa_g2_s08_snooze_exact_wake_and_clear_keep_cached_evidence() {
    for account in [1, 2] {
        let fixture = classified(account).await;
        let revision = fixture.revisions(account);
        let hash = fixture.input_hash(account);
        assert!(matches!(
            fixture
                .writer
                .outbox_at(snooze(account, "qa-snooze", NOW + 60), NOW + 2)
                .await
                .unwrap(),
            OutboxOutcome::Snoozed { snoozed: 1, .. }
        ));
        complete_pending(&fixture, account, NOW + 10).await;
        assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
        assert!(
            matches!(fixture.writer.outbox_at(OutboxWrite::Wake { account_id: account }, NOW + 59)
            .await.unwrap(), OutboxOutcome::Woke { threads } if threads.is_empty())
        );
        assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
        assert!(
            matches!(fixture.writer.outbox_at(OutboxWrite::Wake { account_id: account }, NOW + 60)
            .await.unwrap(), OutboxOutcome::Woke { threads } if threads == vec![account])
        );
        assert_eq!(fixture.membership(account, 0), ("included".into(), true));
        fixture
            .writer
            .outbox_at(snooze(account, "qa-snooze-again", NOW + 600), NOW + 61)
            .await
            .unwrap();
        complete_pending(&fixture, account, NOW + 61).await;
        assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
        clear_snooze(&fixture, account).await;
        assert_eq!(fixture.membership(account, 0), ("included".into(), true));
        unchanged_evidence(&fixture, account, revision, &hash);
        fixture.finish().await;
    }
}

fn draft(account: i64, source: Option<String>) -> DraftWrite {
    DraftWrite {
        id: None,
        account_id: account,
        kind: DraftKind::Reply,
        thread_id: Some(account),
        remote_thread_id: Some("qa-remote-thread".into()),
        in_reply_to: None,
        references: None,
        to: vec![Recipient {
            name: None,
            address: "sender@example.test".into(),
        }],
        cc: vec![],
        bcc: vec![],
        subject: "Synthetic reply draft".into(),
        body: "Unsent private draft must not become evaluation input".into(),
        attachments: vec![],
        message_id: "qa-draft@example.test".into(),
        source_remote_id: source,
    }
}

fn current_hash(fixture: &Fixture, account: i64) -> String {
    let thread = splits::thread_ref(fixture.reader.conn(), account)
        .unwrap()
        .unwrap();
    let raw = splits::raw_conversation(fixture.reader.conn(), &thread).unwrap();
    canonical_input(&raw).unwrap().hash.as_str().into()
}

async fn save_reply(fixture: &Fixture, account: i64, has_remote_source: bool) -> DraftId {
    let source = has_remote_source.then(|| format!("qa-remote-message-{}", account - 1));
    let OutboxOutcome::DraftSaved(DraftSaved::Saved(draft)) = fixture
        .writer
        .outbox_at(
            OutboxWrite::DraftSave {
                write: Box::new(draft(account, source)),
                client_token: "qa-draft".into(),
            },
            NOW + 2,
        )
        .await
        .unwrap()
    else {
        panic!("draft save")
    };
    draft
}

async fn claim_send(fixture: &Fixture, account: i64, draft: DraftId, row: OutboxId) {
    let OutboxOutcome::Claimed(Some(claimed)) = fixture
        .writer
        .outbox_at(
            OutboxWrite::Claim {
                account_id: account,
            },
            NOW + 3,
        )
        .await
        .unwrap()
    else {
        panic!("send row claim")
    };
    assert_eq!(claimed.id, row);
    fixture
        .writer
        .outbox_at(
            OutboxWrite::DraftSendAttempted {
                draft,
                remote: None,
                listed: vec![],
            },
            NOW + 4,
        )
        .await
        .unwrap();
}

async fn complete_send(fixture: &Fixture, account: i64, row: OutboxId, now: i64) {
    // The existing completion transaction, not a provider send success.
    fixture
        .writer
        .outbox_at(
            OutboxWrite::Complete {
                id: row,
                draft_consumed: account == 2,
            },
            now,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn split_qa_g2_s08_draft_completion_invalidates_source_without_inventing_sent_mail() {
    for (account, has_remote_source) in [(1, false), (1, true), (2, true)] {
        let fixture = classified(account).await;
        let before = fixture.revisions(account);
        let canonical = current_hash(&fixture, account);
        let draft = save_reply(&fixture, account, has_remote_source).await;
        let row = enqueue(&fixture, account, Action::Send { draft }, vec![], "qa-send").await;
        assert_eq!(
            fixture.revisions(account),
            before,
            "unsent draft is not semantic mail evidence"
        );
        assert_eq!(current_hash(&fixture, account), canonical);
        claim_send(&fixture, account, draft, row).await;
        assert_eq!(fixture.revisions(account), before);
        complete_send(&fixture, account, row, NOW + 5).await;
        let after = fixture.revisions(account);
        assert!(
            after.0 > before.0 && after.0 > after.1,
            "completion must retain the source before draft deletion, even without source_remote_id"
        );
        assert_ne!(fixture.membership(account, 0).0, "included");
        assert!(!fixture.membership(account, 0).1);
        assert!(fixture.reader.draft(draft).unwrap().is_none());
        assert_eq!(fixture.scalar("SELECT COUNT(*) FROM messages"), 3);
        assert_eq!(
            current_hash(&fixture, account),
            canonical,
            "no fabricated sent message"
        );
        assert_eq!(
            fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
            1
        );
        complete_send(&fixture, account, row, NOW + 6).await;
        assert_eq!(
            fixture.revisions(account),
            after,
            "repeated completion is inert"
        );
        fixture.finish().await;
    }
}
