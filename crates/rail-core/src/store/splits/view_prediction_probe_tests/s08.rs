//! Small real writer-boundary scenarios; provider calls and performance remain separate.
use super::*;
use crate::ops::Action;
use crate::provider::Body;
use crate::store::StoreError;
use crate::store::drafts::{DraftKind, DraftSaved, DraftWrite};
use crate::store::outbox::{NewAction, OutboxOutcome, OutboxState, OutboxWrite};
use crate::store::snoozes::{SnoozeNew, SnoozeState};
use crate::sync::WriterHandle;
use crate::sync::batch::Batch;
use fixture::{Pair, SCOPES, signature};
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::runtime::Runtime;

#[derive(Clone, Copy)]
struct Expected {
    eligible: u8,
    included: u8,
    removed: u8,
    ready: bool,
}

fn expected(eligible: u8, current: u8) -> Expected {
    Expected {
        eligible,
        included: current,
        removed: current,
        ready: true,
    }
}

fn ids(accounts: &[i64], mask: u8) -> BTreeSet<i64> {
    [1, 2, 1]
        .into_iter()
        .enumerate()
        .filter(|(i, account)| accounts.contains(account) && mask & (1_u8 << *i) != 0)
        .map(|(i, _)| i64::try_from(i + 1).unwrap())
        .collect()
}

fn counts_expected(
    config: &SplitSnapshot,
    accounts: &[i64],
    state: Expected,
) -> Result<SplitCounts> {
    let size = |mask| u64::try_from(ids(accounts, mask).len()).unwrap();
    Ok(SplitCounts {
        unsorted: Some(size(state.eligible & !state.removed)),
        splits: config
            .definitions
            .iter()
            .map(|d| {
                (
                    d.id,
                    state.ready.then_some(size(state.eligible & state.included)),
                )
            })
            .collect(),
    })
}

fn check_scope(
    reader: &Store,
    config: &SplitSnapshot,
    arm: usize,
    accounts: &[i64],
    state: Expected,
) {
    let wanted = counts_expected(config, accounts, state);
    let actual = if arm == 0 {
        counts(&reader.conn, accounts)
    } else {
        candidate_counts(&reader.conn, accounts)
    };
    assert!(actual == wanted, "S08 count mismatch for arm {arm}");
    assert!(
        fixture::list_oracle(&reader.conn, accounts) == wanted,
        "S08 list oracle mismatch for arm {arm}"
    );
    assert_eq!(
        fixture::set(&reader.conn, accounts, None),
        Ok(ids(accounts, state.eligible & !state.removed))
    );
    for definition in &config.definitions {
        assert_eq!(
            fixture::set(&reader.conn, accounts, Some(definition.id)),
            Ok(ids(accounts, state.eligible & state.included))
        );
    }
}

fn committed(pair: &Pair, arm: usize, label: &str, state: Expected) -> usize {
    assert!(pair.stores[arm].conn.is_autocommit());
    let reader = Store::open_reader(&pair.paths[arm]).unwrap();
    assert!(reader.conn.is_autocommit());
    let before = signature(&reader.conn);
    before.assert_same_contents(&signature(&pair.stores[arm].conn));
    assert_eq!(runtime(&reader.conn).unwrap().ready, state.ready);
    for accounts in SCOPES {
        check_scope(&reader, &pair.config, arm, accounts, state);
    }
    assert_eq!(signature(&reader.conn), before);
    assert!(reader.conn.is_autocommit());
    drop(reader);
    println!("prediction_probe_s08 case={label} arm={arm} scopes=7 fresh_reader=true");
    SCOPES.len()
}

