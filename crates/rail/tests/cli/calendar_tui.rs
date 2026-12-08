//! `C` in the real binary, in a pseudo-terminal like `pty` (Linux, debug): with the work
//! account's calendar on and the mocked Google Calendar of `calendar_read` beside the mocked
//! Gmail, `C` shows the calendar screen, whose month grid `w` turns to its week and `m` back.
//! `J` chooses the day's event and `Enter` opens it in the inspector with its attendees, `q`
//! goes back to the grid, `d` shows the day and `A` the agenda, `C` again the inbox, and Rail
//! quits cleanly. `y` then `d` declines the chosen event, and `z` takes the answer back. In
//! mail's reader, an invitation's message shows its lines, and `y` then `a` accepts it before
//! `z` takes that answer back. A day's note saved with `rail calendar note` shows as the day's
//! first row, as `✎` in its cell in the month and in the details.

use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::bulk::type_keys;
use super::calendar_invite::{UID, calendar_ics, calendar_mail, serve_mail, tomorrow_at_ten};
use super::calendar_read::google;
use super::pty::{
    LIMIT, Running, collect, screen, script_available, text, wait_for_exit, wait_until,
};
use super::sync::{API, store_tokens};
use super::{StopsDaemon, WORK_FILE_BACKEND, finish_within, rail_cmd, rail_env, write_config};

pub(super) const COLS: usize = 100;
pub(super) const ROWS: usize = 30;
/// Work's calendar, as `calendar_read::google` lists it.
const WORK_CALENDAR: &str = "team";
/// A thread the mocked Gmail's inbox holds.
pub(super) const THREAD: &str = "Budget for Q3";
/// The event the inspector opens, and the part of it a month cell has room for.
pub(super) const EVENT: &str = "Planning day";
pub(super) const EVENT_IN_CELL: &str = "Planning";

/// An all-day event with two attendees, from yesterday to tomorrow in UTC, the zone Rail runs
/// in here: dated from the day the test runs, as the month title is, and still on the cursor's
/// day if the test crosses midnight.
pub(super) fn around_today() -> Value {
    let today = Timestamp::now().to_zoned_datetime(TimeZone::UTC).date();
    let first = today.yesterday().unwrap();
    let after_last = today.checked_add(2.days()).unwrap();
    json!({
        "kind": "calendar#event", "id": "planning", "status": "confirmed", "summary": EVENT,
        "start": {"date": first.to_string()},
        "end": {"date": after_last.to_string()},
        "attendees": [
            {"email": "me@example.com", "self": true, "responseStatus": "accepted"},
            {"email": "lee@example.com", "displayName": "Lee", "responseStatus": "needsAction"},
        ],
    })
}

/// Wait until the screen, as a `COLS` x `ROWS` terminal shows it, passes `check`.
pub(super) fn wait_shown(
    what: &str,
    output: &Arc<Mutex<Vec<u8>>>,
    check: impl Fn(&[String]) -> bool + Send + 'static,
) {
    let drawn = output.clone();
    wait_until(what, output, move || {
        check(&screen(&text(&drawn), COLS, ROWS))
    });
}

pub(super) fn shows(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|r| r.contains(needle))
}

/// The header names the grid's month or week after `Calendar · `, and holds `needle`.
fn titled(rows: &[String], needle: &str) -> bool {
    rows.iter()
        .any(|r| r.contains("Calendar · ") && r.contains(needle))
}

/// One cell of the month, between the `│` borders of a line, holds both `first` and `second`.
fn in_one_cell(rows: &[String], first: &str, second: &str) -> bool {
    rows.iter().any(|r| {
        r.split('│')
            .any(|cell| cell.contains(first) && cell.contains(second))
    })
}

