//! The note flows over a scripted daemon: what each asks, prints and leaves in the notes folder,
//! and what the signal watch reads.

use std::cell::RefCell;
use std::sync::atomic::Ordering;

use jiff::civil::date;
use rail_core::ops::notes::digest;
use rail_core::ops::op::Operation;
use rail_core::ops::{NoteBody, NoteSetOutcome, OpError, Untrusted};
use rail_core::paths::create_private_dir;
use serde_json::{Value, json};

use super::super::write_flow::tests::{Scripted, leaves_it, retro, shown, writes};
use super::*;

#[path = "notes_answer_tests.rs"]
mod answers;
#[path = "notes_end_tests.rs"]
mod ends;
#[path = "notes_keep_tests.rs"]
mod keeps;

/// Wednesday 2 December 2026.
const DAY: When = When::Day(date(2026, 12, 2));
/// What a declined question says once the file is kept.
const KEPT: &str = "nothing was saved; what you wrote opens the next time you edit this note";

/// `text` as note 7 of "Retro".
fn kept_note(text: &str) -> NoteBody {
    NoteBody {
        text: text.to_string(),
        digest: digest(text),
        updated_at: 0,
        note_id: Some(7),
        summary: Some(Untrusted::new("Retro".to_string())),
    }
}

/// `calendar.note`'s answer: `text`'s note, or none.
fn note(text: Option<&str>) -> Value {
    let body = text.map(|text| serde_json::to_value(kept_note(text)).unwrap());
    json!({ "note": body })
}

/// `calendar.note.set`'s answer.
fn outcome(outcome: NoteSetOutcome) -> Value {
    json!({ "outcome": serde_json::to_value(outcome).unwrap() })
}

fn saved(text: &str) -> Value {
    outcome(NoteSetOutcome::Saved {
        digest: digest(text),
    })
}

/// `Scripted`, with every request it was sent kept in order by its operation's name.
struct Recorded<'a> {
    inner: &'a Scripted,
    sent: RefCell<Vec<(&'static str, Value)>>,
}

impl<'a> Recorded<'a> {
    fn new(inner: &'a Scripted) -> Self {
        let sent = RefCell::default();
        Self { inner, sent }
    }

    /// Every request `name` sent, in order.
    fn requests(&self, name: &str) -> Vec<Value> {
        let sent = self.sent.borrow();
        let named = sent.iter().filter(|(asked, _)| *asked == name);
        named.map(|(_, request)| request.clone()).collect()
    }
}

impl Daemon for Recorded<'_> {
    fn call<O: Operation>(
        &self,
        request: &O::Request,
    ) -> impl Future<Output = Result<O::Response, OpError>> {
        let sent = serde_json::to_value(request).unwrap();
        self.sent.borrow_mut().push((O::NAME, sent));
        self.inner.call::<O>(request)
    }
}

/// What the editor flow printed, how it ended, the files left in the notes folder (name and
/// text), whether the removal latch went up, and every `calendar.note.set` request in order.
struct Noted {
    out: String,
    err: String,
    ended: Result<(), String>,
    files: Vec<(String, String)>,
    removing: bool,
    sets: Vec<Value>,
}

/// The editor flow for `when` over `daemon`, with `input` typed, `editor` as the editor, and
/// `left` (key and text) in the notes folder first.
async fn noted(
    daemon: &Scripted,
    input: &str,
    editor: &mut dyn FnMut(&Path) -> Result<i32, String>,
    when: When,
    left: &[(&str, &str)],
) -> Noted {
    let dir = tempfile::tempdir().unwrap();
    let notes = dir.path().join("notes");
    create_private_dir(&notes).unwrap();
    for (key, text) in left {
        std::fs::write(notes.join(format!("{key}.txt")), text).unwrap();
    }
    let (removing, recorded) = (AtomicBool::default(), Recorded::new(daemon));
    let (mut input, mut out, mut err) = (input.as_bytes(), Vec::new(), Vec::new());
    let mut session = NoteSession {
        daemon: &recorded,
        notes: notes.clone(),
        removing: &removing,
        term: Terminal {
            input: &mut input,
            out: &mut out,
            err: &mut err,
            editor,
            sent: &daemon.sending,
        },
    };
    let ended = session.edit(when).await.map_err(|error| error.to_string());
    drop(session);
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    let removing = removing.load(Ordering::SeqCst);
    let (out, err, files) = (text(out), text(err), files_in(&notes));
    let sets = recorded.requests("calendar.note.set");
    Noted {
        out,
        err,
        ended,
        files,
        removing,
        sets,
    }
}

