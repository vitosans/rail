use super::*;
use crate::splits::input::{
    BASELINE_QUESTION_TEMPLATE, QuestionTemplate, evaluation_request_with_template,
};

fn claim_template(
    conn: &mut Connection,
    snapshot: &SplitSnapshot,
    thread_id: i64,
    now: i64,
    template: &QuestionTemplate,
) -> LeaseToken {
    let input = prepared(conn, thread_id);
    write(conn, |tx| prepare(tx, &input));
    let request =
        evaluation_request_with_template(&input.canonical, &snapshot.definitions, template)
            .unwrap();
    write(conn, |tx| {
        jobs::claim_with_template(tx, &input, &request, now, template)
    })
    .unwrap()
    .lease
}

pub(super) fn complete_baseline(conn: &mut Connection, snapshot: &SplitSnapshot) -> ThreadRef {
    let lease = claim_template(conn, snapshot, 1, 10, &BASELINE_QUESTION_TEMPLATE);
    reserved(write(conn, |tx| {
        reserve_request(tx, &lease, "1970-01-01", 10)
    }));
    assert!(write(conn, |tx| complete(
        tx,
        &lease,
        &answers(snapshot),
        11
    )));
    lease.thread
}

pub(super) fn complete_upgrade(conn: &mut Connection, snapshot: &SplitSnapshot) -> ThreadRef {
    let alternate: QuestionTemplate = serde_json::from_value(serde_json::json!({
        "version": 2, "task": "Apply the saved criterion.", "context_rule": "Read in order."
    }))
    .unwrap();
    let lease = claim_template(conn, snapshot, 2, 12, &alternate);
    assert_eq!(lease.question_template_version, 2);
    reserved(write(conn, |tx| {
        reserve_request(tx, &lease, "1970-01-01", 12)
    }));
    let mut wrong_producer = lease.clone();
    wrong_producer.question_template_version = 1;
    assert!(!write(conn, |tx| complete(
        tx,
        &wrong_producer,
        &answers(snapshot),
        13
    )));
    // An authentic v2 completion records the wording in the original lease.
    assert!(write(conn, |tx| complete(
        tx,
        &lease,
        &answers(snapshot),
        13
    )));
    lease.thread
}

pub(super) fn assert_versions(
    conn: &Connection,
    thread: &ThreadRef,
    expected_count: usize,
    expected_version: u32,
) {
    let rules = rules_list_with_versions(conn, thread, true).unwrap();
    assert_eq!(rules.question_versions.len(), expected_count);
    assert!(
        rules
            .question_versions
            .values()
            .all(|&version| version == expected_version)
    );
}
