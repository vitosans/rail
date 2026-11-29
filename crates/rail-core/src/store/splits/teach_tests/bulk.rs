use super::*;
use crate::ops::splits::*;
use rusqlite::params;

fn reverse_request(
    read: &SplitTeachBulkReadResponse,
    result: &SplitRouteResponse,
) -> SplitTeachBulkUndoRequest {
    SplitTeachBulkUndoRequest {
        threads: read.rows.iter().map(|r| r.thread.clone()).collect(),
        split_id: read.split_id,
        expected_revision: read.revision.clone(),
        expected_epoch: read.epoch,
        expected_rules_revision: result.rules_revision,
        undo_token: result.undo_token,
    }
}

fn signed(db: &mut Connection, config: &SplitSnapshot, id: i64) {
    let req = super::reward_learning::offer(db, config, id);
    let proof = prepare_feedback(db, &req).unwrap();
    write(db, |tx| rules::teach_feedback(tx, &req, &proof, 7));
}

fn unsigned(db: &mut Connection, config: &SplitSnapshot, id: i64, decision: RuleDecision) {
    let single = teach_read(db, &read_request(db, config, id)).unwrap();
    let mut req = super::choice(&single, config.definitions[0].id);
    req.decision = decision;
    req.learn_similar = true;
    write(db, |tx| rules::teach_apply(tx, &req, 7));
}

fn preview(db: &Connection, config: &SplitSnapshot, ids: &[i64]) -> SplitTeachBulkReadResponse {
    teach_bulk_read(
        db,
        &SplitTeachBulkReadRequest {
            threads: ids
                .iter()
                .map(|id| thread_ref(db, *id).unwrap().unwrap())
                .collect(),
            split_id: config.definitions[0].id,
            expected_revision: config.revision.clone(),
        },
    )
    .unwrap()
}

fn request(read: &SplitTeachBulkReadResponse) -> SplitTeachBulkApplyRequest {
    SplitTeachBulkApplyRequest {
        split_id: read.split_id,
        decision: RuleDecision::Include,
        expected_revision: read.revision.clone(),
        expected_rules_revision: read.rules_revision,
        expected_epoch: read.epoch,
        items: read
            .rows
            .iter()
            .enumerate()
            .map(|(index, r)| SplitTeachBulkItem {
                thread: r.thread.clone(),
                review_token: r.review_token.clone(),
                proposal: if index == 0 { r.proposal.clone() } else { None },
            })
            .collect(),
    }
}

fn examples(conn: &Connection) -> Vec<(i64, i64, Option<i64>, i64)> {
    conn.prepare("SELECT thread_id,account_id,shown,decision FROM split_personal_examples ORDER BY thread_id")
        .unwrap().query_map([], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
        .unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn mixed_review_is_atomic_scoped_and_one_undo_reverses_the_whole_group() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    let read = preview(&db, &config, &[1, 2]);
    assert_eq!(
        read.rows[0].proposal.as_ref().unwrap().source,
        SplitTeachProposalSource::Practice
    );
    let group = request(&read);
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    let result = write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 20)
    });
    assert_eq!(result.selected_outcomes.len(), 2);
    assert_eq!(examples(&db), [(1, 1, Some(-1), 1), (2, 2, None, 1)]);
    assert!(matches!(
        prepare_bulk_feedback(&db, &group),
        Err(SplitStoreError::Conflict)
    ));
    let undo = SplitTeachBulkUndoRequest {
        threads: read.rows.iter().map(|r| r.thread.clone()).collect(),
        split_id: read.split_id,
        expected_revision: read.revision.clone(),
        expected_epoch: read.epoch,
        expected_rules_revision: result.rules_revision,
        undo_token: result.undo_token,
    };
    let reverse = prepare_bulk_undo(&db, &undo).unwrap();
    write(&mut db, |tx| {
        rules::teach_bulk_undo(tx, &undo, &reverse, 21)
    });
    assert!(examples(&db).is_empty());
    assert!(prepare_bulk_undo(&db, &undo).is_err());
}

#[test]
fn one_stale_row_invalidates_every_prepared_write() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    let group = request(&preview(&db, &config, &[1, 2]));
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    db.execute(
        "UPDATE split_thread_state SET dirty_revision=dirty_revision+1 WHERE thread_id=2",
        [],
    )
    .unwrap();
    let before = dump(&db);
    let tx = db.transaction().unwrap();
    assert!(matches!(
        rules::teach_bulk_apply(&tx, &group, &proof, 20),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&db), before);
    assert!(examples(&db).is_empty());
}

