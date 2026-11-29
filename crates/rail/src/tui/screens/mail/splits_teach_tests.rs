use super::*;
use crate::tui::screens::mail::splits::{TeachUndo, test_teach_epoch, test_teach_reply};

#[path = "splits_teach_tests/corrections.rs"]
mod corrections;
use corrections::{
    assert_next_split_correction, assert_published_membership, assert_reopened_example,
    assert_selected_correction, confirmed_rules, correction_reply, teaching_frame,
};

#[path = "splits_teach_proposal_tests.rs"]
mod proposal;

fn resolution(kind: ResolutionKind, source: ResolutionSource) -> SplitResolution {
    SplitResolution {
        kind,
        source,
        probability: None,
        removal_safe: false,
    }
}

#[test]
fn split_teach_displays_the_producing_question_only_for_jev_decisions() {
    let mut rules = rules();
    rules.resolutions.insert(
        id(1),
        resolution(ResolutionKind::Included, ResolutionSource::Jev),
    );
    rules.resolutions.insert(
        id(2),
        resolution(ResolutionKind::Excluded, ResolutionSource::Conversation),
    );
    rules.question_versions.insert(id(1), 2);
    // A conversation override can arrive before the next rules refresh.
    rules.question_versions.insert(id(2), 3);
    let mut ui = SplitUi::new(listing(), FieldKeys::Readline);
    ui.open_teach(thread(1), rules, Some(id(1)));
    ui.set_teach_epoch(test_teach_epoch());
    let screen = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(screen.contains("Question v2."), "{screen}");
    assert!(!screen.contains("Question v3."), "{screen}");
    assert!(
        screen.contains("You chose this for this conversation."),
        "{screen}"
    );
}

fn teaching_rules() -> SplitRulesListResponse {
    let mut rules = rules();
    rules.resolutions.insert(
        id(1),
        resolution(ResolutionKind::Included, ResolutionSource::Jev),
    );
    rules.resolutions.insert(
        id(2),
        resolution(ResolutionKind::Pending, ResolutionSource::None),
    );
    rules
}

fn teaching() -> SplitUi {
    let mut list = listing();
    list.definitions[1].question = "Is a reply requested?".into();
    let mut ui = SplitUi::new(list, FieldKeys::Readline);
    ui.open_teach(thread(1), teaching_rules(), Some(id(2)));
    ui.set_teach_epoch(test_teach_epoch());
    ui.set_teach_subject(Some("April receipt".into()));
    ui
}

#[test]
fn split_teach_sizes_the_dialog_to_its_content_and_names_both_scopes() {
    let ui = teaching();
    for (width, height) in [(90, 24), (150, 40)] {
        for icons in [Icons::Ascii, Icons::Unicode] {
            let page = snapshot(width, height, |frame| {
                ui.view(frame, frame.area(), &Theme::default(), icons);
            });
            for label in [
                "Account: reader@example.test",
                "i Include once",
                "e Exclude once",
                "t Teach similar mail",
            ] {
                assert!(page.contains(label), "{label}\n{page}");
            }
            let (box_width, box_height) = fitted_box_size(&page);
            assert!(box_width < 80 && box_height <= 16, "{page}");
        }
    }
}

#[test]
fn split_teach_example_requires_an_explicit_choice_for_the_captured_split() {
    for (ch, decision) in [('i', RuleDecision::Include), ('e', RuleDecision::Exclude)] {
        let mut ui = teaching();
        assert!(ui.key(key(KeyCode::Char('t'))).effect.is_none());
        ui.key(key(KeyCode::Up));
        let dialog = snapshot(40, 12, |frame| {
            ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
        });
        for label in [
            "Teach similar mail",
            "reader@example.test",
            "Needs reply",
            "Esc Back",
        ] {
            assert!(dialog.contains(label), "{label}\n{dialog}");
        }
        let effect = ui.key(key(KeyCode::Char(ch))).effect.unwrap();
        let SplitCommand::TeachApply(request) = effect.command else {
            panic!("expected selected teach operation")
        };
        assert_eq!(request.thread, thread(1));
        assert_eq!(request.split_id, id(2));
        assert_eq!(request.decision, decision);
        assert!(request.learn_similar && !request.forget_example);
    }
}

