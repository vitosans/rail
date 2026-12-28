//! One daemon per data directory. The running daemon holds an advisory lock on `store.lock`,
//! beside `rail.db`, for its whole life, and writes its runtime directory and its pid into the
//! file, a line each. Two
//! daemons that listen in different runtime directories never meet on `daemon.lock`, yet would
//! write one store; this lock is where they meet. A client reads the same file to say why the
//! daemon it would start, or did start, cannot run.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::connect::open_lock_file;
use crate::error::ErrorClass;
use crate::ops::{ErrorCode, OpError};
use crate::paths::{Paths, canonical_dir};

/// How long a held lock is waited for, and how often it is tried. A process forked by a thread
/// of the previous holder (an `op` call, say) carries the lock until its `exec`, so a lock that
/// is held for a few milliseconds is not another daemon.
const LOCK_RETRIES: u32 = 20;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(25);

/// The most of the lock file a reader takes: a path, and little more than a path can be.
const MAX_HOLDER_BYTES: u64 = 4096;

/// The most digits a pid is read from: enough for any `u32`.
const MAX_PID_DIGITS: usize = 10;

/// What the holding daemon wrote about itself. Read from a file, so both are outside text.
#[derive(Debug, PartialEq, Eq)]
struct Holder {
    runtime_dir: PathBuf,
    pid: Option<u32>,
}

/// Try `file`'s lock for about half a second without blocking the thread; false when it stayed
/// held. By path, to say which `try_lock` is meant: std's `File` has one of that name too.
pub(super) async fn lock_within_retries(file: &File) -> std::io::Result<bool> {
    for _ in 0..LOCK_RETRIES {
        match fs4::FileExt::try_lock(file) {
            Ok(()) => return Ok(true),
            Err(fs4::TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY_DELAY).await,
            Err(fs4::TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(false)
}

/// The daemon's hold on the mail store. Dropping it empties the file, so a later reader never
/// takes a daemon that is gone for the holder, and releases the lock.
pub(super) struct StoreLock {
    file: File,
}

impl StoreLock {
    /// Take the lock for the daemon that listens in `paths.runtime_dir`, creating the data
    /// directory (0700) and the lock file (0600 from the start) if they are missing. Refuses
    /// with `in_use` when another daemon holds it.
    pub(super) async fn take(paths: &Paths) -> Result<Self, OpError> {
        let io = |e: std::io::Error| OpError::io(ErrorCode::Daemon, "locking the mail store", &e);
        let path = paths.store_lock_file();
        let mut file = open_lock_file(&paths.data_dir, &path).map_err(io)?;
        if !lock_within_retries(&file).await.map_err(io)? {
            // The lock file is open for writing only; the holder's line is read afresh.
            let holder = File::open(&path).ok().and_then(|mut f| read_holder(&mut f));
            return Err(in_use(holder.as_ref()));
        }
        // The line only tells a refused client whom to stop; the lock is what keeps a second
        // daemon out, so a line that cannot be written (a full disk) does not stop this one.
        if let Err(error) = write_holder(&mut file, &paths.runtime_dir) {
            tracing::warn!(%error, "could not write the holder into the store lock file");
        }
        Ok(Self { file })
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        if let Err(error) = self.file.set_len(0) {
            tracing::warn!(%error, "could not empty the store lock file");
        }
    }
}

/// Replace the file's content with `runtime_dir` and this process's pid, a line each, in
/// place: the lock lives on this file, so it cannot be swapped for a new one.
fn write_holder(file: &mut File, runtime_dir: &Path) -> std::io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(runtime_dir.as_os_str().as_bytes())?;
    file.write_all(format!("\n{}\n", std::process::id()).as_bytes())
}

/// What the holder wrote, if it wrote a runtime directory that reads as a path. The pid is the
/// last line and is taken only when it is a few digits; anything else there is left as part of
/// the path (a path may hold a newline), which then matches no directory of ours.
fn read_holder(file: &mut File) -> Option<Holder> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).ok()?;
    file.take(MAX_HOLDER_BYTES).read_to_end(&mut bytes).ok()?;
    while bytes.last().is_some_and(|byte| *byte == b'\n') {
        bytes.pop();
    }
    let pid = split_pid(&mut bytes);
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    let runtime_dir = PathBuf::from(OsString::from_vec(bytes));
    Some(Holder { runtime_dir, pid })
}

