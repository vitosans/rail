//! Actual writer-channel mutations with independent state assertions.

use rail_core::provider::{Body, Envelope, FolderKind, RemoteFolder};
use rail_core::store::Store;
use rail_core::store::splits::{self, SplitWrite};
use rail_core::sync::Batch;

use super::g2_fixture::{Fixture, NOW};

fn body_change(account: i64, message: &str, now: i64) -> Batch {
    Batch {
        bodies: vec![(
            message.into(),
            Body {
                text: "A different synthetic body".into(),
                ..Body::default()
            },
        )],
        at: Some(now),
        ..Batch::new(account)
    }
}

fn folder_change(account: i64, kind: Option<FolderKind>, now: i64) -> Batch {
    Batch {
        folders: Some(
            kind.map(|kind| RemoteFolder {
                remote_id: "inbox".into(),
                name: "Synthetic folder".into(),
                kind,
                parent: None,
            })
            .into_iter()
            .collect(),
        ),
        at: Some(now),
        ..Batch::new(account)
    }
}

#[tokio::test]
async fn split_qa_g2_s08_body_writer_commit_withdraws_cached_removal_authority() {
    for account in [1, 2] {
        let fixture = Fixture::with_g1_projection().await;
        let claimed = fixture.claim(account, NOW).await;
        assert!(fixture.complete(claimed, NOW + 1).await);
        assert_eq!(fixture.membership(account, 0), ("included".into(), true));
        let before = fixture.revisions(account);
        assert_eq!(before.0, before.1);
        fixture
            .writer
            .write(body_change(
                account,
                &format!("qa-remote-message-{}", account - 1),
                NOW + 2,
            ))
            .await
            .unwrap();
        let after = fixture.revisions(account);
        assert!(
            after.0 > before.0 && after.0 > after.1,
            "body commit must dirty before any next prepare"
        );
        let membership = fixture.membership(account, 0);
        assert_ne!(
            membership.0, "included",
            "stale semantic evidence cannot keep automatic membership"
        );
        assert!(
            !membership.1,
            "body mutation must withdraw removal safety in the same commit"
        );
        assert_eq!(
            fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
            1
        );
        fixture.finish().await;
    }
}

#[tokio::test]
async fn split_qa_g2_w01_actual_body_write_rejects_response_before_next_prepare() {
    let fixture = Fixture::with_g1_projection().await;
    let old = fixture.claim(1, NOW).await;
    fixture
        .writer
        .write(body_change(1, "qa-remote-message-0", NOW + 1))
        .await
        .unwrap();
    assert!(
        !fixture.complete(old, NOW + 2).await,
        "real writer mutation must retire old response authority"
    );
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_predictions"), 0);
    let (dirty, prepared) = fixture.revisions(1);
    assert!(dirty > prepared);
    assert!(!fixture.membership(1, 0).1);
    fixture.finish().await;
}

#[tokio::test]
async fn split_qa_g2_s08_folder_only_writer_changes_refresh_projection_without_text_dirtiness() {
    for account in [1, 2] {
        let fixture = Fixture::with_g1_projection().await;
        assert!(
            fixture
                .complete(fixture.claim(account, NOW).await, NOW + 1)
                .await
        );
        let original_hash = fixture.input_hash(account);
        let original_revision = fixture.revisions(account);
        fixture
            .writer
            .write(folder_change(account, Some(FolderKind::Archive), NOW + 2))
            .await
            .unwrap();
        assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
        assert_eq!(
            fixture.revisions(account),
            original_revision,
            "folder kind changes only local eligibility"
        );
        fixture
            .writer
            .write(folder_change(account, Some(FolderKind::Inbox), NOW + 3))
            .await
            .unwrap();
        assert_eq!(fixture.membership(account, 0), ("included".into(), true));
        assert_eq!(fixture.input_hash(account), original_hash);
        fixture
            .writer
            .write(folder_change(account, None, NOW + 4))
            .await
            .unwrap();
        assert_eq!(fixture.membership(account, 0), ("excluded".into(), false));
        assert_eq!(
            fixture.scalar("SELECT COUNT(*) FROM messages"),
            3,
            "folder cascade must retain cached mail"
        );
        assert_eq!(
            fixture.scalar("SELECT SUM(requests_started) FROM split_budget"),
            1
        );
        fixture.finish().await;
    }
}

