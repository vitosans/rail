//! The note file on disk: private, named by its key, written with one final newline and read
//! back through `normalize` and the size rule; what an earlier editor session left there; and a
//! file moved to another key.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::civil::date;
use rail_core::ops::{MAX_NOTE_BYTES, NOTE_TOO_LARGE};

use super::note_file::{
    LEFTOVER_MARGIN, Leftover, When, leftover, leftover_notice, move_to, note_keys, path_of,
    read_back, remove, write,
};

const DAY: &str = "day-2026-12-02";
const NOT_REGULAR: &str = "The note file is not a regular file.";

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn keys(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

/// A file at `<dir>/<key>.txt` holding `text` as given, not as `write` writes it.
fn placed(dir: &Path, key: &str, text: &[u8]) -> PathBuf {
    let path = path_of(dir, key);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn the_file_is_its_key_as_text_with_one_final_newline_owner_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("cache").join("notes");

    let path = write(&dir, DAY, "Bring the sheet.\n\nAsk Kim.").unwrap();

    assert_eq!(path, dir.join("day-2026-12-02.txt"));
    assert_eq!(path, path_of(&dir, DAY));
    assert_eq!(text(&path), "Bring the sheet.\n\nAsk Kim.\n");
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn a_new_note_starts_as_an_empty_file() {
    let tmp = tempfile::tempdir().unwrap();

    let path = write(tmp.path(), "event-812", "").unwrap();

    assert_eq!(text(&path), "");
}

/// A link left at the key's name is removed, not followed: what it points to is untouched.
#[test]
fn a_symlink_at_the_keys_path_is_replaced_and_what_it_points_to_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tmp.path().join("other.txt");
    std::fs::write(&other, "not Rail's\n").unwrap();
    std::os::unix::fs::symlink(&other, path_of(tmp.path(), DAY)).unwrap();

    let path = write(tmp.path(), DAY, "Mine.").unwrap();

    assert_eq!(text(&other), "not Rail's\n");
    assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
    assert_eq!(text(&path), "Mine.\n");
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn a_byte_order_mark_and_crlf_line_ends_are_read_back_normalised() {
    let tmp = tempfile::tempdir().unwrap();
    let path = placed(
        tmp.path(),
        DAY,
        "\u{feff}One\r\nTwo\rThree  \r\n\r\n".as_bytes(),
    );

    assert_eq!(read_back(&path), Ok("One\nTwo\nThree".to_string()));
}

#[test]
fn a_file_that_is_not_utf8_is_refused_in_its_words() {
    let tmp = tempfile::tempdir().unwrap();
    let path = placed(tmp.path(), DAY, b"caf\xe9");

    let refused = read_back(&path);

    assert_eq!(refused, Err("The note is not UTF-8 text.".to_string()));
}

#[test]
fn a_fifo_or_a_directory_is_refused_as_not_a_regular_file() {
    let tmp = tempfile::tempdir().unwrap();
    let fifo = path_of(tmp.path(), DAY);
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.is_ok_and(|status| status.success()), "mkfifo");

    assert_eq!(read_back(&fifo), Err(NOT_REGULAR.to_string()));
    assert_eq!(read_back(tmp.path()), Err(NOT_REGULAR.to_string()));
}

#[test]
fn a_file_that_cannot_be_opened_says_so_with_the_systems_reason() {
    let tmp = tempfile::tempdir().unwrap();

    let refused = read_back(&path_of(tmp.path(), DAY)).unwrap_err();

    assert!(
        refused.starts_with("Could not read the note file: ") && refused.len() > 30,
        "{refused}"
    );
}

/// A whole note followed by the margin of trailing space reads back as the note; one byte more
/// of text, or of space past the margin, is refused in the size sentence.
#[test]
fn a_full_note_with_trailing_space_passes_and_a_byte_more_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let full = "a".repeat(MAX_NOTE_BYTES);
    let margin = " ".repeat(LEFTOVER_MARGIN);
    let too_large = Err(NOTE_TOO_LARGE.to_string());

    let path = placed(tmp.path(), DAY, format!("{full}{margin}").as_bytes());
    assert_eq!(read_back(&path), Ok(full.clone()));
    placed(tmp.path(), DAY, format!("{full}a").as_bytes());
    assert_eq!(read_back(&path), too_large);
    placed(tmp.path(), DAY, format!("{full}{margin} ").as_bytes());
    assert_eq!(read_back(&path), too_large);
}

/// The room past a full note is 4 KiB, so 4096 bytes of trailing space still read back.
#[test]
fn a_full_note_with_four_kibibytes_of_trailing_space_reads_back() {
    let tmp = tempfile::tempdir().unwrap();
    let full = "a".repeat(MAX_NOTE_BYTES);
    let spaced = format!("{full}{}", " ".repeat(4096));

    let path = placed(tmp.path(), DAY, spaced.as_bytes());

    assert_eq!(read_back(&path), Ok(full));
}

#[test]
fn a_file_equal_to_the_stored_note_is_deleted_and_nothing_is_left() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write(tmp.path(), DAY, "Bring the sheet.").unwrap();

    let found = leftover(tmp.path(), &keys(&[DAY]), Some("Bring the sheet."));

    assert!(found.is_none());
    assert!(!path.exists());
}

/// No stored note counts as an empty one, so an empty file for a first note is nothing left.
#[test]
fn an_empty_file_for_a_note_never_saved_is_nothing_left() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write(tmp.path(), "event-812", "").unwrap();

    let found = leftover(tmp.path(), &keys(&["event-812"]), None);

    assert!(found.is_none());
    assert!(!path.exists());
}

