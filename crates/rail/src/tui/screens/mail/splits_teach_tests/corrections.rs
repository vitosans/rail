use super::*;

pub(super) fn teaching_frame(ui: &SplitUi) -> String {
    snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    })
}

pub(super) fn correction_reply(
    token: UndoToken,
    source: Option<SplitResolution>,
    destination: Option<SplitResolution>,
) -> SplitReply {
    SplitReply::Route(SplitRouteResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: token,
        affected_conversations: 1,
        selected_outcomes: vec![RouteOutcome {
            thread: thread(1),
            source_resolution: source,
            destination_resolution: destination,
            requested_effect_applied: true,
        }],
    })
}

pub(super) fn confirmed_rules(result: SplitResolution) -> SplitRulesListResponse {
    let mut rules = teaching_rules();
    rules.rules_revision = RulesRevision(2);
    rules.view_revision = SplitViewRevision(2);
    rules.resolutions.insert(id(2), result);
    rules
}

pub(super) fn assert_reopened_example(
    snapshot: SplitListResponse,
    rules: SplitRulesListResponse,
    lessons: BTreeMap<SplitId, RuleDecision>,
    saved: bool,
) {
    let mut reopened = SplitUi::new(snapshot, FieldKeys::Readline);
    reopened.open_teach(thread(1), rules, Some(id(2)));
    reopened.set_teach_authority(test_teach_epoch(), lessons, Default::default());
    reopened.key(key(KeyCode::Char('t')));
    assert_eq!(
        teaching_frame(&reopened).contains("f Forget example"),
        saved
    );
    let forget = reopened.key(key(KeyCode::Char('f'))).effect;
    if saved {
        let SplitCommand::TeachApply(request) = forget.unwrap().command else {
            panic!("forget")
        };
        assert_eq!(request.decision, RuleDecision::Exclude);
        assert!(request.forget_example && !request.learn_similar);
    } else {
        assert!(forget.is_none());
        let SplitCommand::TeachApply(request) = reopened
            .key(key(KeyCode::Char('e')))
            .effect
            .unwrap()
            .command
        else {
            panic!("teach existing correction")
        };
        assert!(request.learn_similar);
    }
}

pub(super) fn assert_selected_correction(command: &SplitCommand, include: bool) {
    let SplitCommand::TeachApply(request) = command else {
        panic!("selected conversation choice")
    };
    assert_eq!(request.thread, thread(1));
    assert_eq!(request.split_id, id(2));
    assert_eq!(
        request.decision,
        if include {
            RuleDecision::Include
        } else {
            RuleDecision::Exclude
        }
    );
    assert_eq!(request.expected_epoch, test_teach_epoch());
    assert_eq!(request.expected_revision, listing().revision);
    assert_eq!(request.expected_rules_revision, listing().rules_revision);
}

pub(super) fn assert_published_membership(ui: &SplitUi, include: bool) {
    let frame = teaching_frame(ui);
    assert!(
        frame.contains(if include {
            "Included in Needs reply."
        } else {
            "Excluded from Needs reply."
        }),
        "{frame}"
    );
    assert!(
        frame.contains("You chose this for this conversation.")
            && frame.contains("Jev matched your criterion."),
        "{frame}"
    );
}

pub(super) fn assert_next_split_correction(ui: &mut SplitUi) {
    ui.key(key(KeyCode::Up));
    let next = ui.key(key(KeyCode::Char('e'))).effect.unwrap();
    let SplitCommand::TeachApply(next) = next.command else {
        panic!("second correction")
    };
    assert_eq!(next.split_id, id(1));
    assert_eq!(next.decision, RuleDecision::Exclude);
    assert_eq!(next.thread, thread(1));
    assert_eq!(next.expected_rules_revision, RulesRevision(2));
    assert!(ui.key(key(KeyCode::Esc)).close);
}
