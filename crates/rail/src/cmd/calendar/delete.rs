//! `rail calendar delete <id> [--series]` as a daemon client: the event read afresh, refused
//! before the question when the daemon would refuse to delete it, then the rows that say what
//! goes and who is told, and `calendar.delete` on a yes. It always asks, so it needs a terminal.

use color_eyre::eyre::bail;
use rail_core::ops::op::CalendarDelete;
use rail_core::ops::{
    CalendarDeleteRequest, CalendarInfo, EventDetail, WriteScope, calendar_label, client_token,
};
use rail_core::paths::Paths;

use super::read::stored_id;
use super::rsvp::queued_sentence;
use super::write::titled;
use super::write_flow::{Daemon, Session, on_terminal, scope_of};
use super::write_review::printed;
use crate::cmd::account::report;
use crate::cmd::confirm::require_terminal;
use crate::tui::event_file::summary::{delete_rows, guests_told};

/// `delete` where standard input or output is not a terminal: it always asks first.
const DELETE_NEEDS_TERMINAL: &str = "refusing to delete an event without asking: stdin and \
    stdout are not both a terminal; nothing was deleted\nhint: run `rail calendar delete` \
    yourself in a terminal";
/// Anything but a yes to the question.
const NOTHING_DELETED: &str = "nothing was deleted";

/// `rail calendar delete <id> [--series]`.
pub async fn delete(paths: &Paths, id: i64, series: bool) -> color_eyre::Result<()> {
    stored_id(id)?;
    require_terminal(DELETE_NEEDS_TERMINAL)?;
    on_terminal(paths, async |session| {
        session.delete_event(id, series).await
    })
    .await
}

impl<D: Daemon> Session<'_, D> {
    /// `delete <id>`: the event as a read shows it now, refused before the question when the
    /// scope or the calendar does not allow its deletion; then its rows and the question, and
    /// on a yes `calendar.delete` with no grace and a new token.
    pub(super) async fn delete_event(&mut self, id: i64, series: bool) -> color_eyre::Result<()> {
        let shown = self.event(id).await?;
        let scope = scope_of(&shown.event, series)?;
        let calendar = self.changeable(&shown).await?;
        let rows = self.deletion_rows(&shown, &calendar);
        if !self.ask(&rows, question(scope, shown.event.recurring))? {
            bail!(NOTHING_DELETED);
        }
        let request = CalendarDeleteRequest {
            event: id,
            scope,
            grace: false,
            client_token: client_token(),
        };
        let written = (self.daemon.call::<CalendarDelete>(&request).await).map_err(report)?;
        let (title, queued) = (titled(shown.event.summary.get()), written.row.row);
        let queued = queued_sentence(queued);
        writeln!(self.term.out, "Deleting \"{title}\" (#{id}). {queued}")?;
        Ok(())
    }

    /// What deleting `shown` from `calendar` removes, and how many guests are told it is
    /// cancelled, each row escaped on its own line.
    fn deletion_rows(&self, shown: &EventDetail, calendar: &CalendarInfo) -> String {
        let (title, when) = self.heading(&shown.event);
        let guests = (shown.attendees.iter()).map(|a| (a.address.get().as_str(), a.role));
        let told = guests_told(guests, &calendar.address);
        let rows = delete_rows(title, when.as_deref(), &calendar_label(calendar), told);
        printed(rows, std::iter::empty())
    }
}

/// The question before a deletion in `scope` of an event that repeats or does not.
fn question(scope: WriteScope, recurring: bool) -> &'static str {
    match (scope, recurring) {
        (WriteScope::Series, _) => "Delete the whole series? [y/N] ",
        (WriteScope::One, true) => "Delete this occurrence? [y/N] ",
        (WriteScope::One, false) => "Delete? [y/N] ",
    }
}

#[cfg(test)]
#[path = "delete_tests.rs"]
mod tests;
