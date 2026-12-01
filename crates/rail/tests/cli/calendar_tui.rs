//! `C` in the real binary, in a pseudo-terminal like `pty` (Linux, debug): with the work
//! account's calendar on and the mocked Google Calendar of `calendar_read` beside the mocked
//! Gmail, `C` shows the calendar screen, whose month grid `w` turns to its week and `m` back,
//! `C` again the inbox, and Rail quits cleanly.

use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::bulk::type_keys;
use super::calendar_read::google;
use super::pty::{Running, collect, screen, script_available, text, wait_for_exit, wait_until};
use super::sync::{API, store_tokens};
use super::{StopsDaemon, WORK_FILE_BACKEND, rail_env, write_config};

const COLS: usize = 100;
const ROWS: usize = 30;
/// A thread the mocked Gmail's inbox holds.
const THREAD: &str = "Budget for Q3";

/// Wait until the screen, as a `COLS` x `ROWS` terminal shows it, passes `check`.
fn wait_shown(
    what: &str,
    output: &Arc<Mutex<Vec<u8>>>,
    check: impl Fn(&[String]) -> bool + Send + 'static,
) {
    let drawn = output.clone();
    wait_until(what, output, move || {
        check(&screen(&text(&drawn), COLS, ROWS))
    });
}

fn shows(rows: &[String], needle: &str) -> bool {
    rows.iter().any(|r| r.contains(needle))
}

/// The header names the grid's month or week after `Calendar · `, and holds `needle`.
fn titled(rows: &[String], needle: &str) -> bool {
    rows.iter()
        .any(|r| r.contains("Calendar · ") && r.contains(needle))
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
    let server = google(Vec::new()).await;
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
    type_keys(&mut keys, b"C");
    wait_shown("the inbox again", &output, |rows| {
        shows(rows, THREAD) && !shows(rows, "Calendar")
    });
    type_keys(&mut keys, b"q");
    let status = wait_for_exit(&mut child, &output);
    assert!(status.success(), "{:?}", text(&output));
}
