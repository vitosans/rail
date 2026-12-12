//! The note file the editor has: `<dir>/<key>.txt`, owner-only, holding the note and nothing
//! else, as a note may be Markdown. Its key names what is edited and is built only from a parsed
//! day or id. A file a crash, or a text kept after a `Stale` answer, left behind opens again when
//! it holds text the store lacks. Nothing here logs a path or the text, which is the user's own.

use std::io;
use std::path::{Path, PathBuf};

use jiff::civil::Date;
use rail_core::guarded::{GuardedReadError, read_capped};
use rail_core::ops::notes::note_text;
use rail_core::ops::{MAX_NOTE_BYTES, NOTE_TOO_LARGE};

use crate::tui::event_file::disk;

/// Room past `MAX_NOTE_BYTES` for whitespace `normalize` trims, such as an editor's blank lines.
pub const LEFTOVER_MARGIN: usize = 4 * 1024;
/// The most a note file, or a note on standard input, is read to.
pub const READ_CAP: usize = MAX_NOTE_BYTES + LEFTOVER_MARGIN;
/// What Rail says as the editor opens a leftover's text, as mail says it.
const LEFTOVER_NOTICE: &str = "opened the text from your last editor session";
const NOT_UTF8: &str = "The note is not UTF-8 text.";
const NOT_REGULAR: &str = "The note file is not a regular file.";
/// The extension `disk::write` gives the file, so an editor treats it as plain text.
const EXTENSION: &str = "txt";

/// What a note is for: a day, an event by its number, or an event note by its own id (`k5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Day(Date),
    Event(i64),
    Note(i64),
}

/// A note file already on disk as the editor opens.
#[derive(PartialEq, Eq)]
pub enum Leftover {
    /// It holds text the store does not.
    Text(PathBuf),
    /// It could not be read: the editor gets it as it is, with no claim about its text.
    Unreadable(PathBuf),
}

impl Leftover {
    /// Where the file is, for the editor alone.
    pub fn into_path(self) -> PathBuf {
        match self {
            Self::Text(path) | Self::Unreadable(path) => path,
        }
    }
}

/// What Rail says as the editor opens `leftover`: mail's notice for a text, and nothing for a
/// file that could not be read, as the editor gets it with no claim about what it holds.
pub fn leftover_notice(leftover: &Leftover) -> Option<&'static str> {
    match leftover {
        Leftover::Text(_) => Some(LEFTOVER_NOTICE),
        Leftover::Unreadable(_) => None,
    }
}

/// The keys of `target`'s note file, in the order a leftover is looked for; the editor writes
/// to the first. An event's note is `note-<n>` once it has one (`note_id`), with a first note's
/// `event-<e>` after it, so a file a crashed first save left still opens later.
pub fn note_keys(target: When, note_id: Option<i64>) -> Vec<String> {
    match (target, note_id) {
        (When::Day(day), _) => vec![format!("day-{day}")],
        (When::Note(id), _) => vec![format!("note-{id}")],
        (When::Event(event), Some(note)) => vec![format!("note-{note}"), format!("event-{event}")],
        (When::Event(event), None) => vec![format!("event-{event}")],
    }
}

/// Where the note file of `key` lives in `dir`.
pub fn path_of(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.{EXTENSION}"))
}

/// Writes `text` as a new `<dir>/<key>.txt` (directory 0700, file 0600), with one final newline
/// when it is not empty, and returns its path. As `disk::write`: whatever was at the path is
/// removed first, a link itself and never what it points to.
///
/// # Errors
/// As `disk::write`.
pub fn write(dir: &Path, key: &str, text: &str) -> io::Result<PathBuf> {
    let text = if text.is_empty() {
        String::new()
    } else {
        format!("{text}\n")
    };
    disk::write(dir, key, &text)
}

/// The note in the regular file at `path`, read no further than `READ_CAP` and then through
/// `normalize` and the size rule.
///
/// # Errors
/// The words to show: too large, not UTF-8, not a regular file, or why it could not be read.
pub fn read_back(path: &Path) -> Result<String, String> {
    match read_capped(path, READ_CAP as u64) {
        Ok(bytes) => text_of(bytes),
        Err(GuardedReadError::TooLarge) => Err(NOTE_TOO_LARGE.to_string()),
        Err(GuardedReadError::NotRegular) => Err(NOT_REGULAR.to_string()),
        Err(GuardedReadError::Io(error)) => Err(unreadable(&error)),
    }
}

/// `bytes` as a note: UTF-8, through `normalize`, at most `MAX_NOTE_BYTES`.
///
/// # Errors
/// "The note is not UTF-8 text.", or the size sentence.
pub fn text_of(bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|_| NOT_UTF8.to_string())?;
    note_text(&text).map_err(|error| error.message)
}

/// Why a note could not be read, in the system's words.
pub fn unreadable(error: &io::Error) -> String {
    format!("Could not read the note file: {error}")
}

/// The file at one of `keys`, in their order, that holds what `stored` (none counts as empty)
/// does not, or that cannot be read back. A file equal to it holds nothing the store lacks, so
/// it is deleted and the walk goes on; so is a link, which the editor must never open. A `dir`
/// that is not a directory holds no file at all.
pub fn leftover(dir: &Path, keys: &[String], stored: Option<&str>) -> Option<Leftover> {
    let stored = stored.unwrap_or("");
    for key in keys {
        let path = path_of(dir, key);
        match std::fs::symlink_metadata(&path) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Ok(found) if found.file_type().is_symlink() => {
                discard(&path);
                continue;
            }
            Ok(_) | Err(_) => {}
        }
        match read_back(&path) {
            Err(_) => return Some(Leftover::Unreadable(path)),
            Ok(text) if text != stored => return Some(Leftover::Text(path)),
            Ok(_) => discard(&path),
        }
    }
    None
}

/// Deletes the file at `path`; one already gone is fine.
///
/// # Errors
/// Any other failure to delete it.
pub fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Moves the note file at `from` to `key` in `dir`, holding `text`: the new file is written as
/// `write` writes it, and `from` removed after, so the text is always in one of them. When `from`
/// is already the file of `key`, nothing moves.
///
/// # Errors
/// As `write`, with `from` left as it was; or the failure to remove `from`, with the text in
/// both files.
pub fn move_to(dir: &Path, from: &Path, key: &str, text: &str) -> io::Result<PathBuf> {
    if path_of(dir, key) == from {
        return Ok(from.to_path_buf());
    }
    let to = write(dir, key, text)?;
    remove(from)?;
    Ok(to)
}

/// `remove`, a failure logged by its kind alone: the file is then kept.
fn discard(path: &Path) {
    if let Err(error) = remove(path) {
        tracing::warn!(kind = ?error.kind(), "could not remove a note file");
    }
}
