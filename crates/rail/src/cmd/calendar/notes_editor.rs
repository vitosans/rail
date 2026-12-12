//! `rail calendar note <WHEN>` in the editor. The note file is deleted once its text is saved or
//! given up, and kept while it holds what was not saved, so the next edit opens it again; a
//! signal, or a question left with no answer, never deletes it. The text and the path never
//! reach a log.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use color_eyre::eyre::{bail, eyre};
use rail_core::config::load_text_or_empty;
use rail_core::ops::notes::note_line;
use rail_core::ops::op::CalendarNoteSet;
use rail_core::ops::{ErrorCode, NoteBase, NoteSetOutcome, NoteSetRequest, NoteTarget, OpError};
use rail_core::paths::Paths;

use super::interrupt::{self, Ending};
use super::notes::{KEPT, Label, NOTHING_REMOVED, Read, canonical, read};
use super::notes::{interrupted_words, shown_line, target};
use super::write_flow::{Daemon, EDIT_AGAIN, NOTHING_SAVED, Terminal};
use crate::cmd::account::{error_text, escaped, report};
use crate::cmd::confirm::ask_answered;
use crate::cmd::pending::client;
use crate::tui::editor;
use crate::tui::note_file::{When, leftover, leftover_notice, move_to, note_keys, read_back};
use crate::tui::note_file::{remove, write};

/// The question after the editor exits with a failure.
const SAVE_ANYWAY: &str = "Save the note anyway? [y/N] ";
const NOTHING_WRITTEN: &str = "nothing written, so no note was added";
/// The questions after a write found the note changed, or removed, since it was read.
const SAVE_OVER: &str = "Save yours over it? [y/N] ";
const SAVE_AS_NEW: &str = "Save yours as a new note? [y/N] ";
/// A removal that found the note changed since it was read.
const NOT_REMOVED: &str = "the note changed while you were writing; nothing was removed";

/// What the editor flow works with; `removing`, which a signal reads, is up once a removal is sent.
pub(super) struct NoteSession<'a, D> {
    pub(super) daemon: &'a D,
    pub(super) notes: PathBuf,
    pub(super) removing: &'a AtomicBool,
    pub(super) term: Terminal<'a>,
}

/// The editor flow on this terminal, watched for signals; a day's note needs no config.toml.
pub(super) async fn on_terminal(paths: &Paths, when: When) -> color_eyre::Result<()> {
    let (_, config) = load_text_or_empty(&paths.config_file()).map_err(|e| report(e.into()))?;
    let command = editor::command_line(config.general.editor.as_deref(), |n| std::env::var(n).ok());
    let daemon = client(paths).await?;
    let (stdin, stdout, mut stderr) = (io::stdin(), io::stdout(), io::stderr());
    let (sent, removing) = (Arc::<AtomicBool>::default(), Arc::<AtomicBool>::default());
    let (canonical, mut watch) = (canonical(when), None);
    let mut editor = |path: &Path| {
        let (removing, name) = (Arc::clone(&removing), canonical.clone());
        let words = move |sent| interrupted_words(sent, removing.load(Ordering::SeqCst), &name);
        let run = || editor::run(&command, path);
        interrupt::edit(&mut watch, &sent, Ending::keeping(words), run)
    };
    let mut session = NoteSession {
        daemon: &daemon,
        notes: paths.notes_dir(),
        removing: &removing,
        term: Terminal {
            input: &mut stdin.lock(),
            out: &mut stdout.lock(),
            err: &mut stderr,
            editor: &mut editor,
            sent: &sent,
        },
    };
    session.edit(when).await
}

