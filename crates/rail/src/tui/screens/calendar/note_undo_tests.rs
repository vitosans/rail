//! `z` after a note save: an add is removed, a change and a removal write the old text back,
//! each from the base the save left, to the target the save wrote; a kept note's removal leaves
//! nothing to undo. The answer says `undone` and the notes are read again, or that it is too late;
//! past the notice or the grace nothing is sent. A newer calendar write or note save takes the
//! record's place, and removing a new event leaves a note's record alone.

use crossterm::event::KeyCode;
use rail_core::ops::{NoteBase, NoteSetOutcome, NoteSetReply, NoteTarget, OpError, RowToken};

use super::delete_tests::{QUEUED_ROW, new_event_chosen, undone};
use super::fixtures::note_body;
use super::new_event_tests::Flow;
use super::note_outcome_tests::{BUDGET_NOTE, DAY_NOTE, budget_noted, friday, from};
use super::note_save_tests::{
    NEW, OLD, block_text, deliver, last_note, note_reply, notes_answered, saturday_saving,
    save_saved,
};
use super::note_undo::NoteRecord;
use super::notes::Stage;
use super::undo::UndoRecord;
use crate::tui::app::{Effect, Msg, SessionAsk};
use crate::tui::data::{FakeNoteRead, FakeNoteSet};
use crate::tui::screen::Screen;
use crate::tui::screens::mail::UNDO_TICKS;
use crate::tui::screens::mail::status::error_line;
use crate::tui::test_util::key;

const FRIDAY: &str = "2025-10-10";
/// The event `budget_noted` chooses, and its note's own id.
const BUDGET: i64 = 30;
const NOTE: i64 = 5;
/// Budget sync's note with its second line changed.
const CHANGED: &str = "Ask for Q4.\nAnd travel.";
const NOTHING_TO_UNDO: &str = "Nothing to undo.";
const TOO_LATE: &str = "Too late to undo.";
const UNDONE: &str = "undone";
const UNDOING: &str = "undoing…";
/// Friday's first note added, as its save's notice says.
const ADDED: &str = "added a note for Fri 10 Oct · z undoes";
const MINE: &str = "Mine.";
const THEIRS: &str = "Theirs.";

fn day() -> NoteTarget {
    NoteTarget::Day { day: FRIDAY.into() }
}

fn event() -> NoteTarget {
    NoteTarget::Event { id: BUDGET }
}

/// The saves sent, oldest first: each one's target, text length and base.
fn sent(flow: &Flow) -> Vec<(NoteTarget, usize, NoteBase)> {
    let sets = flow.fake.note_sets().into_iter();
    let each = |set: FakeNoteSet| (set.target, set.text_len, set.base);
    sets.map(each).collect()
}

/// How many `calendar.notes` reads went out.
fn notes_reads(flow: &Flow) -> usize {
    let reads = flow.fake.note_reads.lock().unwrap();
    let notes = reads
        .iter()
        .filter(|read| matches!(read, FakeNoteRead::Notes { .. }));
    notes.count()
}

/// `NotFound`, as for an event the daemon no longer has.
fn gone() -> Result<NoteSetReply, OpError> {
    Err(OpError::not_found("no calendar event #30"))
}

/// Friday's first note added, its notice offering `z`.
async fn added() -> Flow {
    let mut flow = friday(false).await;
    flow.editor_writes(DAY_NOTE, 0);
    flow.press(KeyCode::Char('a')).await;
    assert_eq!(
        flow.notice(),
        Some("added a note for Fri 10 Oct · z undoes")
    );
    flow
}

#[tokio::test]
async fn z_after_an_added_note_removes_it_from_the_saves_digest() {
    let mut flow = added().await;
    let before = notes_reads(&flow);

    flow.press(KeyCode::Char('z')).await;

    let save = (day(), DAY_NOTE.len(), NoteBase::Empty);
    assert_eq!(sent(&flow), [save, (day(), 0, from(DAY_NOTE))]);
    assert_eq!(flow.notice(), Some("undone"));
    assert_eq!(notes_reads(&flow), before + 1);
}