#[test]
fn split_teach_cancel_returns_to_the_same_one_conversation_choice() {
    let mut ui = teaching();
    ui.key(key(KeyCode::Char('t')));
    let canceled = ui.key(key(KeyCode::Esc));
    assert!(!canceled.close && canceled.effect.is_none());
    let SplitCommand::TeachApply(request) = ui.key(key(KeyCode::Char('i'))).effect.unwrap().command
    else {
        panic!("expected selected teach operation")
    };
    assert_eq!(request.split_id, id(2));
    assert!(!request.learn_similar && !request.forget_example);
}

#[test]
fn split_teach_shows_personal_source_without_attributing_it_to_jev() {
    let mut rules = teaching_rules();
    rules.resolutions.insert(
        id(2),
        resolution(ResolutionKind::Excluded, ResolutionSource::Personal),
    );
    rules.question_versions.insert(id(2), 17);
    let mut ui = teaching();
    ui.open_teach(thread(1), rules, Some(id(2)));
    ui.set_teach_epoch(test_teach_epoch());
    let frame = snapshot(90, 24, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("A local example for this account and split excludes it."),
        "{frame}"
    );
    assert!(!frame.contains("Question v17"), "{frame}");
}

#[test]
fn split_teach_example_reports_exact_readback_and_can_forget_after_reopening() {
    for saved in [false, true] {
        let mut ui = teaching();
        ui.key(key(KeyCode::Char('t')));
        let request = ui.key(key(KeyCode::Char('e'))).effect.unwrap();
        let excluded = resolution(ResolutionKind::Excluded, ResolutionSource::Conversation);
        let answer = correction_reply(UndoToken::new(), Some(excluded.clone()), None);
        let read = ui.finish(request.ticket, Ok(answer)).effect.unwrap();
        assert!(!teaching_frame(&ui).contains("Local example saved."));
        let rules = confirmed_rules(excluded);
        let lessons: BTreeMap<_, _> = saved
            .then_some((id(2), RuleDecision::Exclude))
            .into_iter()
            .collect();
        let readback = SplitTeachReadResponse {
            thread: thread(1),
            rules: rules.clone(),
            epoch: test_teach_epoch(),
            lessons: lessons.clone(),
            proposals: Default::default(),
        };
        ui.finish(read.ticket, Ok(SplitReply::TeachRead(readback)));
        let screen_after = teaching_frame(&ui);
        assert!(
            screen_after.contains(if saved {
                "Local example saved."
            } else {
                "No example saved."
            }),
            "{screen_after}"
        );
        // Opening a fresh dialog gets lesson state from the daemon, independent of this UI's Undo.
        assert_reopened_example(ui.snapshot.clone(), rules, lessons, saved);
    }
}

#[test]
fn split_teach_forget_keeps_a_later_opposite_conversation_decision() {
    let mut rules = teaching_rules();
    rules.resolutions.insert(
        id(2),
        resolution(ResolutionKind::Excluded, ResolutionSource::Conversation),
    );
    let mut ui = teaching();
    ui.open_teach(thread(1), rules, Some(id(2)));
    ui.set_teach_authority(
        test_teach_epoch(),
        [(id(2), RuleDecision::Include)].into(),
        Default::default(),
    );
    ui.key(key(KeyCode::Char('t')));
    let frame = snapshot(40, 12, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("Saved example: Include") && frame.contains("f Forget example"),
        "{frame}"
    );
    let SplitCommand::TeachApply(request) = ui.key(key(KeyCode::Char('f'))).effect.unwrap().command
    else {
        panic!("forget")
    };
    // A forget-only request carries the displayed lesson's polarity. Its
    // reply contains no route outcome and cannot assert a conversation rule.
    assert_eq!(request.decision, RuleDecision::Include);
    assert!(request.forget_example && !request.learn_similar);
}

