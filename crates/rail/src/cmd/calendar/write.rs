//! `rail calendar new | edit` as daemon clients: a new event read from a file, or written in
//! the editor, a change to an event in the editor, and a waiting new event or a failed change
//! opened again. The file's text, the draft and the path never reach a log or a `Debug`.

use std::fs::File;
use std::path::{Path, PathBuf};

use color_eyre::eyre::{bail, eyre};
use jiff::Timestamp;
use rail_core::ops::op::{CalendarChangeRead, CalendarEvent, CalendarList, CalendarWrites};
use rail_core::ops::{
    CalendarChangeRequest, CalendarEventRequest, CalendarInfo, CalendarListRequest,
    CalendarWritesRequest, EventDetail, EventSummary, MAX_LINE_CHARS, OutboxId, Untrusted,
    WriteKind, WriteScope, WriteState, calendar_label, cannot_edit_here, edit_refusal,
};
use rail_core::paths::Paths;

use super::queue::token_of;
use super::read::{SUMMARY_CHARS, stored_id, summary_text};
use super::rsvp::queued_sentence;
use super::write_flow::{Daemon, NOTHING_SAVED, Purpose, Save, Session, on_terminal, scope_of};
use super::write_review::{read_capped, too_long};
use crate::cmd::account::{escaped, report};
use crate::cmd::confirm::require_terminal;
use crate::cmd::text::escape_field;
use crate::tui::event_file::changes::{draft, reopen};
use crate::tui::event_file::template::{NEW_EVENT_MINUTES, default_start, template};
use crate::tui::event_file::{FileContext, FileError, FileMode, render};

/// `--calendar` is not a calendar id.
const NOT_A_CALENDAR: &str = "a calendar id is a number such as 3, as rail calendar list prints it";
/// `new` without `--file` where standard input or output is not a terminal.
const NEW_NEEDS_TERMINAL: &str = "rail calendar new opens your editor, so it needs a terminal; \
    pass --file PATH or --file - to read the event instead";
/// `edit` where standard input or output is not a terminal.
const EDIT_NEEDS_TERMINAL: &str = "rail calendar edit opens your editor, so it needs a terminal";
/// `new` without `--calendar` where no calendar takes new events.
const NO_WRITABLE: &str = "no calendar here takes new events: turn the calendar on for an \
    account with a calendar you can write to";
/// `new` without `--calendar` where several calendars take new events.
const SEVERAL: &str = "several calendars take new events; choose one with --calendar (rail \
    calendar list shows their ids)";

/// `rail calendar new [--calendar ID] [--file PATH|-]`.
pub async fn new(
    paths: &Paths,
    calendar: Option<i64>,
    file: Option<PathBuf>,
) -> color_eyre::Result<()> {
    if file.is_none() {
        require_terminal(NEW_NEEDS_TERMINAL)?;
    }
    on_terminal(paths, async |session| {
        session.new_event(calendar, file.as_deref()).await
    })
    .await
}

/// `rail calendar edit <id> [--series]` and `rail calendar edit --change N`.
pub async fn edit(
    paths: &Paths,
    id: Option<i64>,
    series: bool,
    change: Option<OutboxId>,
) -> color_eyre::Result<()> {
    if let Some(id) = id {
        stored_id(id)?;
    }
    require_terminal(EDIT_NEEDS_TERMINAL)?;
    on_terminal(paths, async |session| match (change, id) {
        (Some(row), _) => session.edit_change(row).await,
        (None, Some(id)) => session.edit_event(id, series).await,
        (None, None) => bail!("rail calendar edit needs an event number or --change"),
    })
    .await
}

