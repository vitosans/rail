use super::*;
use crate::tui::screens::mail::splits::test_teach_epoch;

fn row(
    n: i64,
    source: Option<SplitTeachProposalSource>,
    action: SplitTeachAction,
) -> SplitTeachBulkRow {
    SplitTeachBulkRow {
        thread: thread(n),
        subject: format!("Reviewed subject {n}"),
        review_token: ConfigRevision::from_bytes(format!("review-{n}").as_bytes()),
        can_learn: true,
        proposal: source.map(|source| SplitTeachProposal {
            source,
            action,
            model_version: 4,
            token: ConfigRevision::from_bytes(format!("proposal-{n}").as_bytes()),
        }),
    }
}

fn response(rows: Vec<SplitTeachBulkRow>) -> SplitTeachBulkReadResponse {
    SplitTeachBulkReadResponse {
        split_id: id(2),
        revision: listing().revision,
        rules_revision: listing().rules_revision,
        epoch: test_teach_epoch(),
        rows,
    }
}

fn reviewing(rows: Vec<SplitTeachBulkRow>) -> SplitUi {
    let mut ui = ui();
    ui.open_bulk_teach(rows.iter().map(|r| r.thread.clone()).collect(), Some(id(2)));
    let effect = ui.key(key(KeyCode::Enter)).effect.unwrap();
    ui.finish(effect.ticket, Ok(SplitReply::TeachBulkRead(response(rows))));
    ui
}

fn paint(ui: &SplitUi, width: u16, height: u16) -> String {
    snapshot(width, height, |f| {
        ui.view(f, f.area(), &Theme::default(), Icons::Ascii)
    })
}

fn mixed_rows() -> Vec<SplitTeachBulkRow> {
    use SplitTeachAction::{Abstain, Exclude, Include};
    use SplitTeachProposalSource::{CurrentFiling, Learned, Practice};
    let mut ineligible = row(6, None, Abstain);
    ineligible.can_learn = false;
    vec![
        row(1, Some(Learned), Include),
        row(2, Some(CurrentFiling), Exclude),
        row(3, Some(Practice), Include),
        row(4, Some(Learned), Abstain),
        row(5, None, Abstain),
        ineligible,
    ]
}

#[test]
fn split_bulk_teach_reads_the_marked_threads_and_chosen_split_once() {
    let selection = vec![thread(3), thread(5)];
    let mut ui = SplitUi::new(listing(), FieldKeys::Readline);
    ui.open_bulk_teach(selection.clone(), Some(id(2)));
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    let command = ui.key(key(KeyCode::Enter)).effect.unwrap().command;
    let SplitCommand::TeachBulkRead(read) = command else {
        panic!("expected bulk read")
    };
    assert_eq!(read.threads, selection);
    assert_eq!(read.split_id, id(2));
    assert_eq!(read.expected_revision, listing().revision);
}

#[test]
fn unseen_and_clipped_rows_never_sign_or_downgrade_to_unsigned() {
    let mut ui = reviewing(mixed_rows());
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    let compact = paint(&ui, 40, 10);
    assert!(compact.contains("Local suggestion: Include"), "{compact}");
    assert!(compact.contains("Reviewed 1/6"), "{compact}");
    assert!(!compact.contains("i Include all"));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let clipped = paint(&ui, 34, 6);
    assert!(!clipped.contains("i Include all"));
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    let normal = paint(&ui, 80, 34);
    assert!(normal.contains("Reviewed 6/6"), "{normal}");
    let clipped = paint(&ui, 40, 7);
    assert!(!clipped.contains("i Include all"));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
}

#[test]
fn group_choice_carries_only_painted_binary_suggestions_with_each_review_token() {
    for (keycode, choice) in [('i', RuleDecision::Include), ('e', RuleDecision::Exclude)] {
        let rows = mixed_rows();
        let mut ui = reviewing(rows.clone());
        let frame = paint(&ui, 80, 34);
        for label in [
            "Split: Needs reply",
            "reader@example.test",
            "Local suggestion: Include",
            "Local model v4",
            "Local suggestion: Exclude",
            "Based on the current filing.",
            "Unsigned example.",
            "File only.",
            "Reviewed 6/6",
            "i Include all",
            "e Exclude all",
            "p Show practice",
        ] {
            assert!(frame.contains(label), "{label}\n{frame}");
        }
        let applied = ui.key(key(KeyCode::Char(keycode))).effect.unwrap();
        let SplitCommand::TeachBulkApply(request) = applied.command else {
            panic!("expected one bulk apply")
        };
        assert_eq!(request.decision, choice);
        assert_eq!(request.expected_epoch, test_teach_epoch());
        assert_eq!(request.items.len(), rows.len());
        for (i, (item, row)) in request.items.iter().zip(&rows).enumerate() {
            assert_eq!(item.thread, row.thread);
            assert_eq!(item.review_token, row.review_token);
            assert_eq!(
                item.proposal.as_ref(),
                row.proposal.as_ref().filter(|_| i < 2)
            );
        }
        assert!(ui.key(key(KeyCode::Char(keycode))).effect.is_none());
        assert!(paint(&ui, 80, 34).contains("Saving 6 conversations"));
    }
}

