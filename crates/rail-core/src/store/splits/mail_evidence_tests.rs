use super::test_support::{answers, evaluation, fixture, prepared, reserved, write};
use super::{DirtyReason, claim, complete, mail_evidence, mark_dirty, prepare, reserve_request};
use crate::splits::MailEvidence;

#[test]
fn split_mail_evidence_is_shared_only_on_the_current_incoming_message() {
    let (mut conn, snapshot) = fixture();
    let mut input = prepared(&conn, 1);
    input.canonical.state = serde_json::json!({"messages":[{"direction":"received"}]});
    write(&mut conn, |tx| prepare(tx, &input));
    let request = evaluation(&snapshot, &input);
    let claimed = write(&mut conn, |tx| claim(tx, &input, &request, 10)).unwrap();
    assert!(claimed.request.collect_mail_evidence);
    reserved(write(&mut conn, |tx| {
        reserve_request(tx, &claimed.lease, "1970-01-01", 10)
    }));
    let mut result = answers(&snapshot);
    result.mail_evidence = Some(MailEvidence::ActiveIncident);
    assert!(write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &result,
        11
    )));
    assert_eq!(
        mail_evidence::for_thread(&conn, &input.thread).unwrap(),
        MailEvidence::ActiveIncident
    );
    let mut unrelated = input.thread.clone();
    unrelated.account_id += 1;
    assert_eq!(
        mail_evidence::for_thread(&conn, &unrelated).unwrap(),
        MailEvidence::Unknown
    );
    write(&mut conn, |tx| {
        mark_dirty(tx, &[input.thread.thread_id], DirtyReason::Semantic)
    });
    assert_eq!(
        mail_evidence::for_thread(&conn, &input.thread).unwrap(),
        MailEvidence::Unknown
    );
    assert!(!write(&mut conn, |tx| complete(
        tx,
        &claimed.lease,
        &result,
        12
    )));
}
