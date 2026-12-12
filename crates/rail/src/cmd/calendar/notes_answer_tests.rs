//! What the note flows do with the daemon's answers: the editor's decisions as pure functions,
//! and `--remove`, `--file` and `--print` over a scripted daemon.

use std::path::Path;

use rail_core::ops::notes::digest;
use rail_core::ops::{NoteBase, NoteSetOutcome, NoteTarget, OpError};
use serde_json::json;

use super::{DAY, KEPT, kept_note as body, note, outcome, saved};
use crate::cmd::account::error_text;
use crate::cmd::calendar::notes::{file_flow, print_flow, remove_flow};
use crate::cmd::calendar::notes_editor::{Edited, Next, Sent, edited, next};
use crate::cmd::calendar::write_flow::tests::{Scripted, retro, shown};
use crate::tui::note_file::When;

/// Where the note file of the flows' answers is.
const NOTE_FILE: &str = "/cache/notes/note-7.txt";

#[test]
fn what_the_editor_left_is_unchanged_nothing_emptied_or_changed() {
    assert_eq!(edited(Some("Plan"), "Plan"), Edited::Unchanged);
    assert_eq!(edited(None, ""), Edited::NothingWritten);
    assert_eq!(edited(Some("Plan"), ""), Edited::Emptied);
    assert_eq!(edited(Some("Plan"), "Plan B"), Edited::Changed);
    assert_eq!(edited(None, "Plan"), Edited::Changed);
}

/// A text sent for `target`, written from note 7 when `note_id` says the event had it.
fn saving(target: NoteTarget, note_id: Option<i64>) -> Sent {
    Sent {
        target,
        text: "Plan B".to_string(),
        base: NoteBase::Digest {
            digest: digest("Plan"),
        },
        note_id,
    }
}

/// The removal of note 7 through `target`.
fn removing(target: NoteTarget) -> Sent {
    Sent {
        text: String::new(),
        ..saving(target, Some(7))
    }
}

fn answered(answer: Result<NoteSetOutcome, OpError>, sent: &Sent) -> Next {
    next(answer, sent, Path::new(NOTE_FILE))
}

#[test]
fn a_save_answered_saved_is_done() {
    let saved = Ok(NoteSetOutcome::Saved {
        digest: digest("Plan B"),
    });

    let sent = saving(NoteTarget::Event { id: 812 }, Some(7));
    assert_eq!(answered(saved, &sent), Next::Saved);
}

#[test]
fn a_save_over_a_changed_note_asks_to_save_over_the_note_now() {
    let current = Some(body("Other"));
    let sent = saving(NoteTarget::Note { id: 7 }, Some(7));

    let ask = Next::Ask {
        summary: "the note changed while you were writing",
        question: "Save yours over it? [y/N] ",
        base: NoteBase::Digest {
            digest: digest("Other"),
        },
        note_id: Some(7),
    };
    assert_eq!(answered(Ok(NoteSetOutcome::Stale { current }), &sent), ask);
}

#[test]
fn a_save_over_a_removed_note_asks_to_save_it_as_a_new_one() {
    let sent = saving(NoteTarget::Event { id: 812 }, Some(7));

    let ask = Next::Ask {
        summary: "the note was removed while you were writing",
        question: "Save yours as a new note? [y/N] ",
        base: NoteBase::Empty,
        note_id: None,
    };
    let stale = Ok(NoteSetOutcome::Stale { current: None });
    assert_eq!(answered(stale, &sent), ask);
}

