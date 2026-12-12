//! `rail calendar note <WHEN>`: a private note for a day, an event or a kept note, set, removed or
//! printed here and written in the editor by `notes_editor`. Its text never reaches a log.

use std::io::{self, BufRead, Read as _, Write};
use std::path::{Path, PathBuf};

use color_eyre::eyre::{bail, eyre};
use jiff::Timestamp;
use jiff::civil::Date;
use rail_core::ops::notes::note_line;
use rail_core::ops::op::{CalendarEvent, CalendarNote, CalendarNoteSet};
use rail_core::ops::{
    CalendarEventRequest, CalendarNoteRequest, ErrorCode, NOTE_TOO_LARGE, NoteBase, NoteBody,
    NoteSetOutcome, NoteSetRequest, NoteTarget, OpError, Untrusted,
};
use rail_core::paths::Paths;

use super::notes_editor;
use super::read::{HEADING, NO_TITLE, local_zone, stored_id, summary_text};
use super::write_flow::{Daemon, NOTHING_SAVED};
use crate::cmd::account::{error_text, escape_chars, escaped, report};
use crate::cmd::confirm::{ask, require_terminal};
use crate::cmd::pending::client;
use crate::cmd::text::hides_or_breaks;
use crate::tui::note_file::{READ_CAP, When, read_back, text_of};
use crate::tui::snooze::parse_day;

/// The most characters of an event's summary a note's name shows.
const LABEL_CHARS: usize = 40;
/// `--file`'s name for standard input.
const STDIN: &str = "-";
/// Why the editor needs a terminal, and what works without one.
pub(super) const NOTE_EDITOR_NOT_A_TERMINAL: &str = "rail calendar note opens your editor, so it \
     needs a terminal; pass --file PATH or --file - to set the note, or --print to read it";
/// Why `--remove` needs a terminal: it always asks.
pub(super) const NOTE_REMOVE_NOT_A_TERMINAL: &str = "refusing to remove a note without asking: \
     stdin and stdout are not both a terminal; nothing was removed\nhint: run `rail calendar note \
     … --remove` yourself in a terminal";
/// Anything but a yes to a removal's question.
pub(super) const NOTHING_REMOVED: &str = "nothing was removed";
/// What Rail says as it keeps a text it did not save in its note file.
pub(super) const KEPT: &str =
    "nothing was saved; what you wrote opens the next time you edit this note";

/// `rail calendar note <WHEN>`: `--file` sets the note from a file or standard input, `--remove`
/// removes it after a question, `--print` prints it, and with none the editor opens it. `<WHEN>`,
/// the terminal and the file are checked before the daemon is asked.
///
/// # Errors
/// A refused `<WHEN>`, file or terminal, a daemon error, or an outcome that did nothing.
pub async fn note(
    paths: &Paths,
    when: &str,
    file: Option<PathBuf>,
    remove: bool,
    print: bool,
) -> color_eyre::Result<()> {
    let when = parse_when(when, today)?;
    if let Some(file) = file {
        let text = file_note(&file, io::stdin().lock(), when)?;
        return file_flow(&client(paths).await?, when, text, &mut io::stdout()).await;
    }
    if print {
        return print_flow(&client(paths).await?, when, &mut io::stdout()).await;
    }
    if remove {
        require_terminal(NOTE_REMOVE_NOT_A_TERMINAL)?;
        let daemon = client(paths).await?;
        return remove_flow(&daemon, when, &mut io::stdin().lock(), &mut io::stdout()).await;
    }
    require_terminal(NOTE_EDITOR_NOT_A_TERMINAL)?;
    notes_editor::on_terminal(paths, when).await
}

/// Today in the system zone.
pub(super) fn today() -> color_eyre::Result<Date> {
    let (zone, _) = local_zone()?;
    Ok(Timestamp::now().to_zoned_datetime(zone).date())
}

/// `<WHEN>` read: digits, or `#` and digits, are an event; `k` and digits a kept note's own id;
/// anything else a day, as the go-to prompt reads one. Only a day form asks for `today`.
///
/// # Errors
/// An event number below one, in the daemon's words; `today`'s error; or text that is none of
/// the three, quoted escaped.
pub(super) fn parse_when(
    text: &str,
    today: impl FnOnce() -> color_eyre::Result<Date>,
) -> color_eyre::Result<When> {
    if let Some(id) = number(text.strip_prefix('#').unwrap_or(text)) {
        stored_id(id)?;
        return Ok(When::Event(id));
    }
    if let Some(id) = text.strip_prefix('k').and_then(number) {
        return Ok(When::Note(id));
    }
    match parse_day(text, today()?) {
        Some(day) => Ok(When::Day(day)),
        None => bail!("not a day, an event id or a note id: {}", escaped(text)),
    }
}

