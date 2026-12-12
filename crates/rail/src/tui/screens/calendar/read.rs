//! The reads behind the grid, through `CalendarLink`: `calendar.list` for the colours, windows
//! and accounts, and `calendar.events` for the shown month or week, Day's week or Agenda's
//! days. Reads go out only while
//! there is a grid: the body is `Events` and the daemon is connected. Any other `Body` and a lost
//! daemon read nothing, and the grid's coming (or return) reads. A read is also sent when the
//! shown range changes, when an account's calendar pass completes while the grid is shown (a
//! pass while hidden marks the reads stale, and the next showing reads), and on the first
//! showing. One counter numbers these requests, and an answer to any but the newest request of
//! its kind is dropped. The range never depends on the terminal size, so a resize reads no
//! range. Each range read also reads the chosen event again (`choice.rs`, which numbers its
//! own requests).

use std::collections::BTreeMap;

use jiff::civil::Date;
use rail_core::ops::calendar::day_synced;
use rail_core::ops::{
    CalendarEventsResponse, CalendarInfo, CalendarListResponse, EventSummary, OpError,
};
use ratatui::style::Color;

use super::CalendarScreen;
use super::dates::{GridView, agenda_range, range};
use super::frame::Body;
use super::glyphs::slot_color;
use super::nav::ListView;
use super::status::calendar_of;
use crate::tui::app::Effect;
use crate::tui::screens::mail::DaemonState;
use crate::tui::screens::mail::status::error_line;
use crate::tui::theme::Theme;

/// What the title adds while nothing is drawn for the shown range and its read is out.
const READING: &str = "reading…";
/// What the title adds when the shown range was read and holds no events.
const NO_EVENTS: &str = "no events";
/// What the title adds when the shown range's last read failed.
pub(super) const NOT_READ: &str = "not read";

/// Where the shown range's `calendar.events` read stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RangeRead {
    /// Nothing is held for it, and its read is out.
    Reading,
    /// Its last read failed, or nothing is held for it and no read is out.
    NotRead,
    /// Its events are held.
    Read,
}

/// The events of one range, as last read.
pub(super) struct Held {
    pub(super) range: (Date, Date),
    pub(super) events: Vec<EventSummary>,
    /// The last read of this range failed; the events of the one before stay.
    failed: bool,
    /// The read that gave the events was cut short: the range may hold more.
    truncated: bool,
}

/// What the calendar has read and asked for.
#[derive(Default)]
pub(super) struct Reads {
    /// The last request number given.
    next: u64,
    /// The newest request of each kind, while unanswered: an answer to another is stale.
    events_id: Option<u64>,
    list_id: Option<u64>,
    /// The range last asked for.
    wanted: Option<(Date, Date)>,
    held: Option<Held>,
    /// `calendar.list`'s last answer; `None` until the first, while no day can be called
    /// unsynced.
    calendars: Option<Vec<CalendarInfo>>,
    /// Each account's `passes_completed` as last seen; an account not seen yet counts 0.
    passes: BTreeMap<String, u64>,
    shown: bool,
    /// The grid's reads are current. False until the first read, after a pass completes,
    /// and whenever the grid goes: the next time it is up and shown, it reads.
    fresh: bool,
}

impl Reads {
    fn take_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

impl CalendarScreen {
    /// The clock zone's IANA name, which `calendar.events` needs; `None` for a zone known only
    /// by its rules, and then nothing is read.
    pub(super) fn zone_name(&self) -> Option<String> {
        self.ctx.clock.zone().iana_name().map(str::to_string)
    }

    /// The days read for the grid or list shown now, `[from, to)`: the month or week, Day's
    /// Monday-to-Sunday week (a move inside it reads nothing), or Agenda's days.
    pub(super) fn shown_range(&self) -> Option<(Date, Date)> {
        let cursor = self.cursor()?;
        match self.nav.list {
            None => range(cursor, self.nav.view),
            Some(ListView::Day) => range(cursor, GridView::Week),
            Some(ListView::Agenda(anchor)) => agenda_range(anchor),
        }
    }

    /// The calendar is shown: the first time, or after a pass completed or the grid came
    /// while it was hidden, it reads; a `calendar.writes` still owed (one that failed while it
    /// was hidden) is asked again.
    pub fn showing(&mut self) -> Vec<Effect> {
        self.reads.shown = true;
        let mut effects = self.read_if_due();
        effects.extend(self.read_event_if_due());
        effects.extend(self.ask_writes());
        effects
    }