/// What `files_in` gives as the text of a folder.
const FOLDER: &str = "(a folder)";

/// The files in `dir`, by name, with their text; a folder's text is `FOLDER`.
fn files_in(dir: &Path) -> Vec<(String, String)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten();
    let mut files: Vec<_> = (entries.map(|entry| entry.unwrap().path()))
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                return (name, FOLDER.to_string());
            }
            (
                name,
                String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned(),
            )
        })
        .collect();
    files.sort();
    files
}

/// An editor that finds `before` in its file, writes `after` over it and exits 0.
fn rewrites(before: &'static str, after: &'static str) -> impl FnMut(&Path) -> Result<i32, String> {
    move |path| {
        assert_eq!(std::fs::read_to_string(path).unwrap(), before);
        std::fs::write(path, after).unwrap();
        Ok(0)
    }
}

#[tokio::test]
async fn a_new_days_note_is_saved_from_the_editor_and_its_file_deleted() {
    let daemon = Scripted::default()
        .then("calendar.note", note(None))
        .then("calendar.note.set", saved("Plan"));

    let ran = noted(&daemon, "", &mut rewrites("", "Plan\n\n"), DAY, &[]).await;

    assert_eq!(ran.out, "Saved the note for Wed 2026-12-02.\n");
    let day = json!({ "kind": "day", "day": "2026-12-02" });
    let set = json!({ "target": day, "text": "Plan", "base": { "kind": "empty" } });
    assert_eq!(daemon.request("calendar.note.set"), set);
    assert_eq!(*daemon.raised.borrow(), [false, true]);
    assert_eq!(
        (ran.ended, ran.files, ran.removing),
        (Ok(()), Vec::new(), false)
    );
}

/// The event left Rail while its note was edited: the text goes to the note by its own id.
#[tokio::test]
async fn an_events_note_is_read_with_its_event_and_resent_to_its_note_once_the_event_left() {
    let daemon = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.note", note(Some("Plan")))
        .fails(
            "calendar.note.set",
            OpError::not_found("no calendar event #12"),
        )
        .then("calendar.note.set", saved("Plan B"));
    let mut editor = |path: &Path| {
        assert!(path.ends_with("note-7.txt"), "{}", path.display());
        rewrites("Plan\n", "Plan B")(path)
    };

    let ran = noted(&daemon, "", &mut editor, When::Event(12), &[]).await;

    assert_eq!(ran.out, "Saved your note on \"Retro\" (#12).\n");
    let set = "calendar.note.set";
    assert_eq!(
        daemon.asked(),
        ["calendar.event", "calendar.note", set, set]
    );
    let base = json!({ "kind": "digest", "digest": digest("Plan") });
    let first = json!({ "target": { "kind": "event", "id": 12 }, "text": "Plan B", "base": base });
    assert_eq!(daemon.request(set), first);
    assert!(ran.files.is_empty(), "{:?}", ran.files);
}

#[tokio::test]
async fn a_note_changed_meanwhile_asks_and_a_no_keeps_the_file_for_next_time() {
    let current = Some(kept_note("Other"));
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then(
            "calendar.note.set",
            outcome(NoteSetOutcome::Stale { current }),
        );

    let ran = noted(&daemon, "n\n", &mut rewrites("Plan\n", "Mine\n"), DAY, &[]).await;

    let asked = "the note changed while you were writing\nSave yours over it? [y/N] ";
    assert_eq!(ran.out, asked);
    assert_eq!(ran.ended, Err(KEPT.to_string()));
    let file = ("day-2026-12-02.txt".to_string(), "Mine\n".to_string());
    assert_eq!(ran.files, [file]);
    assert!(
        !daemon.sending.load(Ordering::SeqCst),
        "a stale answer saved nothing"
    );
}

#[tokio::test]
async fn a_yes_saves_over_the_note_as_it_is_now() {
    let current = Some(kept_note("Other"));
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then(
            "calendar.note.set",
            outcome(NoteSetOutcome::Stale { current }),
        )
        .then("calendar.note.set", saved("Mine"));

    let ran = noted(&daemon, "y\n", &mut rewrites("Plan\n", "Mine\n"), DAY, &[]).await;

    let asked = "the note changed while you were writing\nSave yours over it? [y/N] ";
    assert_eq!(
        ran.out,
        format!("{asked}Saved the note for Wed 2026-12-02.\n")
    );
    assert_eq!(*daemon.raised.borrow(), [false, true, true]);
    assert_eq!((ran.ended, ran.files), (Ok(()), Vec::new()));
}