fn assert_frozen_membership(
    db: &Connection,
    reviewed: &SplitTeachBulkReadResponse,
    other: &SplitTeachBulkReadResponse,
) {
    for members in [
        vec![],
        vec![1],
        vec![1, 1],
        vec![1; MAX_TEACH_BULK_THREADS + 1],
    ] {
        let req = SplitTeachBulkReadRequest {
            threads: members
                .iter()
                .map(|id| thread_ref(db, *id).unwrap().unwrap())
                .collect(),
            split_id: reviewed.split_id,
            expected_revision: reviewed.revision.clone(),
        };
        assert!(matches!(
            teach_bulk_read(db, &req),
            Err(SplitStoreError::InvalidInput)
        ));
    }
    let mut reordered = request(reviewed);
    reordered.items.reverse();
    assert!(prepare_bulk_feedback(db, &reordered).is_ok());
    let mut partial = request(reviewed);
    partial.items.pop();
    assert!(matches!(
        prepare_bulk_feedback(db, &partial),
        Err(SplitStoreError::Conflict)
    ));
    let mut spliced = request(reviewed);
    spliced.items[0].review_token = other.rows[0].review_token.clone();
    assert!(matches!(
        prepare_bulk_feedback(db, &spliced),
        Err(SplitStoreError::Conflict)
    ));
    let mut forged = request(reviewed);
    forged.items[0].proposal.as_mut().unwrap().action = SplitTeachAction::Include;
    assert!(matches!(
        prepare_bulk_feedback(db, &forged),
        Err(SplitStoreError::Conflict)
    ));
}

#[test]
fn frozen_set_rejects_single_oversized_duplicate_spliced_missing_and_invented_proposals() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    let reviewed = preview(&db, &config, &[1, 2, 3]);
    let other = preview(&db, &config, &[1, 2, 4]);
    assert_frozen_membership(&db, &reviewed, &other);
    signed(&mut db, &config, 3);
    let candidate = reward::candidate(&db).unwrap().unwrap().train();
    let pending = preview(&db, &config, &[1, 2]);
    assert_eq!(
        pending.rows[0].proposal.as_ref().unwrap().action,
        SplitTeachAction::Abstain
    );
    let mut stale = request(&pending);
    stale.items[0].proposal = None;
    let proof = prepare_bulk_feedback(&db, &stale).unwrap();
    assert!(write(&mut db, |tx| reward::publish(tx, &candidate)));
    let tx = db.transaction().unwrap();
    assert!(matches!(
        rules::teach_bulk_apply(&tx, &stale, &proof, 16),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    let learned = preview(&db, &config, &[1, 2]);
    assert_eq!(
        learned.rows[0].proposal.as_ref().unwrap().source,
        SplitTeachProposalSource::Learned
    );
    let mut hidden = request(&learned);
    hidden.items[0].proposal = None;
    assert!(matches!(
        prepare_bulk_feedback(&db, &hidden),
        Err(SplitStoreError::Conflict)
    ));
}

#[derive(Debug, PartialEq)]
struct StoredExample {
    ordinal: i64,
    decision: i64,
    shown: Option<i64>,
    fact: Option<String>,
    features: Vec<u8>,
}

fn stored_examples(db: &Connection) -> Vec<StoredExample> {
    db.prepare(
        "SELECT ordinal,decision,shown,fact,features FROM split_personal_examples ORDER BY thread_id",
    )
    .unwrap()
    .query_map([], |row| {
        Ok(StoredExample {
            ordinal: row.get(0)?,
            decision: row.get(1)?,
            shown: row.get(2)?,
            fact: row.get(3)?,
            features: row.get(4)?,
        })
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn restart_undo_restores_signed_and_unsigned_examples_and_rejects_changed_group() {
    let (dir, mut db, mut config) = persisted_fixture();
    super::reward_learning::setup(&mut db, &mut config);
    signed(&mut db, &config, 1);
    unsigned(&mut db, &config, 2, RuleDecision::Exclude);
    let reading = preview(&db, &config, &[1, 2]);
    assert!(
        reading
            .rows
            .iter()
            .all(|r| r.can_learn && r.proposal.is_none())
    );
    let before = stored_examples(&db);
    let group = request(&reading);
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    let result = write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 20)
    });
    assert_ne!(stored_examples(&db), before);
    assert!(examples(&db).iter().all(|e| e.2.is_none()));
    let undo = reverse_request(&reading, &result);
    drop(db);
    let mut db = reopen_db(&dir);
    let mut wrong = undo.clone();
    wrong.threads[1] = thread_ref(&db, 3).unwrap().unwrap();
    assert!(matches!(
        prepare_bulk_undo(&db, &wrong),
        Err(SplitStoreError::UndoConflict)
    ));
    let proof = prepare_bulk_undo(&db, &undo).unwrap();
    write(&mut db, |tx| rules::teach_bulk_undo(tx, &undo, &proof, 21));
    assert_eq!(stored_examples(&db), before);
    for (thread, expected) in [(1, RuleDecision::Include), (2, RuleDecision::Exclude)] {
        let outcome = teach_read(&db, &read_request(&db, &config, thread)).unwrap();
        assert_eq!(
            outcome
                .rules
                .applicable_rules
                .iter()
                .find(|r| r.scope == SplitScope::Conversation)
                .unwrap()
                .decision,
            expected
        );
    }
}

#[test]
fn file_only_row_preserves_its_previous_example_and_an_eligible_sibling_learns() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    signed(&mut db, &config, 1);
    let before = examples(&db);
    db.execute(
        "UPDATE messages SET body_text='> quoted only' WHERE thread_id=1",
        [],
    )
    .unwrap();
    mark_fetched_thread_bodies(&db, 1);
    write(&mut db, |tx| mark_dirty(tx, &[1], DirtyReason::Semantic));
    let read = preview(&db, &config, &[1, 2]);
    assert!(!read.rows[0].can_learn);
    assert!(read.rows[1].can_learn);
    let group = request(&read);
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 15)
    });
    assert_eq!(examples(&db), [before[0], (2, 2, None, 1)]);
}

