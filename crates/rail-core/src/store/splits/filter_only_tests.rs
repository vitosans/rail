use super::*;
use crate::provider::Relabel;
use crate::provider::mock::envelope;
use crate::store::splits::test_support::{answers, grant, lease, reserved, write};
use crate::store::splits::{
    SplitWrite, begin_reconcile, complete, dispatch_status, due_threads, finish_reconcile,
    reconcile_page, reserve_request,
};
use crate::sync::batch::Batch;

fn local_fixture() -> (Store, SplitSnapshot) {
    let mut store = Store::open_in_memory().unwrap();
    seed(store.conn(), 1, 1);
    seed(store.conn(), 2, 2);
    let mut config = snapshot();
    config.consented_accounts = vec![1];
    grant(store.conn(), &config.consented_accounts);
    config.definitions.truncate(1);
    config.definitions[0].question.clear();
    config.definitions[0].filter = "from:<sender@example.test> is:unread".into();
    store
        .split_write(
            &SplitWrite::Reconcile {
                snapshot: Box::new(config.clone()),
            },
            1,
        )
        .unwrap();
    (store, config)
}

fn assert_mail(store: &Store, split: Option<SplitId>, expected: &[i64]) {
    let scope = &[1, 2];
    assert_view(store.conn(), scope, split, expected);
    let mut actual = page_ids(store, &query(split, scope), PageAt::First);
    actual.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn filter_only_membership_tracks_provider_updates_consent_and_materialized_counts() {
    let (mut store, config) = local_fixture();
    let split = config.definitions[0].id;
    assert_mail(&store, Some(split), &[1]);
    assert_mail(&store, None, &[2]);
    assert_view(store.conn(), &[2], Some(split), &[]);
    assert_view(store.conn(), &[2], None, &[2]);
    let resolved = &resolve_thread(store.conn(), 1, &[]).unwrap()[&split];
    assert_resolution(
        resolved,
        ResolutionKind::Included,
        ResolutionSource::Filter,
        true,
    );
    assert_eq!(resolved.probability, None);
    assert!((0..32).any(|_| !store.count_projection_step().unwrap()));
    assert!(count_projection::read_sql(store.conn()).is_some());
    assert_mail(&store, Some(split), &[1]);

    mark_read_and_sync_unrelated_thread(&mut store);
    assert_mail(&store, Some(split), &[]);
    assert_mail(&store, None, &[1, 2, 3]);
    for id in [1, 3] {
        let resolved = &resolve_thread(store.conn(), id, &[]).unwrap()[&split];
        assert_resolution(
            resolved,
            ResolutionKind::Excluded,
            ResolutionSource::Filter,
            false,
        );
    }

    for (enter, matches) in [(false, &[][..]), (true, &[1][..])] {
        sync_unread_inbox_membership(&mut store, enter);
        assert_mail(&store, Some(split), matches);
        assert_mail(&store, None, &[2, 3]);
    }
    assert!(due_threads(store.conn(), 4, 100).unwrap().is_empty());
    let status = dispatch_status(store.conn(), 4).unwrap();
    assert_eq!(
        (status.pending, status.inflight, status.requests_started),
        (0, 0, 0)
    );
}

fn mark_read_and_sync_unrelated_thread(store: &mut Store) {
    let mut other = envelope("other-message", "other-thread", 1_700_000_001_000);
    other.folders = vec!["inbox".into()];
    store
        .apply(
            &Batch {
                upserts: vec![other],
                relabels: vec![Relabel {
                    remote_id: "1".into(),
                    read: Some(true),
                    ..Relabel::default()
                }],
                ..Batch::new(1)
            },
            2,
        )
        .unwrap();
}

fn sync_unread_inbox_membership(store: &mut Store, enter: bool) {
    let folders = vec!["inbox".to_owned()];
    store
        .apply(
            &Batch {
                relabels: vec![Relabel {
                    remote_id: "1".into(),
                    read: Some(false),
                    add_folders: if enter { folders.clone() } else { vec![] },
                    remove_folders: if enter { vec![] } else { folders },
                    ..Relabel::default()
                }],
                ..Batch::new(1)
            },
            3,
        )
        .unwrap();
}

#[test]
fn mixed_batch_claims_only_the_semantic_question_and_local_match_stays_visible() {
    let (mut store, mut config) = local_fixture();
    let local = config.definitions[0].id;
    let mut semantic = crate::store::splits::test_support::definition();
    semantic.name = "Semantic".into();
    semantic.filter = config.definitions[0].filter.clone();
    let question = semantic.id;
    config.definitions.push(semantic);
    config.revision = ConfigRevision::from_bytes(b"mixed");
    reconcile_config(&mut store.conn, &config);
    let due = due_threads(store.conn(), 5, 100).unwrap();
    assert_eq!(due.iter().map(|t| t.thread_id).collect::<Vec<_>>(), [1]);
    let claimed = lease(&mut store.conn, &config, 1, 5);
    assert_eq!(
        claimed
            .lease
            .question_hashes
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [question]
    );
    assert_eq!(
        claimed.request.questions.keys().collect::<Vec<_>>(),
        [&question.question_id()]
    );
    let budget = reserved(write(&mut store.conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 5)
    }));
    assert_eq!(budget.requests_started, 1);
    assert_mail(&store, Some(local), &[1]);
    assert_mail(&store, Some(question), &[]);
}