/// Cut a last line of one to `MAX_PID_DIGITS` digits off `bytes` and return it as a pid.
fn split_pid(bytes: &mut Vec<u8>) -> Option<u32> {
    let newline = bytes.iter().rposition(|byte| *byte == b'\n')?;
    let digits = &bytes[newline + 1..];
    if digits.is_empty() || digits.len() > MAX_PID_DIGITS || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let pid = std::str::from_utf8(digits).ok()?.parse().ok()?;
    bytes.truncate(newline);
    Some(pid)
}

/// Rail's words for a mail store another daemon holds.
fn refusal() -> OpError {
    OpError::new(
        ErrorCode::Daemon,
        ErrorClass::Permanent,
        "another Rail daemon is using this mail store",
    )
}

/// The refusal of a mail store a daemon in another runtime directory holds. What the holder
/// wrote was read from a file, so it goes into `detail`; the message and the hint are Rail's
/// own words.
fn in_use(holder: Option<&Holder>) -> OpError {
    match holder {
        Some(holder) => {
            let dir = holder.runtime_dir.display();
            let detail = match holder.pid {
                Some(pid) => format!(
                    "that daemon's runtime directory is {dir}, its process id is {pid}"
                ),
                None => format!("that daemon's runtime directory is {dir}"),
            };
            refusal().with_detail(detail).with_hint(
                "stop it with `rail daemon stop` run with RAIL_RUNTIME_DIR set to that directory, or run this command with the same RAIL_RUNTIME_DIR",
            )
        }
        None => refusal().with_hint(
            "stop the other `rail daemon run` process, or run this command with the RAIL_RUNTIME_DIR that daemon was started with",
        ),
    }
}

/// The refusal of a mail store held by a daemon that names this client's own runtime directory
/// and does not answer there: one that outlived the directory (a logout removed it and left
/// the process). `rail daemon stop` cannot reach it, so the hint is to stop the process.
fn left_over(holder: &Holder) -> OpError {
    let error = refusal().with_hint(
        "a daemon left from an earlier session holds the mail store and no longer answers; stop that `rail daemon run` process, then run this command again",
    );
    match holder.pid {
        Some(pid) => error.with_detail(format!("that daemon's process id is {pid}")),
        None => error,
    }
}

/// The holder of this data directory's store lock: `None` when the store is free, `Some(None)`
/// when it is held and the holder left nothing readable. A shared lock is taken for an instant
/// to find out and let go at once: shared, so two clients that look together do not take each
/// other for a daemon, and a read-only descriptor is enough for it. A missing lock file, or
/// one that cannot be read, is a free store, and the daemon itself reports what is wrong with
/// it.
fn held_by(paths: &Paths) -> Option<Option<Holder>> {
    let mut file = File::open(paths.store_lock_file()).ok()?;
    match fs4::FileExt::try_lock_shared(&file) {
        Ok(()) | Err(fs4::TryLockError::Error(_)) => None,
        Err(fs4::TryLockError::WouldBlock) => Some(read_holder(&mut file)),
    }
}

fn is_ours(holder: &Holder, paths: &Paths) -> bool {
    canonical_dir(&holder.runtime_dir) == canonical_dir(&paths.runtime_dir)
}

/// For a client whose own runtime directory has no daemon: `Some` refusal when a daemon in
/// another runtime directory holds this data directory's store lock, `None` when the store is
/// free or the holder is this client's own daemon (one that is still starting).
pub fn store_in_use(paths: &Paths) -> Option<OpError> {
    match held_by(paths)? {
        Some(holder) if is_ours(&holder, paths) => None,
        holder => Some(in_use(holder.as_ref())),
    }
}

/// For a client whose daemon did not answer within the start timeout: a held store is the
/// reason whoever the line names. A holder with this client's own runtime directory has had
/// its time to start, so it is a daemon left over from before the directory was replaced.
pub(super) fn store_held_after_start(paths: &Paths) -> Option<OpError> {
    match held_by(paths)? {
        Some(holder) if is_ours(&holder, paths) => Some(left_over(&holder)),
        holder => Some(in_use(holder.as_ref())),
    }
}