impl<D: Daemon> NoteSession<'_, D> {
    /// The note of `when` in the editor until it reads back, then saved, removed or left.
    pub(super) async fn edit(&mut self, when: When) -> color_eyre::Result<()> {
        let read = read(self.daemon, when).await.map_err(report)?;
        let path = self.opened(when, &read)?;
        let written = self.written(&path)?;
        let note = read.note.as_ref();
        let stored = note.map(|note| note.text.as_str());
        let text = match edited(stored, &written) {
            Edited::Unchanged => return self.quiet(&path, "no changes, so nothing was saved"),
            Edited::NothingWritten => return self.quiet(&path, NOTHING_WRITTEN),
            Edited::Emptied => {
                let first = shown_line(&note_line(stored.unwrap_or_default()).0);
                if !self.ask(&first, &read.label.question())? {
                    self.delete(&path)?;
                    bail!(NOTHING_REMOVED);
                }
                String::new()
            }
            Edited::Changed => written,
        };
        let base = note.map_or(NoteBase::Empty, |note| NoteBase::Digest {
            digest: note.digest.clone(),
        });
        let sent = Sent {
            target: target(when),
            text,
            base,
            note_id: note.and_then(|note| note.note_id),
        };
        self.save(path, when, sent, &read.label).await
    }

    /// A leftover, with its notice, or else the note as read written new at the first key.
    fn opened(&mut self, when: When, read: &Read) -> color_eyre::Result<PathBuf> {
        let note = read.note.as_ref();
        let keys = note_keys(when, note.and_then(|note| note.note_id));
        let stored = note.map(|note| note.text.as_str());
        if let Some(found) = leftover(&self.notes, &keys, stored) {
            if let Some(notice) = leftover_notice(&found) {
                writeln!(self.term.err, "{notice}")?;
            }
            return Ok(found.into_path());
        }
        write(&self.notes, &keys[0], stored.unwrap_or_default()).map_err(|error| {
            let why = escaped(&error.to_string());
            eyre!("could not write the note file: {why}")
        })
    }

    /// The editor until its text reads back; after a failed exit, only on a yes.
    fn written(&mut self, path: &Path) -> color_eyre::Result<String> {
        loop {
            let code = (self.term.editor)(path).map_err(|why| eyre!("{}", escaped(&why)))?;
            let failed = format!("The editor exited with status {code}.");
            if code != 0 && !self.ask(&failed, SAVE_ANYWAY)? {
                self.delete(path)?;
                bail!(NOTHING_SAVED);
            }
            match read_back(path) {
                Ok(text) => return Ok(text),
                Err(words) if self.ask(&escaped(&words), EDIT_AGAIN)? => {}
                Err(_) => bail!(KEPT),
            }
        }
    }

    /// `sent` until `next` says it is done. Before a question or a resend by the note's own id,
    /// the file moves to where the next edit looks, so a no or a failure keeps the text there.
    async fn save(
        &mut self,
        mut path: PathBuf,
        when: When,
        mut sent: Sent,
        label: &Label,
    ) -> color_eyre::Result<()> {
        loop {
            let answer = self.send(&sent).await;
            match next(answer, &sent, &path) {
                Next::Saved => return self.done(&path, &label.saved()),
                Next::Removed => return self.done(&path, &label.removed()),
                Next::Ask {
                    summary,
                    question,
                    base,
                    note_id,
                } => {
                    path = self.refile(path, &note_keys(when, note_id)[0], &sent.text)?;
                    if !self.ask(summary, question)? {
                        bail!(KEPT);
                    }
                    (sent.base, sent.note_id) = (base, note_id);
                }
                Next::Resend(target) => {
                    path = self.refile(path, &note_keys(when, sent.note_id)[0], &sent.text)?;
                    sent.target = target;
                }
                Next::Kept(words) => bail!("{words}"),
                Next::Dropped(words) => {
                    self.delete(&path)?;
                    bail!(words);
                }
            }
        }
    }

    /// The file at `path`, holding `text`, moved to `key`; a move that fails is said on standard
    /// error, and the file stays at `path`.
    fn refile(&mut self, path: PathBuf, key: &str, text: &str) -> color_eyre::Result<PathBuf> {
        match move_to(&self.notes, &path, key, text) {
            Ok(moved) => Ok(moved),
            Err(error) => {
                let at = escaped(&path.display().to_string());
                let why = escaped(&error.to_string());
                writeln!(self.term.err, "could not move {at}: {why}")?;
                Ok(path)
            }
        }
    }

    /// `sent` sent. A removal raises the latch first; then `sent` is up until the answer, so a
    /// signal meanwhile says the change may have landed, and an answer that did nothing lowers it.
    async fn send(&self, sent: &Sent) -> Result<NoteSetOutcome, OpError> {
        if sent.text.is_empty() {
            self.removing.store(true, Ordering::SeqCst);
        }
        self.term.sent.store(true, Ordering::SeqCst);
        let request = NoteSetRequest {
            target: sent.target.clone(),
            text: sent.text.clone(),
            base: sent.base.clone(),
        };
        let answer = self.daemon.call::<CalendarNoteSet>(&request).await;
        let answer = answer.map(|reply| reply.outcome);
        let landed = (answer.as_ref()).is_ok_and(|o| !matches!(o, NoteSetOutcome::Stale { .. }));
        self.term.sent.store(landed, Ordering::SeqCst);
        answer
    }

    /// `line` on standard output, and the file deleted.
    fn done(&mut self, path: &Path, line: &str) -> color_eyre::Result<()> {
        writeln!(self.term.out, "{line}")?;
        self.delete(path)
    }

    /// `words` on standard error when there is nothing to send, and the file deleted.
    fn quiet(&mut self, path: &Path, words: &str) -> color_eyre::Result<()> {
        writeln!(self.term.err, "{words}")?;
        self.delete(path)
    }

    /// The file at `path` deleted; a failure is said on standard error, and the outcome stands.
    fn delete(&mut self, path: &Path) -> color_eyre::Result<()> {
        if let Err(error) = remove(path) {
            let at = escaped(&path.display().to_string());
            writeln!(
                self.term.err,
                "could not remove {at}: {}",
                escaped(&error.to_string())
            )?;
        }
        Ok(())
    }

    /// `summary` and `question` on standard output, and a yes read from standard input. Every
    /// question holds the file, so no answer at all, as when the terminal closed, keeps it.
    fn ask(&mut self, summary: &str, question: &str) -> color_eyre::Result<bool> {
        match ask_answered(summary, question, &mut self.term.input, &mut self.term.out)? {
            Some(yes) => Ok(yes),
            None => bail!(KEPT),
        }
    }
}