#[test]
fn a_failure_after_the_first_lesson_rolls_back_rules_rewards_version_and_undo() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    let group = request(&preview(&db, &config, &[1, 2]));
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    db.execute_batch(
        "CREATE TEMP TRIGGER reject_second_lesson BEFORE INSERT ON split_personal_examples
        WHEN NEW.thread_id=2 BEGIN SELECT RAISE(FAIL,'fixture rejected second lesson'); END;",
    )
    .unwrap();
    let before = dump(&db);
    let tx = db.transaction().unwrap();
    assert!(rules::teach_bulk_apply(&tx, &group, &proof, 8).is_err());
    tx.commit().unwrap();
    assert_eq!(dump(&db), before);
}

fn fill_example_scope(db: &mut Connection, config: &SplitSnapshot) {
    for id in 5..=162 {
        seed(db, 1, id);
    }
    db.execute("UPDATE messages SET subject='Database service outage',body_text='Production checkout is unavailable. Customers cannot place orders. Page the engineer now.'",[]).unwrap();
    crate::store::mark_split_fixture_bodies(db).unwrap();
    let ids: Vec<i64> = (5..=162).collect();
    write(db, |tx| mark_dirty(tx, &ids, DirtyReason::Semantic));
    let thread = thread_ref(db, 3).unwrap().unwrap();
    let input = crate::store::splits::personal::bounded_input(db, &thread)
        .unwrap()
        .unwrap();
    let bytes = crate::splits::personalization::extract(&input.canonical)
        .unwrap()
        .encode();
    let split = config.definitions[0].id.to_string();
    db.execute("INSERT INTO split_personal_examples(thread_id,account_id,split_id,ordinal,decision,features)
        SELECT thread_id,1,?1,thread_id-2,-1,?2 FROM split_thread_state WHERE thread_id BETWEEN 3 AND 130 ORDER BY thread_id",params![split,bytes]).unwrap();
}

fn assert_eviction_fingerprints(db: &Connection) {
    let stored: String = db
        .query_row("SELECT before_json FROM split_bulk_teach_undo", [], |row| {
            row.get(0)
        })
        .unwrap();
    let image: serde_json::Value = serde_json::from_str(&stored).unwrap();
    let removed = image["examples"]["removed"].as_array().unwrap();
    assert_eq!(removed.len(), MAX_TEACH_BULK_THREADS);
    assert!(removed.iter().all(|row| row.get("features").is_none()
        && row["fingerprint"].as_str().is_some_and(|s| s.len() == 64)));
    assert!(!stored.contains("example.test") && !stored.contains("Database service outage"));
}

#[test]
fn full_group_evicts_outside_witnesses_and_undo_restores_every_original_ordinal() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    fill_example_scope(&mut db, &config);
    let before = examples(&db);
    let selected: Vec<_> = (131..=162).collect();
    assert_eq!(selected.len(), MAX_TEACH_BULK_THREADS);
    let read = preview(&db, &config, &selected);
    let group = request(&read);
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    let rules = runtime(&db).unwrap().rules_revision;
    let started = std::time::Instant::now();
    let result = write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 20)
    });
    eprintln!(
        "bulk_store_capacity group=32 scope=128 writer_elapsed_us={}",
        started.elapsed().as_micros()
    );
    assert_eq!(result.rules_revision.0, rules.0 + 1);
    let next = examples(&db);
    assert_eq!(next.len(), 128);
    assert_eq!(next[0].0, 35);
    assert_eviction_fingerprints(&db);
    let undo = reverse_request(&read, &result);
    let restore = prepare_bulk_undo(&db, &undo).unwrap();
    write(&mut db, |tx| {
        rules::teach_bulk_undo(tx, &undo, &restore, 21)
    });
    assert_eq!(examples(&db), before);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM split_personal_examples WHERE ordinal<>thread_id-2",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn expired_and_superseded_group_does_not_mutate_either_account() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    let read = preview(&db, &config, &[1, 2]);
    let group = request(&read);
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    let committed = write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 20)
    });
    let undo = reverse_request(&read, &committed);
    let restore = prepare_bulk_undo(&db, &undo).unwrap();
    let before = dump(&db);
    let tx = db.transaction().unwrap();
    assert!(matches!(
        rules::teach_bulk_undo(&tx, &undo, &restore, 620),
        Err(SplitStoreError::UndoExpired)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&db), before);
    unsigned(&mut db, &config, 4, RuleDecision::Exclude);
    assert_eq!(
        db.query_row("SELECT count(*) FROM split_bulk_teach_undo", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let tx = db.transaction().unwrap();
    assert!(rules::teach_bulk_undo(&tx, &undo, &restore, 26).is_err());
    tx.commit().unwrap();
    assert_eq!(
        examples(&db),
        [(1, 1, Some(-1), 1), (2, 2, None, 1), (4, 1, None, -1)]
    );
}

fn train_opposite_accounts(db: &mut Connection, config: &SplitSnapshot) {
    seed(db, 2, 5);
    db.execute(
        "UPDATE messages SET subject=(SELECT subject FROM messages WHERE id=1),
        body_text=(SELECT body_text FROM messages WHERE id=1) WHERE id=5",
        [],
    )
    .unwrap();
    mark_fetched_thread_bodies(db, 5);
    write(db, |tx| mark_dirty(tx, &[5], DirtyReason::Semantic));
    signed(db, config, 3);
    let mut lake = super::reward_learning::offer(db, config, 5);
    lake.feedback = SplitTeachFeedback::Accept;
    let lake_proof = prepare_feedback(db, &lake).unwrap();
    write(db, |tx| rules::teach_feedback(tx, &lake, &lake_proof, 8));
    while let Some(batch) = reward::candidate(db).unwrap() {
        let model = batch.train();
        assert!(write(db, |tx| reward::publish(tx, &model)));
    }
}

#[test]
fn opposite_learned_actions_and_a_reviewed_unsigned_row_commit_the_human_label() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    train_opposite_accounts(&mut db, &config);
    let one_off = super::choice(
        &teach_read(&db, &read_request(&db, &config, 4)).unwrap(),
        config.definitions[0].id,
    );
    write(&mut db, |tx| rules::teach_apply(tx, &one_off, 9));
    let read = preview(&db, &config, &[1, 2, 4]);
    for (row, expected) in read.rows[..2]
        .iter()
        .zip([SplitTeachAction::Include, SplitTeachAction::Exclude])
    {
        let proposal = row.proposal.as_ref().unwrap();
        assert_eq!(
            (proposal.source, proposal.action),
            (SplitTeachProposalSource::Learned, expected)
        );
    }
    assert!(read.rows[2].proposal.is_none() && read.rows[2].can_learn);
    let mut group = request(&read);
    group.items[1].proposal = read.rows[1].proposal.clone();
    group.decision = RuleDecision::Exclude;
    let proof = prepare_bulk_feedback(&db, &group).unwrap();
    write(&mut db, |tx| {
        rules::teach_bulk_apply(tx, &group, &proof, 12)
    });
    assert_eq!(
        examples(&db),
        [
            (1, 1, Some(1), -1),
            (2, 2, Some(-1), -1),
            (3, 1, Some(-1), 1),
            (4, 1, None, -1),
            (5, 2, Some(-1), -1)
        ]
    );
}

