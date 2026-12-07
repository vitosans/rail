//! The event file on disk: private, named by its key, and gone when its flow ends or when a
//! crash left it behind for a day.

use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::disk::{EVENT_FILE_MAX_AGE, filled, remove, sweep, write};

const TEXT: &str = "Title: Lunch\nStart: 2025-10-10 15:00\nEnd: 2025-10-10 15:30\n\n";
const HOUR: Duration = Duration::from_secs(60 * 60);

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

#[test]
fn the_file_is_its_key_as_text_owner_only_in_an_owner_only_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("cache").join("events");
    let path = write(&dir, "new-7-123", TEXT).unwrap();
    assert_eq!(path, dir.join("new-7-123.txt"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn writing_again_replaces_the_text_and_tightens_the_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("events");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(
        &dir,
        "new-7-123",
        "a much longer first text than the second\n",
    )
    .unwrap();
    let path = write(&dir, "new-7-123", TEXT).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn writing_a_shorter_text_again_leaves_none_of_the_longer() {
    let tmp = tempfile::tempdir().unwrap();
    let longer = format!("{TEXT}Where: Room 4\nGuests: sam@example.com\n");
    write(tmp.path(), "new-7-123", &longer).unwrap();
    let path = write(tmp.path(), "new-7-123", TEXT).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
}

/// A link left at the file's name is removed, not followed: what it points to is untouched.
#[test]
fn a_symlink_at_the_path_is_replaced_and_what_it_points_to_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let other = tmp.path().join("other.txt");
    std::fs::write(&other, "not Rail's\n").unwrap();
    std::os::unix::fs::symlink(&other, tmp.path().join("new-7-123.txt")).unwrap();

    let path = write(tmp.path(), "new-7-123", TEXT).unwrap();

    assert_eq!(std::fs::read_to_string(&other).unwrap(), "not Rail's\n");
    assert!(std::fs::symlink_metadata(&path).unwrap().is_file());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
    assert_eq!(mode(&path), 0o600);
}

/// A file a killed run left with another mode is replaced by a new owner-only one.
#[test]
fn a_leftover_readable_by_others_is_replaced_by_an_owner_only_file() {
    let tmp = tempfile::tempdir().unwrap();
    let left = tmp.path().join("new-7-123.txt");
    std::fs::write(&left, "left by a killed run\n").unwrap();
    std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o644)).unwrap();

    let path = write(tmp.path(), "new-7-123", TEXT).unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
    assert_eq!(mode(&path), 0o600);
}

/// A file that takes `room` bytes, as a nearly full disk would, and then refuses the rest.
struct Full {
    file: std::fs::File,
    room: usize,
}

impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.room == 0 {
            return Err(io::Error::from(io::ErrorKind::StorageFull));
        }
        let taken = bytes.len().min(self.room);
        self.room -= taken;
        self.file.write(&bytes[..taken])
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// A write that fails part way removes the file Rail made, so no part of the text is left for a
/// later edit to take as the user's, and its error comes back.
#[test]
fn a_write_that_fails_part_way_removes_the_file_and_returns_its_error() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("day-2026-12-02.txt");
    let file = std::fs::File::create_new(&path).unwrap();

    let failed = filled(Full { file, room: 4 }, &path, TEXT).unwrap_err();

    assert_eq!(failed.kind(), io::ErrorKind::StorageFull);
    assert!(!path.exists(), "the part written stays");
}

#[test]
fn remove_deletes_the_file_and_a_missing_one_is_no_trouble() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write(tmp.path(), "new-7-123", TEXT).unwrap();
    remove(&path);
    assert!(!path.exists());
    remove(&path);
    assert!(!path.exists());
}

#[test]
fn the_sweep_deletes_a_file_left_for_more_than_a_day() {
    let tmp = tempfile::tempdir().unwrap();
    let left = write(tmp.path(), "new-7-99", TEXT).unwrap();
    let backup = tmp.path().join("new-7-99.txt~");
    std::fs::write(&backup, TEXT).unwrap();
    sweep(tmp.path(), modified(&left) + EVENT_FILE_MAX_AGE + HOUR);
    assert!(!left.exists(), "a file a day and an hour old stays");
    assert!(
        !backup.exists(),
        "an editor's copy a day and an hour old stays"
    );
}

#[test]
fn the_sweep_keeps_a_file_an_hour_old() {
    let tmp = tempfile::tempdir().unwrap();
    let recent = write(tmp.path(), "new-7-123", TEXT).unwrap();
    sweep(tmp.path(), modified(&recent) + HOUR);
    assert!(recent.exists());
}

#[test]
fn the_sweep_keeps_a_file_more_than_half_a_day_old() {
    let tmp = tempfile::tempdir().unwrap();
    let recent = write(tmp.path(), "new-7-123", TEXT).unwrap();
    sweep(tmp.path(), modified(&recent) + 13 * HOUR);
    assert!(recent.exists(), "a file 13 hours old went");
}

#[test]
fn the_sweep_of_a_missing_directory_does_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("events");
    sweep(&dir, SystemTime::now());
    assert!(!dir.exists());
}

#[test]
fn files_last_a_day() {
    assert_eq!(EVENT_FILE_MAX_AGE, Duration::from_secs(24 * 60 * 60));
}