impl<D: Daemon> Session<'_, D> {
    /// `new`: the calendar, then the event read from `file`, or else written in the editor on
    /// today's template.
    pub(super) async fn new_event(
        &mut self,
        wanted: Option<i64>,
        file: Option<&Path>,
    ) -> color_eyre::Result<()> {
        let calendar = chosen(self.calendars().await?, wanted)?;
        let context = self.context(&calendar, FileMode::Create)?;
        if let Some(path) = file {
            return self.add_from(path, &calendar, &context).await;
        }
        let now = Timestamp::now().to_zoned_datetime(self.zone.clone());
        let (date, can_meet) = (now.date(), calendar.can_meet);
        let text = template(date, default_start(date, &now), NEW_EVENT_MINUTES, can_meet);
        let key = format!("cli-{}", std::process::id());
        let replaces = None;
        let purpose = Purpose::Create { calendar, replaces };
        self.open(&key, text, context, purpose).await
    }

    /// `edit <id>`: the event as a read shows it now, refused before any file when the scope
    /// or the calendar does not allow the change, then its file in the editor.
    pub(super) async fn edit_event(&mut self, id: i64, series: bool) -> color_eyre::Result<()> {
        let shown = self.event(id).await?;
        let scope = scope_of(&shown.event, series)?;
        let context = self.writable(&shown, mode_of(scope)).await?;
        let text = render(&shown, &context);
        let key = format!("event-{id}-{}", std::process::id());
        let (shown, replaces) = (Box::new(shown), None);
        let purpose = Purpose::Update {
            shown,
            scope,
            replaces,
        };
        self.open(&key, text, context, purpose).await
    }

    /// `edit --change N`: the queued change given back by the daemon, which refuses one it
    /// cannot give, then its file in the editor; the save takes its place.
    pub(super) async fn edit_change(&mut self, row: OutboxId) -> color_eyre::Result<()> {
        let listing = CalendarWritesRequest { account: None };
        let listing = (self.daemon.call::<CalendarWrites>(&listing).await).map_err(report)?;
        let token = token_of(&listing.writes, row)?;
        let request = CalendarChangeRequest { row: token.clone() };
        let change = (self.daemon.call::<CalendarChangeRead>(&request).await).map_err(report)?;
        let (pid, replaces) = (std::process::id(), Some(token));
        match (change.kind, change.event, change.text, change.changes) {
            (WriteKind::Create, _, Some(text), _) => {
                let calendar = self.calendar(change.calendar).await?;
                let context = self.context(&calendar, FileMode::Create)?;
                let purpose = Purpose::Create { calendar, replaces };
                self.open(&format!("change-{row}-{pid}"), text, context, purpose)
                    .await
            }
            (WriteKind::Update, Some(event), _, Some(changes)) => {
                let shown = self.event(event).await?;
                let (scope, context) = (
                    change.scope,
                    self.writable(&shown, mode_of(change.scope)).await?,
                );
                let text = reopen(&shown, &changes, &context);
                let shown = Box::new(shown);
                let purpose = Purpose::Update {
                    shown,
                    scope,
                    replaces,
                };
                self.open(&format!("event-{event}-{pid}"), text, context, purpose)
                    .await
            }
            _ => bail!(cannot_edit_here(row)),
        }
    }

    /// `calendar.list`'s calendars.
    async fn calendars(&self) -> color_eyre::Result<Vec<CalendarInfo>> {
        let request = CalendarListRequest { account: None };
        let listed = (self.daemon.call::<CalendarList>(&request).await).map_err(report)?;
        Ok(listed.calendars)
    }

    /// Calendar `id`, as `calendar.list` gives it.
    async fn calendar(&self, id: i64) -> color_eyre::Result<CalendarInfo> {
        let found = self.calendars().await?.into_iter().find(|c| c.id == id);
        found.ok_or_else(|| eyre!(not_listed(id)))
    }

    /// Event `id` as a read shows it now.
    pub(super) async fn event(&self, id: i64) -> color_eyre::Result<EventDetail> {
        let request = CalendarEventRequest { id };
        (self.daemon.call::<CalendarEvent>(&request).await).map_err(report)
    }

    /// `shown`'s calendar, refused in the daemon's words when the account cannot change or
    /// delete the event.
    pub(super) async fn changeable(&self, shown: &EventDetail) -> color_eyre::Result<CalendarInfo> {
        let calendar = self.calendar(shown.event.calendar_id).await?;
        let waiting = delete_waiting(&shown.event);
        if let Some(refusal) = edit_refusal(&calendar, Some(&shown.event), waiting) {
            bail!("{}", escape_field(&refusal, MAX_LINE_CHARS));
        }
        Ok(calendar)
    }

    /// The file context for `mode` on `shown`'s calendar, once the event may be changed.
    async fn writable(
        &self,
        shown: &EventDetail,
        mode: FileMode,
    ) -> color_eyre::Result<FileContext> {
        let calendar = self.changeable(shown).await?;
        self.context(&calendar, mode)
    }

    /// The file context for `mode` on `calendar`: the system zone, the account's address and
    /// kind, and a meeting offered where the calendar can make one.
    pub(super) fn context(
        &self,
        calendar: &CalendarInfo,
        mode: FileMode,
    ) -> color_eyre::Result<FileContext> {
        let kind = (self.kinds.iter()).find(|(name, _)| *name == calendar.account);
        let Some((_, provider)) = kind else {
            bail!(no_account(&calendar.account));
        };
        Ok(FileContext {
            mode,
            zone: self.zone_name.clone(),
            own_address: calendar.address.clone(),
            offer_meeting: calendar.can_meet == Some(true),
            provider: *provider,
        })
    }

    /// `new --file`: the file's draft, sent with no question.
    async fn add_from(
        &mut self,
        path: &Path,
        calendar: &CalendarInfo,
        context: &FileContext,
    ) -> color_eyre::Result<()> {
        let text = self.read_file(path)?;
        let draft = draft(&text, context).map_err(|error| eyre!(file_message(&error)))?;
        let title = draft.title.clone();
        let request = self.create_request(calendar.id, draft, text, None);
        let row = (self.send(Save::Create(Box::new(request))).await).map_err(report)?;
        writeln!(self.term.out, "{}", added_line(&title, calendar, row))?;
        Ok(())
    }

    /// The event file at `path`, or standard input for `-`, as `read_capped` reads it, a longer
    /// one refused; never its path in an error.
    fn read_file(&mut self, path: &Path) -> color_eyre::Result<String> {
        let read = if path == Path::new("-") {
            read_capped(&mut *self.term.input)
        } else {
            File::open(path).and_then(read_capped)
        };
        match read {
            Ok(Some(text)) => Ok(text),
            Ok(None) => bail!("{}; {NOTHING_SAVED}", too_long()),
            Err(error) => {
                let why = escaped(&error.to_string());
                bail!("could not read the event file: {why}")
            }
        }
    }
}

