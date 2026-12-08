//! Notes on the calendar screen: the notes read beside every events read, for the same days and
//! zone, and an answer to an older request dropped; a failed read keeping the same range's notes
//! and saying so in the bar and the title until the next good reply, a new range after it holding
//! none; and a reply cut short saying so. Then the marks: a day note, a kept note on its local day
//! and a drawn event's note on each day the event spans mark days, and only the shown range's
//! notes do; Week's title row carries them; and the grids' snapshots. Then the lists: the grid
//! and the inspector beside it drawing the same notes, `J` and `K` passing over note rows,
//! Agenda's rows in the one order, `Notes not read.` first in Day and Agenda, and the lists'
//! snapshots.

use crossterm::event::KeyCode;
use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use rail_core::config::Icons;
use rail_core::ops::{DayNoteLine, EventNoteLine, NoteWhen, NotesReply};

use super::CalendarScreen;
use super::fixtures::{Setup, at, day_note, event_note, note_body, press, rows, statuses};
use super::inspector_fixtures::{SIZES, Shot, beside, budget_sync, inspector};
use crate::tui::app::{Msg, TaskResult};
use crate::tui::clock::Clock;
use crate::tui::data::{
    CalendarEvent, DaemonEvent, FakeCalendar, FakeNoteRead, FakeRead, NoteEvent,
};
use crate::tui::screen::Screen;
use crate::tui::test_util::{NOW, settle, snapshot};
use crate::tui::theme::Theme;

/// The test clock's month as the grid shows it, and the next.
const OCTOBER: (Date, Date) = (date(2025, 9, 29), date(2025, 11, 3));
const NOVEMBER: (Date, Date) = (date(2025, 10, 27), date(2025, 12, 1));
const STORE_BUSY: &str = "the store is busy";

/// The notes the screens are drawn with: day notes on Wednesday 8, whose first line has more
/// after it, and Saturday 11; notes on Budget sync and Friday's Lunch; and a note kept from
/// Vendor sync, Wednesday 8 at 11:00, whose event is not in Rail now.
pub(super) fn october_notes() -> NotesReply {
    let timed = |wall: &str| NoteWhen::Timed {
        starts_at: at("UTC", wall),
    };
    let wednesday = day_note("2025-10-08", "Bring the budget sheet.");
    NotesReply {
        days: vec![
            DayNoteLine {
                more: true,
                ..wednesday
            },
            day_note("2025-10-11", "Call the plumber."),
        ],
        events: vec![
            event_note(
                1,
                Some(5),
                "Budget sync",
                timed("2025-10-08T08:00"),
                "Ask for Q4.",
            ),
            event_note(
                3,
                None,
                "Vendor sync",
                timed("2025-10-08T11:00"),
                "Bring the contract.",
            ),
            event_note(
                2,
                Some(7),
                "Lunch",
                timed("2025-10-10T12:00"),
                "Book a table for six.",
            ),
        ],
        truncated: false,
    }
}

/// The notes of Setup's calendar, drawn with `october_notes`.
pub(super) fn noted() -> Setup {
    Setup {
        notes: october_notes(),
        ..Setup::october()
    }
}

/// Work's calendar with `passes` passes in, as the daemon publishes it.
pub(super) async fn pass(screen: &mut CalendarScreen, passes: u64) {
    let mut status = statuses().remove(0);
    if let Some(calendar) = status.calendar.as_mut() {
        calendar.passes_completed = passes;
    }
    let effects = screen.daemon(&DaemonEvent::Progress(Box::new(status)));
    settle(screen, effects).await;
}

fn notes_read(id: u64, range: (Date, Date)) -> FakeNoteRead {
    FakeNoteRead::Notes {
        id,
        range,
        time_zone: "UTC".into(),
    }
}

pub(super) fn note_reads(fake: &FakeCalendar) -> Vec<FakeNoteRead> {
    fake.note_reads.lock().unwrap().clone()
}