/// What the editor left: the note as it was, no note before or after, the note emptied, or text.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Edited {
    Unchanged,
    NothingWritten,
    Emptied,
    Changed,
}

/// What the editor left as `written`, against `stored` (none counts as empty).
pub(super) fn edited(stored: Option<&str>, written: &str) -> Edited {
    match (stored.unwrap_or_default(), written) {
        ("", "") => Edited::NothingWritten,
        (before, after) if before == after => Edited::Unchanged,
        (_, "") => Edited::Emptied,
        _ => Edited::Changed,
    }
}

/// A write the flow sends, an empty `text` a removal; `note_id` is the event's note as read, or
/// as the answer a yes saved over named it.
pub(super) struct Sent {
    pub(super) target: NoteTarget,
    pub(super) text: String,
    pub(super) base: NoteBase,
    pub(super) note_id: Option<i64>,
}

/// What to do with an answer: its line and the file deleted; a question whose yes sends again
/// from `base`, the note now being `note_id`; the write for another target; or nothing done, the
/// file kept or dropped.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Saved,
    Removed,
    Ask {
        summary: &'static str,
        question: &'static str,
        base: NoteBase,
        note_id: Option<i64>,
    },
    Resend(NoteTarget),
    Kept(String),
    Dropped(&'static str),
}

/// What to do with `answer` to `sent`; an answer the contract rules out did nothing.
pub(super) fn next(answer: Result<NoteSetOutcome, OpError>, sent: &Sent, path: &Path) -> Next {
    use NoteSetOutcome::{Removed, Saved, Stale};
    let removing = sent.text.is_empty();
    match answer {
        Ok(Removed) if removing => Next::Removed,
        Ok(Saved { .. } | Stale { .. }) if removing => Next::Dropped(NOT_REMOVED),
        Ok(Saved { .. }) => Next::Saved,
        Ok(Removed) => Next::Kept(KEPT.to_string()),
        Ok(Stale { current: Some(now) }) => Next::Ask {
            summary: "the note changed while you were writing",
            question: SAVE_OVER,
            base: NoteBase::Digest { digest: now.digest },
            note_id: now.note_id,
        },
        Ok(Stale { current: None }) => Next::Ask {
            summary: "the note was removed while you were writing",
            question: SAVE_AS_NEW,
            base: NoteBase::Empty,
            note_id: None,
        },
        Err(error) if error.code == ErrorCode::NotFound => missing(&error, sent, path),
        Err(error) => Next::Kept(error_text(&error)),
    }
}

/// `NotFound` for `sent`: a gone event's note is written by its own id; else the text stays.
fn missing(error: &OpError, sent: &Sent, path: &Path) -> Next {
    let at = escaped(&path.display().to_string());
    match (&sent.target, sent.note_id) {
        (NoteTarget::Event { .. }, Some(id)) => Next::Resend(NoteTarget::Note { id }),
        (NoteTarget::Event { .. }, None) => Next::Kept(format!(
            "the event is not in Rail now, so the note cannot be added; what you wrote is in {at}"
        )),
        (NoteTarget::Note { .. }, _) => Next::Kept(format!(
            "the note was removed while you were writing, so it cannot be saved; what you wrote \
             is in {at}"
        )),
        (NoteTarget::Day { .. }, _) => Next::Kept(error_text(error)),
    }
}

#[cfg(test)]
#[path = "notes_flow_tests.rs"]
mod tests;