    /// Mail is shown instead.
    pub fn hidden(&mut self) {
        self.reads.shown = false;
        self.drop_read();
    }

    /// After the cursor or the view moved: a read when the shown range changed.
    pub(super) fn range_moved(&mut self) -> Vec<Effect> {
        if !self.reads.fresh || self.shown_range() == self.reads.wanted {
            return self.read_note_if_due();
        }
        self.read_range()
    }

    /// The statuses changed: a completed pass, or a change in the changes waiting to be sent
    /// (`writes_changed`), re-reads now when shown, or marks the reads stale when hidden; both
    /// at once read once. A change that brings the grid reads; one that takes it away marks
    /// the reads stale.
    pub(super) fn passes_seen(&mut self, writes_changed: bool) -> Vec<Effect> {
        let mut rose = false;
        for account in &self.accounts {
            if let Some(calendar) = calendar_of(&self.status, account) {
                let now = calendar.passes_completed;
                let before = self.reads.passes.insert(account.name.clone(), now);
                rose |= before.unwrap_or(0) < now;
            }
        }
        if rose || writes_changed {
            self.reads.fresh = false;
        }
        self.read_if_due()
    }

    /// There is a grid to fill: the body is `Events` and the daemon is connected.
    fn grid_up(&self) -> bool {
        self.status.daemon == DaemonState::Connected && self.body() == Body::Events
    }

    /// The grid is up and the calendar is the screen shown.
    pub(super) fn grid_shown(&self) -> bool {
        self.reads.shown && self.grid_up()
    }

    /// A read when the grid is up and shown and its reads are not current. Without a grid
    /// nothing is read, and the reads go stale so that the grid's return reads.
    fn read_if_due(&mut self) -> Vec<Effect> {
        if !self.grid_up() {
            self.reads.fresh = false;
            return Vec::new();
        }
        if !self.reads.shown || self.reads.fresh {
            return Vec::new();
        }
        self.reads.fresh = true;
        self.read_all()
    }

    fn read_all(&mut self) -> Vec<Effect> {
        let mut effects = self.read_list();
        effects.extend(self.read_range());
        effects.extend(self.reread_event());
        effects
    }

    fn read_list(&mut self) -> Vec<Effect> {
        if self.zone_name().is_none() {
            return Vec::new();
        }
        let id = self.reads.take_id();
        self.reads.list_id = Some(id);
        vec![self.ctx.link.list(id)]
    }

    fn read_range(&mut self) -> Vec<Effect> {
        let (Some(zone), Some(range)) = (self.zone_name(), self.shown_range()) else {
            return Vec::new();
        };
        let id = self.reads.take_id();
        self.reads.events_id = Some(id);
        self.reads.wanted = Some(range);
        let mut effects = vec![self.ctx.link.events(id, range, zone)];
        effects.extend(self.read_notes());
        effects
    }

    /// `calendar.list`'s answer, unless a newer list request is out.
    pub(super) fn listed(&mut self, id: u64, result: Result<CalendarListResponse, OpError>) {
        if self.reads.list_id != Some(id) {
            return;
        }
        self.reads.list_id = None;
        match result {
            Ok(answer) => self.reads.calendars = Some(answer.calendars),
            Err(error) => self.read_failed(&error),
        }
    }

    /// `calendar.events`' answer, unless a newer events request is out. A failure keeps the
    /// same range's last events; a new range stays empty.
    pub(super) fn events_read(
        &mut self,
        id: u64,
        range: (Date, Date),
        result: Result<CalendarEventsResponse, OpError>,
    ) {
        if self.reads.events_id != Some(id) {
            return;
        }
        self.reads.events_id = None;
        let answer = match result {
            Ok(answer) => answer,
            Err(error) => {
                self.read_failed(&error);
                match &mut self.reads.held {
                    Some(held) if held.range == range => held.failed = true,
                    _ => self.reads.held = Some(Held::failed(range)),
                }
                return;
            }
        };
        if answer.truncated {
            let text = format!("Showing the first {} events", answer.events.len());
            self.status.notify(text, self.tick);
        }
        self.reads.held = Some(Held {
            range,
            events: answer.events,
            failed: false,
            truncated: answer.truncated,
        });
        self.keep_choice();
    }

    fn read_failed(&mut self, error: &OpError) {
        tracing::warn!(code = ?error.code, "a calendar read failed");
        let text = format!("Could not read the calendar: {}", error_line(error));
        self.status.error(text, self.ctx.clock.now(), self.tick);
    }