/// The text stays in its file, and the words say where.
#[test]
fn a_save_whose_note_or_event_is_gone_keeps_the_file_or_goes_to_the_note() {
    let gone = || Err(OpError::not_found("no such row"));
    let note = "the note was removed while you were writing, so it cannot be saved; what you \
                wrote is in /cache/notes/note-7.txt";
    let event = "the event is not in Rail now, so the note cannot be added; what you wrote is in \
                 /cache/notes/note-7.txt";

    let kept = answered(gone(), &saving(NoteTarget::Note { id: 7 }, Some(7)));
    assert_eq!(kept, Next::Kept(note.to_string()));
    let resent = answered(gone(), &saving(NoteTarget::Event { id: 812 }, Some(7)));
    assert_eq!(resent, Next::Resend(NoteTarget::Note { id: 7 }));
    let first = answered(gone(), &saving(NoteTarget::Event { id: 812 }, None));
    assert_eq!(first, Next::Kept(event.to_string()));
}

#[test]
fn a_path_in_the_words_is_escaped() {
    let sent = saving(NoteTarget::Note { id: 7 }, Some(7));
    let gone = Err(OpError::not_found("no note k7"));

    let kept = next(gone, &sent, Path::new("/cache/\u{1b}[2J/note-7.txt"));
    let words = "the note was removed while you were writing, so it cannot be saved; what you \
                 wrote is in /cache/\\u{1b}[2J/note-7.txt";
    assert_eq!(kept, Next::Kept(words.to_string()));
}

#[test]
fn another_daemon_error_keeps_the_file_in_the_words_report_gives() {
    let error = OpError::internal("the store is busy").with_hint("try again");
    let words = error_text(&error);

    let kept = answered(Err(error), &saving(NoteTarget::Note { id: 7 }, Some(7)));
    assert_eq!(kept, Next::Kept(words));
}

/// What cannot answer a text, `Removed`, is read as nothing saved: the file stays.
#[test]
fn a_save_answered_removed_saved_nothing_and_keeps_the_file() {
    let sent = saving(NoteTarget::Note { id: 7 }, Some(7));

    assert_eq!(
        answered(Ok(NoteSetOutcome::Removed), &sent),
        Next::Kept(KEPT.to_string())
    );
}

#[test]
fn a_removal_answered_removed_is_done_and_a_changed_note_drops_it() {
    let sent = removing(NoteTarget::Note { id: 7 });
    let dropped = Next::Dropped("the note changed while you were writing; nothing was removed");

    assert_eq!(answered(Ok(NoteSetOutcome::Removed), &sent), Next::Removed);
    let current = Some(body("Other"));
    assert_eq!(
        answered(Ok(NoteSetOutcome::Stale { current }), &sent),
        dropped
    );
    let saved = Ok(NoteSetOutcome::Saved {
        digest: digest("Other"),
    });
    assert_eq!(answered(saved, &sent), dropped);
}

/// The event left Rail after the read: the removal goes to its note by its own id.
#[test]
fn an_events_removal_not_found_goes_to_its_note() {
    let sent = removing(NoteTarget::Event { id: 812 });
    let gone = Err(OpError::not_found("no calendar event #812"));

    assert_eq!(
        answered(gone, &sent),
        Next::Resend(NoteTarget::Note { id: 7 })
    );
}

/// `--remove` for `when` over `daemon` with `input` typed: what it printed and how it ended.
async fn removed(daemon: &Scripted, when: When, input: &str) -> (String, Result<(), String>) {
    let mut out = Vec::new();
    let ended = remove_flow(daemon, when, &mut input.as_bytes(), &mut out).await;
    let ended = ended.map_err(|error| error.to_string());
    (String::from_utf8(out).unwrap(), ended)
}

#[tokio::test]
async fn remove_shows_the_first_line_asks_and_a_yes_removes() {
    let stored = "\n  \u{202e}Plan  \nmore";
    let daemon = Scripted::default()
        .then("calendar.note", note(Some(stored)))
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));

    let (out, ended) = removed(&daemon, DAY, "y\n").await;

    let asked = "\\u{202e}Plan\nRemove the note for Wed 2026-12-02? [y/N] ";
    assert_eq!(
        out,
        format!("{asked}Removed the note for Wed 2026-12-02.\n")
    );
    let base = json!({ "kind": "digest", "digest": digest(stored) });
    assert_eq!(daemon.request("calendar.note.set")["base"], base);
    assert_eq!(ended, Ok(()));
}

