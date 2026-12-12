//! What `--file` reads and refuses: a full note with 4 KiB of trailing space on standard input,
//! a pipe's own error escaped, and an empty file at a path.

use std::io;

use rail_core::ops::MAX_NOTE_BYTES;

use super::{DEC_2, piped};
use crate::cmd::calendar::notes::file_note;
use crate::tui::note_file::When;

/// A standard input whose read fails with `words`.
struct FailsWith(&'static str);

impl io::Read for FailsWith {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other(self.0))
    }
}

/// The room past a full note is 4 KiB, so 4096 bytes of trailing space still pipe as the note.
#[test]
fn a_full_note_with_four_kibibytes_of_trailing_space_is_piped() {
    let full = format!("{}{}", "a".repeat(MAX_NOTE_BYTES), " ".repeat(4096));

    let read = piped(full.as_bytes(), When::Day(DEC_2));

    assert_eq!(read, Ok("a".repeat(MAX_NOTE_BYTES)));
}

#[test]
fn a_pipes_error_is_refused_with_its_controls_escaped() {
    let refused = piped(FailsWith("pipe\u{1b}[2J"), When::Day(DEC_2));

    let words = "Could not read standard input: pipe\\u{1b}[2J";
    assert_eq!(refused, Err(words.to_string()));
}

/// An empty file at a path is refused as an empty pipe is; standard input is not read.
#[test]
fn an_empty_file_at_a_path_is_refused_with_the_command_that_removes_the_note() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.md");
    std::fs::write(&path, "").unwrap();
    let unused = &b"from the pipe"[..];

    let refused = file_note(&path, unused, When::Day(DEC_2)).map_err(|error| error.to_string());

    let words = "the file is empty; to remove a note, run `rail calendar note 2026-12-02 --remove` \
                 in a terminal";
    assert_eq!(refused, Err(words.to_string()));
}