fn rows(conn: &Connection, sql: &str) -> Vec<Vec<String>> {
    let mut statement = conn.prepare(sql).unwrap();
    let width = statement.column_count();
    statement
        .query_map([], |row| {
            (0..width)
                .map(|i| Ok(fixture::value(row.get_ref(i)?)))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn cached(conn: &Connection) -> [Vec<Vec<String>>; 2] {
    [
        rows(conn, "SELECT * FROM split_thread_state ORDER BY thread_id"),
        rows(
            conn,
            "SELECT * FROM split_predictions ORDER BY thread_id,split_id",
        ),
    ]
}

fn revisions(conn: &Connection) -> Vec<(i64, i64, i64)> {
    conn.prepare(
        "SELECT thread_id,dirty_revision,prepared_revision
         FROM split_thread_state ORDER BY thread_id",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn queued(pair: &Pair, scenario: fn(&Runtime, &WriterHandle, &Pair, usize) -> usize) -> usize {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut checks = 0;
    for (arm, path) in pair.paths.iter().enumerate() {
        let (writer, task) = crate::sync::spawn_writer(path).unwrap();
        runtime.block_on(pair.resume_writer(&writer));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scenario(&runtime, &writer, pair, arm)
        }));
        drop(writer);
        assert!(runtime.block_on(task.finish(Duration::from_secs(5))));
        checks += result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }
    checks
}

fn rejected_batch(
    runtime: &Runtime,
    writer: &WriterHandle,
    pair: &Pair,
    arm: usize,
    batch: &Batch,
) {
    let before = signature(&pair.stores[arm].conn);
    let mut rejected = batch.clone();
    rejected.poison = true;
    let error = runtime.block_on(writer.write(rejected)).unwrap_err();
    assert_eq!(error.class, ErrorClass::Permanent);
    assert!(pair.stores[arm].conn.is_autocommit());
    before.assert_same_contents(&signature(&pair.stores[arm].conn));
}

fn body_batch(text: &str, at: i64) -> Batch {
    Batch {
        bodies: vec![(
            "same-message".into(),
            Body {
                text: text.into(),
                ..Body::default()
            },
        )],
        at: Some(at),
        ..Batch::new(1)
    }
}

fn bodies(runtime: &Runtime, writer: &WriterHandle, pair: &Pair, arm: usize) -> usize {
    let conn = &pair.stores[arm].conn;
    let original = cached(conn);
    let mut checks = committed(pair, arm, "body-before", expected(7, 7));
    let identical = body_batch("body", 40);
    rejected_batch(runtime, writer, pair, arm, &identical);
    runtime.block_on(writer.write(identical)).unwrap();
    assert_eq!(cached(conn), original);
    checks += committed(pair, arm, "body-identical", expected(7, 7));
    let changed = body_batch("changed synthetic body", 41);
    rejected_batch(runtime, writer, pair, arm, &changed);
    checks += committed(pair, arm, "body-poison", expected(7, 7));
    runtime.block_on(writer.write(changed)).unwrap();
    assert_eq!(revisions(conn), vec![(1, 2, 1), (2, 1, 1), (3, 1, 1)]);
    assert_eq!(cached(conn)[1], original[1]);
    let actual: Vec<(i64, String)> = conn
        .prepare("SELECT account_id,body_text FROM messages WHERE id IN(1,2) ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        actual,
        vec![(1, "changed synthetic body".into()), (2, "body".into())]
    );
    checks + committed(pair, arm, "body-changed", expected(7, 6))
}

pub(super) fn run() -> usize {
    let pair = Pair::for_mail_writes();
    pair.both("UPDATE messages SET remote_id='same-message' WHERE id IN(1,2)");
    let checks = queued(&pair, bodies) + queued(&deletion_pair(), deletions);
    checks + sends() + snoozes()
}

fn deletion_pair() -> Pair {
    let pair = Pair::for_mail_writes();
    pair.both(
        "UPDATE messages SET remote_id='same-message' WHERE id IN(2,3);
         INSERT INTO messages(id,account_id,thread_id,remote_id,from_json,to_json,
           date,internal_date,snippet,body_text,body_fetched_at)
         SELECT 4,account_id,thread_id,'second',from_json,to_json,date,
           internal_date,snippet,body_text,body_fetched_at FROM messages WHERE id=3;
         INSERT INTO message_folders(message_id,folder_id) VALUES(4,1);
         INSERT INTO split_jobs(thread_id,state,input_hash) VALUES(3,'queued','old-job');
         INSERT INTO split_rules(id,account_id,split_id,scope,subject,thread_id,
           decision,revision,updated_at)
         SELECT printf('00000000-0000-4000-8000-%012d',position+1),1,id,
           'conversation','remote3',3,'cleared',1,1 FROM split_definitions;",
    );
    pair
}

fn deletions(runtime: &Runtime, writer: &WriterHandle, pair: &Pair, arm: usize) -> usize {
    let conn = &pair.stores[arm].conn;
    let old = incarnation(conn);
    assert_eq!(
        rows(conn, "SELECT thread_id FROM split_jobs"),
        vec![vec!["I3"]]
    );
    assert_eq!(
        rows(conn, "SELECT id FROM split_rules").len(),
        pair.config.definitions.len()
    );
    let mut checks = committed(pair, arm, "delete-before", expected(7, 7));
    checks += delete_batches(runtime, writer, pair, arm);
    assert_deleted(conn);
    assert_eq!(
        rows(
            conn,
            "SELECT account_id FROM messages WHERE remote_id='same-message'"
        ),
        vec![vec!["I2"]]
    );
    checks + reuse_thread(runtime, writer, pair, arm, &old)
}

fn delete_batches(runtime: &Runtime, writer: &WriterHandle, pair: &Pair, arm: usize) -> usize {
    let mut checks = 0;
    for (remote, state) in [("same-message", expected(7, 3)), ("second", expected(3, 3))] {
        let batch = Batch {
            deletes: vec![remote.into()],
            at: Some(50),
            ..Batch::new(1)
        };
        rejected_batch(runtime, writer, pair, arm, &batch);
        let outcome = runtime.block_on(writer.write(batch)).unwrap();
        assert_eq!(outcome.deleted, 1);
        checks += committed(pair, arm, remote, state);
    }
    checks
}

fn assert_deleted(conn: &Connection) {
    for table in [
        "threads",
        "split_thread_state",
        "split_predictions",
        "split_memberships",
        "split_rules",
        "split_jobs",
    ] {
        let key = if table == "threads" {
            "id"
        } else {
            "thread_id"
        };
        assert!(rows(conn, &format!("SELECT * FROM {table} WHERE {key}=3")).is_empty());
    }
}

fn incarnation(conn: &Connection) -> String {
    conn.query_row(
        "SELECT incarnation FROM split_thread_state WHERE thread_id=3",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn reuse_thread(
    runtime: &Runtime,
    writer: &WriterHandle,
    pair: &Pair,
    arm: usize,
    old: &str,
) -> usize {
    let mut envelope = crate::provider::mock::envelope("reused-message", "reused-thread", 2000);
    envelope.folders = vec!["inbox".into()];
    let batch = Batch {
        upserts: vec![envelope],
        at: Some(51),
        ..Batch::new(1)
    };
    rejected_batch(runtime, writer, pair, arm, &batch);
    assert_eq!(runtime.block_on(writer.write(batch)).unwrap().upserted, 1);
    let conn = &pair.stores[arm].conn;
    assert_ne!(incarnation(conn), old);
    let remote: String = conn
        .query_row("SELECT remote_id FROM threads WHERE id=3", [], |r| r.get(0))
        .unwrap();
    assert_eq!(remote, "reused-thread");
    for table in ["split_predictions", "split_rules"] {
        assert!(rows(conn, &format!("SELECT * FROM {table} WHERE thread_id=3")).is_empty());
    }
    assert!(
        rows(
            conn,
            "SELECT * FROM split_jobs WHERE thread_id=3 AND input_hash='old-job'"
        )
        .is_empty()
    );
    assert!(
        rows(
            conn,
            "SELECT * FROM split_memberships WHERE thread_id=3
        AND (kind='included' OR removal_safe<>0)"
        )
        .is_empty()
    );
    committed(pair, arm, "delete-rowid-reuse", expected(7, 3))
}

fn rejected_outbox(
    pair: &mut Pair,
    arm: usize,
    write: &OutboxWrite,
    at: i64,
    trigger: &str,
    state: Expected,
) -> usize {
    let store = &mut pair.stores[arm];
    assert!(store.conn.is_autocommit());
    let before = signature(&store.conn);
    store
        .conn
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER s08_late {trigger}
             BEGIN SELECT RAISE(ABORT,'s08-late'); END"
        ))
        .unwrap();
    let error = store.outbox_write(write, at).unwrap_err();
    assert_late_error(error);
    assert!(store.conn.is_autocommit());
    before.assert_same_contents(&signature(&store.conn));
    store
        .conn
        .execute_batch("DROP TRIGGER temp.s08_late")
        .unwrap();
    assert!(
        rows(
            &store.conn,
            "SELECT name FROM sqlite_temp_schema WHERE name='s08_late'"
        )
        .is_empty()
    );
    committed(pair, arm, "late-outbox-rollback", state)
}

fn assert_late_error(error: StoreError) {
    assert_eq!(error.class(), ErrorClass::Permanent);
    let StoreError::Sqlite(rusqlite::Error::SqliteFailure(code, Some(message))) = error else {
        panic!("expected the exact test-local late SQLite failure")
    };
    assert_eq!(code.code, rusqlite::ErrorCode::ConstraintViolation);
    assert_eq!(message, "s08-late");
}

fn draft() -> DraftWrite {
    DraftWrite {
        id: None,
        account_id: 1,
        kind: DraftKind::Reply,
        thread_id: Some(1),
        remote_thread_id: Some("same-remote".into()),
        in_reply_to: None,
        references: None,
        to: vec![],
        cc: vec![],
        bcc: vec![],
        subject: "Synthetic S08".into(),
        body: "Synthetic local reply".into(),
        attachments: vec![],
        message_id: "s08-send@example.test".into(),
        source_remote_id: Some("same-message".into()),
    }
}

fn save_and_enqueue(pair: &mut Pair, arm: usize) -> (i64, i64, usize) {
    let save = OutboxWrite::DraftSave {
        write: Box::new(draft()),
        client_token: "s08-draft".into(),
    };
    let OutboxOutcome::DraftSaved(DraftSaved::Saved(draft)) =
        pair.stores[arm].outbox_write(&save, 50).unwrap()
    else {
        panic!("draft save must create the real draft")
    };
    let mut checks = committed(pair, arm, "send-draft-save", expected(7, 7));
    let enqueue = OutboxWrite::Enqueue(NewAction {
        account_id: 1,
        action: Action::Send { draft },
        threads: vec![],
        not_before: 51,
        client_token: "s08-send".into(),
    });
    let OutboxOutcome::Enqueued { rows, applied } =
        pair.stores[arm].outbox_write(&enqueue, 50).unwrap()
    else {
        panic!("send must be enqueued")
    };
    assert_eq!((rows.len(), applied), (1, 1));
    checks += committed(pair, arm, "send-enqueue", expected(7, 7));
    (draft, rows[0], checks)
}

fn claim(store: &mut Store, id: i64, at: i64, action: &Action) {
    let OutboxOutcome::Claimed(Some(row)) = store
        .outbox_write(&OutboxWrite::Claim { account_id: 1 }, at)
        .unwrap()
    else {
        panic!("expected the real due outbox row")
    };
    assert_eq!(
        (row.id, row.account_id, row.state),
        (id, 1, OutboxState::Inflight)
    );
    assert_eq!(&row.action, action);
}

fn send_attempt(pair: &mut Pair, arm: usize, draft: i64, send: i64) -> usize {
    claim(&mut pair.stores[arm], send, 51, &Action::Send { draft });
    let mut checks = committed(pair, arm, "send-claim", expected(7, 7));
    let write = OutboxWrite::DraftSendAttempted {
        draft,
        remote: Some(crate::provider::DraftIds {
            draft_id: "s08-provider-draft".into(),
            message_id: "s08-provider-message".into(),
        }),
        listed: vec![],
    };
    assert_eq!(
        pair.stores[arm].outbox_write(&write, 52).unwrap(),
        OutboxOutcome::Done
    );
    let saved = pair.stores[arm].draft(draft).unwrap().unwrap();
    assert_eq!((saved.account_id, saved.thread_id), (1, Some(1)));
    assert_eq!(saved.source_remote_id.as_deref(), Some("same-message"));
    assert_eq!(saved.remote_draft_id.as_deref(), Some("s08-provider-draft"));
    checks += committed(pair, arm, "send-attempt-recorded", expected(7, 7));
    checks
}

fn sent_state(store: &Store, draft: i64, send: i64, consumed: bool) {
    assert!(store.draft(draft).unwrap().is_none());
    assert!(store.outbox_row(send).unwrap().is_none());
    assert_eq!(
        revisions(&store.conn),
        vec![(1, 2, 1), (2, 1, 1), (3, 1, 1)]
    );
    if consumed {
        assert!(rows(&store.conn, "SELECT * FROM outbox").is_empty());
    } else {
        let (account, payload, due, state): (i64, String, i64, String) = store
            .conn
            .query_row(
                "SELECT account_id,payload,not_before,state FROM outbox",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((account, due, state.as_str()), (1, 53, "pending"));
        assert_eq!(rows(&store.conn, "SELECT id FROM outbox").len(), 1);
        assert_eq!(
            serde_json::from_str::<Action>(&payload).unwrap(),
            Action::DeleteDraft {
                draft,
                remote_draft_id: "s08-provider-draft".into()
            }
        );
    }
}

fn sends() -> usize {
    let mut checks = 0;
    for consumed in [false, true] {
        let mut pair = Pair::for_mail_writes();
        pair.both("UPDATE messages SET remote_id='same-message' WHERE id IN(1,2)");
        for arm in 0..2 {
            let original = cached(&pair.stores[arm].conn);
            let (draft, send, prepared) = save_and_enqueue(&mut pair, arm);
            checks += prepared + send_attempt(&mut pair, arm, draft, send);
            assert_eq!(cached(&pair.stores[arm].conn), original);
            checks += complete_send(&mut pair, arm, draft, send, consumed);
            assert_eq!(cached(&pair.stores[arm].conn)[1], original[1]);
        }
    }
    checks
}

fn complete_send(pair: &mut Pair, arm: usize, draft: i64, send: i64, consumed: bool) -> usize {
    let write = OutboxWrite::Complete {
        id: send,
        draft_consumed: consumed,
    };
    let trigger = format!(
        "AFTER DELETE ON main.outbox WHEN OLD.id={send}
         AND NOT EXISTS(SELECT 1 FROM drafts WHERE id={draft})
         AND NOT EXISTS(SELECT 1 FROM outbox WHERE id={send})"
    );
    let checks = rejected_outbox(pair, arm, &write, 53, &trigger, expected(7, 7));
    assert_eq!(
        pair.stores[arm].outbox_write(&write, 53).unwrap(),
        OutboxOutcome::Done
    );
    sent_state(&pair.stores[arm], draft, send, consumed);
    checks + committed(pair, arm, "send-complete", expected(7, 6))
}

fn snooze_start(pair: &mut Pair, arm: usize) -> (i64, usize) {
    let write = OutboxWrite::Snooze(SnoozeNew {
        account_id: 1,
        threads: vec![1, 2, 1],
        until: 90,
        not_before: 60,
        client_token: "s08-snooze".into(),
    });
    let trigger = "AFTER INSERT ON main.snoozes WHEN NEW.account_id=1
        AND NEW.thread_remote='same-remote' AND NEW.archive_row IS NOT NULL
        AND EXISTS(SELECT 1 FROM outbox WHERE id=NEW.archive_row)
        AND NOT EXISTS(SELECT 1 FROM message_folders WHERE message_id=1 AND folder_id=1)";
    let mut checks = rejected_outbox(pair, arm, &write, 59, trigger, expected(7, 7));
    let OutboxOutcome::Snoozed { rows, snoozed } =
        pair.stores[arm].outbox_write(&write, 59).unwrap()
    else {
        panic!("snooze must commit its archive")
    };
    assert_eq!((rows.len(), snoozed), (1, 1));
    snooze_state(&pair.stores[arm], SnoozeState::Pending, None, vec![]);
    checks += committed(pair, arm, "snooze-pending", expected(6, 6));
    (rows[0], checks)
}

fn snooze_archive(pair: &mut Pair, arm: usize, archive: i64) -> usize {
    assert_eq!(
        pair.stores[arm]
            .outbox_write(&OutboxWrite::Claim { account_id: 1 }, 59)
            .unwrap(),
        OutboxOutcome::Claimed(None)
    );
    claim(&mut pair.stores[arm], archive, 60, &Action::Archive {});
    let mut checks = committed(pair, arm, "snooze-archive-claim", expected(6, 6));
    let write = OutboxWrite::Complete {
        id: archive,
        draft_consumed: false,
    };
    let trigger = format!(
        "AFTER DELETE ON main.outbox WHEN OLD.id={archive}
         AND EXISTS(SELECT 1 FROM snoozes s JOIN snooze_messages sm ON sm.snooze_id=s.id
           WHERE s.account_id=1 AND s.thread_remote='same-remote'
           AND s.archive_row IS NULL AND sm.message_remote='same-message')"
    );
    checks += rejected_outbox(pair, arm, &write, 61, &trigger, expected(6, 6));
    assert_eq!(
        pair.stores[arm].outbox_write(&write, 61).unwrap(),
        OutboxOutcome::Done
    );
    snooze_state(
        &pair.stores[arm],
        SnoozeState::Active,
        None,
        vec!["same-message"],
    );
    assert!(pair.stores[arm].outbox_row(archive).unwrap().is_none());
    checks + committed(pair, arm, "snooze-active", expected(6, 6))
}

fn before_due(pair: &mut Pair, arm: usize) -> usize {
    for (account_id, at) in [(1, 89), (2, 100)] {
        let before = signature(&pair.stores[arm].conn);
        assert_eq!(
            pair.stores[arm]
                .outbox_write(&OutboxWrite::Wake { account_id }, at)
                .unwrap(),
            OutboxOutcome::Woke { threads: vec![] }
        );
        before.assert_same_contents(&signature(&pair.stores[arm].conn));
    }
    committed(
        pair,
        arm,
        "snooze-before-due-and-other-account",
        expected(6, 6),
    )
}

fn snooze_state(store: &Store, state: SnoozeState, at: Option<i64>, messages: Vec<&str>) {
    let snooze = store.snooze_of_thread(1).unwrap().unwrap();
    assert_eq!(
        (snooze.state, snooze.until, snooze.woken_at),
        (state, 90, at)
    );
    assert_eq!(snooze.messages, messages);
    assert_eq!(store.snooze_of_thread(2).unwrap(), None);
}

fn returned(store: &Store, at: i64) {
    snooze_state(store, SnoozeState::Woken, Some(at), vec!["same-message"]);
    let pending: Vec<_> = store
        .pending_for(&[1, 2])
        .unwrap()
        .into_iter()
        .map(|row| (row.account_id, row.action, row.thread_ids, row.not_before))
        .collect();
    assert_eq!(
        pending,
        vec![
            (
                1,
                Action::Unsnooze {
                    messages: vec!["same-message".into()]
                },
                vec![1],
                at
            ),
            (1, Action::Read { on: false }, vec![1], at),
        ]
    );
}

fn snooze_return(pair: &mut Pair, arm: usize, due: bool) -> usize {
    let (write, at, outcome) = if due {
        (
            OutboxWrite::Wake { account_id: 1 },
            90,
            OutboxOutcome::Woke { threads: vec![1] },
        )
    } else {
        (
            OutboxWrite::Unsnooze {
                account_id: 1,
                threads: vec![1, 2, 1],
            },
            70,
            OutboxOutcome::Unsnoozed { returned: 1 },
        )
    };
    let trigger = format!(
        "AFTER UPDATE OF woken_at ON main.snoozes WHEN NEW.account_id=1
         AND NEW.thread_remote='same-remote' AND OLD.woken_at IS NULL AND NEW.woken_at={at}
         AND (SELECT count(*) FROM outbox WHERE account_id=1 AND state='pending')=2
         AND EXISTS(SELECT 1 FROM message_folders WHERE message_id=1 AND folder_id=1)"
    );
    let mut checks = rejected_outbox(pair, arm, &write, at, &trigger, expected(6, 6));
    assert_eq!(pair.stores[arm].outbox_write(&write, at).unwrap(), outcome);
    returned(&pair.stores[arm], at);
    let label = if due {
        "snooze-due-wake"
    } else {
        "snooze-unsnooze"
    };
    checks += committed(pair, arm, label, expected(7, 7));
    checks
}

fn snoozes() -> usize {
    let mut checks = 0;
    for due in [false, true] {
        let mut pair = Pair::for_mail_writes();
        pair.both("UPDATE messages SET remote_id='same-message' WHERE id IN(1,2)");
        for arm in 0..2 {
            let original = cached(&pair.stores[arm].conn);
            let (archive, started) = snooze_start(&mut pair, arm);
            checks += started + snooze_archive(&mut pair, arm, archive);
            assert_eq!(cached(&pair.stores[arm].conn), original);
            if due {
                checks += before_due(&mut pair, arm);
            }
            checks += snooze_return(&mut pair, arm, due);
            assert_eq!(cached(&pair.stores[arm].conn), original);
        }
    }
    checks
}
