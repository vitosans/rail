//! The event file on disk while the editor has it: `<dir>/<key>.txt`, owner-only, deleted when
//! its flow ends; `write` makes the note file too. Nothing here logs a path or the text, which
//! hold the user's own words.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rail_core::paths::create_private_dir;

use crate::tui::open::{older_than, sweep_dir};

/// How long a file may sit unchanged before a later flow deletes it: one day. A crash while
/// the editor is open leaves titles, guests and a description in the cache; an edit keeps no
/// stored base to compare a leftover with, so it is dropped rather than recovered.
pub const EVENT_FILE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// The extension that lets an editor treat the file as plain text.
const EXTENSION: &str = "txt";

/// Writes `text` to a new `<dir>/<key>.txt` (directory 0700, file 0600) and returns its path.
/// Whatever is at that path first, such as a file a killed run left, is removed: a symlink
/// itself, never what it points to. The file is then made new, so it is Rail's own, owner-only;
/// a write to it that fails removes it again.
///
/// # Errors
/// The directory cannot be made private, what is at the path cannot be removed, or the file
/// cannot be made new (something took the path between, and it is left alone) or written.
pub fn write(dir: &Path, key: &str, text: &str) -> io::Result<PathBuf> {
    create_private_dir(dir)?;
    let path = dir.join(format!("{key}.{EXTENSION}"));
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        Ok(()) | Err(_) => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    filled(options.open(&path)?, &path, text)?;
    Ok(path)
}

/// `text` written to `file`, the new file Rail made at `path`. A write that fails removes it,
/// so no part of the text is left for a later edit to take as the user's, and returns its error.
pub(super) fn filled(mut file: impl Write, path: &Path, text: &str) -> io::Result<()> {
    let written = file.write_all(text.as_bytes());
    drop(file);
    written.inspect_err(|_| remove(path))
}

/// A new event's file for as long as its flow holds it: dropped, it is deleted, so every end of
/// the flow removes it, quitting Rail included. No `Clone`, so one owner deletes it, and no
/// `Debug`, so its path stays out of the log.
pub struct EventFile(PathBuf);

impl EventFile {
    /// `write`'s file, deleted when the returned owner is dropped.
    ///
    /// # Errors
    /// As `write`.
    pub fn create(dir: &Path, key: &str, text: &str) -> io::Result<Self> {
        write(dir, key, text).map(Self)
    }

    /// Where the file is, for the editor alone.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for EventFile {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// Deletes the file at `path`. A file already gone is fine; any other failure is logged by its
/// kind alone.
pub fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(kind = ?error.kind(), "could not remove an event file");
    }
}

/// Deletes every file in `dir` not modified for `EVENT_FILE_MAX_AGE` before `now`, whatever its
/// name: an editor's backup or swap copy holds the same text. A failure is logged by its kind.
pub fn sweep(dir: &Path, now: SystemTime) {
    match sweep_dir(dir, older_than(now, EVENT_FILE_MAX_AGE), None) {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "removed event files a previous session left"),
        Err(error) => tracing::warn!(kind = ?error.kind(), "could not clean the event files"),
    }
}