/// `calendar.notes`' answer to request `id`, by hand.
pub(super) fn answer(id: u64, range: (Date, Date), reply: NotesReply) -> Msg {
    let event = NoteEvent::Notes {
        id,
        range,
        result: Ok(reply),
    };
    Msg::Task(TaskResult::Calendar(CalendarEvent::Notes(event)))
}

/// How many day notes the shown range holds, if its notes were read.
fn days(screen: &CalendarScreen) -> Option<usize> {
    screen.shown_notes().map(|held| held.reply.days.len())
}

/// The header's row at 90×24.
fn title(screen: &CalendarScreen) -> String {
    rows(screen, 90, 24).swap_remove(0)
}

/// The first showing, a step to another month, a pass, and a showing after a pass while hidden:
/// each events read has its notes read, for the same days and zone.
#[tokio::test]
async fn every_events_read_sends_a_notes_read_for_the_same_range_and_zone() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    press(&mut screen, KeyCode::PageDown).await;
    pass(&mut screen, 2).await;
    screen.hidden();
    pass(&mut screen, 3).await;
    let effects = screen.showing();
    settle(&mut screen, effects).await;

    let notes = note_reads(&fake);

    let expected = [
        notes_read(1, OCTOBER),
        notes_read(2, NOVEMBER),
        notes_read(3, NOVEMBER),
        notes_read(4, NOVEMBER),
    ];
    assert_eq!(notes, expected);
    let reads = fake.reads.lock().unwrap().clone();
    let events: Vec<(Date, Date)> = (reads.iter())
        .filter_map(|read| match read {
            FakeRead::Events { range, .. } => Some(*range),
            _ => None,
        })
        .collect();
    assert_eq!(events, [OCTOBER, NOVEMBER, NOVEMBER, NOVEMBER]);
}

#[tokio::test]
async fn a_notes_reply_to_an_older_request_is_dropped() {
    let (mut screen, fake) = Setup::october().shown_with_fake().await;
    fake.hold_reads();
    pass(&mut screen, 2).await;
    pass(&mut screen, 3).await;
    assert_eq!(
        note_reads(&fake)[1..],
        [notes_read(2, OCTOBER), notes_read(3, OCTOBER)]
    );
    let one_day = || NotesReply {
        days: vec![day_note("2025-10-10", "Pay the rent.")],
        events: Vec::new(),
        truncated: false,
    };

    screen.update(answer(2, OCTOBER, october_notes()));
    assert_eq!(days(&screen), Some(0), "the answer to 2 is stale");
    screen.update(answer(3, OCTOBER, one_day()));
    assert_eq!(days(&screen), Some(1));
    screen.update(answer(2, OCTOBER, october_notes()));
    assert_eq!(days(&screen), Some(1), "a late older answer too");
}

/// A failed re-read keeps October's notes, and the bar and the title say so. With the events
/// not read as well, the title says `not read` alone.
#[tokio::test]
async fn a_failed_notes_read_keeps_the_same_ranges_notes_and_says_so_in_the_bar_and_title() {
    let (mut screen, fake) = noted().shown_with_fake().await;
    fake.fail_notes(STORE_BUSY);

    pass(&mut screen, 2).await;

    assert_eq!(days(&screen), Some(2), "October keeps its notes");
    let notice = screen.status.notice().map(str::to_string);
    let words = format!("Could not read your notes: {STORE_BUSY}");
    assert_eq!(notice.as_deref(), Some(words.as_str()));
    assert!(screen.status.notice_is_error());
    let shown = title(&screen);
    assert!(shown.contains("October 2025 · notes not read"), "{shown}");
    fake.fail_reads(STORE_BUSY);
    pass(&mut screen, 3).await;
    let alone = title(&screen);
    assert!(alone.contains("October 2025 · not read"), "{alone}");
    assert!(!alone.contains("notes not read"), "{alone}");
}

