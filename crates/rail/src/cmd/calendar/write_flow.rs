//! What the commands that write events share: the daemon they ask, the session they run on,
//! and the editor loop over an event file, with the review printed before a save. The file's
//! text, the draft, the changes and the path never reach a log or a `Debug`.

use std::future::Future;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use color_eyre::eyre::{bail, eyre};
use jiff::tz::TimeZone;
use rail_core::config::{AccountKind, load_text_or_empty};
use rail_core::daemon::DaemonClient;
use rail_core::ops::op::{CalendarCreate, CalendarUpdate, Operation};
use rail_core::ops::{
    CalendarCreateRequest, CalendarInfo, CalendarUpdateRequest, EventDetail, EventSummary, OpError,
    OutboxId, RowToken, WriteScope, scope_refusal,
};
use rail_core::paths::Paths;

use super::interrupt::{self, Ending};
use super::read::{NO_TITLE, Occurs, local_zone, when_text};
use super::write_review::{Saved, saved_line};
use crate::cmd::account::{error_text, escaped, report};
use crate::cmd::confirm::ask;
use crate::cmd::pending::client;
use crate::tui::editor;
use crate::tui::event_file::FileContext;
use crate::tui::event_file::disk::{EventFile, sweep};

/// The question after the editor exits with a failure.
const KEEP: &str = "Keep what you wrote? [y/N] ";
/// The question after the review.
const SAVE: &str = "Save? [y/N] ";
/// The question after a mistake in the file or a refused save.
pub(super) const EDIT_AGAIN: &str = "Edit again? [y/N] ";
/// Anything but a yes to one of the questions.
pub(super) const NOTHING_SAVED: &str = "nothing was saved";
/// What an event file is for, and so what its save sends.
pub(super) enum Purpose {
    /// A new event on `calendar`, in place of the waiting one `replaces`.
    Create {
        calendar: CalendarInfo,
        replaces: Option<RowToken>,
    },
    /// A change to `shown` in `scope`, in place of the failed one `replaces`.
    Update {
        shown: Box<EventDetail>,
        scope: WriteScope,
        replaces: Option<RowToken>,
    },
}

/// An event file the editor has: dropped, it is deleted. With the text first written, its
/// context and its purpose.
pub(super) struct Opened {
    pub(super) file: EventFile,
    pub(super) first: String,
    pub(super) context: FileContext,
    pub(super) purpose: Purpose,
}

/// The request a yes sends.
pub(super) enum Save {
    Create(Box<CalendarCreateRequest>),
    Update(Box<CalendarUpdateRequest>),
}

/// The daemon as the write commands ask it: one operation per call.
pub(crate) trait Daemon {
    fn call<O: Operation>(
        &self,
        request: &O::Request,
    ) -> impl Future<Output = Result<O::Response, OpError>>;
}

impl Daemon for DaemonClient {
    fn call<O: Operation>(
        &self,
        request: &O::Request,
    ) -> impl Future<Output = Result<O::Response, OpError>> {
        DaemonClient::call::<O>(self, request)
    }
}

/// The terminal a write command runs on: standard input, output and error, the editor, and
/// `sent`, up once a save was sent, which the signal watch reads for its words.
pub(super) struct Terminal<'a> {
    pub(super) input: &'a mut dyn BufRead,
    pub(super) out: &'a mut dyn Write,
    pub(super) err: &'a mut dyn Write,
    pub(super) editor: &'a mut dyn FnMut(&Path) -> Result<i32, String>,
    pub(super) sent: &'a AtomicBool,
}

/// What a write command works with: the daemon, the system zone and its name, each configured
/// account's kind, the folder event files go in, and the terminal.
pub(super) struct Session<'a, D> {
    pub(super) daemon: &'a D,
    pub(super) zone: TimeZone,
    pub(super) zone_name: String,
    pub(super) kinds: Vec<(String, AccountKind)>,
    pub(super) events: PathBuf,
    pub(super) term: Terminal<'a>,
}