#[tokio::test]
async fn remove_with_no_note_or_a_no_removes_nothing() {
    let none = Scripted::default().then("calendar.note", note(None));
    let kept = Scripted::default().then("calendar.note", note(Some("Plan")));

    let (_, no_note) = removed(&none, DAY, "y\n").await;
    let (out, declined) = removed(&kept, DAY, "n\n").await;

    let no_note_words = "there is no note for Wed 2026-12-02";
    assert_eq!(no_note, Err(no_note_words.to_string()));
    assert_eq!(out, "Plan\nRemove the note for Wed 2026-12-02? [y/N] ");
    assert_eq!(declined, Err("nothing was removed".to_string()));
    assert_eq!(kept.asked(), ["calendar.note"]);
}

/// The event left Rail at the question: the removal goes to its note by its own id.
#[tokio::test]
async fn removing_an_events_note_after_the_event_left_removes_it_by_its_id() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));

    let (out, ended) = removed(&daemon, When::Event(12), "y\n").await;

    assert!(
        out.ends_with("Removed your note on \"Retro\" (#12).\n"),
        "{out}"
    );
    assert_eq!((daemon.asked().len(), ended), (4, Ok(())));
}

/// `--file` for `when` over `daemon` with `text` read: what it printed and how it ended.
async fn filed(daemon: &Scripted, when: When, text: &str) -> (String, Result<(), String>) {
    let mut out = Vec::new();
    let ended = file_flow(daemon, when, text.to_string(), &mut out).await;
    let ended = ended.map_err(|error| error.to_string());
    (String::from_utf8(out).unwrap(), ended)
}

#[tokio::test]
async fn a_days_note_from_a_file_reads_nothing_and_saves_over_any_note() {
    let daemon = Scripted::default().then("calendar.note.set", saved("Plan"));

    let (out, ended) = filed(&daemon, DAY, "Plan").await;

    assert_eq!(out, "Saved the note for Wed 2026-12-02.\n");
    let day = json!({ "kind": "day", "day": "2026-12-02" });
    let set = json!({ "target": day, "text": "Plan", "base": { "kind": "any" } });
    assert_eq!((daemon.request("calendar.note.set"), ended), (set, Ok(())));
}

/// An event's note is named by its event, a kept note's by the note itself; an answer that saved
/// nothing says so.
#[tokio::test]
async fn a_note_from_a_file_reads_the_event_or_the_kept_note_for_its_name() {
    let event = (Scripted::default().then("calendar.event", shown(&retro(false))))
        .then("calendar.note.set", saved("Plan"));
    let kept = (Scripted::default().then("calendar.note", note(Some("Old"))))
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));

    let (to_event, _) = filed(&event, When::Event(12), "Plan").await;
    let (_, to_note) = filed(&kept, When::Note(7), "Plan").await;

    assert_eq!(to_event, "Saved your note on \"Retro\" (#12).\n");
    assert_eq!(event.asked(), ["calendar.event", "calendar.note.set"]);
    assert_eq!(to_note, Err("nothing was saved".to_string()));
    assert_eq!(kept.asked(), ["calendar.note", "calendar.note.set"]);
}

#[tokio::test]
async fn print_prints_the_note_or_nothing_when_there_is_none() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan\n\tx\u{1b}")));
    let none = Scripted::default().then("calendar.note", note(None));
    let (mut printed, mut nothing) = (Vec::new(), Vec::new());

    let ended = print_flow(&daemon, DAY, &mut printed).await;
    let empty = print_flow(&none, DAY, &mut nothing).await;

    assert_eq!(String::from_utf8(printed).unwrap(), "Plan\n\tx\\u{1b}\n");
    assert_eq!(nothing, b"");
    assert!(ended.is_ok() && empty.is_ok());
}
