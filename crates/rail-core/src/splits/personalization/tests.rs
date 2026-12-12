use super::*;
use crate::splits::{
    InputCompleteness, PartialReason, RawConversation, RawMessage, ThreadRef, canonical_input,
};
use uuid::Uuid;

#[path = "bandit_tests.rs"]
mod bandit_tests;

const SENDER: &str = "notices@watch.example";
const LESSON: (&str, &str) = (
    "Pager alert INC-4237",
    "Production checkout is failing. Requests are timing out. Page the on-call engineer.",
);
const INCIDENT: (&str, &str) = (
    "Immediate intervention needed",
    "The live database is unreachable. Customers cannot complete purchases. Investigate urgently.",
);

pub(super) fn mail(id: i64, sender: &str, subject: &str, body: &str) -> CanonicalInput {
    mail_for("reader@example.test", id, sender, subject, body)
}

fn mail_for(owner: &str, id: i64, sender: &str, subject: &str, body: &str) -> CanonicalInput {
    canonical_input(&RawConversation {
        thread: ThreadRef {
            account_id: 1,
            account_address: owner.into(),
            thread_id: id,
            remote_thread_id: format!("thread-{id}"),
            incarnation: Uuid::from_u128(id as u128),
        },
        dirty_revision: 1,
        owner: owner.into(),
        anchor: None,
        messages: vec![RawMessage {
            remote_id: format!("message-{id}"),
            local_id: id,
            from_raw: sender.into(),
            to_raw: owner.into(),
            cc_raw: String::new(),
            subject: subject.into(),
            date: Some(1_700_000_000 + id),
            internal_date: (1_700_000_000 + id) * 1000,
            snippet: None,
            body_text: Some(body.into()),
            body_fetched: true,
            is_draft: false,
        }],
    })
    .unwrap()
}

fn features(id: i64, sender: &str, text: (&str, &str)) -> Features {
    extract(&mail(id, sender, text.0, text.1)).unwrap()
}

#[test]
fn one_lesson_transfers_both_choices_across_identifiers_and_distinct_incident_wording() {
    let lesson = features(1, SENDER, LESSON);
    let repeat = features(2, SENDER, ("Pager alert INC-9528", LESSON.1));
    let unseen = features(3, "noc@different.example", INCIDENT);
    for decision in [RuleDecision::Include, RuleDecision::Exclude] {
        let examples = [(decision, lesson.clone())];
        assert_eq!(decide(&repeat, &examples), Some(decision));
        assert_eq!(decide(&unseen, &examples), None);
        for filing in ["Mail I want in my inbox", "Conversations for my watch list"] {
            assert_eq!(for_split(&unseen, &examples, filing), Some(decision));
        }
        for restricted in ["Mail I want in my payroll folder", "News about my watch"] {
            assert_eq!(for_split(&unseen, &examples, restricted), None);
        }
        assert_eq!(
            for_split(
                &unseen,
                &examples,
                "Active operational incidents requiring attention"
            ),
            Some(decision)
        );
    }
    assert_eq!(decide(&unseen, &[]), None);
    let opposing = [
        (RuleDecision::Include, lesson),
        (RuleDecision::Exclude, repeat),
    ];
    assert_eq!(
        for_split(&unseen, &opposing, "Active operational incidents"),
        None
    );
}

fn for_split(
    query: &Features,
    examples: &[(RuleDecision, Features)],
    criterion: &str,
) -> Option<RuleDecision> {
    decide_for_criterion(query, examples, criterion, "reader@example.test")
}

#[test]
fn an_absence_of_service_is_different_from_an_absence_of_incidents() {
    let lesson = features(1, SENDER, LESSON);
    let cases = [
        (
            "Public terminals are down",
            "Our ticketing system is failing. Page the duty engineer immediately.",
            true,
        ),
        (
            "Production interruption",
            "No transactions can complete. The payment service needs immediate intervention.",
            true,
        ),
        (
            "Production update",
            "No transactions were affected. The payment service is healthy and no response is needed.",
            false,
        ),
        (
            "Payment service alert",
            "No transactions can be delayed under our new service agreement. The on-call team will review its targets today.",
            false,
        ),
        (
            "Training exercise",
            "No transactions can complete. The checkout service is down during this simulated incident.",
            false,
        ),
    ];
    for (subject, body, active) in cases {
        let query = features(2, SENDER, (subject, body));
        for choice in [RuleDecision::Include, RuleDecision::Exclude] {
            assert_eq!(
                for_split(
                    &query,
                    &[(choice, lesson.clone())],
                    "Mail I want in my inbox"
                ),
                active.then_some(choice),
                "{subject}"
            );
        }
    }
}

