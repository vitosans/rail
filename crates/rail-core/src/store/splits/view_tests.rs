use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use super::counts::{CountPhase, counts_sql, counts_with_phase, sparse_inbox};
use super::*;
use crate::ops::splits::SplitCounts;
use crate::splits::*;
use crate::store::Store;
use crate::store::splits::common::snapshot_read;

#[path = "view_prediction_probe_tests.rs"]
mod prediction_probe;

#[path = "view_query_tests.rs"]
mod queries;

#[path = "view_thread_cover_tests.rs"]
mod thread_cover;

#[test]
fn lesson_repair_count_work_is_independent_of_other_accounts_inbox_links() {
    fn measure(unrelated: i64) -> i32 {
        let (conn, _) = fixture();
        conn.execute("DELETE FROM message_folders WHERE message_id=3", [])
            .unwrap();
        conn.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 WHERE ?1>0 UNION ALL SELECT i+1 FROM n WHERE i<?1)
            INSERT INTO threads(id,account_id,remote_id)
            SELECT 100+i,2,printf('elsewhere-%d',i) FROM n",
            [unrelated],
        )
        .unwrap();
        conn.execute_batch("INSERT INTO messages(id,account_id,thread_id,remote_id)
            SELECT id,2,id,remote_id FROM threads WHERE id>100;
            INSERT INTO message_folders(message_id,folder_id) SELECT id,2 FROM messages WHERE id>100").unwrap();
        let mut store = Store::attached(conn);
        while store.count_projection_step().unwrap() {}
        let conn = &store.conn;
        // This account's previously archived conversation acquires a cross-account
        // folder link while the ledger still reports it as archived.
        conn.execute_batch(
            "INSERT INTO rail_count_v1_personal_pending(account) VALUES(1);
            INSERT INTO message_folders(message_id,folder_id) VALUES(3,2)",
        )
        .unwrap();
        let counts = counts(conn, &[1]).unwrap();
        assert_eq!(counts.unsorted, Some(2));
        let sql = count_projection::read_sql(conn).expect("certified repair count plan");
        let mut statement = conn.prepare(sql).unwrap();
        let rows: Vec<(Option<String>, i64)> = statement
            .query_map(["[1]"], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(rows, [(None, 2)]);
        statement.get_status(rusqlite::StatementStatus::VmStep)
    }
    let small = measure(0);
    let large = measure(4096);
    eprintln!(
        "repair counts for account 1: {small} VM steps with 0 unrelated links, {large} with 4096"
    );
    assert!(large <= small + 32, "small={small} large={large}");
}

#[test]
fn split_projection_reuses_membership_write_program_across_keys() {
    let (conn, config) = fixture();
    conn.execute_batch("ANALYZE").unwrap();
    for thread in [1, 2, 1] {
        for split in &config.definitions {
            let rows = conn
                .prepare_cached(WRITE_RESOLUTION_SQL)
                .unwrap()
                .execute(params![
                    thread,
                    split.id.to_string(),
                    "included",
                    "conversation",
                    Option::<f64>::None,
                    true
                ])
                .unwrap();
            assert_eq!(rows, 1, "each insert or conflict update writes one row");
        }
    }
    let statement = conn.prepare_cached(WRITE_RESOLUTION_SQL).unwrap();
    assert_eq!(
        statement.get_status(rusqlite::StatementStatus::RePrepare),
        0,
        "changing a membership key must reuse the compiled write and its triggers"
    );
}

