//! The inspector's tests' helpers: where its rows and columns are at 150×40 and 90×24, its
//! drawn rows, the mock-up's chosen event as `calendar.event` gives it, the October screen
//! drawn beside the grid, and one snapshot at either size.

use std::sync::Arc;

use crossterm::event::KeyCode;
use rail_core::calendar::model::{Response, Role};
use rail_core::ops::{EventDetail, EventSummary, Organizer};

use super::CalendarScreen;
use super::fixtures::{Setup, attendee, detail, october, press, rows};
use crate::tui::data::FakeCalendar;
use crate::tui::screen::Screen;
use crate::tui::test_util::snapshot;
use crate::tui::theme::Theme;

/// At 150×40 the inspector's text starts in column 107, and the details' text stops before the
/// scrollbar in column 148. Its inner rows are 4 to 35: the list's 12, the rule's, the details'.
pub(super) const TEXT_LEFT: usize = 107;
pub(super) const TEXT_COLS: usize = 41;
pub(super) const INNER_TOP: usize = 4;
pub(super) const INNER_ROWS: usize = 32;
pub(super) const RULE: usize = 12;
/// At 90×24, opened: the body's rows 1 to 22, the rule on row 9, and the details' text in 89
/// columns.
pub(super) const NARROW_RULE: usize = 9;
pub(super) const NARROW_TEXT: usize = 89;

/// `cols` columns of `row` from `from`, trimmed on the right.
pub(super) fn text_of(row: &str, from: usize, cols: usize) -> String {
    let text: String = row.chars().skip(from).take(cols).collect();
    text.trim_end().to_string()
}

/// The inspector's inner rows at 150×40, without the scrollbar column.
pub(super) fn inspector(screen: &CalendarScreen) -> Vec<String> {
    let rows = rows(screen, 150, 40);
    let inner = rows.iter().skip(INNER_TOP).take(INNER_ROWS);
    inner
        .map(|row| text_of(row, TEXT_LEFT, TEXT_COLS))
        .collect()
}

/// The details' rows of `inspector`.
pub(super) fn details(inspector: &[String]) -> Vec<String> {
    let rows = inspector.iter().skip(RULE + 1).cloned();
    let mut rows: Vec<String> = rows.collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows
}

/// The details' rows at 90×24 with the inspector opened.
pub(super) fn narrow_details(screen: &CalendarScreen) -> Vec<String> {
    let rows = rows(screen, 90, 24);
    let details = rows.iter().skip(NARROW_RULE + 1).take(13);
    details.map(|row| text_of(row, 0, NARROW_TEXT)).collect()
}

pub(super) async fn keys(screen: &mut CalendarScreen, codes: &[KeyCode]) {
    for &code in codes {
        press(screen, code).await;
    }
}

pub(super) fn october_event(id: i64) -> EventSummary {
    let mut events = october().into_iter();
    events.find(|event| event.id == id).unwrap_or_else(|| {
        panic!("no October event {id}");
    })
}

/// Budget sync, the mock-up's chosen event, as `calendar.event` gives it.
pub(super) fn budget_sync() -> EventDetail {
    let event = EventSummary {
        recurring: true,
        location: Some("Room 4".into()),
        organizer: Some(Organizer {
            address: "dana@example.com".into(),
            name: Some("Dana Lee".into()),
        }),
        join_url: Some("https://meet.example.com/abc-defg".into()),
        ..october_event(5)
    };
    let guest = |address, name, response, role| attendee(address, Some(name), response, role);
    let attendees = vec![
        guest(
            "ana@example.com",
            "Ana Diaz",
            Response::Accepted,
            Role::Required,
        ),
        guest(
            "kim@example.com",
            "Kim Park",
            Response::NeedsAction,
            Role::Required,
        ),
        guest(
            "sam@example.com",
            "Sam Roe",
            Response::Declined,
            Role::Optional,
        ),
    ];
    detail(event, Some("Q4 numbers first, then hiring."), attendees)
}

/// The October screen drawn at 150 columns, so that its details sit beside the grid.
pub(super) async fn beside(setup: Setup) -> (CalendarScreen, Arc<FakeCalendar>) {
    let (screen, fake) = setup.shown_with_fake().await;
    rows(&screen, 150, 40);
    (screen, fake)
}

/// Today's standup with a description of 40 numbered lines.
pub(super) fn long_standup() -> EventDetail {
    let lines: Vec<String> = (1..=40).map(|n| format!("line {n}")).collect();
    let body = format!("{}\n", lines.join("\n"));
    detail(october_event(20), Some(&body), Vec::new())
}

/// The inspector's snapshot sizes: opened over the body, and beside the grid.
pub(super) const SIZES: [(u16, u16); 2] = [(90, 24), (150, 40)];

/// One inspector snapshot: the screen from `setup`, `prepare` done to its fake once the range
/// is read, then `keys`.
pub(super) struct Shot {
    pub(super) setup: Setup,
    pub(super) prepare: fn(&FakeCalendar),
    pub(super) keys: Vec<KeyCode>,
}

impl Shot {
    pub(super) fn new(setup: Setup, keys: &[KeyCode]) -> Self {
        Self {
            setup,
            prepare: |_| {},
            keys: keys.to_vec(),
        }
    }

    /// Drawn once at `width`×`height` before the keys, so that a choice reads its event as
    /// the inspector is placed at that size; then the frame.
    pub(super) async fn drawn(self, width: u16, height: u16) -> String {
        let (mut screen, fake) = self.setup.shown_with_fake().await;
        (self.prepare)(&fake);
        rows(&screen, width, height);
        keys(&mut screen, &self.keys).await;
        snapshot(width, height, |frame| screen.view(frame, &Theme::default()))
    }
}