#[tokio::test]
async fn once_undone_the_details_note_is_read_again() {
    let mut flow = saturday_saving().await;
    let id = flow.fake.note_sets()[0].id;
    deliver(&mut flow, save_saved(id, NEW)).await;
    notes_answered(&mut flow).await;
    let note = last_note(&flow);
    deliver(&mut flow, note_reply(note, NEW)).await;
    flow.press(KeyCode::Char('z')).await;
    let undo = flow.fake.note_sets()[1].id;

    deliver(&mut flow, save_saved(undo, OLD)).await;
    notes_answered(&mut flow).await;
    let note = last_note(&flow);
    deliver(&mut flow, note_reply(note, OLD)).await;

    assert_eq!(flow.notice(), Some("undone"));
    assert_eq!(block_text(&flow), ["Call the plumber.", "Then hiring."]);
}

#[tokio::test]
async fn z_after_a_changed_note_writes_the_old_text_back_from_the_new_digest() {
    let mut flow = budget_noted().await;
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    let words = "saved your note on \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));

    flow.press(KeyCode::Char('z')).await;

    let undo = (event(), BUDGET_NOTE.len(), from(CHANGED));
    assert_eq!(sent(&flow)[1..], [undo]);
    assert_eq!(flow.notice(), Some("undone"));
}

#[tokio::test]
async fn z_after_a_removal_writes_the_note_back_to_its_event_as_new() {
    let mut flow = budget_noted().await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;
    let words = "removed your note on \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));

    flow.press(KeyCode::Char('z')).await;

    let undo = (event(), BUDGET_NOTE.len(), NoteBase::Empty);
    assert_eq!(sent(&flow)[1..], [undo]);
    assert_eq!(flow.notice(), Some("undone"));
}

#[tokio::test]
async fn z_after_a_save_by_the_notes_own_id_goes_to_that_note() {
    let mut flow = budget_noted().await;
    flow.fake.note_set_answer(gone());
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    let words = "saved your note on \"Budget sync\" · z undoes";
    assert_eq!(flow.notice(), Some(words));

    flow.press(KeyCode::Char('z')).await;

    let kept = NoteTarget::Note { id: NOTE };
    assert_eq!(sent(&flow)[2..], [(kept, BUDGET_NOTE.len(), from(CHANGED))]);
    assert_eq!(flow.notice(), Some("undone"));
}

#[tokio::test]
async fn a_kept_notes_removal_offers_no_z_and_spends_the_record_before_it() {
    let mut flow = budget_noted().await;
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.editor_writes("", 0);
    flow.press(KeyCode::Char('a')).await;
    flow.fake.note_set_answer(gone());
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('y')).await;

    assert_eq!(flow.notice(), Some("removed your note on \"Budget sync\""));
    flow.press(KeyCode::Char('z')).await;
    assert_eq!(flow.notice(), Some(NOTHING_TO_UNDO));
    assert_eq!(sent(&flow).len(), 3, "z sent nothing");
}

#[tokio::test]
async fn a_note_changed_or_gone_since_the_save_makes_z_too_late() {
    let changed = Some(note_body("Theirs.", None, None));
    let answers = [
        Ok(NoteSetOutcome::Stale { current: changed }),
        Ok(NoteSetOutcome::Stale { current: None }),
        Err(OpError::not_found("no note k5")),
    ];
    for answer in answers {
        let mut flow = added().await;
        let words = format!("{answer:?}");
        let reply = answer.map(|outcome| NoteSetReply { outcome });
        flow.fake.note_set_answer(reply);

        flow.press(KeyCode::Char('z')).await;

        assert_eq!(flow.notice(), Some("too late to undo"), "{words}");
        assert!(!flow.screen.status.notice_is_error(), "{words}");
        assert!(flow.screen.modal.is_none(), "{words}");
    }
}