#[test]
fn split_projection_account_filter_uses_current_name_only_and_manual_rules_bypass_it() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    prediction(&conn, 2, split);
    for (filter, expected) in [
        ("account:AcCoUnT1", ResolutionKind::Included),
        ("account:missing", ResolutionKind::Excluded),
        ("account:owner1@example.test", ResolutionKind::Excluded),
    ] {
        conn.execute(
            "UPDATE split_definitions SET filter=?1 WHERE id=?2",
            params![filter, split.to_string()],
        )
        .unwrap();
        assert_eq!(
            resolve_thread(&conn, 1, &[]).unwrap()[&split].kind,
            expected
        );
        assert_eq!(
            resolve_thread(&conn, 2, &[]).unwrap()[&split].kind,
            ResolutionKind::Excluded
        );
    }
    let manual = choice(
        &conn,
        1,
        split,
        SplitScope::Conversation,
        Some(RuleDecision::Include),
    );
    assert_resolution(
        &resolve_thread(&conn, 1, &[manual]).unwrap()[&split],
        ResolutionKind::Included,
        ResolutionSource::Conversation,
        true,
    );
}

#[test]
fn split_projection_overlaps_are_independent_and_disabled_splits_are_excluded() {
    let (conn, config) = fixture();
    for definition in &config.definitions {
        prediction(&conn, 1, definition.id);
    }
    let resolutions = resolve_thread(&conn, 1, &[]).unwrap();
    assert_eq!(resolutions.len(), 2);
    assert!(
        resolutions
            .values()
            .all(|r| r.kind == ResolutionKind::Included)
    );
    let disabled = config.definitions[0].id;
    conn.execute(
        "UPDATE split_definitions SET enabled=0 WHERE id=?1",
        [disabled.to_string()],
    )
    .unwrap();
    let resolutions = resolve_thread(&conn, 1, &[]).unwrap();
    assert_eq!(resolutions[&disabled].kind, ResolutionKind::Excluded);
    assert_eq!(
        resolutions[&config.definitions[1].id].kind,
        ResolutionKind::Included
    );
}
use crate::store::splits::test_support::{dump, seed, snapshot};
use crate::store::splits::{RuleChange, thread_ref};

#[test]
fn split_projection_manual_partial_match_counts_unsorted_change_only_when_visible() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    conn.execute(
        "UPDATE split_thread_state SET completeness='partial',
        partial_reasons_json='[\"body_missing\"]' WHERE thread_id=1",
        [],
    )
    .unwrap();
    let selected = [thread_ref(&conn, 1).unwrap().unwrap()];
    let overlay = [choice(
        &conn,
        1,
        split,
        SplitScope::Conversation,
        Some(RuleDecision::Include),
    )];
    for (remove, expected) in [(true, 1), (false, 0)] {
        conn.execute(
            "UPDATE split_definitions SET remove_from_unsorted=?1 WHERE id=?2",
            params![remove, split.to_string()],
        )
        .unwrap();
        let before = dump(&conn);
        let (affected, outcomes) =
            route_effects(&conn, &[1, 1], &selected, None, Some(split), &overlay).unwrap();
        assert_eq!(
            affected, expected,
            "only a visible Unsorted change should count"
        );
        assert!(outcomes[0].requested_effect_applied);
        assert_eq!(dump(&conn), before);
    }
    // Another removing split already hides it from Unsorted: changing this source has no effect.
    conn.execute("UPDATE split_definitions SET remove_from_unsorted=1", [])
        .unwrap();
    save_conversation_choice(&conn, config.definitions[1].id, RuleDecision::Include);
    let (affected, _) = route_effects(&conn, &[1], &selected, None, Some(split), &overlay).unwrap();
    assert_eq!(affected, 0);
}