#[tokio::test]
async fn emptying_the_note_asks_and_a_yes_removes_it_with_the_latch_up() {
    let stored = "\u{1b}[2J Plan\nmore";
    let daemon = Scripted::default()
        .then("calendar.note", note(Some(stored)))
        .then("calendar.note.set", outcome(NoteSetOutcome::Removed));

    let ran = noted(
        &daemon,
        "y\n",
        &mut rewrites("\u{1b}[2J Plan\nmore\n", "\n"),
        DAY,
        &[],
    )
    .await;

    let asked = "\\u{1b}[2J Plan\nRemove the note for Wed 2026-12-02? [y/N] ";
    assert_eq!(
        ran.out,
        format!("{asked}Removed the note for Wed 2026-12-02.\n")
    );
    let base = json!({ "kind": "digest", "digest": digest(stored) });
    let day = json!({ "kind": "day", "day": "2026-12-02" });
    let set = json!({ "target": day, "text": "", "base": base });
    assert_eq!(daemon.request("calendar.note.set"), set);
    assert_eq!((ran.files, ran.removing), (Vec::new(), true));
}

#[tokio::test]
async fn emptying_the_note_and_a_no_keeps_it_and_deletes_the_file() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));

    let ran = noted(&daemon, "n\n", &mut rewrites("Plan\n", ""), DAY, &[]).await;

    assert_eq!(ran.ended, Err("nothing was removed".to_string()));
    assert_eq!(daemon.asked(), ["calendar.note"]);
    assert_eq!((ran.files, ran.removing), (Vec::new(), false));
}

#[tokio::test]
async fn a_file_left_as_it_was_or_left_empty_saves_nothing_and_is_deleted() {
    let daemon = Scripted::default().then("calendar.note", note(Some("Plan")));
    let new = Scripted::default().then("calendar.note", note(None));

    let unchanged = noted(&daemon, "", &mut rewrites("Plan\n", "Plan\n\n"), DAY, &[]).await;
    let empty = noted(&new, "", &mut leaves_it(), DAY, &[]).await;

    assert_eq!(unchanged.err, "no changes, so nothing was saved\n");
    assert_eq!((unchanged.ended, unchanged.files), (Ok(()), Vec::new()));
    assert_eq!(empty.err, "nothing written, so no note was added\n");
    assert_eq!((empty.ended, empty.files), (Ok(()), Vec::new()));
    assert_eq!(
        (daemon.asked(), new.asked()),
        (vec!["calendar.note"], vec!["calendar.note"])
    );
}

#[tokio::test]
async fn a_leftover_opens_with_the_notice_in_place_of_the_stored_note() {
    let daemon = Scripted::default()
        .then("calendar.note", note(Some("Plan")))
        .then("calendar.note.set", saved("Mine too"));
    let left = [("day-2026-12-02", "Mine\n")];

    let ran = noted(
        &daemon,
        "",
        &mut rewrites("Mine\n", "Mine too\n"),
        DAY,
        &left,
    )
    .await;

    assert_eq!(ran.err, "opened the text from your last editor session\n");
    assert_eq!(ran.out, "Saved the note for Wed 2026-12-02.\n");
    assert!(ran.files.is_empty(), "{:?}", ran.files);
}

#[tokio::test]
async fn a_failed_editor_asks_and_a_no_deletes_the_file() {
    let daemon = Scripted::default().then("calendar.note", note(None));

    let ran = noted(&daemon, "n\n", &mut writes("Plan", 1), DAY, &[]).await;

    let asked = "The editor exited with status 1.\nSave the note anyway? [y/N] ";
    assert_eq!(ran.out, asked);
    assert_eq!(
        (ran.ended, ran.files),
        (Err("nothing was saved".to_string()), Vec::new())
    );
}

/// A file that cannot be read back is offered again; a no keeps it for the next edit.
#[tokio::test]
async fn a_file_that_reads_back_wrong_asks_to_edit_again_and_a_no_keeps_it() {
    let daemon = Scripted::default().then("calendar.note", note(None));
    let mut runs = 0;
    let mut editor = |path: &Path| {
        runs += 1;
        std::fs::write(path, b"Plan \xff").unwrap();
        Ok(0)
    };

    let ran = noted(&daemon, "y\nn\n", &mut editor, DAY, &[]).await;

    let asked = "The note is not UTF-8 text.\nEdit again? [y/N] ";
    assert_eq!(ran.out, asked.repeat(2));
    assert_eq!((runs, ran.ended), (2, Err(KEPT.to_string())));
    let names: Vec<_> = ran.files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["day-2026-12-02.txt"]);
}