#[tokio::test]
async fn a_failed_undo_says_why() {
    let mut flow = added().await;
    let error = OpError::internal("the store is locked");
    flow.fake.note_set_answer(Err(error.clone()));

    flow.press(KeyCode::Char('z')).await;

    let words = format!("Could not undo: {}", error_line(&error));
    assert_eq!(flow.notice(), Some(words.as_str()));
    assert!(flow.screen.status.notice_is_error());
}

#[tokio::test]
async fn z_after_the_notice_ran_out_is_too_late_and_sends_nothing() {
    let mut flow = added().await;
    for _ in 0..UNDO_TICKS {
        flow.screen.update(Msg::Tick);
    }

    flow.press(KeyCode::Char('z')).await;

    assert_eq!(flow.notice(), Some(TOO_LATE));
    assert_eq!(sent(&flow).len(), 1);
}

#[tokio::test]
async fn z_past_the_grace_is_too_late_and_sends_nothing() {
    let mut flow = added().await;
    flow.screen.pass_undo_deadline();

    flow.press(KeyCode::Char('z')).await;

    assert_eq!(flow.notice(), Some(TOO_LATE));
    assert_eq!(sent(&flow).len(), 1);
    flow.press(KeyCode::Char('z')).await;
    assert_eq!(flow.notice(), Some(NOTHING_TO_UNDO));
}

#[tokio::test]
async fn a_deletion_after_a_note_save_is_what_z_takes_back() {
    let mut flow = budget_noted().await;
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('z')).await;

    let [request] = flow.fake.delete_requests().try_into().unwrap();
    let queued = RowToken {
        row: QUEUED_ROW,
        client_token: request.client_token,
    };
    assert_eq!(flow.fake.undo_requests(), [vec![queued]]);
    assert_eq!(sent(&flow).len(), 1);
}

#[tokio::test]
async fn a_note_save_after_a_deletion_is_what_z_takes_back() {
    let mut flow = budget_noted().await;
    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;

    flow.press(KeyCode::Char('z')).await;

    let undo = (event(), BUDGET_NOTE.len(), from(CHANGED));
    assert_eq!(sent(&flow)[1..], [undo]);
    assert_eq!(flow.fake.undo_requests(), Vec::<Vec<RowToken>>::new());
}

#[tokio::test]
async fn removing_a_new_event_leaves_a_notes_record_for_z() {
    let mut flow = new_event_chosen().await;
    let tick = flow.screen.tick;
    let record = NoteRecord::new(day(), DAY_NOTE.into(), NoteBase::Empty, tick);
    flow.screen.answers.set_note(record);
    flow.fake.undo_answer(Ok(undone(false)));
    flow.press(KeyCode::Char('x')).await;
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('z')).await;

    assert_eq!(sent(&flow), [(day(), DAY_NOTE.len(), NoteBase::Empty)]);
}

/// The note an answer says changed or went meanwhile, now `current`.
fn stale(current: Option<&str>) -> NoteSetReply {
    let current = current.map(|text| note_body(text, None, None));
    let outcome = NoteSetOutcome::Stale { current };
    NoteSetReply { outcome }
}

/// `z` after a yes in the Changed box writes back the note as that answer gave it, from what
/// the yes saved.
#[tokio::test]
async fn z_after_a_yes_in_the_changed_box_writes_back_the_note_as_the_answer_gave_it() {
    let mut flow = friday(true).await;
    flow.fake.note_set_answer(Ok(stale(Some(THEIRS))));
    flow.editor_writes(MINE, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('z')).await;

    assert_eq!(sent(&flow)[2..], [(day(), THEIRS.len(), from(MINE))]);
    assert_eq!(flow.notice(), Some(UNDONE));
}