fn fixture() -> (Connection, SplitSnapshot) {
    let mut store = Store::open_in_memory().unwrap();
    store.install_split_schema_for_test().unwrap();
    let conn = store.into_connection();
    for (account, thread) in [(1, 1), (2, 2), (1, 3)] {
        seed(&conn, account, thread);
    }
    let config = snapshot();
    conn.execute(
        "INSERT INTO split_runtime(singleton,config_revision,dispatch_hash,enabled,ready,model,
         daily_request_limit) VALUES(1,?1,'synthetic-dispatch',1,1,?2,2)",
        params![config.revision.to_string(), config.model],
    )
    .unwrap();
    conn.execute_batch("INSERT INTO split_accounts(account_id) VALUES(1),(2)")
        .unwrap();
    for (position, definition) in config.definitions.iter().enumerate() {
        conn.execute(
            "INSERT INTO split_definitions(id,name,question,filter,definition_hash,question_hash,
             position,enabled,hide_empty,remove_from_unsorted,lower_threshold,upper_threshold)
             VALUES(?1,?2,?3,'',?4,?5,?6,1,0,1,0.3,0.7)",
            params![
                definition.id.to_string(),
                definition.name,
                definition.question,
                format!("definition-{position}"),
                format!("question-{position}"),
                position as i64
            ],
        )
        .unwrap();
    }
    for id in 1..=3 {
        conn.execute(
            "INSERT INTO split_thread_state(thread_id,incarnation,anchor_sender,anchor_domain,
             dirty_revision,prepared_revision,input_hash,completeness)
             VALUES(?1,?2,'sender@example.test','example.test',1,1,'input-current','complete')",
            params![id, uuid::Uuid::new_v4().to_string()],
        )
        .unwrap();
    }
    (conn, config)
}

fn prediction(conn: &Connection, thread: i64, split: SplitId) {
    conn.execute(
        "INSERT OR REPLACE INTO split_predictions(thread_id,split_id,input_hash,question_hash,
         requested_model,returned_model,probability,computed_at)
         SELECT ?1,id,'input-current',question_hash,'jev-1.14.0','jev-1.14.0',0.9,1
         FROM split_definitions WHERE id=?2",
        params![thread, split.to_string()],
    )
    .unwrap();
}

fn choice(
    conn: &Connection,
    thread: i64,
    split: SplitId,
    scope: SplitScope,
    decision: Option<RuleDecision>,
) -> RuleChange {
    let identity = thread_ref(conn, thread).unwrap().unwrap();
    let subject = match scope {
        SplitScope::Conversation => identity.remote_thread_id,
        SplitScope::Sender => "sender@example.test".into(),
        SplitScope::Domain => "example.test".into(),
    };
    RuleChange {
        account_id: identity.account_id,
        split_id: split,
        scope,
        subject,
        thread_id: (scope == SplitScope::Conversation).then_some(thread),
        decision,
    }
}

fn save_choice(conn: &Connection, change: &RuleChange) {
    let scope = match change.scope {
        SplitScope::Conversation => "conversation",
        SplitScope::Sender => "sender",
        SplitScope::Domain => "domain",
    };
    let decision = match change.decision {
        Some(RuleDecision::Include) => "include",
        Some(RuleDecision::Exclude) => "exclude",
        None => "cleared",
    };
    conn.execute(
        "INSERT OR REPLACE INTO split_rules(id,account_id,split_id,scope,subject,thread_id,
         decision,revision,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,1,1)",
        params![
            uuid::Uuid::new_v4().to_string(),
            change.account_id,
            change.split_id.to_string(),
            scope,
            change.subject,
            change.thread_id,
            decision
        ],
    )
    .unwrap();
}

fn assert_resolution(
    actual: &SplitResolution,
    kind: ResolutionKind,
    source: ResolutionSource,
    removal_safe: bool,
) {
    assert_eq!(actual.kind, kind);
    assert_eq!(actual.source, source);
    assert_eq!(actual.removal_safe, removal_safe);
}

#[test]
fn split_projection_manual_specificity_and_cleared_overlay_are_account_qualified() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    for (scope, decision) in [
        (SplitScope::Domain, RuleDecision::Include),
        (SplitScope::Sender, RuleDecision::Exclude),
        (SplitScope::Conversation, RuleDecision::Include),
    ] {
        save_choice(&conn, &choice(&conn, 1, split, scope, Some(decision)));
    }
    conn.execute(
        "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
        [],
    )
    .unwrap();
    let resolved = resolve_thread(&conn, 1, &[]).unwrap();
    assert_resolution(
        &resolved[&split],
        ResolutionKind::Included,
        ResolutionSource::Conversation,
        true,
    );
    let clear = choice(&conn, 1, split, SplitScope::Conversation, None);
    let resolved = resolve_thread(&conn, 1, &[clear]).unwrap();
    assert_resolution(
        &resolved[&split],
        ResolutionKind::Excluded,
        ResolutionSource::Sender,
        false,
    );
    let resolved = resolve_thread(&conn, 2, &[]).unwrap();
    assert_resolution(
        &resolved[&split],
        ResolutionKind::Pending,
        ResolutionSource::None,
        false,
    );
}