#[test]
fn scrolling_requires_every_item_and_a_painted_frame_after_navigation() {
    let rows = mixed_rows();
    let mut ui = reviewing(rows.clone());
    paint(&ui, 40, 10);
    ui.key(key(KeyCode::End));
    let jumped = paint(&ui, 40, 10);
    assert!(jumped.contains("Reviewed 2/6"), "{jumped}");
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    ui.key(key(KeyCode::Home));
    for n in 0..rows.len() {
        let frame = paint(&ui, 40, 10);
        assert!(
            frame.contains(&format!("#{}  Reviewed subject", n + 1)),
            "{frame}"
        );
        if n + 1 < rows.len() {
            ui.key(key(KeyCode::Down));
        }
    }
    ui.key(key(KeyCode::Up));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    assert!(paint(&ui, 40, 10).contains("i Include all"));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_some());
}

#[test]
fn practice_requires_opt_in_and_an_entire_new_review_before_signing() {
    let mut ui = reviewing(mixed_rows());
    ui.key(key(KeyCode::Char('p')));
    let before = paint(&ui, 80, 34);
    assert!(before.contains("Reviewed 6/6") && !before.contains("Practice suggestion:"));
    ui.key(key(KeyCode::Char('p')));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let after = paint(&ui, 80, 34);
    assert!(
        after.contains("Practice suggestion: Include")
            && after.contains("Example filing for practice."),
        "{after}"
    );
    let SplitCommand::TeachBulkApply(req) = ui.key(key(KeyCode::Char('e'))).effect.unwrap().command
    else {
        panic!()
    };
    assert_eq!(req.items[2].proposal, mixed_rows()[2].proposal);
    assert!(req.items[3..].iter().all(|row| row.proposal.is_none()));
}

#[test]
fn switching_splits_canceling_and_stale_reads_retire_the_old_batch() {
    let mut ui = reviewing(mixed_rows());
    paint(&ui, 80, 34);
    ui.key(key(KeyCode::Char('s')));
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    ui.key(key(KeyCode::Up));
    let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
    let SplitCommand::TeachBulkRead(request) = &read.command else {
        panic!()
    };
    assert_eq!(request.split_id, id(1));
    ui.finish(
        read.ticket,
        Ok(SplitReply::TeachBulkRead(response(mixed_rows()))),
    );
    assert!(ui.error().is_some());
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
    assert!(ui.key(key(KeyCode::Esc)).close);
    assert!(
        ui.finish(
            read.ticket,
            Ok(SplitReply::TeachBulkRead(response(mixed_rows())))
        )
        .effect
        .is_none()
    );
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
}

#[test]
fn changed_configuration_or_rules_require_a_new_read_before_decision() {
    let mut ui = reviewing(mixed_rows());
    paint(&ui, 80, 34);
    let mut changed = listing();
    changed.rules_revision = RulesRevision(9);
    ui.refresh(changed);
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    assert!(paint(&ui, 80, 34).contains("Review the selection again"));
    assert!(matches!(
        ui.key(key(KeyCode::Enter)).effect.unwrap().command,
        SplitCommand::TeachBulkRead(_)
    ));
}

#[test]
fn ordinary_view_updates_preserve_page_and_reviewed_tokens_during_background_sorting() {
    let mut ui = reviewing(mixed_rows());
    paint(&ui, 40, 10);
    ui.key(key(KeyCode::Down));
    let before = paint(&ui, 40, 10);
    assert!(before.contains("Reviewed 2/6") && before.contains("#2  Reviewed subject"));
    ui.observe_changed(SplitViewRevision(8));
    ui.refresh_view();
    let mut snapshot = listing();
    snapshot.view_revision = SplitViewRevision(8);
    snapshot.service_status.pending_count += 7;
    ui.refresh_list(snapshot, true);
    assert_eq!(paint(&ui, 40, 10), before);
    ui.key(key(KeyCode::Down));
    assert!(paint(&ui, 40, 10).contains("Reviewed 3/6"));
    assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
}

#[test]
fn failed_background_list_fences_confirmation_until_an_equivalent_snapshot_returns() {
    let mut ui = reviewing(mixed_rows());
    assert!(paint(&ui, 80, 34).contains("Reviewed 6/6"));
    ui.snapshot_failed();
    let failed = paint(&ui, 80, 34);
    assert!(
        failed.contains("Could not refresh split choices.") && !failed.contains("i Include all"),
        "{failed}"
    );
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    ui.refresh(listing());
    assert!(paint(&ui, 80, 34).contains("Reviewed 6/6"));
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_some());
}

