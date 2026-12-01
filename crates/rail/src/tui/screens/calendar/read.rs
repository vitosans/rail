//! The reads behind the grid, through `CalendarLink`: `calendar.list` for the colours, windows
//! and accounts, and `calendar.events` for the shown month or week. Reads go out only while
//! there is a grid: the body is `Events` and the daemon is connected. 07's states and a lost
//! daemon read nothing, and the grid's coming (or return) reads. A read is also sent when the
//! shown range changes, when an account's calendar pass completes while the grid is shown (a
//! pass while hidden marks the reads stale, and the next showing reads), and on the first
//! showing. One counter numbers the requests, and an answer to any but the newest request of
//! its kind is dropped. The range never depends on the terminal size, so a resize reads nothing.

use std::collections::BTreeMap;

use jiff::civil::Date;
use rail_core::ops::calendar::day_synced;
use rail_core::ops::{
    CalendarEventsResponse, CalendarInfo, CalendarListResponse, EventSummary, OpError,
};
use ratatui::style::Color;

use super::CalendarScreen;
use super::dates::range;
use super::frame::Body;
use super::glyphs::slot_color;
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
const NOT_READ: &str = "not read";

/// The events of one range, as last read.
pub(super) struct Held {
    pub(super) range: (Date, Date),
    pub(super) events: Vec<EventSummary>,
    /// The last read of this range failed; the events of the one before stay.
    failed: bool,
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

    /// The days the grid shows now, `[from, to)`.
    pub(super) fn shown_range(&self) -> Option<(Date, Date)> {
        range(self.cursor()?, self.nav.view)
    }

    /// The calendar is shown: the first time, or after a pass completed or the grid came
    /// while it was hidden, it reads.
    pub fn showing(&mut self) -> Vec<Effect> {
        self.reads.shown = true;
        self.read_if_due()
    }

    /// Mail is shown instead.
    pub fn hidden(&mut self) {
        self.reads.shown = false;
    }

    /// After the cursor or the view moved: a read when the shown range changed.
    pub(super) fn range_moved(&mut self) -> Vec<Effect> {
        if !self.reads.fresh || self.shown_range() == self.reads.wanted {
            return Vec::new();
        }
        self.read_range()
    }

    /// The statuses changed: a completed pass re-reads now when shown, or marks the reads
    /// stale when hidden. A change that brings the grid reads; one that takes it away
    /// marks the reads stale.
    pub(super) fn passes_seen(&mut self) -> Vec<Effect> {
        let mut rose = false;
        for account in &self.accounts {
            if let Some(calendar) = calendar_of(&self.status, account) {
                let now = calendar.passes_completed;
                let before = self.reads.passes.insert(account.name.clone(), now);
                rose |= before.unwrap_or(0) < now;
            }
        }
        if rose {
            self.reads.fresh = false;
        }
        self.read_if_due()
    }

    /// There is a grid to fill: the body is `Events` and the daemon is connected.
    fn grid_up(&self) -> bool {
        self.status.daemon == DaemonState::Connected && self.body() == Body::Events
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
        vec![self.ctx.link.events(id, range, zone)]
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
        let events = answer.events;
        self.reads.held = Some(Held {
            range,
            events,
            failed: false,
        });
    }

    fn read_failed(&mut self, error: &OpError) {
        tracing::warn!(code = ?error.code, "a calendar read failed");
        let text = format!("Could not read the calendar: {}", error_line(error));
        self.status.error(text, self.ctx.clock.now(), self.tick);
    }

    /// What the title adds after the shown month or week, if anything.
    pub(super) fn read_note(&self) -> Option<&'static str> {
        let range = self.shown_range()?;
        match &self.reads.held {
            Some(held) if held.range == range => {
                if held.failed {
                    Some(NOT_READ)
                } else {
                    held.events.is_empty().then_some(NO_EVENTS)
                }
            }
            _ => self.reads.events_id.is_some().then_some(READING),
        }
    }

    /// The events the grid draws: the last read's, when they are the shown range's.
    pub(super) fn drawn_events(&self) -> &[EventSummary] {
        match (&self.reads.held, self.shown_range()) {
            (Some(held), Some(range)) if held.range == range => &held.events,
            _ => &[],
        }
    }

    /// Whether a drawn calendar's window holds the whole local `day` (06's `day_synced`, with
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
        }
    }
}