#[test]
fn racing_two_live_connections_commits_only_the_first_reviewed_group() {
    let (dir, mut first, mut config) = persisted_fixture();
    super::reward_learning::setup(&mut first, &mut config);
    let mut second = reopen_db(&dir);
    let include = request(&preview(&first, &config, &[1, 2]));
    let mut exclude = request(&preview(&second, &config, &[1, 2]));
    exclude.decision = RuleDecision::Exclude;
    let first_proof = prepare_bulk_feedback(&first, &include).unwrap();
    let second_proof = prepare_bulk_feedback(&second, &exclude).unwrap();
    write(&mut first, |tx| {
        rules::teach_bulk_apply(tx, &include, &first_proof, 10)
    });
    let before = dump(&first);
    let tx = second.transaction().unwrap();
    assert!(matches!(
        rules::teach_bulk_apply(&tx, &exclude, &second_proof, 10),
        Err(SplitStoreError::Conflict)
    ));
    tx.commit().unwrap();
    assert_eq!(dump(&second), before);
    assert_eq!(examples(&second), [(1, 1, Some(-1), 1), (2, 2, None, 1)]);
}

#[test]
fn consent_identity_and_criterion_changes_erase_only_relevant_recovery_metadata() {
    let invalidations = [
        "DELETE FROM split_accounts WHERE account_id=1",
        "UPDATE split_thread_state SET incarnation='30000000-0000-4000-8000-000000000001' WHERE thread_id=1",
        "DELETE FROM split_thread_state WHERE thread_id=1",
        "UPDATE split_definitions SET question_hash='a different criterion'",
        "DELETE FROM split_definitions",
    ];
    for invalidation in invalidations {
        let (mut db, mut config) = fixture();
        super::reward_learning::setup(&mut db, &mut config);
        signed(&mut db, &config, 1);
        let read = preview(&db, &config, &[1, 2]);
        let group = request(&read);
        let proof = prepare_bulk_feedback(&db, &group).unwrap();
        let result = write(&mut db, |tx| {
            rules::teach_bulk_apply(tx, &group, &proof, 15)
        });
        let undo = reverse_request(&read, &result);
        let prepared = prepare_bulk_undo(&db, &undo).unwrap();
        db.execute("UPDATE split_thread_state SET incarnation='30000000-0000-4000-8000-000000000004' WHERE thread_id=4",[]).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM split_bulk_teach_undo", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        db.execute(invalidation, []).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM split_bulk_teach_undo", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let tx = db.transaction().unwrap();
        assert!(rules::teach_bulk_undo(&tx, &undo, &prepared, 16).is_err());
        tx.commit().unwrap();
        assert!(prepare_bulk_undo(&db, &undo).is_err());
    }
}

#[test]
fn an_old_expiry_wake_preserves_a_newer_group_then_erases_just_its_recovery_metadata() {
    let (mut db, mut config) = fixture();
    super::reward_learning::setup(&mut db, &mut config);
    assert_eq!(bulk_undo_deadline(&db).unwrap(), None);
    for now in [20, 27] {
        let view = preview(&db, &config, &[1, 2]);
        let group = request(&view);
        let proof = prepare_bulk_feedback(&db, &group).unwrap();
        write(&mut db, |tx| {
            rules::teach_bulk_apply(tx, &group, &proof, now)
        });
        assert_eq!(bulk_undo_deadline(&db).unwrap(), Some(now + 600));
    }
    let retained = examples(&db);
    assert!(!write(&mut db, |tx| expire_bulk_undo(tx, 620)));
    assert_eq!(bulk_undo_deadline(&db).unwrap(), Some(627));
    assert!(write(&mut db, |tx| expire_bulk_undo(tx, 627)));
    assert_eq!(bulk_undo_deadline(&db).unwrap(), None);
    assert_eq!(examples(&db), retained);
}