#[test]
fn same_sender_decoys_historical_and_simulated_alerts_do_not_inherit_either_choice() {
    let lesson = features(1, SENDER, LESSON);
    for (subject, body) in [
        (
            "November newsletter",
            "Read our newsletter on checkout errors. Learn how engineers investigate an unreachable database.",
        ),
        (
            "New community calendars",
            "Meet the team at our annual open house.",
        ),
        (
            "Pager alert INC-9528",
            "Resolved. Production checkout is healthy. Requests are succeeding.",
        ),
        (
            "Pager alert INC-9001",
            "This is a simulation. Production checkout is failing. Requests are timing out. Page the on-call engineer.",
        ),
    ] {
        let query = features(2, SENDER, (subject, body));
        for decision in [RuleDecision::Include, RuleDecision::Exclude] {
            assert_eq!(
                for_split(
                    &query,
                    &[(decision, lesson.clone())],
                    "Current operational incidents"
                ),
                None,
                "{subject}"
            );
        }
    }
}

#[test]
fn mention_of_operational_vocabulary_needs_evidence_of_a_current_incident() {
    let lesson = features(1, SENDER, LESSON);
    for (subject, body) in [
        (
            "Incident response reference",
            "Production outage, customer requests and database errors are common glossary headings.",
        ),
        (
            "Architecture notes",
            "Last week the service was down and customers experienced timeouts. We gathered the findings.",
        ),
        (
            "Critical gateway outage",
            "Visit our resource center for more information.",
        ),
        (
            "Meet the authors",
            "Learn how to investigate a failing production deployment and support customers.",
        ),
    ] {
        let predicted = extract(&mail(2, SENDER, subject, body)).and_then(|query| {
            for_split(
                &query,
                &[(RuleDecision::Include, lesson.clone())],
                "Operational incidents",
            )
        });
        assert_eq!(predicted, None, "{subject}");
    }
}

fn checkout_incident_examples() -> [Features; 4] {
    let lesson = features(
        1,
        SENDER,
        (
            "Incident 742: live checkout unavailable",
            "Customers cannot place orders. The on-call engineer has been paged. Restore service now.",
        ),
    );
    let warehouse = features(
        2,
        SENDER,
        (
            "Warehouse: backup replication stalled",
            "The production warehouse is currently unavailable. Backup jobs are timing out. An engineer was paged.",
        ),
    );
    let checkout = features(
        3,
        "support@payments.example",
        (
            "Urgent checkout intervention",
            "The checkout gateway is down. Requests are failing for shoppers. Investigate immediately.",
        ),
    );
    let near_copy = features(
        4,
        SENDER,
        (
            "Incident 752: live warehouse unavailable",
            "Customers cannot place orders. The on-call engineer has been paged. Restore service now.",
        ),
    );
    [lesson, warehouse, checkout, near_copy]
}

#[test]
fn a_named_subject_in_the_criterion_constrains_transfer_across_operational_alerts() {
    let [lesson, warehouse, checkout, near_copy] = checkout_incident_examples();
    for label in [RuleDecision::Include, RuleDecision::Exclude] {
        let examples = [(label, lesson.clone())];
        assert_eq!(
            for_split(&warehouse, &examples, "Operational incidents"),
            Some(label)
        );
        assert_eq!(
            for_split(
                &warehouse,
                &examples,
                "Operational incidents affecting checkout"
            ),
            None
        );
        assert_eq!(
            for_split(
                &near_copy,
                &examples,
                "Operational incidents affecting checkout"
            ),
            None
        );
        assert_eq!(
            for_split(
                &checkout,
                &examples,
                "Operational incidents affecting checkout"
            ),
            Some(label)
        );
        for text in [
            (
                "Learn incident response with our new course",
                "See how production teams respond when the database is down and customers cannot place orders. Register for our class today.",
            ),
            (
                "Documentation update: checkout incident response",
                "If the production checkout becomes unavailable and customers cannot place orders, page the on-call engineer.",
            ),
        ] {
            let query = features(5, SENDER, text);
            assert_eq!(for_split(&query, &examples, "Operational incidents"), None);
            assert_eq!(for_split(&query, &examples, "Checkout incidents"), None);
        }
    }
}

