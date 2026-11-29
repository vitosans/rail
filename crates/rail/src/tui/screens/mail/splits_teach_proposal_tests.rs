use super::*;

fn proposal(action: SplitTeachAction, source: SplitTeachProposalSource) -> SplitTeachProposal {
    SplitTeachProposal {
        action,
        source,
        token: ConfigRevision::from_bytes(b"captured input and target"),
        model_version: 7,
    }
}

fn dialog(offer: &SplitTeachProposal, thread: ThreadRef, filing: SplitResolution) -> SplitUi {
    let mut ui = teaching();
    let mut rules = teaching_rules();
    rules.resolutions.insert(id(2), filing);
    ui.open_teach(thread, rules, Some(id(2)));
    ui.set_teach_authority(
        test_teach_epoch(),
        BTreeMap::new(),
        [(id(2), offer.clone())].into(),
    );
    ui.key(key(KeyCode::Char('t')));
    ui
}

fn screen(ui: &SplitUi, width: u16, height: u16, icons: Icons) -> String {
    snapshot(width, height, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), icons)
    })
}

fn pending() -> SplitResolution {
    resolution(ResolutionKind::Pending, ResolutionSource::None)
}

#[test]
fn split_teach_feedback_binds_each_key_to_the_rendered_local_action() {
    use SplitTeachAction::{Exclude, Include};
    for action in [Include, Exclude] {
        let offer = proposal(action, SplitTeachProposalSource::Learned);
        let (name, opposite) = if action == Include {
            ("Include", "Exclude")
        } else {
            ("Exclude", "Include")
        };
        for (code, feedback) in [
            (KeyCode::Enter, SplitTeachFeedback::Accept),
            (KeyCode::Char('r'), SplitTeachFeedback::Reject),
            (KeyCode::Char('i'), SplitTeachFeedback::CorrectInclude),
            (KeyCode::Char('e'), SplitTeachFeedback::CorrectExclude),
        ] {
            let mut ui = dialog(&offer, thread(1), pending());
            let frame = screen(&ui, 90, 24, Icons::Ascii);
            for text in [
                "Needs reply",
                "reader@example.test",
                &format!("Local suggestion: {name}"),
                "Local model v7",
                &format!("Enter Accept {name}"),
                &format!("r Choose {opposite}"),
            ] {
                assert!(frame.contains(text), "{text}\n{frame}");
            }
            let command = ui.key(key(code)).effect.unwrap().command;
            assert_eq!(command.method(), "split.teach.feedback");
            let SplitCommand::TeachFeedback(request) = command else {
                panic!("expected feedback");
            };
            assert_eq!(request.thread, thread(1));
            assert_eq!(request.split_id, id(2));
            assert_eq!(request.expected_revision, ui.snapshot.revision);
            assert_eq!(request.expected_rules_revision, ui.snapshot.rules_revision);
            assert_eq!(request.expected_epoch, test_teach_epoch());
            assert_eq!(request.proposal, offer);
            assert_eq!(request.feedback, feedback);
        }
    }
}

#[test]
fn split_teach_practice_requires_opt_in_and_a_visible_trial() {
    let offer = proposal(
        SplitTeachAction::Exclude,
        SplitTeachProposalSource::Practice,
    );
    let mut ui = dialog(&offer, thread(1), pending());
    let before = screen(&ui, 40, 12, Icons::Ascii);
    assert!(
        before.contains("No local suggestion.") && before.contains("p Try a practice suggestion"),
        "{before}"
    );
    assert!(
        !before.contains("Practice suggestion:") && !before.contains("Enter Accept"),
        "{before}"
    );
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    assert!(ui.key(key(KeyCode::Char('r'))).effect.is_none());
    assert!(ui.key(key(KeyCode::Char('p'))).effect.is_none());
    assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
    let trial = screen(&ui, 40, 12, Icons::Unicode);
    assert!(
        trial.contains("Practice suggestion: Exclude") && trial.contains("Trial filing"),
        "{trial}"
    );
    assert!(
        trial.contains("Enter Accept Exclude") && trial.contains("r Choose Include"),
        "{trial}"
    );
    let command = ui.key(key(KeyCode::Char('r'))).effect.unwrap().command;
    assert!(matches!(command, SplitCommand::TeachFeedback(req)
        if req.feedback == SplitTeachFeedback::Reject && req.proposal == offer));
}

#[test]
fn split_teach_unpresented_or_clipped_proposals_leave_explicit_filing_available() {
    let offer = proposal(SplitTeachAction::Include, SplitTeachProposalSource::Learned);
    for paint in [false, true] {
        let mut target = thread(1);
        target.account_address = format!("{}@example.test", "reader.".repeat(20));
        let mut ui = dialog(&offer, target, pending());
        if paint {
            let frame = screen(&ui, 40, 7, Icons::Ascii);
            assert!(!frame.contains("Enter Accept"), "{frame}");
            assert!(frame.contains("i Teach Include"), "{frame}");
        }
        assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
        assert!(ui.key(key(KeyCode::Char('r'))).effect.is_none());
        let command = ui.key(key(KeyCode::Char('e'))).effect.unwrap().command;
        assert!(matches!(command, SplitCommand::TeachApply(req)
            if req.learn_similar && req.decision == RuleDecision::Exclude));
    }
}