/// `flow` on a session for `paths`: the daemon, the system zone, the configured accounts and
/// editor, and this process's terminal, its signals watched once the editor first runs, with the
/// `sent` flag shared with the watch. Standard error is not held locked, so the watch can say
/// what was saved.
pub(super) async fn on_terminal(
    paths: &Paths,
    flow: impl AsyncFnOnce(&mut Session<'_, DaemonClient>) -> color_eyre::Result<()>,
) -> color_eyre::Result<()> {
    let (zone, zone_name) = local_zone()?;
    let (_, config) = load_text_or_empty(&paths.config_file()).map_err(|e| report(e.into()))?;
    let command = editor::command_line(config.general.editor.as_deref(), |n| std::env::var(n).ok());
    let daemon = client(paths).await?;
    let (stdin, stdout, mut stderr) = (io::stdin(), io::stdout(), io::stderr());
    let sent = Arc::<AtomicBool>::default();
    let mut watch = None;
    let mut editor = |path: &Path| {
        let ending = Ending::deleting(path);
        interrupt::edit(&mut watch, &sent, ending, || editor::run(&command, path))
    };
    let mut session = Session {
        daemon: &daemon,
        zone,
        zone_name,
        kinds: (config.accounts.into_iter())
            .map(|a| (a.name, a.kind))
            .collect(),
        events: paths.events_dir(),
        term: Terminal {
            input: &mut stdin.lock(),
            out: &mut stdout.lock(),
            err: &mut stderr,
            editor: &mut editor,
            sent: &sent,
        },
    };
    flow(&mut session).await
}

impl<D: Daemon> Session<'_, D> {
    /// `text` written as the event file `key` once the old files are swept, then the editor
    /// on it until it is saved for `purpose`, left as it was, or given up.
    pub(super) async fn open(
        &mut self,
        key: &str,
        text: String,
        context: FileContext,
        purpose: Purpose,
    ) -> color_eyre::Result<()> {
        sweep(&self.events, SystemTime::now());
        let file = EventFile::create(&self.events, key, &text).map_err(|error| {
            let why = escaped(&error.to_string());
            eyre!("could not write the event file: {why}")
        })?;
        let opened = Opened {
            file,
            first: text,
            context,
            purpose,
        };
        loop {
            self.edited(&opened)?;
            let (review, save, title) = match self.saved(&opened) {
                Saved::Nothing(words) => return Ok(writeln!(self.term.err, "{words}")?),
                Saved::Gone(words) => bail!("{words}; {NOTHING_SAVED}"),
                Saved::Mistake(words) => {
                    self.again(&words)?;
                    continue;
                }
                Saved::Review(review, save, title) => (review, save, title),
            };
            if !self.ask(&review, SAVE)? {
                bail!(NOTHING_SAVED);
            }
            match self.send(save).await {
                Ok(row) => {
                    let line = saved_line(&opened.purpose, &title, row);
                    return Ok(writeln!(self.term.out, "{line}")?);
                }
                Err(error) => self.again(&error_text(&error))?,
            }
        }
    }

    /// The editor on `opened`'s file; after a failed exit, kept only on a yes.
    fn edited(&mut self, opened: &Opened) -> color_eyre::Result<()> {
        let code =
            (self.term.editor)(opened.file.path()).map_err(|why| eyre!("{}", escaped(&why)))?;
        if code != 0 && !self.ask(&format!("The editor exited with status {code}."), KEEP)? {
            bail!(NOTHING_SAVED);
        }
        Ok(())
    }

    /// `words`, then whether to edit again: anything but a yes gives up.
    fn again(&mut self, words: &str) -> color_eyre::Result<()> {
        if !self.ask(words, EDIT_AGAIN)? {
            bail!(NOTHING_SAVED);
        }
        Ok(())
    }

    /// `summary` and `question` on standard output, and a yes read from standard input.
    pub(super) fn ask(&mut self, summary: &str, question: &str) -> io::Result<bool> {
        ask(summary, question, &mut self.term.input, &mut self.term.out)
    }

    /// `event`'s title, `(no title)` when it has none, and its time as `show` prints it: the
    /// rows a change's review and a deletion's begin with, unescaped.
    pub(super) fn heading<'e>(&self, event: &'e EventSummary) -> (&'e str, Option<String>) {
        let title = Some(event.summary.get().as_str()).filter(|title| !title.is_empty());
        let when = Occurs::of(&event.when).ok();
        let when = when.map(|occurs| when_text(occurs, &self.zone));
        (title.unwrap_or(NO_TITLE), when)
    }

    /// `save` sent: the row it queued. From the call on, `sent` is up, so a signal says the save
    /// may be queued; a refusal lowers it again.
    pub(super) async fn send(&self, save: Save) -> Result<OutboxId, OpError> {
        self.term.sent.store(true, Ordering::SeqCst);
        let written = match save {
            Save::Create(request) => self.daemon.call::<CalendarCreate>(&request).await,
            Save::Update(request) => self.daemon.call::<CalendarUpdate>(&request).await,
        };
        self.term.sent.store(written.is_ok(), Ordering::SeqCst);
        Ok(written?.row.row)
    }
}

/// The scope `--series` asks for, refused in Rail's words when `event` does not repeat.
pub(super) fn scope_of(event: &EventSummary, series: bool) -> color_eyre::Result<WriteScope> {
    let scope = if series {
        WriteScope::Series
    } else {
        WriteScope::One
    };
    match scope_refusal(event, scope, None) {
        Some(refusal) => Err(eyre!(refusal)),
        None => Ok(scope),
    }
}

#[cfg(test)]
#[path = "write_flow_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "write_file_tests.rs"]
mod file_tests;

#[cfg(test)]
#[path = "write_signal_tests.rs"]
mod signal_tests;