#[test]
fn personal_filing_question_keeps_the_named_scope_and_discards_preference_language() {
    let lesson = features(
        1,
        SENDER,
        (
            "Checkout outage INC-4001",
            "Production checkout is down. Customer requests are failing. On-call response is required to restore service.",
        ),
    );
    let arrival = features(
        2,
        "duty@other.example.test",
        (
            "Purchases unavailable",
            "Shoppers cannot complete purchases. The payment gateway is unavailable. Page an engineer immediately to mitigate the outage.",
        ),
    );
    for label in [RuleDecision::Include, RuleDecision::Exclude] {
        let examples = [(label, lesson.clone())];
        assert_eq!(
            for_split(
                &arrival,
                &examples,
                "Do I want this conversation in Operations?"
            ),
            Some(label)
        );
        assert_eq!(
            for_split(
                &arrival,
                &examples,
                "Does this conversation belong in Operations?"
            ),
            Some(label)
        );
        assert_eq!(
            for_split(
                &arrival,
                &examples,
                "Do I want this conversation in Warehouse Operations?"
            ),
            None
        );
    }
}

#[test]
fn current_observations_and_mitigation_transfer_while_hypothetical_observations_abstain() {
    let lesson = features(
        1,
        SENDER,
        (
            "Incident 742: live checkout unavailable",
            "Customers cannot place orders. The on-call engineer has been paged. Restore service now.",
        ),
    );
    let current = features(
        2,
        "dispatch@noc.example",
        (
            "Production API failing in Europe",
            "Users are receiving errors. Responders are mitigating the outage.",
        ),
    );
    let hypothetical = features(
        3,
        SENDER,
        (
            "Production API troubleshooting",
            "If users are receiving errors and responders are mitigating an outage, record the steps here.",
        ),
    );
    for label in [RuleDecision::Include, RuleDecision::Exclude] {
        let examples = [(label, lesson.clone())];
        assert_eq!(
            for_split(&current, &examples, "Live operational incidents"),
            Some(label)
        );
        assert_eq!(
            for_split(&hypothetical, &examples, "Live operational incidents"),
            None
        );
    }
}

#[test]
fn persisted_decision_identifies_a_supporting_lesson_after_checking_all_opposition() {
    let query = features(1, SENDER, LESSON);
    let other = features(
        3,
        SENDER,
        (
            "Fall selections",
            "Seasonal pottery classes start Wednesday.",
        ),
    );
    let mut examples = vec![
        (RuleDecision::Exclude, other),
        (RuleDecision::Include, query.clone()),
    ];
    let vote = |examples: &[_]| {
        decide_for_criterion_with_witness(
            &query,
            examples,
            "Operational incidents",
            "reader@example.test",
        )
    };
    assert_eq!(vote(&examples), Some((RuleDecision::Include, 1)));
    examples.push((RuleDecision::Include, query.clone()));
    assert_eq!(vote(&examples), Some((RuleDecision::Include, 1)));
    examples.push((RuleDecision::Exclude, query.clone()));
    assert_eq!(vote(&examples), None);
}

#[test]
fn scoped_comparison_examines_the_final_example_and_abstains_on_disagreement() {
    let query = features(1, SENDER, LESSON);
    let mut examples = vec![(RuleDecision::Exclude, query.clone()); MAX_EXAMPLES_PER_SCOPE];
    assert_eq!(decide(&query, &examples), Some(RuleDecision::Exclude));
    examples.last_mut().unwrap().0 = RuleDecision::Include;
    assert_eq!(decide(&query, &examples), None);
    examples.reverse();
    assert_eq!(decide(&query, &examples), None);
}

