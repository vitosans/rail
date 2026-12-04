//! A status push re-reads an invitation mail and its rows gain or lose one: the cursor on a
//! body line stays on that line, and one on the rows stays on them.

use crossterm::event::KeyCode;
use rail_core::store::Store;

use super::{Fixture, MEETING_SECS, STARTS, Setup, cursor_to, opened, press, push_status, rows};
use crate::tui::screens::reader::LineKind;

const AGENDA: &str = "The agenda is in the doc.";
const NOT_LISTED: &str = "You were invited through a group";

/// Work's primary calendar holds the invitation's event (its UID and organizer) as `summary`,
/// at the email's time.
fn store_meeting(f: &Fixture, summary: &str) {
    let store = Store::open(&f.paths.db_file()).unwrap();
    let calendar = "INSERT INTO calendars (account_id, remote_id, name, is_primary)
                    VALUES (1, 'w@example.com', 'w@example.com', 1)";
    store.conn().execute(calendar, []).unwrap();
    let event = "INSERT INTO events (calendar_id, remote_id, ical_uid, summary, all_day,
                   starts_at, ends_at, status, my_response, organizer_address)
                 VALUES (last_insert_rowid(), 'e1', 'uid-1@example.com', ?1, 0, ?2, ?3,
                   'confirmed', 'needs_action', 'sam@example.com')";
    let times = (summary, STARTS, STARTS + MEETING_SECS);
    store.conn().execute(event, times).unwrap();
}

/// The stored event renamed `summary`.
fn rename_meeting(f: &Fixture, summary: &str) {
    let store = Store::open(&f.paths.db_file()).unwrap();
    let sql = "UPDATE events SET summary = ?1 WHERE remote_id = 'e1'";
    store.conn().execute(sql, [summary]).unwrap();
}

/// The invitation opened with work not among its attendees, so its rows end in the warning.
async fn warned() -> Fixture {
    let mut f = opened(Setup::plain()).await;
    let store = Store::open(&f.paths.db_file()).unwrap();
    let unlisted = "UPDATE invitations SET attendee = NULL";
    store.conn().execute(unlisted, []).unwrap();
    push_status(&mut f, true).await;
    let shown = rows(&f);
    assert!(
        shown.iter().any(|r| r.starts_with(NOT_LISTED)),
        "{shown:#?}"
    );
    f
}

fn cursor_text(f: &Fixture) -> Option<String> {
    f.screen.reader_cursor_text()
}

#[tokio::test]
async fn the_body_cursor_stays_on_its_line_when_a_linked_event_drops_the_warning() {
    let mut f = Box::pin(warned()).await;
    cursor_to(&mut f, AGENDA).await;
    let before = rows(&f).len();

    store_meeting(&f, "Budget sync");
    push_status(&mut f, true).await;

    assert_eq!(rows(&f).len() + 1, before, "the warning went");
    assert_eq!(cursor_text(&f).as_deref(), Some(AGENDA));
}

#[tokio::test]
async fn the_body_cursor_stays_on_its_line_when_the_stored_event_comes_to_read_otherwise() {
    let mut f = opened(Setup::plain()).await;
    store_meeting(&f, "Budget sync");
    push_status(&mut f, true).await;
    cursor_to(&mut f, AGENDA).await;
    let before = rows(&f).len();

    rename_meeting(&f, "Q3 budget review");
    push_status(&mut f, true).await;

    assert_eq!(rows(&f).len(), before + 1, "the stored event is named");
    assert_eq!(cursor_text(&f).as_deref(), Some(AGENDA));
}

#[tokio::test]
async fn a_cursor_on_the_last_row_stays_on_the_rows_when_they_shrink() {
    let mut f = Box::pin(warned()).await;
    cursor_to(&mut f, NOT_LISTED).await;
    press(&mut f, KeyCode::Char('j')).await;

    store_meeting(&f, "Budget sync");
    push_status(&mut f, true).await;

    let reader = f.screen.reader().expect("the reader is open");
    let line = reader.cursor_line().expect("a cursor line");
    assert!(matches!(line.kind, LineKind::Invitation { .. }), "{line:?}");
    assert_eq!(line.text(), "", "the blank row that ends them");
}