#[test]
fn split_teach_can_forget_without_a_conversation_rule_or_route_outcome() {
    let mut rules = teaching_rules();
    rules.resolutions.remove(&id(2));
    let mut ui = teaching();
    ui.open_teach(thread(1), rules.clone(), Some(id(2)));
    ui.set_teach_authority(
        test_teach_epoch(),
        [(id(2), RuleDecision::Include)].into(),
        Default::default(),
    );
    ui.key(key(KeyCode::Char('t')));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let forget = ui.key(key(KeyCode::Char('f'))).effect.unwrap();
    let SplitCommand::TeachApply(request) = &forget.command else {
        panic!("forget")
    };
    assert!(request.forget_example && !request.learn_similar);
    let mut answer = SplitRouteResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: UndoToken::new(),
        affected_conversations: 1,
        selected_outcomes: Vec::new(),
    };
    assert!(!crate::tui::data::splits_link::valid_teach_commit(
        request, &answer
    ));
    answer.affected_conversations = 0;
    let read = ui
        .finish(forget.ticket, Ok(SplitReply::Route(answer)))
        .effect
        .unwrap();
    rules.view_revision = SplitViewRevision(2);
    rules.rules_revision = RulesRevision(2);
    ui.finish(read.ticket, Ok(test_teach_reply(thread(1), rules)));
    let frame = snapshot(90, 24, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("Local example forgotten.") && !frame.contains("Included in Needs reply."),
        "{frame}"
    );
}

#[test]
fn split_teach_failure_never_confirms_a_saved_example() {
    let mut ui = teaching();
    ui.key(key(KeyCode::Char('t')));
    let submit = ui.key(key(KeyCode::Char('i'))).effect.unwrap();
    let failed = ui.command_failed(submit.ticket, Some(SplitErrorCode::Conflict), "");
    assert!(failed.notice.is_none());
    let frame = snapshot(90, 24, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("Close and reopen Teach me.") && !frame.contains("Local example saved."),
        "{frame}"
    );
}

#[test]
fn split_teach_confirmation_cannot_follow_a_changed_criterion() {
    let mut ui = teaching();
    ui.key(key(KeyCode::Char('t')));
    let mut changed = ui.snapshot.clone();
    changed.revision = ConfigRevision::from_bytes(b"changed criterion");
    changed.definitions[1].question = "Is this a new criterion?".into();
    ui.refresh(changed);
    let read = ui.refresh_teach().unwrap();
    let mut rules = teaching_rules();
    rules.revision = ui.snapshot.revision.clone();
    ui.finish(read.ticket, Ok(test_teach_reply(thread(1), rules)));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let frame = snapshot(40, 12, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("choices changed")
            && frame.contains("Esc Back")
            && !frame.contains("i Teach"),
        "{frame}"
    );
    assert!(!ui.key(key(KeyCode::Esc)).close);
    ui.key(key(KeyCode::Char('t')));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_some());
}

#[test]
fn split_teach_example_confirmation_snapshots() {
    let mut ui = teaching();
    ui.key(key(KeyCode::Char('t')));
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (w, h) in [
            (0, 0),
            (0, 3),
            (1, 1),
            (1, 3),
            (3, 1),
            (40, 12),
            (90, 24),
            (150, 40),
        ] {
            let frame = snapshot(w, h, |f| ui.view(f, f.area(), &Theme::default(), icons));
            if w >= 40 {
                for label in [
                    "reader@example.test",
                    "Needs reply",
                    "similar mail",
                    "arrives.",
                    "i Teach Include",
                    "e Teach Exclude",
                    "Esc Back",
                ] {
                    assert!(frame.contains(label), "{w}x{h} {label}\n{frame}");
                }
                let icons = match icons {
                    Icons::Ascii => "ascii",
                    Icons::Unicode => "unicode",
                };
                insta::assert_snapshot!(format!("split_example_{icons}_{w}x{h}"), frame);
            }
        }
    }
}