#[test]
fn split_projection_current_automatic_results_require_all_provenance_tokens() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    assert_resolution(
        &resolve_thread(&conn, 1, &[]).unwrap()[&split],
        ResolutionKind::Included,
        ResolutionSource::Jev,
        true,
    );
    for assignment in [
        "input_hash='old-input'",
        "question_hash='old-question'",
        "requested_model='old-model'",
        "returned_model='wrong-model'",
    ] {
        prediction(&conn, 1, split);
        conn.execute(
            &format!("UPDATE split_predictions SET {assignment} WHERE thread_id=1"),
            [],
        )
        .unwrap();
        assert_resolution(
            &resolve_thread(&conn, 1, &[]).unwrap()[&split],
            ResolutionKind::Pending,
            ResolutionSource::None,
            false,
        );
    }
    prediction(&conn, 1, split);
    conn.execute(
        "UPDATE split_thread_state SET dirty_revision=2 WHERE thread_id=1",
        [],
    )
    .unwrap();
    assert_resolution(
        &resolve_thread(&conn, 1, &[]).unwrap()[&split],
        ResolutionKind::Pending,
        ResolutionSource::None,
        false,
    );
}

#[test]
fn split_projection_partial_inclusion_is_not_removal_safe_but_manual_inclusion_is() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    conn.execute(
        "UPDATE split_thread_state SET completeness='partial',
        partial_reasons_json='[\"body_missing\"]' WHERE thread_id=1",
        [],
    )
    .unwrap();
    assert_resolution(
        &resolve_thread(&conn, 1, &[]).unwrap()[&split],
        ResolutionKind::Included,
        ResolutionSource::Jev,
        false,
    );
    let manual = choice(
        &conn,
        1,
        split,
        SplitScope::Conversation,
        Some(RuleDecision::Include),
    );
    assert_resolution(
        &resolve_thread(&conn, 1, &[manual]).unwrap()[&split],
        ResolutionKind::Included,
        ResolutionSource::Conversation,
        true,
    );
}

#[test]
fn split_projection_filter_terms_match_one_message_and_dates_use_utc() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    conn.execute("UPDATE messages SET is_read=1 WHERE id=1", [])
        .unwrap();
    conn.execute(
        "INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,is_read,
        internal_date) VALUES(4,1,1,'message-4','[{\"address\":\"other@example.test\"}]',0,
        1700000000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE split_definitions SET filter='from:<sender@example.test> is:unread'
        WHERE id=?1",
        [split.to_string()],
    )
    .unwrap();
    assert_resolution(
        &resolve_thread(&conn, 1, &[]).unwrap()[&split],
        ResolutionKind::Excluded,
        ResolutionSource::Filter,
        false,
    );
    conn.execute("UPDATE messages SET is_read=0 WHERE id=1", [])
        .unwrap();
    assert_eq!(
        resolve_thread(&conn, 1, &[]).unwrap()[&split].kind,
        ResolutionKind::Included
    );
    assert_utc_date_boundary(&conn, split);
}

fn assert_utc_date_boundary(conn: &Connection, split: SplitId) {
    conn.execute(
        "UPDATE split_definitions SET filter='after:2023-11-15'
        WHERE id=?1",
        [split.to_string()],
    )
    .unwrap();
    conn.execute(
        "UPDATE messages SET internal_date=1700006399999 WHERE thread_id=1",
        [],
    )
    .unwrap();
    assert_eq!(
        resolve_thread(conn, 1, &[]).unwrap()[&split].kind,
        ResolutionKind::Excluded
    );
    conn.execute(
        "UPDATE messages SET internal_date=1700006400000 WHERE id=1",
        [],
    )
    .unwrap();
    assert_eq!(
        resolve_thread(conn, 1, &[]).unwrap()[&split].kind,
        ResolutionKind::Included
    );
}

