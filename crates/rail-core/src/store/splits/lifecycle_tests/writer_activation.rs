use crate::config::AccountConfig;
use crate::provider::mock::envelope;
use crate::splits::{InputHash, LeaseToken, PreparedInput, SplitSnapshot, canonical_input};
use crate::store::Store;
use crate::store::splits::test_support::{
    answers, evaluation, grant, reserved, seed, snapshot, write,
};
use crate::store::splits::{
    SplitWrite, SplitWriteOutcome, claim, complete, due_threads_for_account, prepare,
    raw_conversation, reserve_request, thread_ref,
};
use crate::sync::batch::Batch;
use crate::test_support::sample_account;

fn activate(store: &mut Store, snapshot: &SplitSnapshot) {
    let mut command = SplitWrite::StartReconcile {
        snapshot: Box::new(snapshot.clone()),
    };
    for _ in 0..100 {
        match store.split_write(&command, 10).unwrap() {
            SplitWriteOutcome::Reconcile(progress) if progress.ready_to_finish => {
                command = SplitWrite::FinishReconcile {
                    token: progress.token,
                };
            }
            SplitWriteOutcome::Reconcile(progress) => {
                command = SplitWrite::ReconcilePage {
                    token: progress.token,
                };
            }
            SplitWriteOutcome::Finished(Some(state)) if state.ready && state.enabled => return,
            _ => panic!("unexpected reconcile outcome"),
        }
    }
    panic!("two-thread reconciliation did not finish");
}

fn sync_message(store: &mut Store, account: i64, subject: &str) {
    let mut message = envelope(&account.to_string(), "same-remote", 1_700_000_000_000);
    message.folders = vec!["inbox".into()];
    message.subject = subject.to_owned();
    let mut batch = Batch::new(account);
    batch.upserts.push(message);
    assert_eq!(store.apply(&batch, 11).unwrap().upserted, 1);
    let stored: String = store
        .conn()
        .query_row("SELECT subject FROM messages WHERE id=?1", [account], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, subject);
}

fn dirty_revision(store: &Store, thread: i64) -> i64 {
    store
        .conn()
        .query_row(
            "SELECT coalesce(max(dirty_revision),0) FROM split_thread_state WHERE thread_id=?1",
            [thread],
            |r| r.get(0),
        )
        .unwrap()
}

fn due(store: &Store, id: i64) -> bool {
    due_threads_for_account(store.conn(), 1, 20, 100)
        .unwrap()
        .iter()
        .any(|thread| thread.thread_id == id)
}

fn prepared_mail(store: &Store, id: i64) -> PreparedInput {
    let thread = thread_ref(store.conn(), id).unwrap().unwrap();
    let raw = raw_conversation(store.conn(), &thread).unwrap();
    PreparedInput {
        canonical: canonical_input(&raw).unwrap(),
        thread,
        anchor: raw.anchor,
        expected_dirty_revision: raw.dirty_revision,
    }
}

fn claim_current_mail(store: &mut Store, scope: &SplitSnapshot, id: i64) -> LeaseToken {
    assert!(due(store, id), "scheduler did not surface thread {id}");
    let input = prepared_mail(store, id);
    let request = evaluation(scope, &input);
    write(&mut store.conn, |tx| {
        assert!(prepare(tx, &input)?);
        claim(tx, &input, &request, 20)
    })
    .expect("current mail must be admissible for a new evaluation")
    .lease
}

fn cache_prior_answer(store: &mut Store, scope: &SplitSnapshot) -> InputHash {
    let lease = claim_current_mail(store, scope, 1);
    reserved(write(&mut store.conn, |tx| {
        reserve_request(tx, &lease, "2026-11-29", 20)
    }));
    assert!(write(&mut store.conn, |tx| {
        complete(tx, &lease, &answers(scope), 21)
    }));
    assert!(!due(store, 1), "answered mail should no longer be due");
    lease.input_hash
}

