//! A note's limits as the documentation states them, written out as numbers rather than read
//! from the constants: 64 KiB of text, and a first line of 120 characters.

use super::notes::{note_line, note_text};
use super::{ErrorCode, NOTE_TOO_LARGE};

#[test]
fn a_note_of_65536_bytes_is_kept_and_one_of_65537_is_refused() {
    let kept = note_text(&"a".repeat(65_536)).unwrap();
    assert_eq!(kept.len(), 65_536);
    let refused = note_text(&"a".repeat(65_537)).unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (ErrorCode::InvalidInput, NOTE_TOO_LARGE)
    );
}

#[test]
fn a_first_line_of_120_characters_is_whole_and_one_of_121_is_cut() {
    let whole = "b".repeat(120);
    assert_eq!(note_line(&whole), (whole.clone(), false));
    assert_eq!(note_line(&"b".repeat(121)), (whole, true));
}