fn assert_duplicate_folder_counts_once(conn: &Connection) {
    conn.execute(
        "INSERT INTO folders(id,account_id,remote_id,name,kind)
        VALUES(4,1,'inbox-2','Inbox 2','inbox')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO message_folders(message_id,folder_id) VALUES(1,4)",
        [],
    )
    .unwrap();
    let count: i64 = conn
        .query_row(
            &format!(
                "SELECT count(*) FROM threads t WHERE {}",
                inbox_eligible_sql()
            ),
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 3,
        "duplicate folder joins must not multiply conversations"
    );
}

#[test]
fn split_projection_duplicates_consent_snooze_and_retained_rows_do_not_grant_membership() {
    let (conn, config) = fixture();
    assert_duplicate_folder_counts_once(&conn);
    assert!(eligible_thread(&conn, 1).unwrap());
    conn.execute("DELETE FROM split_accounts WHERE account_id=1", [])
        .unwrap();
    assert!(!eligible_thread(&conn, 1).unwrap());
    conn.execute("INSERT INTO split_accounts(account_id) VALUES(1)", [])
        .unwrap();
    conn.execute(
        "INSERT INTO outbox(id,account_id,kind,payload,client_token)
        VALUES(1,1,'move','{}','synthetic-snooze')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO snoozes(account_id,thread_remote,until,archive_row,created_at)
        VALUES(1,'same-remote',100,1,1)",
        [],
    )
    .unwrap();
    assert!(!eligible_thread(&conn, 1).unwrap());
    let manual = choice(
        &conn,
        1,
        config.definitions[0].id,
        SplitScope::Conversation,
        Some(RuleDecision::Include),
    );
    assert_eq!(
        resolve_thread(&conn, 1, &[manual]).unwrap()[&config.definitions[0].id].kind,
        ResolutionKind::Excluded
    );
    conn.execute("DELETE FROM snoozes", []).unwrap();
    conn.execute("DELETE FROM split_thread_state WHERE thread_id=1", [])
        .unwrap();
    assert!(
        !eligible_thread(&conn, 1).unwrap(),
        "retained mail cannot recreate consented identity"
    );
}