/// `digits` as a number when it is nothing but ASCII digits and fits an id.
fn number(digits: &str) -> Option<i64> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `when` as hints write it: the date, the event's number, or `k` and the note's id.
pub(super) fn canonical(when: When) -> String {
    match when {
        When::Day(day) => day.to_string(),
        When::Event(id) => id.to_string(),
        When::Note(id) => format!("k{id}"),
    }
}

/// What a signal in the editor flow says: unsent, the text stays; sent, what may have landed.
pub(super) fn interrupted_words(sent: bool, removing: bool, canonical: &str) -> String {
    let done = match (sent, removing) {
        (false, _) => return KEPT.to_string(),
        (true, false) => "saved",
        (true, true) => "removed",
    };
    format!("the note may already be {done}; `rail calendar note {canonical} --print` shows it")
}

/// The note `when` names, as a request names it.
pub(super) fn target(when: When) -> NoteTarget {
    match when {
        When::Day(day) => NoteTarget::Day {
            day: day.to_string(),
        },
        When::Event(id) => NoteTarget::Event { id },
        When::Note(id) => NoteTarget::Note { id },
    }
}

/// How the commands name a note: `the note for Wed 2026-12-02`, or `your note on "Budget sync"
/// (#812)` for an event's note, its summary escaped and cut.
pub(super) struct Label {
    whose: &'static str,
    what: String,
}

impl Label {
    pub(super) fn name(&self) -> String {
        format!("{} note {}", self.whose, self.what)
    }

    pub(super) fn saved(&self) -> String {
        format!("Saved {}.", self.name())
    }

    pub(super) fn removed(&self) -> String {
        format!("Removed {}.", self.name())
    }

    pub(super) fn question(&self) -> String {
        format!("Remove {}? [y/N] ", self.name())
    }

    pub(super) fn no_note(&self) -> String {
        format!("there is no note {}", self.what)
    }
}

/// The label of `when`'s note; `summary` is the event's, and none reads as an empty one.
pub(super) fn label(when: When, summary: Option<&Untrusted<String>>) -> Label {
    let titled = |mark: String| {
        let text = summary.map_or_else(
            || NO_TITLE.to_string(),
            |given| summary_text(given, LABEL_CHARS),
        );
        format!("on \"{text}\" ({mark})")
    };
    match when {
        When::Day(day) => Label {
            whose: "the",
            what: format!("for {}", day.strftime(HEADING)),
        },
        When::Event(id) => Label {
            whose: "your",
            what: titled(format!("#{id}")),
        },
        When::Note(id) => Label {
            whose: "your",
            what: titled(format!("k{id}")),
        },
    }
}

/// A note as read, none when there is none, with its label.
pub(super) struct Read {
    pub(super) label: Label,
    pub(super) note: Option<NoteBody>,
}

/// `when`'s note and its label: an event is read first, for its summary and so that an unknown
/// id fails early; a kept note is named by its own summary.
pub(super) async fn read<D: Daemon>(daemon: &D, when: When) -> Result<Read, OpError> {
    let event = match when {
        When::Event(id) => Some(event_summary(daemon, id).await?),
        When::Day(_) | When::Note(_) => None,
    };
    let note = note_of(daemon, when).await?;
    let summary = event.or_else(|| note.as_ref().and_then(|note| note.summary.clone()));
    let label = label(when, summary.as_ref());
    Ok(Read { label, note })
}

async fn event_summary<D: Daemon>(daemon: &D, id: i64) -> Result<Untrusted<String>, OpError> {
    let detail = daemon
        .call::<CalendarEvent>(&CalendarEventRequest { id })
        .await?;
    Ok(detail.event.summary)
}

async fn note_of<D: Daemon>(daemon: &D, when: When) -> Result<Option<NoteBody>, OpError> {
    let request = CalendarNoteRequest {
        target: target(when),
    };
    Ok(daemon.call::<CalendarNote>(&request).await?.note)
}

/// The note `--file` names: standard input (`input`) for `-`, read no further than a byte past
/// `READ_CAP`, else the file, read back as the editor's is. Checked before any daemon call.
///
/// # Errors
/// Too large, not UTF-8, unreadable, or empty, with the command that removes a note instead.
pub(super) fn file_note(
    file: &Path,
    input: impl io::Read,
    when: When,
) -> color_eyre::Result<String> {
    let text = if file == Path::new(STDIN) {
        piped(input)
    } else {
        read_back(file)
    };
    let text = text.map_err(|words| eyre!("{}", escaped(&words)))?;
    if text.is_empty() {
        let canonical = canonical(when);
        bail!(
            "the file is empty; to remove a note, run `rail calendar note {canonical} --remove` \
             in a terminal"
        );
    }
    Ok(text)
}

