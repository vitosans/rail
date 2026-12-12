//! What the note flows keep, delete and send again, over a scripted daemon: a question left with
//! no answer, each request sent after the first in full, the answers that keep the note file, a
//! delete that fails, and the name `--file` gives a kept note.

use std::path::Path;

use rail_core::ops::notes::digest;
use rail_core::ops::{NoteBase, NoteBody, NoteSetOutcome, NoteTarget, OpError};
use serde_json::json;

use super::{DAY, FOLDER, KEPT, Recorded, kept_note, note, noted, outcome, rewrites, saved};
use crate::cmd::account::{error_text, escaped};
use crate::cmd::calendar::notes::{file_flow, remove_flow};
use crate::cmd::calendar::notes_editor::{Next, Sent, next};
use crate::cmd::calendar::write_flow::tests::{Scripted, retro, shown, writes};
use crate::tui::note_file::{READ_CAP, When};

/// The note an answer says changed meanwhile is the one a yes then writes, by its own id.
#[test]
fn a_note_changed_meanwhile_is_asked_about_with_its_own_id() {
    let current = Some(NoteBody {
        note_id: Some(9),
        ..kept_note("Theirs")
    });
    let sent = Sent {
        target: NoteTarget::Event { id: 12 },
        text: "Mine".to_string(),
        base: NoteBase::Empty,
        note_id: None,
    };
    let stale = Ok(NoteSetOutcome::Stale { current });

    let ask = next(stale, &sent, Path::new("event-12.txt"));

    let Next::Ask { note_id, .. } = ask else {
        panic!("not a question: {ask:?}");
    };
    assert_eq!(note_id, Some(9));
}

/// No answer at all, as when the terminal closed, keeps the file and saves nothing.
#[tokio::test]
async fn no_answer_to_save_the_note_anyway_keeps_the_file() {
    let daemon = Scripted::default().then("calendar.note", note(None));

    let ran = noted(&daemon, "", &mut writes("Plan", 1), DAY, &[]).await;

    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let file = ("day-2026-12-02.txt".to_string(), "Plan".to_string());
    assert_eq!(ran.files, [file]);
}

/// No answer to the removal of an emptied note keeps the emptied file and removes nothing.
#[tokio::test]
async fn no_answer_to_the_removal_keeps_the_emptied_file() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));

    let ran = noted(&daemon, "", &mut rewrites("Plan\n", ""), DAY, &[]).await;

    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let file = ("day-2026-12-02.txt".to_string(), String::new());
    assert_eq!(ran.files, [file]);
    assert_eq!(daemon.asked(), ["calendar.note"]);
}

/// The event left Rail while its note was edited: the same text and base go to note 7.
#[tokio::test]
async fn the_text_goes_to_the_events_note_from_the_same_base_once_the_event_left() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .then("calendar.note.set", saved("Plan B"));
    let mut editor = rewrites("Plan\n", "Plan B");

    let ran = noted(&daemon, "", &mut editor, When::Event(12), &[]).await;

    let base = json!({ "kind": "digest", "digest": digest("Plan") });
    let to = |target| json!({ "target": target, "text": "Plan B", "base": base });
    let event = to(json!({ "kind": "event", "id": 12 }));
    assert_eq!(ran.sets, [event, to(json!({ "kind": "note", "id": 7 }))]);
}

/// A yes to `Save yours over it?` sends the text again from the note as the answer gave it.
#[tokio::test]
async fn a_yes_to_save_over_sends_the_text_again_from_the_note_as_it_is_now() {
    let current = Some(kept_note("Other"));
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then(
            "calendar.note.set",
            outcome(NoteSetOutcome::Stale { current }),
        )
        .then("calendar.note.set", saved("Mine"));

    let ran = noted(&daemon, "y\n", &mut rewrites("Plan\n", "Mine\n"), DAY, &[]).await;

    let day = json!({ "kind": "day", "day": "2026-12-02" });
    let from = |text: &str| {
        let base = json!({ "kind": "digest", "digest": digest(text) });
        json!({ "target": day, "text": "Mine", "base": base })
    };
    assert_eq!(ran.sets, [from("Plan"), from("Other")]);
}

/// A note made while an event's first note was written, saved over on a yes, takes the text by
/// its own id once the event left Rail.
#[tokio::test]
async fn a_yes_to_save_over_goes_to_the_note_the_answer_named_once_the_event_left() {
    let current = Some(NoteBody {
        note_id: Some(9),
        ..kept_note("Theirs")
    });
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(None))
        .then(
            "calendar.note.set",
            outcome(NoteSetOutcome::Stale { current }),
        )
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .then("calendar.note.set", saved("Mine"));
    let mut editor = rewrites("", "Mine\n");

    let ran = noted(&daemon, "y\n", &mut editor, When::Event(12), &[]).await;

    let base = json!({ "kind": "digest", "digest": digest("Theirs") });
    let to_note = json!({ "target": { "kind": "note", "id": 9 }, "text": "Mine", "base": base });
    assert_eq!(ran.sets.get(2), Some(&to_note), "{:?}", ran.ended);
    let saved = "Saved your note on \"Retro\" (#12).\n";
    assert!(ran.out.ends_with(saved), "{}", ran.out);
    assert!(ran.files.is_empty(), "{:?}", ran.files);
}

