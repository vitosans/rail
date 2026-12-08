//! Events and calendars for the calendar screen's tests, written as wall times and dates, and a
//! screen built from them with its reads answered.

use std::sync::Arc;

use crossterm::event::KeyCode;
use jiff::civil;
use jiff::tz::TimeZone;
use rail_core::calendar::model::{EventStatus, Response, Role};
use rail_core::config::Icons;
use rail_core::ops::{
    AccountSyncStatus, AttendeeInfo, CalendarInfo, CalendarSyncStatus, DayNoteLine, EventDetail,
    EventNoteLine, EventSummary, EventWhen, NoteBody, NoteWhen, NotesReply, SyncPhase,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

use super::note_read::no_notes;
use super::{CalendarContext, CalendarScreen};
use crate::tui::app::Msg;
use crate::tui::clock::Clock;
use crate::tui::data::{DaemonEvent, FakeCalendar};
use crate::tui::effects::Opener;
use crate::tui::screen::Screen;
use crate::tui::test_util::{
    NOW, calendar_ctx, key, recording_opener, render_lines, settle, status, work_and_home,
};
use crate::tui::theme::Theme;
use crate::tui::theme::choice::ColorDepth;

/// A window around every month drawn in the tests.
pub(in crate::tui::screens) const WIDE: (&str, &str) = ("2025-01-01", "2028-01-01");
/// Work's calendar colour.
pub(super) const BLUE: &str = "#4285f4";

fn base(id: i64, summary: &str) -> EventSummary {
    EventSummary {
        id,
        calendar_id: 1,
        summary: summary.to_string().into(),
        location: None,
        organizer: None,
        join_url: None,
        recurring: false,
        status: EventStatus::Confirmed,
        my_response: Response::Accepted,
        when: EventWhen::AllDay {
            start_date: String::new(),
            end_date: String::new(),
        },
        write: None,
    }
}

/// Unix seconds of the wall time `wall` (`"2026-03-08T01:30"`) in the zone `tz`.
pub(super) fn at(tz: &str, wall: &str) -> i64 {
    wall.parse::<civil::DateTime>()
        .expect("wall time")
        .in_tz(tz)
        .expect("zone")
        .timestamp()
        .as_second()
}

/// Wall times in `tz` as the Unix seconds of `EventWhen::Timed`.
pub(super) fn timed(id: i64, tz: &str, start: &str, end: &str, summary: &str) -> EventSummary {
    EventSummary {
        when: EventWhen::Timed {
            starts_at: at(tz, start),
            ends_at: at(tz, end),
            time_zone: Some(tz.into()),
        },
        ..base(id, summary)
    }
}

/// The days from `start` up to `end_excl`, which is not one of them.
pub(super) fn all_day(id: i64, start: &str, end_excl: &str, summary: &str) -> EventSummary {
    EventSummary {
        when: EventWhen::AllDay {
            start_date: start.into(),
            end_date: end_excl.into(),
        },
        ..base(id, summary)
    }
}

fn standup(id: i64, day: u8) -> EventSummary {
    let start = format!("2025-10-{day:02}T09:00");
    let end = format!("2025-10-{day:02}T09:15");
    timed(id, "UTC", &start, &end, "Standup")
}

/// An event the account organizes.
pub(super) fn organized(id: i64, summary: &str) -> EventSummary {
    answered(base(id, summary), Response::Organizer)
}

fn answered(mut event: EventSummary, response: Response) -> EventSummary {
    event.my_response = response;
    event
}

/// October 2025's events, in UTC: a two-day offsite, the daily standups, one event of each
/// response at 08:00, and a Friday of four.
pub(super) fn october() -> Vec<EventSummary> {
    let at = |id, day: &str, summary| {
        let (start, end) = (
            format!("2025-10-{day}T08:00"),
            format!("2025-10-{day}T08:45"),
        );
        timed(id, "UTC", &start, &end, summary)
    };
    let mut events = vec![
        all_day(1, "2025-10-01", "2025-10-03", "Offsite"),
        standup(2, 2),
        at(3, "06", "Design review"),
        answered(at(4, "07", "Book club"), Response::Tentative),
        answered(at(5, "08", "Budget sync"), Response::NeedsAction),
        answered(at(6, "09", "Vendor call"), Response::Declined),
        timed(7, "UTC", "2025-10-10T12:00", "2025-10-10T13:00", "Lunch"),
        timed(8, "UTC", "2025-10-10T14:00", "2025-10-10T15:00", "Retro"),
        timed(9, "UTC", "2025-10-10T16:00", "2025-10-10T17:00", "Drinks"),
    ];
    events.extend((6..=10).map(|day| standup(i64::from(day) + 10, day)));
    events
}

/// One guest of an event, as `calendar.event` gives it.
pub(super) fn attendee(
    address: &str,
    name: Option<&str>,
    response: Response,
    role: Role,
) -> AttendeeInfo {
    AttendeeInfo {
        address: address.into(),
        name: name.map(Into::into),
        role,
        response,
    }
}

/// The `calendar.event` answer for `event`, its description whole and no attendee left out.
pub(super) fn detail(
    event: EventSummary,
    body: Option<&str>,
    attendees: Vec<AttendeeInfo>,
) -> EventDetail {
    EventDetail {
        event,
        body: body.map(Into::into),
        body_cut: false,
        attendees,
        attendees_left_out: 0,
        etag: None,
    }
}

/// A day's note by its first line, as `calendar.notes` gives it.
pub(super) fn day_note(day: &str, first_line: &str) -> DayNoteLine {
    DayNoteLine {
        day: day.into(),
        first_line: first_line.into(),
        more: false,
    }
}

/// Work's note on an event by its first line; `event_id` is `None` for a kept note.
pub(super) fn event_note(
    note_id: i64,
    event_id: Option<i64>,
    summary: &str,
    when: NoteWhen,
    first_line: &str,
) -> EventNoteLine {
    EventNoteLine {
        note_id,
        event_id,
        account: "work".into(),
        summary: summary.into(),
        when,
        first_line: first_line.into(),
        more: false,
    }
}

/// A note whole, as `calendar.note` gives it; a day note has no `note_id` and no `summary`.
pub(super) fn note_body(text: &str, note_id: Option<i64>, summary: Option<&str>) -> NoteBody {
    NoteBody {
        text: text.into(),
        digest: rail_core::ops::notes::digest(text),
        updated_at: 0,
        note_id,
        summary: summary.map(Into::into),
    }
}

/// Calendar `id` of `account`, its window covering the UTC dates `[from, to)`.
pub(in crate::tui::screens) fn calendar(
    id: i64,
    account: &str,
    color: Option<&str>,
    (from, to): (&str, &str),
) -> CalendarInfo {
    let midnight = |day: &str| at("UTC", &format!("{day}T00:00"));
    CalendarInfo {
        id,
        account: account.into(),
        address: format!("{account}@example.com"),
        name: format!("{account} calendar").into(),
        color: color.map(str::to_string),
        is_primary: true,
        can_write: true,
        can_meet: None,
        selected: true,
        window_start: Some(midnight(from)),
        window_end: Some(midnight(to)),
        synced_at: Some(midnight(from)),
    }
}

/// Work's calendar on and synced; home's off.
pub(super) fn statuses() -> Vec<AccountSyncStatus> {
    vec![
        AccountSyncStatus {
            calendar: Some(CalendarSyncStatus {
                calendars: 1,
                passes_completed: 1,
                last_success_at: Some(NOW - 60),
                ..CalendarSyncStatus::default()
            }),
            ..status("work", "w@example.com", SyncPhase::Idle)
        },
        status("home", "h@example.com", SyncPhase::Idle),
    ]
}

/// How the fake calendar answers a test screen's reads.
#[derive(Debug, Clone, Copy)]
pub(super) enum Answers {
    /// With the events and calendars, all of them.
    Whole,
    /// With the events, said to be cut short.
    Truncated,
    /// Never: every read stays out.
    Held,
    /// With this failure.
    Failed(&'static str),
}

/// What a test screen is built from.
pub(super) struct Setup {
    pub(super) icons: Icons,
    pub(super) clock: Clock,
    pub(super) depth: ColorDepth,
    pub(super) events: Vec<EventSummary>,
    pub(super) calendars: Vec<CalendarInfo>,
    pub(super) answers: Answers,
    /// The browser a join link goes to.
    pub(super) opener: Opener,
    pub(super) notes: NotesReply,
}

impl Setup {
    /// October 2025's events, work's calendar blue and synced around them.
    pub(super) fn october() -> Self {
        Self {
            icons: Icons::Unicode,
            clock: Clock::fixed(NOW, TimeZone::UTC),
            depth: ColorDepth::TrueColor,
            events: october(),
            calendars: vec![calendar(1, "work", Some(BLUE), WIDE)],
            answers: Answers::Whole,
            opener: recording_opener().0,
            notes: no_notes(),
        }
    }

    /// The test clock moved to noon UTC on `day`.
    pub(super) fn on(day: &str, events: Vec<EventSummary>) -> Self {
        Self {
            clock: Clock::fixed(at("UTC", &format!("{day}T12:00")), TimeZone::UTC),
            events,
            ..Self::october()
        }
    }

    /// The screen, its statuses in, shown, and its reads answered as `answers` says; every
    /// later read gets the same answers.
    pub(super) async fn shown(self) -> CalendarScreen {
        self.shown_with_fake().await.0
    }

    /// `shown`, with the fake calendar, so that a test can change what later reads answer.
    pub(super) async fn shown_with_fake(self) -> (CalendarScreen, Arc<FakeCalendar>) {
        let fake = Arc::new(FakeCalendar::default());
        let truncated = matches!(self.answers, Answers::Truncated);
        fake.set_events(self.events, truncated);
        fake.set_calendars(self.calendars);
        fake.set_notes(self.notes);
        match self.answers {
            Answers::Held => fake.hold_reads(),
            Answers::Failed(message) => fake.fail_reads(message),
            Answers::Whole | Answers::Truncated => {}
        }
        let ctx = CalendarContext {
            icons: self.icons,
            clock: self.clock,
            depth: self.depth,
            opener: self.opener,
            ..calendar_ctx(fake.clone())
        };
        let mut screen = CalendarScreen::new(ctx, work_and_home());
        screen.daemon(&DaemonEvent::Connected(statuses()));
        let effects = screen.start();
        settle(&mut screen, effects).await;
        (screen, fake)
    }
}

/// The screen drawn in `width` × `height`, row by row.
pub(super) fn rows(screen: &CalendarScreen, width: u16, height: u16) -> Vec<String> {
    render_lines(width, height, |frame| screen.view(frame, &Theme::default()))
}

/// The screen drawn in `width` × `height`, with its styles.
pub(super) fn buffer(screen: &CalendarScreen, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| screen.view(frame, &Theme::default()))
        .expect("draw");
    terminal.backend().buffer().clone()
}

/// A key, and the reads it sends answered.
pub(super) async fn press(screen: &mut CalendarScreen, code: KeyCode) {
    let effects = screen.update(Msg::Key(key(code)));
    settle(screen, effects).await;
}
