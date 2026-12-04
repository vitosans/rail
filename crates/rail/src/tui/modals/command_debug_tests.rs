//! A command's `Debug`: an answer's note shows as present or not, never as its words; every
//! other command prints as a derived `Debug` would.

use rail_core::calendar::model::Answer;

use super::{Command, ModalOutcome};

#[test]
fn an_answers_note_shows_as_present_never_as_its_words() {
    let noted = Command::Answer {
        answer: Answer::Accepted,
        series: false,
        note: Some("Running late, sorry".into()),
    };
    let bare = Command::Answer {
        answer: Answer::Declined,
        series: true,
        note: None,
    };
    let shown = format!("{noted:?}");
    assert_eq!(
        shown,
        "Answer { answer: Accepted, series: false, has_note: true }"
    );
    assert_eq!(
        format!("{bare:?}"),
        "Answer { answer: Declined, series: true, has_note: false }"
    );
    let outcome = format!("{:?}", ModalOutcome::Run(noted));
    assert!(!outcome.contains("Running late"), "{outcome}");
}

#[test]
fn the_other_commands_print_as_a_derived_debug_would() {
    let note = Command::AnswerNote {
        answer: Answer::Tentative,
        series: false,
    };
    let rename = Command::RenameSearch {
        index: 2,
        old: "Old".into(),
        name: "New".into(),
    };
    let shown = [
        (Command::ClearFilter, "ClearFilter"),
        (Command::MoveTo(7), "MoveTo(7)"),
        (Command::Theme(None), "Theme(None)"),
        (
            rename,
            "RenameSearch { index: 2, old: \"Old\", name: \"New\" }",
        ),
        (note, "AnswerNote { answer: Tentative, series: false }"),
    ];
    for (command, expected) in shown {
        assert_eq!(format!("{command:?}"), expected);
    }
}
