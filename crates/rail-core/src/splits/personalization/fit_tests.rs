use super::*;

#[test]
fn a_fit_without_eligible_human_feedback_leaves_an_empty_model() {
    let empty = BanditModel::fit(&[]);
    assert_eq!(empty.update_count(), 0);
    assert_eq!(empty.encode(), BanditModel::default().encode());
    let demonstration = feedback(
        features(8, SENDER, LESSON),
        RuleDecision::Include,
        HumanReward::Accept,
    );
    let model = BanditModel::fit(&[demonstration]);
    assert_eq!(model.update_count(), 0);
    assert_eq!(model.encode(), empty.encode());
}

fn mixed_feedback(real: &BanditFeedback, foreign: &BanditFeedback) -> [BanditFeedback; 8] {
    use HumanReward::{Accept, Reverse};
    use RuleDecision::{Exclude, Include};
    let unrelated = observed(
        4,
        (
            "Delivery arrival",
            "A box of ceramic bowls arrived at reception this morning.",
        ),
        MailEvidence::Unknown,
    );
    [
        feedback(features(9, SENDER, LESSON), Include, Accept),
        real.clone(),
        feedback(observed(2, DRILL, MailEvidence::Drill), Include, Reverse),
        feedback(
            observed(3, OTHER_DRILL, MailEvidence::Drill),
            Exclude,
            Accept,
        ),
        feedback(real.features.clone(), Include, Reverse),
        feedback(real.features.clone(), Exclude, Reverse),
        feedback(unrelated, Include, Reverse),
        foreign.clone(),
    ]
}

#[test]
fn fitting_keeps_only_eligible_events_for_one_account_up_to_the_limit() {
    let real = feedback(
        observed(1, LESSON, MailEvidence::ActiveIncident),
        RuleDecision::Include,
        HumanReward::Accept,
    );
    let foreign = extract_with_evidence(
        &mail_for("other@example.test", 5, SENDER, LESSON.0, LESSON.1),
        MailEvidence::ActiveIncident,
    )
    .unwrap();
    let foreign = feedback(foreign, RuleDecision::Exclude, HumanReward::Accept);
    let mixed = mixed_feedback(&real, &foreign);
    let full: Vec<_> = mixed
        .iter()
        .cycle()
        .take(MAX_EXAMPLES_PER_SCOPE * 2)
        .cloned()
        .collect();
    let cap = vec![real.clone(); MAX_EXAMPLES_PER_SCOPE];
    for (events, accepted) in [
        (&full[..], MAX_EXAMPLES_PER_SCOPE),
        (&cap[..], MAX_EXAMPLES_PER_SCOPE),
        (&mixed[..], 6),
        (std::slice::from_ref(&foreign), 1),
        (std::slice::from_ref(&real), 1),
    ] {
        let model = BanditModel::fit(events);
        assert_eq!(model.encode(), trained(events).encode());
        assert_eq!(model.update_count(), accepted);
    }
}
