//! Public selection, editor navigation, and immutable message identity for local criteria.

use super::*;
use crate::tui::screens::mail::splits::CreationTarget;
use rail_core::store::filter::ExactMatch;
use rail_core::store::split_creation::{
    SplitCreationChoice, SplitCreationContext, SplitCreationKind,
};

fn target() -> CreationTarget {
    CreationTarget {
        thread_id: 1,
        account_id: 1,
        message: Some((2, "provider-message".into())),
        split_ref: Some(thread(1)),
    }
}

fn context() -> SplitCreationContext {
    let address = "reader@example.test";
    SplitCreationContext {
        thread_id: 1,
        account_id: 1,
        message_id: 2,
        remote_message_id: "provider-message".into(),
        split_ref: Some(thread(1)),
        choices: vec![SplitCreationChoice {
            kind: SplitCreationKind::Recipient,
            value: address.into(),
            filter: ExactMatch::Recipient(address.into())
                .to_filter_text()
                .unwrap(),
        }],
    }
}

fn drawn(ui: &SplitUi) -> String {
    snapshot(90, 24, |frame| {
        ui.view(frame, frame.area(), &Theme::default(), Icons::Ascii)
    })
}

#[test]
fn split_creation_selected_criterion_saves_local_rule_and_reopens_for_edit() {
    let mut ui = ui();
    assert!(ui.open_creation_context(target()));
    ui.key(key(KeyCode::Enter));
    assert_eq!(ui.page(), Page::ChooseCriterion);
    ui.finish_creation_context(Some(context()));
    let choices = drawn(&ui);
    assert!(choices.contains("> To reader@example.test"), "{choices}");
    assert!(choices.contains("From scratch"), "{choices}");
    ui.key(key(KeyCode::Enter));
    let form = drawn(&ui);
    assert!(form.contains("Matched locally"), "{form}");
    assert!(form.contains("To reader@example.test"), "{form}");
    assert!(!form.contains("Jev reads"), "{form}");
    ui.paste("Reader");
    ui.key(key(KeyCode::Tab));
    ui.key(key(KeyCode::Tab));
    let SplitCommand::Put(put) = ui.key(key(KeyCode::Enter)).effect.unwrap().command else {
        panic!("expected one guarded split.put")
    };
    assert!(put.create);
    assert_eq!(put.expected_revision, listing().revision);
    assert_eq!(put.definition.name, "Reader");
    assert!(put.definition.question.is_empty());
    assert_eq!(put.definition.filter, context().choices[0].filter);
    let mut saved = listing();
    saved.definitions = vec![put.definition];
    let mut reopened = SplitUi::new(saved, FieldKeys::Readline);
    reopened.manage(ManageAction::Edit);
    let form = drawn(&reopened);
    assert!(form.contains("recipient is reader@example.test"), "{form}");
    assert!(form.contains("Matched locally"), "{form}");
    assert!(!form.contains("exact:{"), "{form}");
}

#[test]
fn split_creation_scratch_keeps_the_question_editor_and_list_without_identity_reads_nothing() {
    let mut ui = ui();
    let mut unknown = target();
    unknown.message = None;
    unknown.split_ref = None;
    assert!(!ui.open_creation_context(unknown));
    assert!(drawn(&ui).contains("Open this conversation for message-based rules."));
    ui.key(key(KeyCode::Enter));
    let editor = ui.editor().unwrap();
    assert!(editor.filter.value().is_empty());
    assert!(editor.fields().contains(&EditorField::Question));
    assert!(drawn(&ui).contains("What belongs here?"));
}

#[test]
fn split_creation_rejects_reused_provider_message_and_stale_thread_incarnation() {
    for changed_message in [true, false] {
        let mut ui = ui();
        ui.open_creation_context(target());
        let mut replaced = context();
        if changed_message {
            replaced.remote_message_id = "replacement".into();
        } else {
            replaced.split_ref = Some(thread(3));
        }
        ui.finish_creation_context(Some(replaced));
        let screen = drawn(&ui);
        assert!(
            screen.contains("selected message is unavailable"),
            "{screen}"
        );
        assert!(!screen.contains("reader@example.test"), "{screen}");
        assert!(screen.contains("> From scratch"), "{screen}");
    }
}

#[test]
fn split_why_distinguishes_overlapping_local_match_uncertainty_pending_and_error() {
    let mut state = listing();
    state.definitions = ["Matched", "Ambiguous", "Pending", "Failed"]
        .into_iter()
        .enumerate()
        .map(|(n, name)| definition((n + 1) as u8, name))
        .collect();
    let mut results = rules();
    for (n, (kind, source)) in [
        (ResolutionKind::Included, ResolutionSource::Filter),
        (ResolutionKind::Uncertain, ResolutionSource::Model),
        (ResolutionKind::Pending, ResolutionSource::None),
        (ResolutionKind::Error, ResolutionSource::None),
    ]
    .into_iter()
    .enumerate()
    {
        results.resolutions.insert(
            id((n + 1) as u8),
            SplitResolution {
                kind,
                source,
                probability: None,
                removal_safe: kind == ResolutionKind::Included,
            },
        );
    }
    let mut ui = SplitUi::new(state, FieldKeys::Readline);
    ui.open_rules(thread(1), results);
    let why = drawn(&ui);
    for explanation in [
        "The local Rail filter matches this conversation.",
        "Jev is uncertain about this split.",
        "Waiting for classification.",
        "Classification failed for this split.",
    ] {
        assert!(why.contains(explanation), "{why}");
    }
    assert!(!why.contains("Unsorted"), "{why}");
}
