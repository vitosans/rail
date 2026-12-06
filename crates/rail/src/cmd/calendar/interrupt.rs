//! Ctrl-C, a hangup or a kill signal while a write command's event file exists: the file deleted,
//! `nothing was saved`, status 130. While the editor runs, its Ctrl-C and Ctrl-\ are its own.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;

use crate::tui::event_file::disk;

/// The status a signal ends Rail with, as a shell reports Ctrl-C.
const INTERRUPTED: i32 = 130;
/// What Rail says as a signal ends the flow.
const NOTHING_SAVED: &[u8] = b"\nnothing was saved\n";

/// What an editor run gives: its exit status, or why it did not run.
type Ran = Result<i32, String>;

/// The signals watched for one event file: `editing` while the editor runs, and `pending` set by
/// `handlers` as a Ctrl-C or Ctrl-\ comes. Dropped, the watch stops.
pub(super) struct Watch {
    editing: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    handlers: Vec<SigId>,
    task: JoinHandle<()>,
}

/// The editor `run` on the event file at `path`, its signals watched from the first run on: a
/// Ctrl-C or Ctrl-\ that came while it ran is forgotten after. A watch Rail cannot start ends
/// the flow.
pub(super) fn edit(watch: &mut Option<Watch>, path: &Path, run: impl FnOnce() -> Ran) -> Ran {
    let watching = match watch.take() {
        Some(watching) => watching,
        None => Watch::start(path).map_err(|error| format!("cannot watch for Ctrl-C: {error}"))?,
    };
    watching.editing.store(true, Ordering::SeqCst);
    let ran = run();
    watching.pending.store(false, Ordering::SeqCst);
    watching.editing.store(false, Ordering::SeqCst);
    *watch = Some(watching);
    ran
}

impl Watch {
    /// The watch for the file at `path`. The handlers come before the streams, so a signal sets
    /// `pending` before the task hears of it.
    fn start(path: &Path) -> io::Result<Self> {
        let (editing, pending) = (Arc::default(), Arc::<AtomicBool>::default());
        let set = |raw| signal_hook::flag::register(raw, Arc::clone(&pending));
        let handlers = vec![set(SIGINT)?, set(SIGQUIT)?];
        let made = [SIGINT, SIGQUIT, SIGHUP, SIGTERM].map(|raw| signal(SignalKind::from_raw(raw)));
        let [interrupt, quit, hangup, terminate] = made;
        let streams = [interrupt?, quit?, hangup?, terminate?];
        let phase = [Arc::clone(&editing), Arc::clone(&pending)];
        let task = tokio::spawn(watched(path.to_path_buf(), phase, streams));
        Ok(Self {
            editing,
            pending,
            handlers,
            task,
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
        for id in self.handlers.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Until a signal ends the flow: a hangup or a kill signal at once, Ctrl-C or Ctrl-\ only when
/// it came outside the editor. Then the file is deleted, Rail says nothing was saved, and ends.
async fn watched(path: PathBuf, [editing, pending]: [Arc<AtomicBool>; 2], streams: [Signal; 4]) {
    let [mut interrupt, mut quit, mut hangup, mut terminate] = streams;
    loop {
        tokio::select! {
            Some(()) = interrupt.recv() => {}
            Some(()) = quit.recv() => {}
            Some(()) = hangup.recv() => break,
            Some(()) = terminate.recv() => break,
            else => return,
        }
        if !editing.load(Ordering::SeqCst) && pending.swap(false, Ordering::SeqCst) {
            break;
        }
    }
    disk::remove(&path);
    if let Err(error) = io::stderr().write_all(NOTHING_SAVED) {
        tracing::warn!(kind = ?error.kind(), "could not say that nothing was saved");
    }
    std::process::exit(INTERRUPTED);
}