/// A deletion of `event` waits or is being sent: nothing else may change it.
fn delete_waiting(event: &EventSummary) -> bool {
    (event.write.as_ref()).is_some_and(|mark| {
        mark.kind == WriteKind::Delete
            && matches!(mark.state, WriteState::Queued | WriteState::Sending)
    })
}

/// The file mode for a change in `scope`.
fn mode_of(scope: WriteScope) -> FileMode {
    match scope {
        WriteScope::One => FileMode::EditOne,
        WriteScope::Series => FileMode::EditSeries,
    }
}

/// The calendar `new` adds to: `wanted`, listed and writable, or else the one calendar that
/// takes new events.
fn chosen(calendars: Vec<CalendarInfo>, wanted: Option<i64>) -> color_eyre::Result<CalendarInfo> {
    if let Some(id) = wanted {
        let found = calendars.into_iter().find(|calendar| calendar.id == id);
        let calendar = found.ok_or_else(|| eyre!(not_listed(id)))?;
        if let Some(refusal) = edit_refusal(&calendar, None, false) {
            bail!("{}", escape_field(&refusal, MAX_LINE_CHARS));
        }
        return Ok(calendar);
    }
    let mut writable = calendars.into_iter().filter(|calendar| calendar.can_write);
    match (writable.next(), writable.next()) {
        (Some(calendar), None) => Ok(calendar),
        (None, _) => Err(eyre!(NO_WRITABLE)),
        (Some(_), Some(_)) => Err(eyre!(SEVERAL)),
    }
}

/// Calendar `id` is not one `calendar.list` gives.
fn not_listed(id: i64) -> String {
    format!("no calendar #{id} (rail calendar list shows their ids)")
}

/// A calendar of account `name`, which `config.toml` does not hold: Rail cannot write to it.
fn no_account(name: &str) -> String {
    format!(
        "no account named \"{}\" in config.toml, so Rail cannot write to its calendars",
        escaped(name)
    )
}

/// A file error as the command prints it: `line 3: …`, or the words alone.
pub(super) fn file_message(error: &FileError) -> String {
    let message = escaped(&error.message);
    match error.line {
        Some(line) => format!("line {line}: {message}"),
        None => message,
    }
}

/// `Added "Lunch" to Team (work).`, then the queue sentence.
pub(super) fn added_line(title: &str, calendar: &CalendarInfo, row: OutboxId) -> String {
    let label = escape_field(&calendar_label(calendar), MAX_LINE_CHARS);
    format!(
        "Added \"{}\" to {label}. {}",
        titled(title),
        queued_sentence(row)
    )
}

/// An event's title as a line prints it: escaped and cut, `(no title)` when empty.
pub(super) fn titled(title: &str) -> String {
    summary_text(&Untrusted::new(title.to_string()), SUMMARY_CHARS)
}

/// `3` or `#3` as a calendar id, as `rail calendar list` prints it; anything else is not one.
pub fn parse_calendar(arg: &str) -> Result<i64, String> {
    let digits = arg.strip_prefix('#').unwrap_or(arg);
    let all_digits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    let id = all_digits.then(|| digits.parse().ok()).flatten();
    id.ok_or_else(|| NOT_A_CALENDAR.to_string())
}

#[cfg(test)]
#[path = "write_tests.rs"]
pub(super) mod tests;