#[tokio::test]
async fn a_new_range_after_a_failed_notes_read_holds_none_and_a_good_reply_clears_it() {
    let (mut screen, fake) = noted().shown_with_fake().await;
    fake.fail_notes(STORE_BUSY);

    press(&mut screen, KeyCode::PageDown).await;

    assert_eq!(days(&screen), Some(0), "November holds no notes");
    let shown = title(&screen);
    assert!(shown.contains("November 2025 · notes not read"), "{shown}");
    fake.set_notes(october_notes());
    pass(&mut screen, 2).await;
    assert_eq!(days(&screen), Some(2));
    let cleared = title(&screen);
    assert!(!cleared.contains("notes not read"), "{cleared}");
    assert_eq!(screen.status.notice(), None, "the bar's notice goes too");
}

#[tokio::test]
async fn a_notes_reply_cut_short_says_so_in_the_bar() {
    let notes = NotesReply {
        truncated: true,
        ..october_notes()
    };

    let screen = Setup {
        notes,
        ..Setup::october()
    }
    .shown()
    .await;

    let words = "Showing some of your notes: more than one answer holds.";
    assert_eq!(screen.status.notice(), Some(words));
    assert!(!screen.status.notice_is_error());
}

/// Setup's calendar with only `days`' and `events`' notes.
fn with_notes(days: Vec<DayNoteLine>, events: Vec<EventNoteLine>) -> Setup {
    let notes = NotesReply {
        days,
        events,
        truncated: false,
    };
    Setup {
        notes,
        ..Setup::october()
    }
}

/// The days whose day line ends in the note mark, by number, in the grid at 90×24.
fn marked(screen: &CalendarScreen) -> Vec<String> {
    let drawn = rows(screen, 90, 24);
    let grid = drawn.get(1..drawn.len() - 1).unwrap_or_default();
    (grid.iter())
        .flat_map(|row| row.split('│'))
        .filter(|cell| cell.trim_end().ends_with('✎'))
        .filter_map(|cell| cell.split_whitespace().next())
        .map(|day| day.trim_start_matches('▸').to_string())
        .collect()
}

/// A day note marks its day, a kept note its own, and Lunch's note the day Lunch is drawn on,
/// not the Thursday the note last saw it on.
#[tokio::test]
async fn a_day_note_a_kept_note_and_an_event_note_mark_their_days() {
    let tuesday = NoteWhen::AllDay {
        start_date: "2025-10-07".into(),
    };
    let thursday = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-09T12:00"),
    };
    let days = vec![day_note("2025-10-06", "Water the plants.")];
    let events = vec![
        event_note(3, None, "Vendor sync", tuesday, "Bring the contract."),
        event_note(2, Some(7), "Lunch", thursday, "Book a table."),
    ];

    let screen = with_notes(days, events).shown().await;

    assert_eq!(marked(&screen), ["6", "7", "10"]);
}

/// 23:30 UTC on Tuesday is Wednesday in Berlin, the clock's zone.
#[tokio::test]
async fn a_timed_kept_note_marks_its_day_in_the_clocks_zone() {
    let late = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-07T23:30"),
    };
    let kept = event_note(3, None, "Vendor sync", late, "Bring the contract.");
    let berlin = TimeZone::get("Europe/Berlin").expect("a zone jiff knows");
    let setup = Setup {
        clock: Clock::fixed(NOW, berlin),
        ..with_notes(Vec::new(), vec![kept])
    };

    let screen = setup.shown().await;

    assert_eq!(marked(&screen), ["8"]);
}

#[tokio::test]
async fn an_event_note_marks_each_day_its_event_spans() {
    let first = NoteWhen::AllDay {
        start_date: "2025-10-01".into(),
    };
    let offsite = event_note(4, Some(1), "Offsite", first, "Book the train.");

    let screen = with_notes(Vec::new(), vec![offsite]).shown().await;

    assert_eq!(marked(&screen), ["1", "2"]);
}

