//! How the note flows end, over a scripted daemon: `--file` answered `Stale`, `--remove` with no
//! answer at its question, what the editor flow says of a left file, of an editor's error and of
//! a notes folder that is a plain file, and the sent flag a signal reads once the last answer is
//! in.

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rail_core::ops::{NoteSetOutcome, OpError};

use super::{DAY, note, noted, outcome, rewrites, saved};
use crate::cmd::account::error_text;
use crate::cmd::calendar::notes::{file_flow, remove_flow};
use crate::cmd::calendar::notes_editor::NoteSession;
use crate::cmd::calendar::write_flow::Terminal;
use crate::cmd::calendar::write_flow::tests::Scripted;

/// A `Stale` answer to `--file` saved nothing, and no line says it did.
#[tokio::test]
async fn a_note_from_a_file_answered_stale_saves_nothing_and_prints_nothing() {
    let stale = outcome(NoteSetOutcome::Stale { current: None });
    let daemon = Scripted::default().then("calendar.note.set", stale);
    let mut out = Vec::new();

    let ended = file_flow(&daemon, DAY, "Plan".to_string(), &mut out).await;

    let ended = ended.map_err(|error| error.to_string());
    assert_eq!(ended, Err("nothing was saved".to_string()));
    assert_eq!(String::from_utf8(out).unwrap(), "");
}

/// End of input at the question, as when the terminal closed, is no yes: nothing is sent.
#[tokio::test]
async fn remove_with_no_answer_at_the_question_sends_nothing() {
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));
    let mut out = Vec::new();

    let ended = remove_flow(&daemon, DAY, &mut "".as_bytes(), &mut out).await;

    let ended = ended.map_err(|error| error.to_string());
    assert_eq!(ended, Err("nothing was removed".to_string()));
    assert_eq!(daemon.asked(), ["calendar.note"]);
    let asked = "Plan\nRemove the note for Wed 2026-12-02? [y/N] ";
    assert_eq!(String::from_utf8(out).unwrap(), asked);
}

/// A file left holding the stored note, as Rail wrote it, holds nothing new: it opens as the
/// stored note does, with no notice.
#[tokio::test]
async fn a_left_file_equal_to_the_stored_note_opens_with_no_notice() {
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", saved("Plan B"));
    let left = [("day-2026-12-02", "Plan\n")];

    let ran = noted(&daemon, "", &mut rewrites("Plan\n", "Plan B"), DAY, &left).await;

    assert_eq!(ran.err, "");
    assert_eq!(ran.out, "Saved the note for Wed 2026-12-02.\n");
    assert_eq!((ran.ended, ran.files), (Ok(()), Vec::new()));
}

/// An editor's own error is shown with its controls escaped, and the file a last session left
/// stays.
#[tokio::test]
async fn an_editor_error_is_shown_escaped_and_keeps_the_file() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));
    let mut editor = |_: &Path| Err("no \u{1b}[2J editor".to_string());
    let left = [("day-2026-12-02", "Mine\n")];

    let ran = noted(&daemon, "", &mut editor, DAY, &left).await;

    assert_eq!(ran.ended, Err("no \\u{1b}[2J editor".to_string()));
    let file = ("day-2026-12-02.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
}

/// An error answer saved nothing, so the flag a signal reads, up while the save was out, is down.
#[tokio::test]
async fn another_daemon_error_lowers_the_sent_flag() {
    let busy = || OpError::internal("the store is busy");
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .fails("calendar.note.set", busy());

    let ran = noted(&daemon, "", &mut rewrites("Plan\n", "Plan B\n"), DAY, &[]).await;

    assert_eq!(ran.ended, Err(error_text(&busy())));
    assert_eq!(*daemon.raised.borrow(), [false, true]);
    assert!(
        !daemon.sending.load(Ordering::SeqCst),
        "an error saved nothing"
    );
}

/// A notes folder that is a plain file has no note file to open: the flow says the file could not
/// be written, and the editor never runs.
#[tokio::test]
async fn a_notes_folder_that_is_a_plain_file_says_so_and_opens_no_editor() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    std::fs::write(&notes, "not a folder").unwrap();
    let opened = Cell::new(false);
    let mut editor = |_: &Path| {
        opened.set(true);
        Ok(0)
    };
    let (removing, mut input, mut out, mut err) =
        (AtomicBool::default(), "".as_bytes(), Vec::new(), Vec::new());
    let mut session = NoteSession {
        daemon: &daemon,
        notes,
        removing: &removing,
        term: Terminal {
            input: &mut input,
            out: &mut out,
            err: &mut err,
            editor: &mut editor,
            sent: &daemon.sending,
        },
    };

    let ended = session.edit(DAY).await.map_err(|error| error.to_string());

    let ended = ended.expect_err("the flow ends with the error");
    assert!(
        ended.starts_with("could not write the note file: "),
        "{ended}"
    );
    assert!(!opened.get(), "the editor ran");
    assert_eq!(daemon.asked(), ["calendar.note"]);
}

/// A saved answer means the note may have landed, so the flag stays up: a signal now says so.
#[tokio::test]
async fn a_saved_note_leaves_the_sent_flag_up() {
    let daemon = Scripted::default()
        .then("calendar.note", note(None))
        .then("calendar.note.set", saved("Plan"));

    let ran = noted(&daemon, "", &mut rewrites("", "Plan\n\n"), DAY, &[]).await;

    assert_eq!(ran.out, "Saved the note for Wed 2026-12-02.\n");
    assert_eq!(ran.ended, Ok(()));
    assert!(
        daemon.sending.load(Ordering::SeqCst),
        "a save may have landed"
    );
}
