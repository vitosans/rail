//! A note write's rule: an equal text answers as if written, a base that still matches writes,
//! any other base is `Stale` and writes nothing, and a note id never makes a note.

use super::calendar_events_tests::write_events;
use super::calendar_tests::NOW;
use super::notes::{NoteKey, NoteWritten};
use super::notes_tests::{
    DAY, SAVED_AT, TEXT, TITLE, base, note_id_of, saved, store_with_standup, stored, write,
    write_at,
};
use crate::ops::NoteBase;

#[test]
fn an_equal_text_answers_as_if_written_and_writes_nothing() {
    let (mut store, _, id) = store_with_standup();
    let event = || NoteKey::Event(id);
    let first = write_at(&mut store, event(), TEXT, NoteBase::Empty, SAVED_AT);
    assert_eq!(first, saved(TEXT));
    let resent = write(&mut store, event(), TEXT, NoteBase::Empty);
    assert_eq!(resent, saved(TEXT), "a resend");
    let on_a_stale_base = write(&mut store, event(), TEXT, base("older"));
    assert_eq!(on_a_stale_base, saved(TEXT), "a stale base");
    let note = stored(Some(note_id_of(&store, id)), TEXT, SAVED_AT, Some(TITLE));
    assert_eq!(
        store.note_of_event(id).unwrap(),
        Some(note),
        "not written again"
    );
    let day = || NoteKey::Day(DAY.into());
    let removed = write(&mut store, day(), "", NoteBase::Empty);
    assert_eq!(removed, NoteWritten::Removed, "there was none");
    let removed = write(&mut store, day(), "", base("older"));
    assert_eq!(
        removed,
        NoteWritten::Removed,
        "there was none, whatever the base"
    );
}

#[test]
fn a_base_that_no_longer_matches_is_stale_and_writes_nothing() {
    let (mut store, _, id) = store_with_standup();
    let event = || NoteKey::Event(id);
    write_at(&mut store, event(), TEXT, NoteBase::Empty, SAVED_AT);
    let current = store.note_of_event(id).unwrap();
    assert!(current.is_some());
    let stale = NoteWritten::Stale(current.clone());
    assert_eq!(write(&mut store, event(), "mine", base("older")), stale);
    assert_eq!(
        write(&mut store, event(), "", base("older")),
        stale,
        "a removal"
    );
    let expected_none = write(&mut store, event(), "mine", NoteBase::Empty);
    assert_eq!(expected_none, stale, "no note expected");
    assert_eq!(store.note_of_event(id).unwrap(), current, "nothing written");
    let removed = write(&mut store, event(), "", base(TEXT));
    assert_eq!(removed, NoteWritten::Removed);
    let removed_meanwhile = write(&mut store, event(), "mine", base(TEXT));
    assert_eq!(removed_meanwhile, NoteWritten::Stale(None));
    assert_eq!(store.note_of_event(id).unwrap(), None);
}

#[test]
fn any_overwrites_and_a_matching_digest_replaces_in_the_same_row() {
    let (mut store, _, id) = store_with_standup();
    let event = || NoteKey::Event(id);
    write_at(&mut store, event(), TEXT, NoteBase::Empty, SAVED_AT);
    let note_id = note_id_of(&store, id);
    let overwritten = write(&mut store, event(), "second", NoteBase::Any);
    assert_eq!(overwritten, saved("second"));
    let replaced = write(&mut store, event(), "third", base("second"));
    assert_eq!(replaced, saved("third"));
    let note = stored(Some(note_id), "third", NOW, Some(TITLE));
    assert_eq!(store.note_of_event(id).unwrap(), Some(note));
    let removed = write(&mut store, event(), "", NoteBase::Any);
    assert_eq!(removed, NoteWritten::Removed);
    assert_eq!(store.event_note(note_id).unwrap(), None);
}

#[test]
fn a_note_id_writes_its_row_whatever_its_event_and_never_makes_one() {
    let (mut store, primary, id) = store_with_standup();
    let first = NoteKey::Event(id);
    write_at(&mut store, first, TEXT, NoteBase::Empty, SAVED_AT);
    let note_id = note_id_of(&store, id);
    write_events(&mut store, primary, Vec::new());
    let gone = write(&mut store, NoteKey::Event(id), "mine", NoteBase::Any);
    assert_eq!(gone, NoteWritten::EventGone);
    let key = || NoteKey::Note(note_id);
    assert_eq!(write(&mut store, key(), "kept", base(TEXT)), saved("kept"));
    let note = stored(Some(note_id), "kept", NOW, Some(TITLE));
    assert_eq!(store.event_note(note_id).unwrap(), Some(note));
    let removed = write(&mut store, key(), "", base("kept"));
    assert_eq!(removed, NoteWritten::Removed);
    let resent = write(&mut store, key(), "", base("kept"));
    assert_eq!(resent, NoteWritten::Removed, "a resend");
    for base in [NoteBase::Any, NoteBase::Empty, base("kept")] {
        let written = write(&mut store, key(), "again", base.clone());
        assert_eq!(written, NoteWritten::NoteGone, "{base:?}");
    }
    let rows: i64 = store
        .conn()
        .query_row("SELECT count(*) FROM event_notes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}