#[test]
fn ordinary_recurring_templates_transfer_but_reversed_facts_and_weak_overlap_abstain() {
    let body = "Your advance payment for the pottery course has been received.";
    let lesson = features(1, SENDER, ("Class reservation 19371", body));
    let confirmed = features(
        2,
        "classes@studio.example",
        ("Class reservation 83722", body),
    );
    let denied = features(
        3,
        SENDER,
        (
            "Class reservation 72310",
            "Your advance payment for the pottery course has not been received.",
        ),
    );
    let unrelated = features(
        4,
        SENDER,
        (
            "Course pottery",
            "Enjoy the prize winners at the summer exhibition.",
        ),
    );
    let examples = [(RuleDecision::Include, lesson)];
    assert_eq!(decide(&confirmed, &examples), Some(RuleDecision::Include));
    assert_eq!(decide(&denied, &examples), None);
    assert_eq!(decide(&unrelated, &examples), None);
}

#[test]
fn partial_quoted_missing_and_outgoing_evidence_abstains() {
    let mut input = mail(1, SENDER, LESSON.0, LESSON.1);
    input.completeness = InputCompleteness::partial([PartialReason::BodyTruncated]);
    assert!(extract(&input).is_none());
    for body in [
        "",
        "Thanks!\n> Production checkout is failing. Page the on-call engineer.",
        "Thanks!\nOn Monday someone wrote:\nProduction checkout is failing.",
        "FYI\n-----Original Message-----\nProduction checkout is failing.",
    ] {
        assert!(extract(&mail(2, SENDER, "Re: Pager alert", body)).is_none());
    }
    assert!(extract(&mail(3, "reader@example.test", LESSON.0, LESSON.1)).is_none());
}

#[test]
fn signature_is_bounded_private_and_rejects_malformed_bytes_and_excess_scope() {
    let words: Vec<_> = (b'a'..=b'z')
        .flat_map(|a| (b'a'..=b'f').map(move |b| format!("word{}{}", char::from(a), char::from(b))))
        .collect();
    let long = words.join(" ");
    let first = features(1, SENDER, ("Design vocabulary", &long));
    let encoded = first.encode();
    assert_eq!(encoded.len(), MAX_TERMS * 8);
    assert!(Features::decode(&encoded).is_some_and(|decoded| decoded == first));
    let mut legacy = encoded.clone();
    legacy[1] = 1;
    assert_eq!(Features::decode(&legacy).unwrap().encode(), legacy);
    assert!(!encoded.windows(4).any(|bytes| bytes == b"word"));
    for malformed in [
        vec![],
        vec![0; 7],
        vec![0; 24],
        vec![0; 520],
        {
            let mut unknown = encoded.clone();
            unknown[0] ^= 0x80;
            unknown
        },
        {
            let mut duplicate = encoded.clone();
            let term = duplicate[8..16].to_vec();
            duplicate[16..24].copy_from_slice(&term);
            duplicate
        },
    ] {
        assert!(Features::decode(&malformed).is_none());
    }
    let query = features(2, SENDER, INCIDENT);
    let examples = vec![(RuleDecision::Include, query.clone()); MAX_EXAMPLES_PER_SCOPE + 1];
    assert_eq!(decide(&query, &examples), None);
}

#[test]
fn quantities_and_addresses_discarded_from_features_cannot_establish_criterion_predicates() {
    let lesson = features(
        1,
        SENDER,
        (
            "Receipt 7891",
            "Your pottery class payment of $220 was received.",
        ),
    );
    let query = features(
        2,
        SENDER,
        (
            "Receipt 4352",
            "Your pottery class payment of $12 was received.",
        ),
    );
    let examples = [(RuleDecision::Include, lesson)];
    assert_eq!(decide(&query, &examples), Some(RuleDecision::Include));
    for criterion in [
        "Receipts above $100",
        "Receipts over 100 dollars",
        "Receipts from accounts@example.test",
    ] {
        assert_eq!(for_split(&query, &examples, criterion), None);
    }
}

#[test]
fn addresses_links_quoted_history_and_recipient_headers_supply_no_matching_terms() {
    let first = features(
        1,
        "a@host.example",
        (
            "Class reservation 1234",
            "Bring carving tools. Contact a@host.example or https://one.example/support.\n> old unrelated incident.",
        ),
    );
    let second = features(
        2,
        "b@vendor.example",
        (
            "Class reservation 8951",
            "Bring carving tools. Contact b@vendor.example or https://other.example/tickets.\n> another private quote.",
        ),
    );
    assert!(first == second);
}