/// The note on `input`, read no further than a byte past `READ_CAP`.
fn piped(input: impl io::Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    let read = input.take(READ_CAP as u64 + 1).read_to_end(&mut bytes);
    read.map_err(|error| format!("Could not read standard input: {error}"))?;
    if bytes.len() > READ_CAP {
        return Err(NOTE_TOO_LARGE.to_string());
    }
    text_of(bytes)
}

/// `--file`'s `text` saved over whatever note `when` has, the event or the kept note read first
/// for its name.
pub(super) async fn file_flow<D: Daemon>(
    daemon: &D,
    when: When,
    text: String,
    out: &mut impl Write,
) -> color_eyre::Result<()> {
    let summary = match when {
        When::Day(_) => None,
        When::Event(id) => Some(event_summary(daemon, id).await.map_err(report)?),
        When::Note(_) => (note_of(daemon, when).await.map_err(report)?).and_then(|n| n.summary),
    };
    let base = NoteBase::Any;
    let request = NoteSetRequest {
        target: target(when),
        text,
        base,
    };
    let reply = daemon.call::<CalendarNoteSet>(&request).await;
    match reply.map_err(report)?.outcome {
        NoteSetOutcome::Saved { .. } => {
            let line = label(when, summary.as_ref()).saved();
            Ok(writeln!(out, "{line}")?)
        }
        NoteSetOutcome::Removed | NoteSetOutcome::Stale { .. } => bail!(NOTHING_SAVED),
    }
}

/// `--print`: the note as stored, or nothing when there is none.
pub(super) async fn print_flow<D: Daemon>(
    daemon: &D,
    when: When,
    out: &mut impl Write,
) -> color_eyre::Result<()> {
    if let Some(note) = read(daemon, when).await.map_err(report)?.note {
        write!(out, "{}", print_text(&note.text))?;
    }
    Ok(())
}

/// `text` as `--print` prints it, with one final newline: control characters escaped, but for
/// line ends and tabs, so it round-trips through `--file -`.
pub(super) fn print_text(text: &str) -> String {
    let kept = escape_chars(text, |c| c.is_control() && c != '\n' && c != '\t');
    format!("{kept}\n")
}

/// One line of a note as Rail shows it for reading: what could hide or reorder text escaped as
/// a one-line field's is, a tab kept as the user's own indentation, nothing cut.
pub(super) fn shown_line(line: &str) -> String {
    escape_chars(line, |c| c != '\t' && hides_or_breaks(c))
}

/// `--remove`: the note's first line and a question; a yes removes it, unless it changed since
/// it was read.
pub(super) async fn remove_flow<D: Daemon>(
    daemon: &D,
    when: When,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> color_eyre::Result<()> {
    let read = read(daemon, when).await.map_err(report)?;
    let Some(note) = read.note else {
        bail!(read.label.no_note());
    };
    let first = shown_line(&note_line(&note.text).0);
    if !ask(&first, &read.label.question(), input, out)? {
        bail!(NOTHING_REMOVED);
    }
    let (base, mut sent) = (
        NoteBase::Digest {
            digest: note.digest,
        },
        target(when),
    );
    loop {
        let text = String::new();
        let (target, base) = (sent.clone(), base.clone());
        let request = NoteSetRequest { target, text, base };
        let answer = daemon.call::<CalendarNoteSet>(&request).await;
        match removal(
            answer.map(|reply| reply.outcome),
            &sent,
            note.note_id,
            &canonical(when),
        ) {
            Removal::Done => return Ok(writeln!(out, "{}", read.label.removed())?),
            Removal::Again(next) => sent = next,
            Removal::Refused(words) => bail!("{words}"),
        }
    }
}

/// What `--remove` does next.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Removal {
    /// The note is removed.
    Done,
    /// The removal again, for this target.
    Again(NoteTarget),
    /// Nothing was removed, for this reason.
    Refused(String),
}

/// What `--remove` does with `answer` to the empty text it sent for `sent`. `note_id` is the
/// read note's own id: a removal through an event that left Rail meanwhile is sent to it once.
pub(super) fn removal(
    answer: Result<NoteSetOutcome, OpError>,
    sent: &NoteTarget,
    note_id: Option<i64>,
    canonical: &str,
) -> Removal {
    match answer {
        Ok(NoteSetOutcome::Removed) => Removal::Done,
        Ok(NoteSetOutcome::Stale { .. } | NoteSetOutcome::Saved { .. }) => {
            Removal::Refused(format!(
                "the note changed while you answered; {NOTHING_REMOVED}; run `rail calendar note \
                 {canonical} --remove` again"
            ))
        }
        Err(error) => match (sent, note_id) {
            (NoteTarget::Event { .. }, Some(id)) if error.code == ErrorCode::NotFound => {
                Removal::Again(NoteTarget::Note { id })
            }
            _ => Removal::Refused(error_text(&error)),
        },
    }
}

#[cfg(test)]
#[path = "notes_tests.rs"]
mod tests;