async fn replace_thread_three(fixture: &Fixture) {
    fixture
        .writer
        .write(Batch {
            deletes: vec!["qa-remote-message-2".into()],
            at: Some(NOW + 1),
            ..Batch::new(1)
        })
        .await
        .unwrap();
    assert!(
        splits::thread_ref(fixture.reader.conn(), 3)
            .unwrap()
            .is_none()
    );
    fixture
        .writer
        .write(Batch {
            upserts: vec![Envelope {
                remote_id: "qa-reborn-message".into(),
                thread_id: "qa-other-thread".into(),
                subject: "Synthetic replacement".into(),
                folders: vec!["inbox".into()],
                date: NOW,
                internal_date: NOW * 1000,
                ..Envelope::default()
            }],
            at: Some(NOW + 2),
            ..Batch::new(1)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn split_qa_g2_s06_writer_delete_and_local_id_reuse_reject_old_identity() {
    let fixture = Fixture::with_g1_projection().await;
    let old = fixture.claim(3, NOW).await;
    let mut stale_route = fixture.route_request(3);
    let old_thread = stale_route.threads[0].clone();
    replace_thread_three(&fixture).await;
    let fresh = splits::thread_ref(fixture.reader.conn(), 3)
        .unwrap()
        .unwrap();
    assert_eq!(
        fresh.thread_id, old_thread.thread_id,
        "fixture must exercise local ID reuse"
    );
    assert_ne!(fresh.incarnation, old_thread.incarnation);
    stale_route.expected_rules_revision = splits::runtime(fixture.reader.conn())
        .unwrap()
        .rules_revision;
    assert!(
        fixture
            .writer
            .split_at(
                SplitWrite::Route {
                    request: stale_route
                },
                NOW + 3
            )
            .await
            .is_err()
    );
    assert!(!fixture.complete(old, NOW + 4).await);
    assert_eq!(fixture.scalar("SELECT COUNT(*) FROM split_predictions"), 0);
    fixture.finish().await;
}

fn route_snapshot(fixture: &Fixture) -> (i64, i64, i64, i64) {
    (
        fixture.scalar("SELECT next_rule_revision FROM split_runtime"),
        fixture.scalar("SELECT COUNT(*) FROM split_rules"),
        fixture.scalar("SELECT COUNT(*) FROM split_undo"),
        fixture.scalar("SELECT COUNT(*) FROM split_memberships WHERE kind='included'"),
    )
}

#[tokio::test]
async fn split_qa_g2_s02_writer_failure_between_move_halves_rolls_back_every_effect() {
    let fixture = Fixture::with_g1_projection().await;
    fixture.route(fixture.route_request(1), NOW).await;
    let before = route_snapshot(&fixture);
    let trigger = Store::open(&fixture.db).unwrap();
    trigger
        .conn()
        .execute_batch(&format!(
            "CREATE TRIGGER qa_reject_destination BEFORE INSERT ON split_rules
         WHEN NEW.split_id='{}' AND NEW.decision='include'
         BEGIN SELECT RAISE(ABORT,'qa-destination-rejected'); END;",
            fixture.snapshot.definitions[1].id,
        ))
        .unwrap();
    let mut request = fixture.route_request(1);
    request.source_split_id = Some(fixture.snapshot.definitions[0].id);
    request.destination_split_id = Some(fixture.snapshot.definitions[1].id);
    assert!(
        fixture
            .writer
            .split_at(SplitWrite::Route { request }, NOW + 1)
            .await
            .is_err()
    );
    assert_eq!(
        route_snapshot(&fixture),
        before,
        "source write, revisions, undo and projection must all roll back"
    );
    assert_eq!(fixture.membership(1, 0), ("included".into(), true));
    assert_ne!(fixture.membership(1, 1).0, "included");
    trigger
        .conn()
        .execute_batch("DROP TRIGGER qa_reject_destination")
        .unwrap();
    drop(trigger);
    fixture.route(fixture.route_request(3), NOW + 2).await;
    fixture.finish().await;
}

#[tokio::test]
async fn split_qa_g2_s03_actual_writer_undo_cannot_overwrite_a_later_move() {
    let fixture = Fixture::with_g1_projection().await;
    let first = fixture.route(fixture.route_request(1), NOW).await;
    let mut second = fixture.route_request(1);
    second.source_split_id = Some(fixture.snapshot.definitions[0].id);
    second.destination_split_id = Some(fixture.snapshot.definitions[1].id);
    fixture.route(second, NOW + 1).await;
    let before = route_snapshot(&fixture);
    let error = fixture
        .writer
        .split_at(
            SplitWrite::Undo {
                token: first.undo_token,
            },
            NOW + 2,
        )
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap().get(), "undo_conflict");
    assert_eq!(route_snapshot(&fixture), before);
    assert_eq!(fixture.membership(1, 0), ("excluded".into(), false));
    assert_eq!(fixture.membership(1, 1), ("included".into(), true));
    fixture.finish().await;
}