#[tokio::test]
async fn shift_c_shows_the_calendar_and_shift_c_again_the_inbox() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(&dir);
    let server = google(vec![around_today()]).await;
    let command = format!(
        "stty cols {COLS} rows {ROWS}; exec '{}'",
        env!("CARGO_BIN_EXE_rail")
    );
    let mut script = Command::new("script");
    rail_env(&mut script, &dir)
        // A zone with an IANA name, which the grid's reads need, and the month below is in.
        .env("TZ", "UTC")
        .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
        .env(
            "RAIL_TEST_GCAL_URL",
            format!("{}/calendar/v3/", server.uri()),
        )
        .args(["-q", "-e", "-c", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = Running(script.spawn().unwrap());
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
    type_keys(&mut keys, b"C");
    wait_shown("the calendar screen", &output, |rows| {
        shows(rows, "Calendar") && !shows(rows, THREAD)
    });
    // The month's title once the first pass is in. A week's title holds ` to `, and in May
    // its `May 2026` as well, so the month's is the one without it.
    let month = Timestamp::now()
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%B %Y")
        .to_string();
    let first = month.clone();
    wait_shown("the month grid", &output, move |rows| {
        titled(rows, &first) && !titled(rows, " to ")
    });
    type_keys(&mut keys, b"w");
    wait_shown("the week", &output, |rows| titled(rows, " to "));
    type_keys(&mut keys, b"m");
    wait_shown("the month again", &output, move |rows| {
        titled(rows, &month) && !titled(rows, " to ")
    });
    // `J` chooses only once the month's read is in, so the event is in its cell first. Its
    // attendees come from `calendar.event`, under the inspector's rule.
    wait_shown("the event in its cell", &output, |rows| {
        shows(rows, EVENT_IN_CELL)
    });
    type_keys(&mut keys, b"J");
    type_keys(&mut keys, b"\r");
    wait_shown("the event's attendees", &output, |rows| {
        shows(rows, "Attendees:")
    });
    type_keys(&mut keys, b"q");
    wait_shown("the grid's hints", &output, |rows| {
        shows(rows, "Enter open") && !shows(rows, "Attendees:")
    });
    // Day names today in the header; Agenda names its first and last days there, and heads
    // today's events with `, TODAY`.
    type_keys(&mut keys, b"d");
    wait_shown("the day", &output, |rows| titled(rows, "Today, "));
    type_keys(&mut keys, b"A");
    wait_shown("the agenda", &output, |rows| {
        titled(rows, " to ") && shows(rows, ", TODAY") && shows(rows, EVENT)
    });
    type_keys(&mut keys, b"C");
    wait_shown("the inbox again", &output, |rows| {
        shows(rows, THREAD) && !shows(rows, "Calendar")
    });
    type_keys(&mut keys, b"q");
    let status = wait_for_exit(&mut child, &output);
    assert!(status.success(), "{:?}", text(&output));
}

/// Rail in `dir` against `server` in a `COLS` x `ROWS` pseudo-terminal, in UTC.
fn spawn_rail(dir: &tempfile::TempDir, server: &wiremock::MockServer) -> Running {
    let command = format!(
        "stty cols {COLS} rows {ROWS}; exec '{}'",
        env!("CARGO_BIN_EXE_rail")
    );
    let mut script = Command::new("script");
    rail_env(&mut script, dir)
        .env("TZ", "UTC")
        .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
        .env(
            "RAIL_TEST_GCAL_URL",
            format!("{}/calendar/v3/", server.uri()),
        )
        .args(["-q", "-e", "-c", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Running(script.spawn().unwrap())
}

/// The day the note flow's note is for, a fixed date so the flow never crosses midnight, and
/// the month the grid's title then names.
const NOTE_DAY: &str = "2026-03-04";
const NOTE_MONTH: &str = "March 2026";
/// The note's first line.
const NOTE_LINE: &str = "Pack the banner.";

/// `rail calendar note <args>` in `dir`, in UTC with the daemon's Gmail and Google Calendar on
/// `server`, as `spawn_rail` runs Rail; no terminal and nothing on standard input.
fn note(dir: &tempfile::TempDir, server: &wiremock::MockServer, args: &[&str]) -> Output {
    let child = rail_cmd(dir)
        .env("TZ", "UTC")
        .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
        .env(
            "RAIL_TEST_GCAL_URL",
            format!("{}/calendar/v3/", server.uri()),
        )
        .args(["calendar", "note"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    finish_within(child, LIMIT)
}

/// The details hold the note flow's note: its header for 4 March and both its lines.
fn note_in_details(rows: &[String]) -> bool {
    shows(rows, "Your note for Wed 4 Mar (a edits):")
        && shows(rows, NOTE_LINE)
        && shows(rows, "And the tape.")
}

/// A day's note saved with `--file` before Rail starts: `g d` goes to its day, whose list `d`
/// shows starts with the note's row, `m` shows `✎` in the day's cell in the month, and `Tab`
/// opens the details with the whole note.
#[tokio::test]
async fn a_days_note_shows_as_the_days_first_row_and_as_the_mark_in_the_month() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(&dir);
    let server = google(Vec::new()).await;
    let file = dir.path().join("note.txt");
    std::fs::write(&file, format!("{NOTE_LINE}\nAnd the tape.\n")).unwrap();
    let saved = note(&dir, &server, &[NOTE_DAY, "--file", file.to_str().unwrap()]);
    assert!(saved.status.success(), "{saved:?}");
    let mut child = spawn_rail(&dir, &server);
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
    type_keys(&mut keys, b"C");
    wait_shown("the calendar screen", &output, |rows| {
        shows(rows, "Calendar") && !shows(rows, THREAD)
    });
    // `g d` once the grid draws, when the header names the days shown after `Calendar · `.
    wait_shown("the grid", &output, |rows| shows(rows, "Calendar · "));
    type_keys(&mut keys, b"gd");
    wait_shown("the date box", &output, |rows| shows(rows, "Go to a date"));
    type_keys(&mut keys, format!("{NOTE_DAY}\r").as_bytes());
    wait_shown("the note's month", &output, |rows| titled(rows, NOTE_MONTH));
    type_keys(&mut keys, b"d");
    wait_shown("the day's note row", &output, |rows| {
        titled(rows, "4 March 2026") && shows(rows, "✎ note") && shows(rows, NOTE_LINE)
    });
    type_keys(&mut keys, b"m");
    // The mark in 4 March's own cell, which holds the cursor's `▸`: 3 and 5 March share its line.
    wait_shown("the month's mark", &output, |rows| {
        titled(rows, NOTE_MONTH) && in_one_cell(rows, "▸ 4", "✎") && !shows(rows, "✎ note")
    });
    // With nothing chosen, `Tab` opens the inspector over the grid at this width, and its
    // details hold the day's note.
    type_keys(&mut keys, b"\t");
    wait_shown("the day's note in the details", &output, note_in_details);
    type_keys(&mut keys, b"\t");
    type_keys(&mut keys, b"q");
    let status = wait_for_exit(&mut child, &output);
    assert!(status.success(), "{:?}", text(&output));
}

/// `y` on the chosen event opens the answer box and `d` declines: the box closes, the notice
/// says so and that `z` undoes it, and the hint bar counts the answer waiting. `z` within the
/// grace takes it back before it is sent, so the mocked calendar is never asked to change.
#[tokio::test]
async fn y_then_d_declines_the_chosen_event_and_z_takes_the_answer_back() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(&dir);
    let server = google(vec![around_today()]).await;
    let mut child = spawn_rail(&dir, &server);
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
    type_keys(&mut keys, b"C");
    wait_shown("the event in its cell", &output, |rows| {
        shows(rows, EVENT_IN_CELL)
    });
    type_keys(&mut keys, b"Jy");
    // `d` in the grid opens the day, so the box must be open before it is typed.
    wait_shown("the answer box", &output, |rows| shows(rows, "a accept"));
    type_keys(&mut keys, b"d");
    wait_shown("the answer queued", &output, |rows| {
        !shows(rows, "a accept") && shows(rows, "declined · z undoes") && shows(rows, " 1 queued")
    });
    type_keys(&mut keys, b"z");
    wait_shown("the answer taken back", &output, |rows| {
        shows(rows, "undone") && !shows(rows, " 1 queued")
    });
    type_keys(&mut keys, b"q");
    let status = wait_for_exit(&mut child, &output);
    assert!(status.success(), "{:?}", text(&output));
}

/// Google Calendar, and Gmail whose inbox holds only Sam's invitation to "Budget sync"
/// tomorrow, in `m1`; marking its thread read on open succeeds.
async fn invited() -> wiremock::MockServer {
    let server = google(Vec::new()).await;
    let ics = calendar_ics("REQUEST", UID, "Budget sync", tomorrow_at_ten());
    serve_mail(&server, "m1", calendar_mail("m1", "REQUEST", &ics)).await;
    let listed = json!({"messages": [{"id": "m1", "threadId": "t-m1"}]});
    Mock::given(method("GET"))
        .and(path(format!("{API}/messages")))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(listed))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{API}/threads/t-m1/modify")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "t-m1"})))
        .mount(&server)
        .await;
    // Google Calendar busy for the invitation's event, so a queued answer waits.
    let busy = json!({"error": {
        "code": 503, "message": "busy",
        "errors": [{"domain": "global", "reason": "backendError", "message": "busy"}],
    }});
    Mock::given(method("GET"))
        .and(path(format!(
            "/calendar/v3/calendars/{WORK_CALENDAR}/events"
        )))
        .and(query_param("iCalUID", UID))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_json(busy)
                .insert_header("Retry-After", "0"),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    server
}

/// In mail's reader the invitation's message opens with its lines, and `y` opens the answer
/// box, which names where an emailed answer goes; `a` accepts, the notice saying so and that
/// `z` undoes it, and `z` within the grace takes the answer back before it is sent.
#[tokio::test]
async fn y_then_a_in_the_reader_accepts_the_invitation_and_z_takes_the_answer_back() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(&dir);
    let server = invited().await;
    let mut child = spawn_rail(&dir, &server);
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    wait_shown("the invitation's thread", &output, |rows| {
        shows(rows, "Invitation from Sam (m1)")
    });
    type_keys(&mut keys, b"\r");
    // The answer line names the key once the account's status says its calendar is on.
    wait_shown("the invitation's lines", &output, |rows| {
        shows(rows, "Invitation: Budget sync") && shows(rows, "(y answers)")
    });
    type_keys(&mut keys, b"y");
    wait_shown("the answer box", &output, |rows| {
        shows(rows, "a accept") && shows(rows, "emails your answer to:")
    });
    type_keys(&mut keys, b"a");
    wait_shown("the answer queued", &output, |rows| {
        !shows(rows, "a accept") && shows(rows, "accepted · z undoes")
    });
    type_keys(&mut keys, b"z");
    wait_shown("the answer taken back", &output, |rows| {
        shows(rows, "undone")
    });
    type_keys(&mut keys, b"qq");
    let status = wait_for_exit(&mut child, &output);
    assert!(status.success(), "{:?}", text(&output));
}