    /// What the title adds after the shown month or week, if anything.
    pub(super) fn read_note(&self) -> Option<&'static str> {
        self.shown_range()?;
        match self.range_read() {
            RangeRead::Read => self.drawn_events().is_empty().then_some(NO_EVENTS),
            RangeRead::NotRead if self.held_shown() => Some(NOT_READ),
            RangeRead::NotRead => None,
            RangeRead::Reading => Some(READING),
        }
    }

    /// Where the shown range's read stands: as held, else reading while its read is out.
    pub(super) fn range_read(&self) -> RangeRead {
        match (&self.reads.held, self.shown_range()) {
            (Some(held), Some(range)) if held.range == range && held.failed => RangeRead::NotRead,
            (Some(held), Some(range)) if held.range == range => RangeRead::Read,
            _ if self.reads.events_id.is_some() => RangeRead::Reading,
            _ => RangeRead::NotRead,
        }
    }

    /// The shown range's events are all there are: its last read gave them whole. A failed
    /// re-read's kept copy and a read cut short are not.
    pub(super) fn read_whole(&self) -> bool {
        let held = self.reads.held.as_ref();
        self.range_read() == RangeRead::Read && held.is_some_and(|held| !held.truncated)
    }

    /// Something is held for the shown range.
    fn held_shown(&self) -> bool {
        let held = self.reads.held.as_ref().map(|held| held.range);
        held.is_some() && held == self.shown_range()
    }

    /// `None` once `calendar.list` has answered; before that, the list asked for again unless
    /// a list request is out, so that a failed first list recovers.
    pub(super) fn calendars_unread(&mut self) -> Option<Vec<Effect>> {
        let (answered, out) = (self.reads.calendars.is_some(), self.reads.list_id.is_some());
        (!answered).then(|| if out { Vec::new() } else { self.read_list() })
    }

    /// Every calendar `calendar.list` gave, in its order; none before it answers.
    pub(super) fn calendars(&self) -> &[CalendarInfo] {
        self.reads.calendars.as_deref().unwrap_or_default()
    }

    /// `calendar.list`'s calendar `id`, if it gave one.
    pub(super) fn calendar_info(&self, id: i64) -> Option<&CalendarInfo> {
        let calendars = self.reads.calendars.as_deref().unwrap_or_default();
        calendars.iter().find(|calendar| calendar.id == id)
    }

    /// The events the grid draws: the last read's, when they are the shown range's.
    pub(super) fn drawn_events(&self) -> &[EventSummary] {
        match (&self.reads.held, self.shown_range()) {
            (Some(held), Some(range)) if held.range == range => &held.events,
            _ => &[],
        }
    }

    /// Whether a drawn calendar's window holds the whole local `day` (`day_synced`, with
    /// every calendar `calendar.list` gave). Before the first list nothing is known, and no day
    /// is called unsynced.
    pub(super) fn day_is_synced(&self, day: Date) -> bool {
        let Some(calendars) = &self.reads.calendars else {
            return true;
        };
        let zone = self.ctx.clock.zone();
        let start = |day: Date| {
            let zoned = day.to_zoned_datetime(zone.clone()).ok()?;
            Some(zoned.timestamp().as_second())
        };
        match (start(day), day.tomorrow().ok().and_then(start)) {
            (Some(from), Some(to)) => day_synced(calendars, from, to),
            _ => false,
        }
    }

    /// An event's slot colour: its calendar's, else its account's (`slot_color`). An event whose
    /// calendar `calendar.list` did not give, or whose account is not configured, is muted.
    pub(super) fn slot_of(&self, event: &EventSummary, theme: &Theme) -> Color {
        let muted = theme.muted.fg.unwrap_or(Color::Reset);
        let calendars = self.reads.calendars.as_deref().unwrap_or_default();
        let Some(calendar) = calendars.iter().find(|c| c.id == event.calendar_id) else {
            return muted;
        };
        let Some((i, account)) = (self.accounts.iter().enumerate())
            .find(|(_, account)| account.name == calendar.account)
        else {
            return muted;
        };
        let color = account.color.unwrap_or_else(|| theme.account_color(i));
        slot_color(calendar.color.as_deref(), self.ctx.depth, color)
    }
}

impl Held {
    fn failed(range: (Date, Date)) -> Self {
        Self {
            range,
            events: Vec::new(),
            failed: true,
            truncated: false,
        }
    }
}