/// The event's note was removed while it was written: a no keeps the text under the event's own
/// key, where the event's next edit looks, not under the removed note's.
#[tokio::test]
async fn no_to_save_as_new_keeps_the_text_where_the_events_next_edit_looks() {
    let removed = outcome(NoteSetOutcome::Stale { current: None });
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", removed);
    let mut editor = rewrites("Plan\n", "Mine\n");

    let ran = noted(&daemon, "n\n", &mut editor, When::Event(12), &[]).await;

    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let file = ("event-12.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// Another note took the event's place while it was written: a no keeps the text under that
/// note's key, where the event's next edit looks first.
#[tokio::test]
async fn no_to_save_over_keeps_the_text_where_the_events_next_edit_looks() {
    let current = Some(NoteBody {
        note_id: Some(9),
        ..kept_note("Theirs")
    });
    let changed = outcome(NoteSetOutcome::Stale { current });
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", changed);
    let mut editor = rewrites("Plan\n", "Mine\n");

    let ran = noted(&daemon, "n\n", &mut editor, When::Event(12), &[]).await;

    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let file = ("note-9.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// The kept note was removed while it was written: the file stays, and the words say where.
#[tokio::test]
async fn a_kept_note_removed_meanwhile_keeps_the_file_and_says_where_it_is() {
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .fails("calendar.note.set", OpError::not_found("no note k7"));
    let mut editor = rewrites("Plan\n", "Plan B\n");

    let ran = noted(&daemon, "", &mut editor, When::Note(7), &[]).await;

    let ended = ran.ended.unwrap_err();
    let said = ended.contains("what you wrote is in ") && ended.ends_with("/note-7.txt");
    assert!(said, "{ended}");
    let file = ("note-7.txt".to_string(), "Plan B\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// A text left in the event's file moves to the note's own file before the save goes again by
/// the note's id, so a failure then leaves it where `rail calendar note k7` looks.
#[tokio::test]
async fn a_resend_by_the_notes_id_moves_the_text_to_the_notes_own_file() {
    let busy = || OpError::internal("the store is busy");
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .fails("calendar.note.set", busy());
    let (left, mut editor) = ([("event-12", "Mine\n")], rewrites("Mine\n", "Mine\n"));

    let ran = noted(&daemon, "", &mut editor, When::Event(12), &left).await;

    assert_eq!(ran.ended, Err(error_text(&busy())));
    let file = ("note-7.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// A move the destination blocks, here a folder made while the editor ran, is said on standard
/// error; the question is still asked, and a no keeps the text under its old name.
#[tokio::test]
async fn a_move_that_fails_is_said_and_the_text_stays_under_its_old_name() {
    let removed = outcome(NoteSetOutcome::Stale { current: None });
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", removed);
    let mut at = String::new();
    let mut editor = |path: &Path| {
        std::fs::create_dir(path.with_file_name("event-12.txt")).unwrap();
        std::fs::write(path, "Mine\n").unwrap();
        at = escaped(&path.to_string_lossy());
        Ok(0)
    };

    let ran = noted(&daemon, "n\n", &mut editor, When::Event(12), &[]).await;

    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let said = format!("could not move {at}: ");
    assert!(ran.err.starts_with(&said), "{}", ran.err);
    let asked = "the note was removed while you were writing";
    assert!(ran.out.contains(asked), "{}", ran.out);
    let folder = ("event-12.txt".to_string(), FOLDER.to_string());
    assert_eq!(ran.files, [folder, ("note-7.txt".into(), "Mine\n".into())]);
}

/// Any other daemon error keeps the file, in the words the error gives.
#[tokio::test]
async fn another_daemon_error_keeps_the_file() {
    let busy = || OpError::internal("the store is busy");
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .fails("calendar.note.set", busy());

    let ran = noted(&daemon, "", &mut rewrites("Plan\n", "Plan B\n"), DAY, &[]).await;

    assert_eq!(ran.ended, Err(error_text(&busy())));
    let file = ("day-2026-12-02.txt".to_string(), "Plan B\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// An editor that cannot start keeps the file a last session left.
#[tokio::test]
async fn an_editor_that_cannot_start_keeps_the_file() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));
    let mut editor = |_: &Path| Err("no such editor".to_string());
    let left = [("day-2026-12-02", "Mine\n")];

    let ran = noted(&daemon, "", &mut editor, DAY, &left).await;

    assert_eq!(ran.ended, Err("no such editor".to_string()));
    let file = ("day-2026-12-02.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// A yes to `Save the note anyway?` saves the text, and the file goes.
#[tokio::test]
async fn a_yes_to_save_the_note_anyway_saves_it_and_deletes_the_file() {
    let daemon = Scripted::default()
        .then("calendar.note", note(None))
        .then("calendar.note.set", saved("Plan"));

    let ran = noted(&daemon, "y\n", &mut writes("Plan", 1), DAY, &[]).await;

    let asked = "The editor exited with status 1.\nSave the note anyway? [y/N] ";
    let saved = "Saved the note for Wed 2026-12-02.\n";
    assert_eq!(ran.out, format!("{asked}{saved}"));
    assert_eq!((ran.ended, ran.files), (Ok(()), Vec::new()));
}

/// A removal answered as changed meanwhile removes nothing, and the emptied file goes.
#[tokio::test]
async fn a_removal_of_a_note_changed_meanwhile_removes_nothing_and_deletes_the_file() {
    let current = Some(kept_note("Other"));
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then(
            "calendar.note.set",
            outcome(NoteSetOutcome::Stale { current }),
        );

    let ran = noted(&daemon, "y\n", &mut rewrites("Plan\n", ""), DAY, &[]).await;

    let words = "the note changed while you were writing; nothing was removed";
    assert_eq!(ran.ended, Err(words.to_string()));
    assert_eq!((ran.files, ran.removing), (Vec::new(), true));
}

/// A file left that cannot be read back opens as it is, with no notice.
#[tokio::test]
async fn a_left_file_too_large_to_read_back_opens_with_no_notice() {
    let daemon = Scripted::default()
        .then("calendar.note", note(None))
        .then("calendar.note.set", saved("Plan"));
    let large = "a".repeat(READ_CAP + 1);
    let mut editor = |path: &Path| {
        assert_eq!(std::fs::read(path).unwrap().len(), READ_CAP + 1);
        std::fs::write(path, "Plan").unwrap();
        Ok(0)
    };

    let ran = noted(&daemon, "", &mut editor, DAY, &[("day-2026-12-02", &large)]).await;

    assert_eq!(ran.err, "");
    assert_eq!(ran.out, "Saved the note for Wed 2026-12-02.\n");
}

/// A delete that fails is said on standard error, and the outcome stands.
#[tokio::test]
async fn a_delete_that_fails_is_said_and_the_outcome_stands() {
    let daemon = Scripted::default().then("calendar.note", note(None));
    let (mut at, mut why) = (String::new(), String::new());
    let mut editor = |path: &Path| {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
        at = escaped(&path.to_string_lossy());
        why = escaped(&std::fs::remove_file(path).unwrap_err().to_string());
        Ok(1)
    };

    let ran = noted(&daemon, "n\n", &mut editor, DAY, &[]).await;

    let asked = "The editor exited with status 1.\nSave the note anyway? [y/N] ";
    assert_eq!(ran.out, asked);
    assert_eq!(ran.err, format!("could not remove {at}: {why}\n"));
    assert_eq!(ran.ended, Err("nothing was saved".to_string()));
    let folder = ("day-2026-12-02.txt".to_string(), FOLDER.to_string());
    assert_eq!(ran.files, [folder]);
}

/// The event left Rail at the question: the removal goes to its note, from the same base.
#[tokio::test]
async fn the_removal_goes_to_the_events_note_from_the_same_base_once_the_event_left() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));
    let (recorded, mut out) = (Recorded::new(&daemon), Vec::new());

    let ended = remove_flow(&recorded, When::Event(12), &mut "y\n".as_bytes(), &mut out).await;

    assert!(ended.is_ok(), "{ended:?}");
    let base = json!({ "kind": "digest", "digest": digest("Plan") });
    let to = |target| json!({ "target": target, "text": "", "base": base });
    let event = to(json!({ "kind": "event", "id": 12 }));
    let sets = recorded.requests("calendar.note.set");
    assert_eq!(sets, [event, to(json!({ "kind": "note", "id": 7 }))]);
}

/// A kept note set by `--file` is named by its own summary.
#[tokio::test]
async fn a_kept_note_set_from_a_file_is_named_by_its_summary() {
    let daemon = (Scripted::default().then("calendar.note", note(Some("Old"))))
        .then("calendar.note.set", saved("Plan"));
    let mut out = Vec::new();

    let ended = file_flow(&daemon, When::Note(7), "Plan".to_string(), &mut out).await;

    assert!(ended.is_ok(), "{ended:?}");
    let saved = "Saved your note on \"Retro\" (k7).\n";
    assert_eq!(String::from_utf8(out).unwrap(), saved);
}