fn check_catch_up(store: &mut Store, scope: &SplitSnapshot, previous: InputHash) {
    let arrived: i64 = store
        .conn()
        .query_row(
            "SELECT id FROM threads WHERE account_id=1 AND remote_id='new-while-off'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let updated = claim_current_mail(store, scope, 1);
    assert_ne!(updated.input_hash, previous);
    claim_current_mail(store, scope, arrived);
}

fn check_mail_while_inactive(store: &mut Store) {
    // Shadow the installed singleton on this connection. A split read or update by the mail
    // writer now fails even when a zero-row update would normally make it appear harmless.
    store
        .conn()
        .execute_batch("CREATE TEMP VIEW split_runtime AS SELECT * FROM missing_split_runtime")
        .unwrap();
    let account = AccountConfig {
        name: "renamed".into(),
        address: "owner1@example.test".into(),
        ..sample_account()
    };
    assert_eq!(store.sync_account_rows(&[account]).unwrap(), [1]);
    assert_eq!(store.list_accounts().unwrap()[0].name, "renamed");
    sync_message(store, 1, "while inactive");
    let mut arrived = envelope("new", "new-while-off", 1_700_000_001_000);
    arrived.folders = vec!["inbox".into()];
    let mut batch = Batch::new(1);
    batch.upserts.push(arrived);
    assert_eq!(store.apply(&batch, 12).unwrap().upserted, 1);
    store
        .conn()
        .execute_batch("DROP VIEW temp.split_runtime")
        .unwrap();
}

#[test]
fn withdraw_and_suspend_quiesce_mail_writes_until_explicit_reactivation() {
    for command in [SplitWrite::Deactivate, SplitWrite::SuspendProjection] {
        let mut store = Store::open_in_memory().unwrap();
        seed(store.conn(), 1, 1);
        seed(store.conn(), 2, 2);
        let mut scope = snapshot();
        scope.consented_accounts = vec![1];
        grant(store.conn(), &scope.consented_accounts);
        activate(&mut store, &scope);
        let before = dirty_revision(&store, 1);
        sync_message(&mut store, 1, "while active");
        assert!(dirty_revision(&store, 1) > before);
        let unconsented = dirty_revision(&store, 2);
        sync_message(&mut store, 2, "unconsented mail");
        assert_eq!(dirty_revision(&store, 2), unconsented);
        let previous = cache_prior_answer(&mut store, &scope);

        store.split_write(&command, 12).unwrap();
        let before = dirty_revision(&store, 1);
        check_mail_while_inactive(&mut store);
        assert_eq!(dirty_revision(&store, 1), before);

        activate(&mut store, &scope);
        check_catch_up(&mut store, &scope, previous);
        let before = dirty_revision(&store, 1);
        sync_message(&mut store, 1, "after reactivation");
        assert!(dirty_revision(&store, 1) > before);
    }
}

#[test]
fn restarted_writer_waits_for_current_authorization_even_after_an_enabled_run() {
    for reopen_before_activation in [false, true] {
        check_restarted_writer(reopen_before_activation);
    }
}

#[test]
fn unchanged_mail_reuses_its_cached_answer_after_reauthorization() {
    let mut store = Store::open_in_memory().unwrap();
    seed(store.conn(), 1, 1);
    seed(store.conn(), 2, 2);
    let scope = snapshot();
    grant(store.conn(), &scope.consented_accounts);
    activate(&mut store, &scope);
    let previous = cache_prior_answer(&mut store, &scope);
    store.split_write(&SplitWrite::Deactivate, 22).unwrap();
    activate(&mut store, &scope);

    let input = prepared_mail(&store, 1);
    assert_eq!(input.canonical.hash, previous);
    assert!(write(&mut store.conn, |tx| prepare(tx, &input)));
    assert!(!due(&store, 1));
    let request = evaluation(&scope, &input);
    assert!(write(&mut store.conn, |tx| claim(tx, &input, &request, 23)).is_none());
}

#[test]
fn readding_an_account_revalidates_mail_changed_outside_its_grant() {
    let mut store = Store::open_in_memory().unwrap();
    seed(store.conn(), 1, 1);
    seed(store.conn(), 2, 2);
    let scope = snapshot();
    grant(store.conn(), &scope.consented_accounts);
    activate(&mut store, &scope);
    let previous = cache_prior_answer(&mut store, &scope);
    let mut narrowed = scope.clone();
    narrowed.consented_accounts = vec![2];
    grant(store.conn(), &narrowed.consented_accounts);
    narrowed.revision = crate::splits::ConfigRevision::from_bytes(b"second account only");
    activate(&mut store, &narrowed);
    let before = dirty_revision(&store, 1);
    sync_message(&mut store, 1, "updated outside account grant");
    assert_eq!(dirty_revision(&store, 1), before);
    grant(store.conn(), &scope.consented_accounts);
    activate(&mut store, &scope);
    assert_ne!(
        claim_current_mail(&mut store, &scope, 1).input_hash,
        previous
    );
}

fn check_restarted_writer(reopen_before_activation: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut store = Store::open(&path).unwrap();
    seed(store.conn(), 1, 1);
    seed(store.conn(), 2, 2);
    let scope = snapshot();
    grant(store.conn(), &scope.consented_accounts);
    activate(&mut store, &scope);
    let previous = cache_prior_answer(&mut store, &scope);
    drop(store);

    let mut store = Store::open(&path).unwrap();
    let before = dirty_revision(&store, 1);
    check_mail_while_inactive(&mut store);
    assert_eq!(dirty_revision(&store, 1), before);
    if reopen_before_activation {
        drop(store);
        store = Store::open(&path).unwrap();
    }
    activate(&mut store, &scope);
    check_catch_up(&mut store, &scope, previous);
    let before = dirty_revision(&store, 1);
    sync_message(&mut store, 1, "after new authorization");
    assert!(dirty_revision(&store, 1) > before);
}

#[test]
fn failed_invalidation_rolls_back_mail_and_retries_on_the_next_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite");
    let mut store = Store::open(&path).unwrap();
    seed(store.conn(), 1, 1);
    seed(store.conn(), 2, 2);
    grant(store.conn(), &[1, 2]);
    activate(&mut store, &snapshot());
    drop(store);

    let store = Store::open(&path).unwrap();
    store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_invalidation
        BEFORE UPDATE OF tracking ON main.rail_split_schema BEGIN
        SELECT RAISE(ABORT, 'test invalidation failure'); END",
        )
        .unwrap();
    let account = AccountConfig {
        name: "new name".into(),
        address: "owner1@example.test".into(),
        ..sample_account()
    };
    assert!(store.upsert_account(&account).is_err());
    assert_eq!(store.list_accounts().unwrap()[0].name, "account1");
    store
        .conn()
        .execute_batch("DROP TRIGGER temp.reject_invalidation")
        .unwrap();
    assert_eq!(store.upsert_account(&account).unwrap(), 1);
    assert!(!crate::store::splits::mail_tracking_observed(store.conn()).unwrap());
}