/// `z` after a yes in the Removed box removes the note that yes added.
#[tokio::test]
async fn z_after_a_yes_in_the_removed_box_removes_the_note_it_added() {
    let mut flow = friday(true).await;
    flow.fake.note_set_answer(Ok(stale(None)));
    flow.editor_writes(MINE, 0);
    flow.press(KeyCode::Char('a')).await;
    flow.press(KeyCode::Char('y')).await;

    flow.press(KeyCode::Char('z')).await;

    assert_eq!(sent(&flow)[2..], [(day(), 0, from(MINE))]);
}

/// Friday's note added, then, every save held, `z` and a new save out together: `z` first and
/// then `a`, or `a` first and then `z`. The numbers of `z`'s save and of the new one.
async fn undo_and_save_out(z_first: bool) -> (Flow, u64, u64) {
    let mut flow = added().await;
    flow.fake.hold_note_set();
    flow.editor_writes(CHANGED, 0);
    let keys = if z_first { ['z', 'a'] } else { ['a', 'z'] };
    for code in keys {
        flow.press(KeyCode::Char(code)).await;
    }
    let ids: Vec<u64> = flow.fake.note_sets().iter().map(|set| set.id).collect();
    let [_, first, second] = ids[..] else {
        panic!("three saves: {ids:?}");
    };
    let (undo, save) = if z_first {
        (first, second)
    } else {
        (second, first)
    };
    (flow, undo, save)
}

/// `z`'s save and a new note save out together each take their own answer, whichever went out
/// first and whichever answers first: neither is taken for the other, and neither drops the
/// other.
#[tokio::test]
async fn z_and_a_save_out_together_each_take_their_own_answer() {
    for z_first in [true, false] {
        for undo_answers_first in [true, false] {
            let (mut flow, undo, save) = undo_and_save_out(z_first).await;
            let case = format!("z first: {z_first}, undo answers first: {undo_answers_first}");
            let mut answers = vec![
                (save_saved(undo, ""), UNDONE),
                (save_saved(save, CHANGED), ADDED),
            ];
            if !undo_answers_first {
                answers.reverse();
            }

            for (answer, words) in answers {
                deliver(&mut flow, answer).await;
                assert_eq!(flow.notice(), Some(words), "{case}");
            }

            let flow_state = &flow.screen.note_flow;
            assert!(flow_state.undoing.is_none(), "{case}");
            assert!(matches!(flow_state.stage, Stage::Idle), "{case}");
            let record = &flow.screen.answers.last;
            assert!(matches!(record, Some(UndoRecord::Note(_))), "{case}");
        }
    }
}

/// While a note save is out, `C` goes to mail and `z` takes the record back at once: neither
/// waits for the save, and `z` says `undoing…` while its request is out.
#[tokio::test]
async fn while_a_note_save_is_out_c_and_z_do_not_wait() {
    let mut flow = added().await;
    flow.fake.hold_note_set();
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;

    let switched = flow.screen.update(Msg::Key(key(KeyCode::Char('C'))));
    flow.press(KeyCode::Char('z')).await;

    let to_mail = matches!(switched[..], [Effect::Session(SessionAsk::Switch)]);
    assert!(to_mail, "C gave {} effects", switched.len());
    assert_eq!(flow.notice(), Some(UNDOING));
    assert_eq!(sent(&flow)[2..], [(day(), 0, from(DAY_NOTE))]);
}

#[tokio::test]
async fn the_notes_record_shows_in_debug_by_lengths_alone() {
    let mut flow = budget_noted().await;
    flow.editor_writes(CHANGED, 0);
    flow.press(KeyCode::Char('a')).await;

    let Some(UndoRecord::Note(record)) = &flow.screen.answers.last else {
        panic!("no note record");
    };
    let debug = format!("{record:?}");
    assert!(!debug.contains("Ask for Q4"), "{debug}");
    let length = format!("restore_len: {}", BUDGET_NOTE.len());
    assert!(debug.contains(&length), "{debug}");
}
