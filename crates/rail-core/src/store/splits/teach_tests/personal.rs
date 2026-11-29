use super::*;
use crate::ops::splits::SplitCounts;
use crate::store::Store;
use rusqlite::{params, params_from_iter};

const ALERT: &str =
    "Production checkout is failing. Requests are timing out. Page the on-call engineer.";

fn capacity_fixture() -> (Connection, SplitSnapshot) {
    let (mut db, mut config) = fixture();
    for account in 3..=5 {
        seed(&db, account, account + 10_000);
        config.active_accounts.push(SplitAccount {
            account_id: account,
            address: format!("owner{account}@example.test"),
        });
        config.consented_accounts.push(account);
    }
    for index in 3..=5 {
        let mut d = definition();
        d.name = format!("Scope {index}");
        config.definitions.push(d);
    }
    config.revision = ConfigRevision::from_bytes(b"capacity");
    write(&mut db, |tx| reconcile(tx, &config));
    fill_example_capacity(&mut db, &config);
    (db, config)
}

fn vocabulary_features(db: &Connection) -> Vec<u8> {
    let terms: Vec<_> = (b'a'..=b'z')
        .flat_map(|left| {
            (b'a'..=b'e').map(move |right| format!("word{}{}", char::from(left), char::from(right)))
        })
        .collect();
    contents(db, 1, "Vocabulary sample", &terms.join(" "));
    let original = thread_ref(db, 1).unwrap().unwrap();
    let input = crate::store::splits::personal::bounded_input(db, &original)
        .unwrap()
        .unwrap();
    let encoded = crate::splits::personalization::extract(&input.canonical)
        .unwrap()
        .encode();
    assert_eq!(encoded.len(), 512);
    encoded
}