#[test]
fn split_teach_changed_input_version_action_or_removed_proposal_never_trains() {
    let original = proposal(SplitTeachAction::Include, SplitTeachProposalSource::Learned);
    let mut changed_input = original.clone();
    changed_input.token = ConfigRevision::from_bytes(b"edited thread");
    let mut changed_version = original.clone();
    changed_version.model_version += 1;
    let mut changed_action = original.clone();
    changed_action.action = SplitTeachAction::Exclude;
    for replacement in [
        Some(changed_input),
        Some(changed_version),
        Some(changed_action),
        None,
    ] {
        let mut ui = dialog(&original, thread(1), pending());
        assert!(screen(&ui, 90, 24, Icons::Ascii).contains("Enter Accept Include"));
        ui.set_teach_authority(
            test_teach_epoch(),
            BTreeMap::new(),
            replacement
                .into_iter()
                .map(|value| (id(2), value))
                .collect(),
        );
        for code in [KeyCode::Enter, KeyCode::Char('r'), KeyCode::Char('e')] {
            assert!(ui.key(key(code)).effect.is_none());
        }
        let stale = screen(&ui, 90, 24, Icons::Ascii);
        assert!(
            stale.contains("choices changed") && !stale.contains("Enter Accept"),
            "{stale}"
        );
    }
}

#[test]
fn split_teach_keeps_manual_rules_and_abstaining_rows_explicit() {
    for source in [
        ResolutionSource::Conversation,
        ResolutionSource::Sender,
        ResolutionSource::Domain,
        ResolutionSource::Filter,
        ResolutionSource::None,
    ] {
        let action = if source == ResolutionSource::None {
            SplitTeachAction::Abstain
        } else {
            SplitTeachAction::Include
        };
        let offer = proposal(action, SplitTeachProposalSource::Learned);
        let mut ui = dialog(
            &offer,
            thread(1),
            resolution(ResolutionKind::Excluded, source),
        );
        let frame = screen(&ui, 90, 24, Icons::Ascii);
        assert!(
            frame.contains("No local suggestion.") && !frame.contains("Enter Accept"),
            "{frame}"
        );
        assert!(ui.key(key(KeyCode::Enter)).effect.is_none());
        assert!(ui.key(key(KeyCode::Char('r'))).effect.is_none());
        ui.key(key(KeyCode::Esc));
        let command = ui.key(key(KeyCode::Char('i'))).effect.unwrap().command;
        assert!(matches!(command, SplitCommand::TeachApply(req) if !req.learn_similar));
    }
}

#[test]
fn split_teach_local_proposal_confirmation_snapshots() {
    let offer = proposal(SplitTeachAction::Exclude, SplitTeachProposalSource::Learned);
    let ui = dialog(&offer, thread(1), pending());
    for (icons, name) in [(Icons::Ascii, "ascii"), (Icons::Unicode, "unicode")] {
        for (width, height) in [
            (0, 0),
            (0, 3),
            (1, 1),
            (1, 3),
            (3, 1),
            (40, 12),
            (90, 24),
            (150, 40),
        ] {
            let frame = screen(&ui, width, height, icons);
            if width >= 40 {
                assert!(
                    frame.contains("Local suggestion: Exclude")
                        && frame.contains("Enter Accept Exclude"),
                    "{frame}"
                );
                insta::assert_snapshot!(format!("split_proposal_{name}_{width}x{height}"), frame);
            }
        }
    }
}

#[test]
fn split_teach_keeps_navigation_responsive_and_only_acknowledges_saved_feedback() {
    let offer = proposal(
        SplitTeachAction::Include,
        SplitTeachProposalSource::CurrentFiling,
    );
    let mut ui = dialog(
        &offer,
        thread(1),
        resolution(ResolutionKind::Included, ResolutionSource::Model),
    );
    let frame = screen(&ui, 90, 24, Icons::Ascii);
    assert!(frame.contains("Based on the current filing."), "{frame}");
    let request = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let saving = screen(&ui, 90, 24, Icons::Ascii);
    assert!(
        saving.contains("Saving your feedback") && !saving.contains("Feedback saved."),
        "{saving}"
    );
    assert!(ui.key(key(KeyCode::Up)).effect.is_none());
    let moved = screen(&ui, 90, 24, Icons::Ascii);
    assert!(
        moved.contains("> Included  Billing")
            || moved
                .lines()
                .any(|row| row.contains("> Included") && row.contains("Billing")),
        "{moved}"
    );
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    let included = resolution(ResolutionKind::Included, ResolutionSource::Conversation);
    let answer = correction_reply(UndoToken::new(), None, Some(included));
    let outcome = ui.finish(request.ticket, Ok(answer));
    assert_eq!(
        outcome.notice.unwrap().text,
        "Feedback saved. Local learning queued."
    );
    assert!(outcome.effect.is_some());
    let queued = screen(&ui, 90, 24, Icons::Ascii);
    assert!(
        queued.contains("Feedback saved. Local learning queued."),
        "{queued}"
    );
    assert!(!queued.contains("Learning applied"), "{queued}");
}