#[test]
fn split_projection_runtime_and_folder_changes_refresh_without_new_semantic_input() {
    let (conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    for setting in ["ready=0", "enabled=0"] {
        conn.execute(&format!("UPDATE split_runtime SET {setting}"), [])
            .unwrap();
        assert!(!eligible_thread(&conn, 1).unwrap());
        conn.execute("UPDATE split_runtime SET ready=1,enabled=1", [])
            .unwrap();
    }
    conn.execute("UPDATE folders SET kind='archive' WHERE account_id=1", [])
        .unwrap();
    assert_eq!(
        resolve_thread(&conn, 1, &[]).unwrap()[&split].kind,
        ResolutionKind::Excluded
    );
    conn.execute("UPDATE folders SET kind='inbox' WHERE account_id=1", [])
        .unwrap();
    assert_eq!(
        resolve_thread(&conn, 1, &[]).unwrap()[&split].kind,
        ResolutionKind::Included
    );
}

#[test]
fn split_projection_reproject_uses_outer_transaction_and_leaves_counters_to_caller() {
    let (mut conn, config) = fixture();
    let split = config.definitions[0].id;
    prediction(&conn, 1, split);
    let before = dump(&conn);
    {
        let tx = conn.transaction().unwrap();
        reproject(&tx, &[1, 1]).unwrap();
        assert_eq!(
            tx.query_row(
                "SELECT count(*) FROM split_memberships WHERE thread_id=1",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            2
        );
        assert_eq!(
            tx.query_row("SELECT view_revision FROM split_runtime", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        tx.rollback().unwrap();
    }
    assert_eq!(dump(&conn), before, "helper must not autonomously commit");
    let tx = conn.transaction().unwrap();
    reproject(&tx, &[1]).unwrap();
    tx.commit().unwrap();
    let projected: (String,String,bool) = conn.query_row(
        "SELECT kind,source,removal_safe FROM split_memberships WHERE thread_id=1 AND split_id=?1",
        [split.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(projected, ("included".into(), "jev".into(), true));
}

fn save_conversation_choice(conn: &Connection, split: SplitId, decision: RuleDecision) {
    save_choice(
        conn,
        &choice(conn, 1, split, SplitScope::Conversation, Some(decision)),
    );
}

fn move_choices(
    conn: &Connection,
    source: SplitId,
    destination: SplitId,
    scope: SplitScope,
) -> [RuleChange; 2] {
    [
        choice(conn, 1, source, scope, Some(RuleDecision::Exclude)),
        choice(conn, 1, destination, scope, Some(RuleDecision::Include)),
    ]
}

#[test]
fn split_projection_preview_distinct_changed_count_and_specific_selected_outcome_are_readonly() {
    let (conn, config) = fixture();
    let source = config.definitions[0].id;
    let destination = config.definitions[1].id;
    for split in [source, destination] {
        save_conversation_choice(&conn, split, RuleDecision::Exclude);
    }
    let overlay = move_choices(&conn, source, destination, SplitScope::Sender);
    let selected = vec![thread_ref(&conn, 1).unwrap().unwrap()];
    let before = dump(&conn);
    let changes = conn.total_changes();
    conn.pragma_update(None, "query_only", true).unwrap();
    let (affected, outcomes) = route_effects(
        &conn,
        &[1, 3, 3, 2],
        &selected,
        Some(source),
        Some(destination),
        &overlay,
    )
    .unwrap();
    conn.pragma_update(None, "query_only", false).unwrap();
    assert_eq!(conn.total_changes(), changes);
    assert_eq!(dump(&conn), before);
    assert_eq!(
        affected, 1,
        "count only thread 3 once; thread 2 is another account"
    );
    assert_eq!(outcomes.len(), 1);
    assert!(!outcomes[0].requested_effect_applied);
    assert_eq!(
        outcomes[0].destination_resolution.as_ref().unwrap().source,
        ResolutionSource::Conversation
    );
    let expected: BTreeMap<_, _> = [1, 2, 3]
        .into_iter()
        .map(|id| (id, resolve_thread(&conn, id, &overlay).unwrap()))
        .collect();
    for change in &overlay {
        save_choice(&conn, change);
    }
    for (id, expected) in expected {
        assert_eq!(resolve_thread(&conn, id, &[]).unwrap(), expected);
    }
}

#[test]
fn split_projection_two_changed_split_rows_count_once_and_idempotent_choices_count_zero() {
    let (conn, config) = fixture();
    let source = config.definitions[0].id;
    let destination = config.definitions[1].id;
    save_conversation_choice(&conn, source, RuleDecision::Include);
    let overlay = move_choices(&conn, source, destination, SplitScope::Conversation);
    let selected = vec![thread_ref(&conn, 1).unwrap().unwrap()];
    let effects = route_effects(
        &conn,
        &[1, 1],
        &selected,
        Some(source),
        Some(destination),
        &overlay,
    )
    .unwrap();
    assert_eq!(effects.0, 1);
    assert!(effects.1[0].requested_effect_applied);
    for change in &overlay {
        save_choice(&conn, change);
    }
    let effects = route_effects(
        &conn,
        &[1],
        &selected,
        Some(source),
        Some(destination),
        &overlay,
    )
    .unwrap();
    assert_eq!(effects.0, 0);
    assert!(effects.1[0].requested_effect_applied);
}