fn fill_example_capacity(db: &mut Connection, config: &SplitSnapshot) {
    let encoded = vocabulary_features(db);
    let ids = serde_json::to_string(
        &config
            .definitions
            .iter()
            .map(|d| d.id.to_string())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    tx.execute_batch("WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<2047)
        INSERT INTO threads(id,account_id,remote_id) SELECT 100+x,1+x/512,printf('bulk-%d',x) FROM n;
        INSERT INTO split_thread_state(thread_id,incarnation) SELECT id,printf('00000000-0000-0000-0000-%012d',id)
          FROM threads WHERE id BETWEEN 100 AND 2147;").unwrap();
    let pages = |c: &Connection| {
        c.query_row(
            "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    let before_bytes = pages(&tx);
    tx.execute("INSERT INTO split_personal_examples(thread_id,account_id,split_id,decision,ordinal,features)
        SELECT id,account_id,json_extract(?1,'$['||(((id-100)/128)%4)||']'),1,id-99,?2
        FROM threads WHERE id BETWEEN 100 AND 2147 ORDER BY id",params![ids,encoded]).unwrap();
    let extra_bytes = pages(&tx) - before_bytes;
    eprintln!(
        "split_personal_capacity examples=2048 feature_bytes=512 sqlite_page_growth_bytes={extra_bytes}"
    );
    assert!(extra_bytes <= 4 * 1024 * 1024);
    tx.commit().unwrap();
}

fn retained_counts(db: &Connection) -> (i64, i64, i64) {
    db.query_row(
        "SELECT
         (SELECT max(n) FROM (SELECT count(*) n FROM split_personal_examples GROUP BY account_id,split_id)),
         (SELECT max(n) FROM (SELECT count(*) n FROM split_personal_examples GROUP BY account_id)),
         (SELECT count(*) FROM split_personal_examples)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

#[test]
fn retained_examples_evict_in_the_narrowest_scope_and_keep_only_a_digest_for_undo() {
    let (mut db, mut config) = capacity_fixture();
    save(&mut db, &config, 1, RuleDecision::Include, true, false);
    assert_eq!(retained_counts(&db), (128, 512, 2048));
    assert_eq!(
        db.query_row("SELECT ordinal FROM split_personal_undo", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    config.definitions.swap(0, 4);
    config.revision = ConfigRevision::from_bytes(b"reordered");
    write(&mut db, |tx| reconcile(tx, &config));
    save(&mut db, &config, 1, RuleDecision::Include, true, false);
    assert_eq!(retained_counts(&db), (128, 512, 2048));
    assert_eq!(
        db.query_row("SELECT ordinal FROM split_personal_undo", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    contents(&db, 10_005, "Pager alert 142", ALERT);
    save(&mut db, &config, 10_005, RuleDecision::Exclude, true, false);
    assert_eq!(retained_counts(&db), (128, 512, 2048));
    assert_eq!(
        db.query_row(
            "SELECT ordinal,length(fingerprint) FROM split_personal_undo",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        )
        .unwrap(),
        (3, 32)
    );
}

#[test]
fn ordinary_reset_preserves_example_and_explicit_forget_preserves_the_reset_rule() {
    use crate::ops::splits::SplitRulesResetRequest;
    let (mut db, snapshot) = fixture();
    let split = snapshot.definitions[0].id;
    contents(&db, 1, "Pager alert 140", ALERT);
    save(&mut db, &snapshot, 1, RuleDecision::Include, true, false);
    let thread = thread_ref(&db, 1).unwrap().unwrap();
    let reset = SplitRulesResetRequest {
        thread: thread.clone(),
        split_id: Some(split),
        scope: SplitScope::Conversation,
        expected_rules_revision: runtime(&db).unwrap().rules_revision,
        expected_revision: snapshot.revision.clone(),
    };
    write(&mut db, |tx| reset_rules(tx, &reset, 21));
    let state = |db: &Connection| {
        db.query_row(
            "SELECT decision,revision FROM split_rules WHERE thread_id=1 AND split_id=?1",
            [split.to_string()],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    let old = state(&db);
    assert_eq!(old.0, "cleared");
    assert_eq!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons[&split],
        RuleDecision::Include
    );
    let undo = save(&mut db, &snapshot, 1, RuleDecision::Exclude, false, true);
    assert_eq!(state(&db), old);
    assert!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons
            .is_empty()
    );
    write(&mut db, |tx| rules::teach_undo(tx, &undo, 24));
    assert_eq!(state(&db), old);
    assert_eq!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons[&split],
        RuleDecision::Include
    );
}

#[test]
fn positive_additions_preserve_hits_and_opposing_evidence_immediately_abstains() {
    let (mut db, mut config) = fixture();
    config.definitions[0].question = "Is this an active operational incident?".into();
    config.revision = ConfigRevision::from_bytes(b"opposing");
    write(&mut db, |tx| reconcile(tx, &config));
    let split = config.definitions[0].id;
    contents(&db, 1, "Pager alert 0101", ALERT);
    save(&mut db, &config, 1, RuleDecision::Include, true, false);
    arrive(&mut db, 1, 3, "Pager alert 0102", ALERT);
    arrive(&mut db, 1, 4, "Pager alert 0103", ALERT);
    save(&mut db, &config, 4, RuleDecision::Include, true, false);
    assert_eq!(
        view::resolve_thread(&db, 3, &[]).unwrap()[&split].source,
        ResolutionSource::Personal
    );
    assert!(listed(&db, 1, Some(split)).contains(&3));
    save(&mut db, &config, 4, RuleDecision::Exclude, true, false);
    assert_eq!(
        view::resolve_thread(&db, 3, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
    assert!(!listed(&db, 1, Some(split)).contains(&3));
    assert!(listed(&db, 1, None).contains(&3));
    arrive(&mut db, 1, 5, "Pager alert 0104", ALERT);
    assert_eq!(
        view::resolve_thread(&db, 5, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
}

fn contents(db: &Connection, id: i64, subject: &str, body: &str) {
    db.execute(
        "UPDATE messages SET subject=?2,body_text=?3,body_fetched_at=1 WHERE thread_id=?1",
        params![id, subject, body],
    )
    .unwrap();
    mark_fetched_thread_bodies(db, id);
}

fn arrive(db: &mut Connection, account: i64, id: i64, subject: &str, body: &str) {
    seed(db, account, id);
    contents(db, id, subject, body);
    write(db, |tx| mark_dirty(tx, &[id], DirtyReason::Semantic));
}

fn save(
    db: &mut Connection,
    snapshot: &SplitSnapshot,
    id: i64,
    d: RuleDecision,
    learn: bool,
    forget: bool,
) -> SplitTeachUndoRequest {
    let authority = teach_read(db, &read_request(db, snapshot, id)).unwrap();
    let req = SplitTeachApplyRequest {
        decision: d,
        learn_similar: learn,
        forget_example: forget,
        ..choice(&authority, snapshot.definitions[0].id)
    };
    let result = write(db, |tx| rules::teach_apply(tx, &req, 20));
    undo_choice(&req, &result)
}

fn listed(db: &Connection, account: i64, split: Option<SplitId>) -> Vec<i64> {
    let (predicate, values) = view::scope_predicate(&[account], split);
    db.prepare(&format!(
        "SELECT t.id FROM threads t WHERE {predicate} ORDER BY t.id"
    ))
    .unwrap()
    .query_map(params_from_iter(values), |r| r.get(0))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn persist_opposite_lessons() -> (tempfile::TempDir, SplitSnapshot) {
    let (dir, mut db, mut snapshot) = persisted_fixture();
    let split = snapshot.definitions[0].id;
    snapshot.definitions[0].question = "Is there an ongoing operational incident?".into();
    snapshot.definitions.truncate(1);
    snapshot.revision = ConfigRevision::from_bytes(b"operational alerts");
    write(&mut db, |tx| reconcile(tx, &snapshot));
    contents(&db, 1, "Pager alert INC-1042", ALERT);
    contents(&db, 2, "Pager alert INC-1043", ALERT);
    save(&mut db, &snapshot, 1, RuleDecision::Include, true, false);
    save(&mut db, &snapshot, 2, RuleDecision::Exclude, true, false);
    // The ordinary choice deliberately disagrees with the retained lesson.
    save(&mut db, &snapshot, 1, RuleDecision::Exclude, false, false);
    assert_eq!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons[&split],
        RuleDecision::Include
    );
    (dir, snapshot)
}

fn assert_learned_arrivals(db: &Connection, split: SplitId) {
    for (id, expected) in [(3, ResolutionKind::Included), (4, ResolutionKind::Excluded)] {
        let answer = view::resolve_thread(db, id, &[]).unwrap();
        assert_eq!(answer[&split].source, ResolutionSource::Personal);
        assert_eq!(answer[&split].kind, expected);
        let active: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM split_jobs WHERE thread_id=?1 AND suspended=0)",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            !active,
            "a confident local decision must not reserve a hosted request"
        );
    }
    assert_eq!(
        view::resolve_thread(db, 5, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
    assert_eq!(listed(db, 1, Some(split)), vec![3]);
    assert_eq!(listed(db, 1, None), vec![1, 5]);
    assert_eq!(view::counts(db, &[1]).unwrap().splits[&split], Some(1));
}

#[test]
fn opposite_lesson_per_account_new_arrivals_decoys_and_ordinary_correction_survive_restart() {
    let (dir, snapshot) = persist_opposite_lessons();
    let split = snapshot.definitions[0].id;
    let mut store = Store::open(&dir.path().join("db")).unwrap();
    while store.count_projection_step().unwrap() {}
    let mut db = store.into_connection();
    db.execute("UPDATE split_runtime SET dispatch_pause='auth_failed'", [])
        .unwrap();
    arrive(&mut db, 1, 3, "Pager alert INC-8831", ALERT);
    arrive(&mut db, 2, 4, "Pager alert INC-7582", ALERT);
    arrive(
        &mut db,
        1,
        5,
        "The team newsletter",
        "Read our newsletter on checkout errors and next week's new feature demonstrations.",
    );
    assert_learned_arrivals(&db, split);
    let undo = save(&mut db, &snapshot, 1, RuleDecision::Exclude, false, true);
    assert!(listed(&db, 1, Some(split)).is_empty());
    assert_eq!(view::counts(&db, &[1]).unwrap().splits[&split], Some(0));
    assert_eq!(
        view::resolve_thread(&db, 4, &[]).unwrap()[&split].source,
        ResolutionSource::Personal
    );
    arrive(&mut db, 1, 6, "Pager alert INC-2974", ALERT);
    assert_eq!(
        view::resolve_thread(&db, 6, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
    write(&mut db, |tx| rules::teach_undo(tx, &undo, 21));
    arrive(&mut db, 1, 7, "Pager alert INC-2955", ALERT);
    assert_eq!(listed(&db, 1, Some(split)), vec![3, 7]);
    assert_eq!(view::counts(&db, &[1]).unwrap().splits[&split], Some(2));
    assert_eq!(
        db.query_row(
            "SELECT coalesce(sum(requests_started),0) FROM split_budget",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

fn seed_jev_prediction(db: &mut Connection, id: i64, split: SplitId) {
    let thread = thread_ref(db, id).unwrap().unwrap();
    let input = crate::store::splits::personal::bounded_input(db, &thread)
        .unwrap()
        .unwrap();
    write(db, |tx| prepare(tx, &input));
    db.execute("INSERT INTO split_predictions(thread_id,split_id,input_hash,question_hash,requested_model,returned_model,probability,computed_at)
        SELECT s.thread_id,d.id,s.input_hash,d.question_hash,r.model,r.model,0.99,10
        FROM split_thread_state s,split_definitions d,split_runtime r WHERE s.thread_id=?1 AND d.id=?2",
        params![id, split.to_string()]).unwrap();
    write(db, |tx| view::reproject(tx, &[id]));
}

#[test]
fn teacher_undo_reveals_current_jev_fallback_and_partial_or_edited_criterion_abstains() {
    let (mut db, mut snapshot) = fixture();
    snapshot.definitions[0].question = "Is there an ongoing operational incident?".into();
    snapshot.revision = ConfigRevision::from_bytes(b"incidents");
    write(&mut db, |tx| reconcile(tx, &snapshot));
    let split = snapshot.definitions[0].id;
    contents(&db, 1, "Pager alert 140", ALERT);
    let undo = save(&mut db, &snapshot, 1, RuleDecision::Exclude, true, false);
    arrive(&mut db, 1, 8, "Pager alert 842", ALERT);
    seed_jev_prediction(&mut db, 8, split);
    assert_eq!(
        view::resolve_thread(&db, 8, &[]).unwrap()[&split].source,
        ResolutionSource::Personal
    );
    assert!(!listed(&db, 1, Some(split)).contains(&8));
    write(&mut db, |tx| rules::teach_undo(tx, &undo, 21));
    assert_eq!(
        view::resolve_thread(&db, 8, &[]).unwrap()[&split].source,
        ResolutionSource::Jev
    );
    assert!(listed(&db, 1, Some(split)).contains(&8));

    db.execute("UPDATE messages SET body_fetched_at=NULL WHERE id=1", [])
        .unwrap();
    save(&mut db, &snapshot, 1, RuleDecision::Include, true, false);
    assert!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons
            .is_empty()
    );
    contents(&db, 1, "Pager alert 140", ALERT);
    save(&mut db, &snapshot, 1, RuleDecision::Include, true, false);
    snapshot.definitions[0].question = "Is this a lecture?".into();
    snapshot.revision = ConfigRevision::from_bytes(b"lectures");
    write(&mut db, |tx| reconcile(tx, &snapshot));
    assert!(
        teach_read(&db, &read_request(&db, &snapshot, 1))
            .unwrap()
            .lessons
            .is_empty()
    );
    arrive(&mut db, 1, 9, "Pager alert 952", ALERT);
    assert_eq!(
        view::resolve_thread(&db, 9, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
}

#[test]
fn arrivals_during_reconciliation_are_classified_while_untouched_history_is_not_replayed() {
    let (mut db, mut snapshot) = fixture();
    snapshot.definitions[0].question = "Is there an ongoing operational incident?".into();
    snapshot.revision = ConfigRevision::from_bytes(b"operational");
    write(&mut db, |tx| reconcile(tx, &snapshot));
    let split = snapshot.definitions[0].id;
    contents(&db, 1, "Pager alert 140", ALERT);
    arrive(&mut db, 1, 3, "Pager alert 141", ALERT);
    save(&mut db, &snapshot, 1, RuleDecision::Include, true, false);
    snapshot.definitions[0].name = "Live incidents".into();
    snapshot.revision = ConfigRevision::from_bytes(b"renamed");
    let p = write(&mut db, |tx| begin_reconcile(tx, &snapshot));
    arrive(&mut db, 1, 4, "Pager alert 142", ALERT);
    let mut p = p;
    while !p.ready_to_finish {
        p = write(&mut db, |tx| reconcile_page(tx, &p.token));
    }
    write(&mut db, |tx| finish_reconcile(tx, &p.token));
    assert_eq!(
        view::resolve_thread(&db, 4, &[]).unwrap()[&split].source,
        ResolutionSource::Personal
    );
    assert_eq!(
        view::resolve_thread(&db, 3, &[]).unwrap()[&split].source,
        ResolutionSource::None
    );
    assert_eq!(listed(&db, 1, Some(split)), vec![1, 4]);
}

fn inbox_with_archive(archive: i64) -> (tempfile::TempDir, SplitSnapshot) {
    let (dir, mut db, mut config) = persisted_fixture();
    config.definitions[0].question = "Is this an active operational incident?".into();
    config.definitions.truncate(1);
    config.revision = ConfigRevision::from_bytes(b"inbox count repair");
    write(&mut db, |tx| reconcile(tx, &config));
    contents(&db, 1, "Pager alert INC-11", ALERT);
    save(&mut db, &config, 1, RuleDecision::Include, true, false);
    for id in 3..40 {
        arrive(&mut db, 1, id, &format!("Pager alert INC-{id}"), ALERT);
    }
    db.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 WHERE ?1>0 UNION ALL SELECT i+1 FROM n WHERE i<?1)
        INSERT INTO threads(id,account_id,remote_id) SELECT 1000+i,1,printf('archive-%d',i) FROM n",
        [archive],
    )
    .unwrap();
    (dir, config)
}

fn forget_inbox_lesson(store: &mut Store, config: &SplitSnapshot) -> SplitCounts {
    let split = config.definitions[0].id;
    while store.count_projection_step().unwrap() {}
    assert_eq!(
        view::counts(&store.conn, &[1]).unwrap().splits[&split],
        Some(38)
    );
    save(
        &mut store.conn,
        config,
        1,
        RuleDecision::Include,
        false,
        true,
    );
    let expected = view::counts(&store.conn, &[1]).unwrap();
    assert_eq!(expected.splits[&split], Some(1));
    assert_eq!(expected.unsorted, Some(37));
    assert_eq!(
        store
            .conn
            .query_row(
                "SELECT account FROM rail_count_v1_personal_pending",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    expected
}

fn inbox_repair_pages(archive: i64) -> usize {
    let (dir, config) = inbox_with_archive(archive);
    let path = dir.path().join("db");
    let mut store = Store::open(&path).unwrap();
    let expected = forget_inbox_lesson(&mut store, &config);
    let mut pages = 0;
    loop {
        let (phase, global) = store
            .conn
            .query_row(
                "SELECT phase,global_dirty FROM rail_count_v1_state",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
            )
            .unwrap();
        assert_eq!(phase, "ready");
        assert!(!global);
        assert_eq!(expected, view::counts(&store.conn, &[1]).unwrap());
        if !store.count_projection_step().unwrap() {
            break;
        }
        pages += 1;
        assert!(pages <= 12);
        if pages == 2 {
            drop(store);
            store = Store::open(&path).unwrap();
        }
    }
    assert!(
        store
            .conn
            .query_row("SELECT published=seq FROM rail_count_v1_state", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap()
    );
    pages
}

#[test]
fn forgetting_a_used_lesson_repairs_only_the_accounts_inbox() {
    let small = inbox_repair_pages(0);
    let large = inbox_repair_pages(1024);
    eprintln!("teach_count_repair inbox=38 archive=0 pages={small} archive=1024 pages={large}");
    assert_eq!(small, large);
}