#[test]
fn bulk_picker_review_and_save_each_fit_their_current_rows() {
    for (width, height) in [(90, 24), (150, 40)] {
        let rows = mixed_rows().into_iter().take(2).collect::<Vec<_>>();
        let mut ui = ui();
        ui.open_bulk_teach(
            rows.iter().map(|row| row.thread.clone()).collect(),
            Some(id(2)),
        );
        let picker = fitted_box_size(&paint(&ui, width, height));
        assert!(picker.1 < 10);
        let read = ui.key(key(KeyCode::Enter)).effect.unwrap();
        let loading = fitted_box_size(&paint(&ui, width, height));
        assert!(loading.1 < picker.1);
        ui.finish(read.ticket, Ok(SplitReply::TeachBulkRead(response(rows))));
        let page = paint(&ui, width, height);
        assert!(page.contains("Reviewed 2/2") && page.contains("i Include all"));
        let review = fitted_box_size(&page);
        assert!(review.1 > picker.1 && review.1 < usize::from(height - 2));
        let save = ui.key(key(KeyCode::Char('i'))).effect.unwrap();
        assert!(fitted_box_size(&paint(&ui, width, height)).1 < review.1);
        let SplitCommand::TeachBulkApply(request) = save.command else {
            panic!("group apply")
        };
        ui.finish(save.ticket, Ok(group_include_reply(request)));
        let saved = paint(&ui, width, height);
        assert!(
            saved.contains("Saved 2 conversations.")
                && saved.contains("Feedback queued for learning: 2"),
            "{saved}"
        );
        assert!(fitted_box_size(&saved).1 < review.1);
    }
}

fn group_include_reply(request: SplitTeachBulkApplyRequest) -> SplitReply {
    let selected_outcomes = request
        .items
        .into_iter()
        .map(|item| {
            let mut outcome = included_outcome();
            outcome.thread = item.thread;
            outcome.destination_resolution.as_mut().unwrap().source =
                ResolutionSource::Conversation;
            outcome
        })
        .collect();
    SplitReply::Route(SplitRouteResponse {
        rules_revision: RulesRevision(2),
        view_revision: SplitViewRevision(2),
        undo_token: UndoToken::new(),
        affected_conversations: 2,
        selected_outcomes,
    })
}

#[test]
fn undersized_bulk_review_never_signs_rows_or_claims_practice() {
    for (width, height) in [(0, 0), (0, 3), (1, 1), (1, 3), (30, 3)] {
        let mut ui = reviewing(mixed_rows());
        assert!(paint(&ui, 150, 40).contains("Reviewed 6/6"));
        paint(&ui, width, height);
        ui.key(key(KeyCode::Char('p')));
        assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
        let restored = paint(&ui, 150, 40);
        assert!(restored.contains("Reviewed 6/6") && !restored.contains("Practice suggestion:"));
    }
}

#[test]
fn compact_and_wide_group_review_frames() {
    let ui = reviewing(mixed_rows());
    insta::assert_snapshot!("bulk_teach_compact_review", paint(&ui, 40, 10));
    insta::assert_snapshot!("bulk_teach_mixed_review", paint(&ui, 80, 34));
}

#[test]
fn incomplete_or_cross_account_reply_cannot_arm_the_batch() {
    for different_account in [false, true] {
        let rows = mixed_rows();
        let mut ui = ui();
        ui.open_bulk_teach(rows.iter().map(|r| r.thread.clone()).collect(), Some(id(2)));
        let ticket = ui.key(key(KeyCode::Enter)).effect.unwrap().ticket;
        let mut reply = response(rows);
        if different_account {
            reply.rows[1].thread.account_id += 1;
            reply.rows[1].thread.account_address = "another@example.test".into();
        } else {
            reply.rows.pop();
        }
        ui.finish(ticket, Ok(SplitReply::TeachBulkRead(reply)));
        let shown = paint(&ui, 80, 34);
        assert!(
            shown.contains("selection changed") && !shown.contains("i Include all"),
            "{shown}"
        );
        assert!(ui.key(key(KeyCode::Char('i'))).effect.is_none());
    }
}

#[test]
fn a_long_account_that_cannot_fit_keeps_its_signed_row_unreviewed() {
    let mut rows = mixed_rows();
    rows[0].thread.account_address = format!("{}@example.test", "long".repeat(35));
    let mut ui = reviewing(rows.clone());
    let narrow = paint(&ui, 40, 10);
    assert!(
        narrow.contains("Reviewed 0/6") && narrow.contains("Enlarge the terminal"),
        "{narrow}"
    );
    assert!(ui.key(key(KeyCode::Char('e'))).effect.is_none());
    let expanded = paint(&ui, 100, 42);
    assert!(expanded.contains("Local suggestion: Include"), "{expanded}");
    let SplitCommand::TeachBulkApply(req) = ui.key(key(KeyCode::Char('e'))).effect.unwrap().command
    else {
        panic!()
    };
    assert_eq!(req.items[0].thread, rows[0].thread);
    assert_eq!(req.items[0].proposal, rows[0].proposal);
}
