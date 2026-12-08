//! A waiting or failed change opened again, from its event with `e` or from `:errors`: a new
//! event Rail is still adding opens its saved text in create mode, and a failed change reads
//! its event afresh and opens in the change's own scope. Either save takes the queued one's
//! place.

use rail_core::ops::{
    CalendarChangeResponse, EventDetail, OpError, PROVISIONAL, RowToken, SENT_OR_SENDING,
    WriteKind, WriteMark, WriteState, cannot_edit_here,
};

use super::CalendarScreen;
use super::edit::{Next, READING, mode_of};
use super::editing::Purpose;
use super::frame::NO_ZONE_NAME;
use super::new_event::UNREAD;
use crate::tui::app::Effect;
use crate::tui::event_file::FileMode;
use crate::tui::event_file::changes::reopen;

/// How a refused or failed `calendar.change` starts.
const OPEN_FAILED: &str = "Could not open the change";
/// A read answered for an event whose calendar or account Rail does not have.
const NOT_HELD: &str =
    "Rail does not have this event's calendar or account, so it cannot change it.";

impl CalendarScreen {
    /// `:errors` `e` on a failed change: the note read dropped, then the gates `e` has, the
    /// calendars read and the zone named, then the change read back.
    pub(super) fn edit_change(&mut self, row: RowToken) -> Vec<Effect> {
        self.drop_note_read();
        if let Some(asked) = self.calendars_unread() {
            self.status.notify(UNREAD, self.tick);
            return asked;
        }
        if self.zone_name().is_none() {
            return self.refuse(NO_ZONE_NAME);
        }
        self.read_change(row)
    }

    /// The event's calendar or account is not Rail's after its read: the notice says so.
    pub(super) fn not_held(&mut self) -> Vec<Effect> {
        self.status.dismiss(READING);
        self.refuse(NOT_HELD)
    }

    /// `e` on a new event Rail is still adding: a waiting one opens from its queued change;
    /// one being sent, or sent, waits for the next sync.
    pub(super) fn edit_provisional(&mut self, mark: Option<WriteMark>) -> Vec<Effect> {
        match mark {
            Some(mark) if mark.state == WriteState::Queued => self.read_change(mark.row),
            Some(mark) if matches!(mark.state, WriteState::Sending | WriteState::Sent) => {
                self.refuse(SENT_OR_SENDING)
            }
            _ => self.refuse(PROVISIONAL),
        }
    }

    /// The queued change `row` read back, to open it again.
    pub(super) fn read_change(&mut self, row: RowToken) -> Vec<Effect> {
        let seq = self.next_read(Next::Change(row.clone()));
        vec![self.ctx.link.change(row, seq)]
    }

    /// `calendar.change` answered, when it is the read out: a waiting new event's file opens
    /// again in create mode, and a failed change reads its event first.
    pub(super) fn change_read(
        &mut self,
        seq: u64,
        result: Result<Box<CalendarChangeResponse>, OpError>,
    ) -> Vec<Effect> {
        let Some(Next::Change(row)) = self.answered_read(seq) else {
            return Vec::new();
        };
        let change = match result {
            Ok(change) => change,
            Err(error) => {
                self.change_failed(OPEN_FAILED, &error);
                return Vec::new();
            }
        };
        match (change.kind, change.event, change.text.clone()) {
            (WriteKind::Create, _, Some(text)) => self.reopen_create(row, change.calendar, text),
            (WriteKind::Update, Some(event), _) => {
                self.read_event(event, Next::Reopen { row, change })
            }
            _ => {
                let text = format!("{OPEN_FAILED}: {}", cannot_edit_here(row.row));
                self.status.error(text, self.ctx.clock.now(), self.tick);
                Vec::new()
            }
        }
    }

    /// A waiting new event's saved `text`, opened again in create mode; its save takes the
    /// place of the queued `row`.
    fn reopen_create(&mut self, row: RowToken, calendar: i64, text: String) -> Vec<Effect> {
        let Some((calendar, context)) = self.file_context(calendar, FileMode::Create) else {
            return self.not_held();
        };
        let key = format!("change-{}-{}", row.row, std::process::id());
        let purpose = Purpose::Create {
            replaces: Some(row),
        };
        self.open_file(&key, calendar, context, text, purpose)
    }

    /// The event of the failed change `row`, read afresh: the change written over it in the
    /// change's scope; its save takes the failed one's place.
    pub(super) fn reopen_update(
        &mut self,
        shown: Box<EventDetail>,
        row: RowToken,
        change: CalendarChangeResponse,
    ) -> Vec<Effect> {
        let (Some(changes), scope) = (change.changes, change.scope) else {
            return Vec::new();
        };
        let calendar = shown.event.calendar_id;
        let Some((calendar, context)) = self.file_context(calendar, mode_of(scope)) else {
            return self.not_held();
        };
        let text = reopen(&shown, &changes, &context);
        let key = format!("event-{}-{}", shown.event.id, std::process::id());
        let replaces = Some(row);
        let purpose = Purpose::Update {
            shown,
            scope,
            replaces,
        };
        self.open_file(&key, calendar, context, text, purpose)
    }
}