#[test]
fn split_teach_only_confirms_undo_alongside_its_published_membership() {
    let mut ui = teaching();
    let frame = |ui: &SplitUi| {
        snapshot(90, 24, |frame| {
            ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
        })
    };
    ui.observe_revisions(SplitViewRevision(2), RulesRevision(2));
    ui.teach_undo_committed(RulesRevision(2), None);
    let before = frame(&ui);
    assert!(
        before.contains("Undo saved") && !before.contains("Split choices restored"),
        "{before}"
    );
    let read = ui.refresh_teach().unwrap();
    for ch in ['i', 'e'] {
        assert!(ui.key(key(KeyCode::Char(ch))).effect.is_none());
    }
    let mut current = rules();
    current.rules_revision = RulesRevision(2);
    current.view_revision = SplitViewRevision(2);
    current.resolutions.insert(
        id(2),
        resolution(ResolutionKind::Included, ResolutionSource::Filter),
    );
    ui.finish(read.ticket, Ok(test_teach_reply(thread(1), current)));
    let restored = frame(&ui);
    assert!(
        restored.contains("Split choices restored.")
            && restored.lines().any(|line| line.contains("> Included")
                && line.contains(&ui.snapshot.definitions[1].name)),
        "{restored}"
    );
    ui.observe_revisions(SplitViewRevision(3), RulesRevision(3));
    assert!(
        !frame(&ui).contains("Split choices restored."),
        "a newer choice supersedes the Undo confirmation"
    );
}

#[test]
fn split_teach_undo_displays_the_example_that_was_actually_restored() {
    for (restored, label) in [
        (None, "No example saved for this split."),
        (Some(RuleDecision::Include), "Saved example: Include."),
        (Some(RuleDecision::Exclude), "Saved example: Exclude."),
    ] {
        let mut ui = teaching();
        ui.observe_revisions(SplitViewRevision(2), RulesRevision(2));
        ui.teach_undo_committed(RulesRevision(2), Some(id(2)));
        let read = ui.refresh_teach().unwrap();
        let mut rules = teaching_rules();
        rules.rules_revision = RulesRevision(2);
        rules.view_revision = SplitViewRevision(2);
        let reply = SplitTeachReadResponse {
            proposals: Default::default(),
            thread: thread(1),
            rules,
            epoch: test_teach_epoch(),
            lessons: restored
                .map(|decision| (id(2), decision))
                .into_iter()
                .collect(),
        };
        ui.finish(read.ticket, Ok(SplitReply::TeachRead(reply)));
        let frame = snapshot(90, 24, |f| {
            ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
        });
        assert!(
            frame.contains("Split choices restored.") && frame.contains(label),
            "{frame}"
        );
    }
}

#[test]
fn split_teach_corrections_target_one_split_and_keep_the_conversation_open() {
    for (keycode, include) in [('i', true), ('e', false)] {
        let mut ui = teaching();
        let effect = ui.key(key(KeyCode::Char(keycode))).effect.unwrap();
        assert_selected_correction(&effect.command, include);
        assert!(
            ui.key(key(KeyCode::Char(keycode))).effect.is_none(),
            "single flight"
        );
        let kind = if include {
            ResolutionKind::Included
        } else {
            ResolutionKind::Excluded
        };
        let result = resolution(kind, ResolutionSource::Conversation);
        let token = UndoToken::new();
        let answer = correction_reply(
            token,
            (!include).then(|| result.clone()),
            include.then(|| result.clone()),
        );
        let outcome = ui.finish(effect.ticket, Ok(answer));
        assert_eq!(outcome.notice.unwrap().undo_token, Some(token));
        assert!(!outcome.close);
        assert_eq!(ui.page(), Page::Teach);
        let read = outcome
            .effect
            .expect("commit refreshes authority before reusing it");
        assert!(ui.key(key(KeyCode::Char(keycode))).effect.is_none());
        ui.finish(
            read.ticket,
            Ok(test_teach_reply(thread(1), confirmed_rules(result))),
        );
        assert_published_membership(&ui, include);
        assert!(
            ui.key(key(KeyCode::Char(keycode))).effect.is_none(),
            "a repeat keeps the original Undo"
        );
        assert_next_split_correction(&mut ui);
    }
}