#[test]
fn replacing_a_reserved_question_with_a_local_rule_publishes_the_latest_provider_state() {
    let (mut store, mut config) = local_fixture();
    let split = config.definitions[0].id;
    config.definitions[0].question = "Does it need a reply?".into();
    config.revision = ConfigRevision::from_bytes(b"semantic");
    reconcile_config(&mut store.conn, &config);
    let old = lease(&mut store.conn, &config, 1, 5);
    let answer = answers(&config);
    reserved(write(&mut store.conn, |tx| {
        reserve_request(tx, &old.lease, "1970-01-01", 5)
    }));
    config.definitions[0].question.clear();
    config.definitions[0].filter = filter::ExactMatch::Sender("sender@example.test".into())
        .to_filter_text()
        .unwrap();
    config.consented_accounts = vec![1, 2];
    grant(store.conn(), &config.consented_accounts);
    config.revision = ConfigRevision::from_bytes(b"local-for-both");
    let progress = advance_to_publication(&mut store, &config);
    assert_eq!(counts(store.conn(), &[1, 2]).unwrap().splits[&split], None);
    assert!(page_ids(&store, &query(Some(split), &[1, 2]), PageAt::First).is_empty());
    let mut replacement = envelope("1", "same-remote", 1_700_000_000_000);
    replacement.folders = vec!["inbox".into()];
    store
        .apply(
            &Batch {
                upserts: vec![replacement],
                ..Batch::new(1)
            },
            6,
        )
        .unwrap();
    assert!(write(&mut store.conn, |tx| finish_reconcile(tx, &progress.token)).is_none());
    reconcile_config(&mut store.conn, &config);
    assert!(!write(&mut store.conn, |tx| complete(
        tx, &old.lease, &answer, 7
    )));
    assert_mail(&store, Some(split), &[2]);
    assert_mail(&store, None, &[1]);
    assert!(due_threads(store.conn(), 7, 100).unwrap().is_empty());
    assert_eq!(
        dispatch_status(store.conn(), 7).unwrap().requests_started,
        1
    );
}

fn advance_to_publication(
    store: &mut Store,
    config: &SplitSnapshot,
) -> crate::store::splits::ReconcileProgress {
    let mut progress = write(&mut store.conn, |tx| begin_reconcile(tx, config));
    for _ in 0..32 {
        if progress.ready_to_finish {
            break;
        }
        progress = write(&mut store.conn, |tx| reconcile_page(tx, &progress.token));
    }
    assert!(progress.ready_to_finish);
    progress
}