#[tokio::test]
async fn an_event_note_for_an_event_not_drawn_or_an_unreadable_date_marks_nothing() {
    let thursday = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-09T10:00"),
    };
    let unreadable = NoteWhen::AllDay {
        start_date: "2025-10-32".into(),
    };
    let days = vec![day_note("2025-13-01", "Never.")];
    let events = vec![
        event_note(5, Some(99), "Gone", thursday, "Not drawn."),
        event_note(6, None, "Kept", unreadable, "Not read."),
    ];

    let screen = with_notes(days, events).shown().await;

    assert_eq!(marked(&screen), Vec::<String>::new());
}

/// October's note on the 27th does not mark November's grid while November's notes are read,
/// and November's reply marks its own days.
#[tokio::test]
async fn marks_come_only_from_the_shown_ranges_notes() {
    let rent = |day: &str| vec![day_note(day, "Pay the rent.")];
    let setup = with_notes(rent("2025-10-27"), Vec::new());
    let (mut screen, fake) = setup.shown_with_fake().await;
    let october = marked(&screen);
    fake.hold_reads();

    press(&mut screen, KeyCode::PageDown).await;
    let reading = marked(&screen);
    let november = NotesReply {
        days: rent("2025-11-03"),
        events: Vec::new(),
        truncated: false,
    };
    screen.update(answer(2, NOVEMBER, november));

    assert_eq!(october, ["27"]);
    assert_eq!(
        reading,
        Vec::<String>::new(),
        "October's notes are not November's"
    );
    assert_eq!(marked(&screen), ["3"]);
}

#[tokio::test]
async fn weeks_title_row_carries_the_mark() {
    let mut screen = noted().shown().await;

    press(&mut screen, KeyCode::Char('w')).await;

    let row = rows(&screen, 90, 24).swap_remove(1);
    let days: Vec<&str> = row.split('│').map(str::trim_end).collect();
    let marked = [" WED 8     ✎", "▸FRI 10    ✎", " SAT 11    ✎"];
    let [wednesday, friday, saturday] = marked;
    assert_eq!(
        days,
        [
            " MON 6", " TUE 7", wednesday, " THU 9", friday, saturday, " SUN 12"
        ]
    );
}

/// Month in both glyph sets and Week, with notes, at both sizes.
#[tokio::test]
async fn the_grids_with_notes_at_both_sizes() {
    let ascii = Setup {
        icons: Icons::Ascii,
        ..noted()
    };
    let cases = [
        ("month_notes_unicode", noted(), None),
        ("month_notes_ascii", ascii, None),
        ("week_notes", noted(), Some('w')),
    ];
    for (name, setup, view) in cases {
        let mut screen = setup.shown().await;
        if let Some(view) = view {
            press(&mut screen, KeyCode::Char(view)).await;
        }
        for (width, height) in SIZES {
            insta::assert_snapshot!(
                format!("calendar_{name}_{width}x{height}"),
                snapshot(width, height, |frame| screen.view(frame, &Theme::default()))
            );
        }
    }
}

/// Beside the grid, the grid and the inspector draw the shown range's notes: with only Lunch's
/// note held, Friday's day line ends in the mark and the inspector's Lunch row has it.
#[tokio::test]
async fn beside_the_grid_the_grid_and_the_inspector_draw_the_same_notes() {
    let friday = NoteWhen::Timed {
        starts_at: at("UTC", "2025-10-10T12:00"),
    };
    let events = vec![event_note(2, Some(7), "Lunch", friday, "Book a table.")];

    let screen = with_notes(Vec::new(), events).shown().await;

    let drawn = rows(&screen, 150, 40);
    let cell = (drawn.iter().flat_map(|row| row.split('│'))).find(|cell| cell.starts_with("▸10"));
    assert!(
        cell.is_some_and(|cell| cell.trim_end().ends_with('✎')),
        "{cell:?}"
    );
    let lunch = " ●✎ 12:00-13:00 Lunch".to_string();
    assert!(
        inspector(&screen).contains(&lunch),
        "{:?}",
        inspector(&screen)
    );
}