#[test]
fn split_teach_sorting_read_cannot_drop_a_named_answer_or_retarget_a_removed_split() {
    let mut ui = teaching();
    ui.observe_changed(SplitViewRevision(2));
    ui.refresh_view();
    let read = ui.refresh_teach().unwrap();
    let answer = ui.key(key(KeyCode::Char('e'))).effect.unwrap();
    assert!(matches!(answer.command, SplitCommand::TeachApply(ref req) if req.split_id == id(2)));
    ui.finish(read.ticket, Ok(test_teach_reply(thread(1), rules())));
    assert!(ui.is_busy(), "retired read cannot displace the write");
    ui.finish(answer.ticket, Err(SplitErrorCode::Conflict));
    let mut changed = listing();
    changed.definitions[1] = definition(3, "Replacement");
    changed.revision = ConfigRevision::from_bytes(b"new split");
    changed.rules_revision = RulesRevision(3);
    changed.view_revision = SplitViewRevision(3);
    ui.refresh(changed.clone());
    let reread = ui.key(key(KeyCode::Char('i'))).effect.unwrap();
    assert!(
        matches!(reread.command, SplitCommand::TeachRead(ref request) if request.thread == thread(1))
    );
    let mut fresh = rules();
    fresh.revision = changed.revision;
    fresh.rules_revision = changed.rules_revision;
    fresh.view_revision = changed.view_revision;
    fresh.resolutions.insert(
        id(1),
        resolution(ResolutionKind::Pending, ResolutionSource::None),
    );
    ui.finish(reread.ticket, Ok(test_teach_reply(thread(1), fresh)));
    assert!(
        ui.key(key(KeyCode::Char('i'))).effect.is_none(),
        "replacement requires a deliberate selection"
    );
    ui.key(key(KeyCode::Down));
    let effect = ui.key(key(KeyCode::Char('i'))).effect.unwrap();
    assert!(
        matches!(effect.command, SplitCommand::TeachApply(ref request) if request.split_id == id(1))
    );
}

#[test]
fn split_teach_late_route_ack_does_not_announce_an_outdated_membership() {
    let mut ui = teaching();
    let route = ui.key(key(KeyCode::Char('i'))).effect.unwrap();
    let mut newer = listing();
    newer.view_revision = SplitViewRevision(3);
    newer.rules_revision = RulesRevision(3);
    ui.refresh(newer);
    let answer = SplitRouteResponse {
        view_revision: SplitViewRevision(2),
        rules_revision: RulesRevision(2),
        undo_token: UndoToken::new(),
        affected_conversations: 1,
        selected_outcomes: vec![RouteOutcome {
            thread: thread(1),
            source_resolution: None,
            destination_resolution: Some(resolution(
                ResolutionKind::Included,
                ResolutionSource::Conversation,
            )),
            requested_effect_applied: true,
        }],
    };
    let result = ui.finish(route.ticket, Ok(SplitReply::Route(answer)));
    assert!(result.refresh);
    assert_eq!(
        result.notice.unwrap().text,
        "Choice saved. Checking current membership."
    );
}

#[test]
fn split_teach_local_answer_respects_pause_cause() {
    use SplitPauseReason::*;
    for (reason, allowed) in [
        (BudgetPaused, true),
        (RateLimited, true),
        (ProviderUnavailable, true),
        (AuthFailed, true),
        (UnsupportedModel, true),
        (ReconcilePending, true),
        (SetupRequired, false),
        (StorageFailed, false),
        (InvalidConfig, false),
    ] {
        let mut ui = teaching();
        let mut state = listing();
        state.feature_state = SplitFeatureState::Paused;
        state.service_status.pause_reason = Some(reason);
        ui.refresh(state);
        let read = ui.key(key(KeyCode::Char('i'))).effect;
        assert_eq!(read.is_some(), allowed, "{reason:?}");
        if let Some(read) = read {
            assert!(matches!(read.command, SplitCommand::TeachRead(_)));
            ui.finish(
                read.ticket,
                Ok(test_teach_reply(thread(1), teaching_rules())),
            );
            assert!(matches!(
                ui.key(key(KeyCode::Char('i'))).effect.unwrap().command,
                SplitCommand::TeachApply(_)
            ));
        }
    }
}

