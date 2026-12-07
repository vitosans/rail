//! Ctrl-C, a hangup or a kill signal while a command's editor flow runs: the flow's ending (a
//! write command's event file deleted, what was saved said), status 130. While the editor runs,
//! its Ctrl-C and Ctrl-\ are its own.

use std::borrow::Cow;
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;

use crate::tui::event_file::disk;

/// The status a signal ends Rail with, as a shell reports Ctrl-C.
const INTERRUPTED: i32 = 130;
/// What Rail says as a signal ends the flow before a save was sent.
const NOTHING_SAVED: &[u8] = b"\nnothing was saved\n";
/// What it says once one was sent: the daemon may have queued it.
const MAYBE_QUEUED: &[u8] = b"\nthe change may already be queued; `rail calendar queue` shows it\n";

/// What Rail says as a signal ends the flow, by whether a save was `sent`.
pub(super) fn signal_words(sent: bool) -> &'static [u8] {
    if sent { MAYBE_QUEUED } else { NOTHING_SAVED }
}

/// What a signal does as it ends the flow, given whether a save was sent: what it cleans up,
/// then the words it says. Made for each editor run; the first run's starts the watch.
pub(super) struct Ending(Box<dyn FnOnce(bool) -> Cow<'static, [u8]> + Send>);

impl Ending {
    /// The write commands': the event file at `path` deleted, then `signal_words`.
    pub(super) fn deleting(path: &Path) -> Self {
        let path = path.to_path_buf();
        Self(Box::new(move |sent| {
            disk::remove(&path);
            Cow::Borrowed(signal_words(sent))
        }))
    }

    /// No file deleted, and `words` for whether a save was sent, on a line of their own.
    pub(super) fn keeping(words: impl FnOnce(bool) -> String + Send + 'static) -> Self {
        Self(Box::new(|sent| {
            Cow::Owned(format!("\n{}\n", words(sent)).into_bytes())
        }))
    }
}

/// The signals watched for one event file: `editing` while the editor runs, and `pending` set by
/// `handlers` as a Ctrl-C or Ctrl-\ comes. Dropped, the watch stops.
pub(super) struct Watch {
    editing: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    handlers: Vec<SigId>,
    task: JoinHandle<()>,
}

/// The editor `run`, its signals watched from the first run on, which ends as `ending` says with
/// `sent` read: a Ctrl-C or Ctrl-\ that came while it ran is forgotten after. It gives the
/// editor's exit status, or why it did not run; a watch Rail cannot start ends the flow.
pub(super) fn edit(
    watch: &mut Option<Watch>,
    sent: &Arc<AtomicBool>,
    ending: Ending,
    run: impl FnOnce() -> Result<i32, String>,
) -> Result<i32, String> {
    let started = watch.take().map_or_else(|| Watch::start(ending, sent), Ok);
    let watching = started.map_err(|error| format!("cannot watch for Ctrl-C: {error}"))?;
    watching.editing.store(true, Ordering::SeqCst);
    let ran = run();
    watching.pending.store(false, Ordering::SeqCst);
    watching.editing.store(false, Ordering::SeqCst);
    *watch = Some(watching);
    ran
}

impl Watch {
    /// The watch that ends as `ending` says. The handlers come before the streams, so a signal
    /// sets `pending` before the task hears of it.
    fn start(ending: Ending, sent: &Arc<AtomicBool>) -> io::Result<Self> {
        let (editing, pending) = (Arc::default(), Arc::<AtomicBool>::default());
        let register = |raw| signal_hook::flag::register(raw, Arc::clone(&pending));
        let handlers = vec![register(SIGINT)?, register(SIGQUIT)?];
        let made = [SIGINT, SIGQUIT, SIGHUP, SIGTERM].map(|raw| signal(SignalKind::from_raw(raw)));
        let [interrupt, quit, hangup, terminate] = made;
        let streams = [interrupt?, quit?, hangup?, terminate?];
        let flags = [Arc::clone(&editing), Arc::clone(&pending), Arc::clone(sent)];
        let task = tokio::spawn(watched(ending, flags, streams));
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
/// it came outside the editor. Then the flow ends as `ending` says, and Rail with it.
async fn watched(ending: Ending, flags: [Arc<AtomicBool>; 3], streams: [Signal; 4]) {
    let ([editing, pending, sent], [mut interrupt, mut quit, mut hangup, mut terminate]) =
        (flags, streams);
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
    let words = (ending.0)(sent.load(Ordering::SeqCst));
    if let Err(error) = io::stderr().write_all(&words) {
        tracing::warn!(kind = ?error.kind(), "could not say what was saved");
    }
    std::process::exit(INTERRUPTED);
}

#[cfg(test)]
mod tests {
    use super::Ending;

    /// A keeping ending's words stand on a line of their own, apart from the `^C` the terminal
    /// echoed, whether or not a save was sent.
    #[test]
    fn keeping_puts_its_words_on_a_line_of_their_own() {
        for sent in [false, true] {
            let Ending(said) = Ending::keeping(|sent| format!("sent: {sent}"));

            let words = said(sent);

            assert_eq!(words.as_ref(), format!("\nsent: {sent}\n").as_bytes());
        }
    }
}