#[test]
fn a_file_with_other_text_is_a_leftover_and_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write(tmp.path(), DAY, "Mine.").unwrap();

    let over_a_note = leftover(tmp.path(), &keys(&[DAY]), Some("Theirs."));
    let over_none = leftover(tmp.path(), &keys(&[DAY]), None);

    assert!(over_a_note == Some(Leftover::Text(path.clone())));
    assert!(over_none == Some(Leftover::Text(path.clone())));
    assert_eq!(text(&path), "Mine.\n");
}

#[test]
fn a_file_that_cannot_be_read_back_is_unreadable_and_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let path = placed(tmp.path(), "note-5", b"\xff\xfe");

    let found = leftover(tmp.path(), &keys(&["note-5"]), Some("Stored."));

    assert!(found == Some(Leftover::Unreadable(path.clone())));
    assert!(path.exists());
}

/// A notes directory that is a plain file can hold no note file, so nothing is left over and
/// the write that follows says why.
#[test]
fn a_notes_directory_that_is_a_plain_file_holds_no_leftover() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("notes");
    std::fs::write(&dir, "not a directory").unwrap();

    let found = leftover(&dir, &keys(&[DAY, "event-812"]), None);

    assert!(found.is_none());
}

#[test]
fn the_note_key_is_looked_at_before_the_event_key() {
    let tmp = tempfile::tempdir().unwrap();
    let note = write(tmp.path(), "note-5", "From the note file.").unwrap();
    let event = write(tmp.path(), "event-812", "From the event file.").unwrap();

    let found = leftover(tmp.path(), &keys(&["note-5", "event-812"]), Some("Stored."));

    assert!(found == Some(Leftover::Text(note)));
    assert!(event.exists());
}

/// A first note's file whose flow crashed opens on a later edit, once the note's own file is
/// gone: here it holds the stored text, so it is deleted and the walk goes on.
#[test]
fn the_event_file_opens_once_the_note_file_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let note = write(tmp.path(), "note-5", "Stored.").unwrap();
    let event = write(tmp.path(), "event-812", "From the event file.").unwrap();

    let found = leftover(tmp.path(), &keys(&["note-5", "event-812"]), Some("Stored."));

    assert!(found == Some(Leftover::Text(event)));
    assert!(!note.exists());
}

/// The editor never opens a link: one at a key is removed, never what it points to, and the
/// walk goes on to the next key.
#[test]
fn a_symlink_at_a_key_is_removed_and_the_walk_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tmp.path().join("other.txt");
    std::fs::write(&other, "not Rail's\n").unwrap();
    let link = path_of(tmp.path(), "note-5");
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let event = write(tmp.path(), "event-812", "From the event file.").unwrap();

    let found = leftover(tmp.path(), &keys(&["note-5", "event-812"]), Some("Stored."));

    assert!(found == Some(Leftover::Text(event)));
    assert!(std::fs::symlink_metadata(&link).is_err(), "the link stays");
    assert_eq!(text(&other), "not Rail's\n");
}

#[test]
fn only_a_leftover_with_text_gives_the_notice() {
    let path = PathBuf::from("/k/notes/day-2026-12-02.txt");

    let notices = [
        leftover_notice(&Leftover::Text(path.clone())),
        leftover_notice(&Leftover::Unreadable(path)),
    ];

    let notice = "opened the text from your last editor session";
    assert_eq!(notices, [Some(notice), None]);
}

#[test]
fn the_keys_name_the_day_the_kept_note_or_the_event_and_its_note() {
    assert_eq!(note_keys(When::Day(date(2026, 12, 2)), None), [DAY]);
    assert_eq!(note_keys(When::Note(5), Some(5)), ["note-5"]);
    assert_eq!(
        note_keys(When::Event(812), Some(5)),
        ["note-5", "event-812"]
    );
    assert_eq!(note_keys(When::Event(812), None), ["event-812"]);
}

#[test]
fn removing_deletes_the_file_and_one_already_gone_is_fine() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write(tmp.path(), DAY, "Mine.").unwrap();

    remove(&path).unwrap();

    assert!(!path.exists());
    assert!(remove(&path).is_ok());
}

#[test]
fn a_move_writes_the_text_at_the_new_key_and_then_removes_the_old_file() {
    let tmp = tempfile::tempdir().unwrap();
    let from = write(tmp.path(), "note-5", "Mine.").unwrap();

    let moved = move_to(tmp.path(), &from, "event-812", "Mine.").unwrap();

    assert_eq!(moved, path_of(tmp.path(), "event-812"));
    assert_eq!(text(&moved), "Mine.\n");
    assert_eq!(mode(&moved), 0o600);
    assert!(!from.exists());
}

/// Moved to the key it already has, the file stays as it was, with nothing written.
#[test]
fn a_move_to_the_files_own_key_leaves_it_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let from = placed(tmp.path(), DAY, b"Mine.  \n\n");

    let moved = move_to(tmp.path(), &from, DAY, "Mine.").unwrap();

    assert_eq!(moved, from);
    assert_eq!(text(&moved), "Mine.  \n\n");
}

#[test]
fn a_move_that_cannot_write_leaves_the_old_file() {
    let tmp = tempfile::tempdir().unwrap();
    let from = write(tmp.path(), "note-5", "Mine.").unwrap();
    let blocked = tmp.path().join("blocked");
    std::fs::write(&blocked, "a plain file").unwrap();

    let moved = move_to(&blocked, &from, "event-812", "Mine.");

    assert!(moved.is_err());
    assert_eq!(text(&from), "Mine.\n");
}