#[test]
fn split_teach_requires_its_own_read_after_a_general_rules_refresh() {
    let mut ui = teaching();
    ui.key(key(KeyCode::Char('r')));
    assert_eq!(ui.page(), Page::Rules);
    ui.open_rules(thread(1), teaching_rules());
    let read = ui
        .key(key(KeyCode::Esc))
        .effect
        .expect("returning to Teach reacquires selected authority");
    assert!(matches!(read.command, SplitCommand::TeachRead(_)));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    ui.finish(
        read.ticket,
        Ok(test_teach_reply(thread(1), teaching_rules())),
    );
    assert!(matches!(
        ui.key(key(KeyCode::Char('e'))).effect.unwrap().command,
        SplitCommand::TeachApply(_)
    ));
}

#[test]
fn split_teach_requires_authority_for_the_named_split_even_if_config_keeps_it_enabled() {
    let mut ui = SplitUi::new(listing(), FieldKeys::Basic);
    let mut current = teaching_rules();
    current.resolutions.remove(&id(2));
    ui.open_teach(thread(1), current, Some(id(2)));
    ui.set_teach_epoch(test_teach_epoch());
    for ch in ['i', 'e'] {
        assert!(ui.key(key(KeyCode::Char(ch))).effect.is_none());
    }
    let frame = snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    });
    assert!(
        frame.contains("Unavailable") && !frame.contains("i Include"),
        "{frame}"
    );
    ui.key(key(KeyCode::Up));
    assert!(
        matches!(ui.key(key(KeyCode::Char('e'))).effect.unwrap().command, SplitCommand::TeachApply(req) if req.split_id == id(1))
    );
}

#[test]
fn split_teach_rejects_another_incarnation_or_rebuild_after_reconnect() {
    for changed_thread in [false, true] {
        let mut ui = teaching();
        ui.connection_lost();
        ui.refresh(listing());
        let read = ui.refresh_teach().unwrap();
        let SplitReply::TeachRead(mut response) = test_teach_reply(thread(1), teaching_rules())
        else {
            unreachable!()
        };
        if changed_thread {
            response.thread.incarnation = "00000000-0000-4000-8000-000000000077".parse().unwrap();
            assert_ne!(response.thread, thread(1));
        } else {
            response.epoch.rebuild_id = "00000000-0000-4000-8000-000000000099".parse().unwrap();
        }
        ui.finish(read.ticket, Ok(SplitReply::TeachRead(response)));
        assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
        let frame = snapshot(90, 24, |frame| {
            ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
        });
        assert!(
            frame.contains("Close and reopen") && !frame.contains("i Include"),
            "{frame}"
        );
    }
}

#[test]
fn split_teach_layout_keeps_choices_keys_and_pending_reason_visible() {
    let ui = teaching();
    let clock =
        crate::tui::clock::Clock::fixed(crate::tui::test_util::NOW, jiff::tz::TimeZone::UTC);
    for icons in [Icons::Ascii, Icons::Unicode] {
        for (w, h) in [
            (0, 0),
            (1, 1),
            (1, 3),
            (3, 1),
            (40, 12),
            (90, 24),
            (150, 40),
        ] {
            let frame = snapshot(w, h, |f| {
                ui.view_at(
                    f,
                    f.area(),
                    &Theme::default(),
                    icons,
                    &clock,
                    TeachUndo::Available,
                )
            });
            if w >= 40 {
                for expected in [
                    "Teach me",
                    "April receipt",
                    "> Pending",
                    "Needs reply",
                    "Waiting for classification.",
                    "Criterion: Is a reply requested?",
                    "i Include",
                    "e Exclude",
                    "t Teach similar mail",
                    "u Undo",
                    "Esc Close",
                ] {
                    assert!(frame.contains(expected), "{w}x{h} {expected}\n{frame}");
                }
                let icon_name = match icons {
                    Icons::Ascii => "ascii",
                    Icons::Unicode => "unicode",
                };
                insta::assert_snapshot!(format!("split_teach_{icon_name}_{w}x{h}"), frame);
            }
        }
    }
}