/// `J` and `K` choose Wednesday's events beside the grid, passing over its note rows.
#[tokio::test]
async fn in_the_inspector_j_and_k_choose_events_and_pass_over_note_rows() {
    let (mut screen, _) = beside(noted()).await;
    for key in ['h', 'h'] {
        press(&mut screen, KeyCode::Char(key)).await;
    }
    let mut chosen = Vec::new();

    for key in ['J', 'J', 'J', 'K', 'K'] {
        press(&mut screen, KeyCode::Char(key)).await;
        chosen.push(screen.choice.id);
    }

    assert_eq!(chosen, [Some(5), Some(18), Some(18), Some(5), Some(5)]);
}

#[tokio::test]
async fn agendas_days_list_their_note_rows_in_the_one_order() {
    let mut screen = noted().shown().await;

    for key in ['h', 'h', 'A'] {
        press(&mut screen, KeyCode::Char(key)).await;
    }

    let drawn = rows(&screen, 90, 24);
    let heading = drawn.iter().position(|row| row.contains("WED 8 OCT"));
    let wednesday = drawn
        .get(heading.unwrap_or_default() + 1..)
        .unwrap_or_default();
    let listed: Vec<&str> = wednesday.iter().take(4).map(|row| row.trim_end()).collect();
    let rows = [
        "  ✎ note        Bring the budget sheet. …",
        " ?✎ 08:00-08:45 Budget sync",
        " ●  09:00-09:15 Standup",
        "  ✎ 11:00       Vendor sync (not in Rail now)",
    ];
    assert_eq!(listed, rows);
}

#[tokio::test]
async fn notes_not_read_comes_first_in_day_and_agenda() {
    let (mut screen, fake) = noted().shown_with_fake().await;
    fake.fail_notes(STORE_BUSY);
    let mut firsts = Vec::new();

    for view in ['d', 'A'] {
        press(&mut screen, KeyCode::Char(view)).await;
        firsts.push(rows(&screen, 90, 24).swap_remove(1).trim_end().to_string());
    }

    assert_eq!(firsts, ["Notes not read.", "Notes not read."]);
}

/// Budget sync's details and its note, as `calendar.event` and `calendar.note` give them.
fn budget_noted(fake: &FakeCalendar) {
    fake.set_event(budget_sync());
    let text = "Ask for Q4.\nThen hiring.";
    fake.set_note(Some(note_body(text, Some(1), Some("Budget sync"))));
}

/// What a snapshot does to its fake before it is drawn.
pub(super) type Prepare = fn(&FakeCalendar);

/// Wednesday's own note, as `calendar.note` gives it.
pub(super) fn wednesday_noted(fake: &FakeCalendar) {
    let text = "Bring the budget sheet.\nAnd the pens.";
    fake.set_note(Some(note_body(text, None, None)));
}

/// The note column in both glyph sets with Budget sync chosen, Wednesday in Day, and a notes
/// read that failed, keeping its notes, at both sizes.
#[tokio::test]
async fn the_lists_with_notes_at_both_sizes() {
    let chosen = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Enter];
    let day = [KeyCode::Char('h'), KeyCode::Char('h'), KeyCode::Char('d')];
    for (width, height) in SIZES {
        let ascii = Setup {
            icons: Icons::Ascii,
            ..noted()
        };
        let shots: [(&str, Setup, Prepare, &[KeyCode]); 3] = [
            ("inspector_note_unicode", noted(), budget_noted, &chosen),
            ("inspector_note_ascii", ascii, budget_noted, &chosen),
            ("day_notes", noted(), wednesday_noted, &day),
        ];
        for (name, setup, prepare, keys) in shots {
            let shot = Shot {
                prepare,
                ..Shot::new(setup, keys)
            };
            insta::assert_snapshot!(
                format!("calendar_{name}_{width}x{height}"),
                shot.drawn(width, height).await
            );
        }
        let (mut screen, fake) = noted().shown_with_fake().await;
        fake.fail_notes(STORE_BUSY);
        pass(&mut screen, 2).await;
        insta::assert_snapshot!(
            format!("calendar_notes_not_read_{width}x{height}"),
            snapshot(width, height, |frame| screen.view(frame, &Theme::default()))
        );
    }
}
