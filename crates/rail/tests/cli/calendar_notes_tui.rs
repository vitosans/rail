//! Writing notes in the real binary's calendar screen, in a pseudo-terminal like `pty` (Linux,
//! debug), the editor a script in the test's directory: `a` on today adds the day's note and `z`
//! takes it back; `J` then `a` adds a note to the chosen event, and `a` again with the file
//! emptied asks before `y` removes it. A note set with `rail calendar note --file -` while the
//! editor runs opens `The note changed`, whose `n` keeps the text for the next `a`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use super::bulk::type_keys;
use super::calendar_read::google;
use super::calendar_tui::{
    COLS, EVENT, EVENT_IN_CELL, ROWS, THREAD, around_today, shows, wait_shown,
};
use super::pty::{Running, collect, script_available, text, wait_for_exit, wait_until};
use super::sync::{API, store_tokens};
use super::{StopsDaemon, WORK_FILE_BACKEND, rail_env, write_config};

/// What the editor script prints when the file it opens holds the text a `n` kept.
const KEPT_SEEN: &str = "QA_KEPT_TEXT_SEEN";

/// `body` as the editor: a shell script in `dir`, run with the note file's path as `$1`.
fn editor(dir: &tempfile::TempDir, body: &str) -> String {
    let script = dir.path().join("editor.sh");
    std::fs::write(&script, body).unwrap();
    format!("/bin/sh {}", quoted(&script))
}

fn quoted(path: &Path) -> String {
    shell_words::quote(path.to_str().unwrap()).into_owned()
}

/// Rail in `dir` against `server` in a `COLS` x `ROWS` pseudo-terminal, in UTC, with `visual`
/// as the editor.
fn spawn_rail(dir: &tempfile::TempDir, server: &wiremock::MockServer, visual: &str) -> Running {
    let command = format!(
        "stty cols {COLS} rows {ROWS}; exec '{}'",
        env!("CARGO_BIN_EXE_rail")
    );
    let mut script = Command::new("script");
    rail_env(&mut script, dir)
        .env("TZ", "UTC")
        .env("VISUAL", visual)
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

/// The calendar screen over the inbox, its grid drawn: the header names the days shown after
/// `Calendar · `, so grid keys reach the grid.
fn to_the_grid(keys: &mut std::process::ChildStdin, output: &Arc<Mutex<Vec<u8>>>) {
    wait_shown("the inbox", output, |rows| shows(rows, THREAD));
    type_keys(keys, b"C");
    wait_shown("the grid", output, |rows| shows(rows, "Calendar · "));
}

/// `q` quits Rail cleanly.
fn quit(child: &mut Running, keys: &mut std::process::ChildStdin, output: &Arc<Mutex<Vec<u8>>>) {
    type_keys(keys, b"q");
    let status = wait_for_exit(child, output);
    assert!(status.success(), "{:?}", text(output));
}

/// Calendar on for the work account, its tokens stored, and the daemon stopped at the end.
fn calendar_on(dir: &tempfile::TempDir) -> StopsDaemon<'_> {
    let daemon = StopsDaemon(dir);
    write_config(dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(dir);
    daemon
}

/// `a` on today with an editor that writes a line adds the day's note, and `z` within the grace
/// takes it back.
#[tokio::test]
async fn a_on_today_adds_the_days_note_and_z_takes_it_back() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = calendar_on(&dir);
    let server = google(Vec::new()).await;
    let visual = editor(&dir, "printf 'Call the plumber\\n' > \"$1\"\n");
    let mut child = spawn_rail(&dir, &server, &visual);
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    to_the_grid(&mut keys, &output);

    type_keys(&mut keys, b"a");
    wait_shown("the note added", &output, |rows| {
        shows(rows, "added a note for") && shows(rows, "z undoes")
    });
    type_keys(&mut keys, b"z");
    wait_shown("the note taken back", &output, |rows| shows(rows, "undone"));

    quit(&mut child, &mut keys, &output);
}

/// `J` then `a` adds a note to the chosen event; `a` again, with the editor emptying the file,
/// asks `Remove note`, and `y` removes it.
#[tokio::test]
async fn j_then_a_adds_a_note_to_the_event_and_an_emptied_note_asks_before_it_goes() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = calendar_on(&dir);
    let server = google(vec![around_today()]).await;
    let wrote = quoted(&dir.path().join("wrote"));
    let body = format!(
        "if [ -e {wrote} ]; then : > \"$1\"; exit 0; fi\n\
         printf 'Bring the slides\\n' > \"$1\"\n\
         : > {wrote}\n"
    );
    let mut child = spawn_rail(&dir, &server, &editor(&dir, &body));
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    to_the_grid(&mut keys, &output);
    // `J` chooses only once the month's read is in, so the event is in its cell first.
    wait_shown("the event in its cell", &output, |rows| {
        shows(rows, EVENT_IN_CELL)
    });

    type_keys(&mut keys, b"Ja");
    let added = format!("added a note to \"{EVENT}\"");
    wait_shown("the event's note added", &output, move |rows| {
        shows(rows, &added)
    });
    type_keys(&mut keys, b"a");
    wait_shown("the Remove box", &output, |rows| shows(rows, "Remove note"));
    type_keys(&mut keys, b"y");
    wait_shown("the note removed", &output, |rows| {
        shows(rows, "removed your note") && !shows(rows, "Remove note")
    });

    quit(&mut child, &mut keys, &output);
}

/// While the editor runs, `rail calendar note today --file -` sets another text, so the save
/// opens `The note changed`; `n` keeps what was written, and the next `a` opens it with the
/// notice that says so (here under the Keep box, since the editor then exits with an error).
#[tokio::test]
async fn a_note_set_while_the_editor_runs_asks_and_n_keeps_the_text_for_the_next_a() {
    if !script_available() {
        eprintln!("skipping: util-linux `script` is not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _daemon = calendar_on(&dir);
    let server = google(Vec::new()).await;
    let theirs = quoted(&dir.path().join("theirs"));
    let rail = shell_words::quote(env!("CARGO_BIN_EXE_rail")).into_owned();
    let body = format!(
        "if [ -e {theirs} ]; then grep -q '^Mine' \"$1\" && echo {KEPT_SEEN}; exit 3; fi\n\
         : > {theirs}\n\
         printf 'Theirs\\n' | {rail} calendar note today --file - > /dev/null\n\
         printf 'Mine\\n' > \"$1\"\n"
    );
    let mut child = spawn_rail(&dir, &server, &editor(&dir, &body));
    let mut keys = child.0.stdin.take().unwrap();
    let output = collect(child.0.stdout.take().unwrap());
    to_the_grid(&mut keys, &output);

    type_keys(&mut keys, b"a");
    wait_shown("the Changed box", &output, |rows| {
        shows(rows, "The note changed")
    });
    type_keys(&mut keys, b"n");
    wait_shown("nothing saved", &output, |rows| {
        shows(rows, "Nothing was saved.") && !shows(rows, "The note changed")
    });
    type_keys(&mut keys, b"a");
    wait_shown("the kept text opened", &output, |rows| {
        shows(rows, "Keep what you wrote?")
            && shows(rows, "opened the text from your last editor session")
    });
    let seen = output.clone();
    wait_until("the editor saw the kept text", &output, move || {
        text(&seen).contains(KEPT_SEEN)
    });
    type_keys(&mut keys, b"n");
    wait_shown("the kept text given up", &output, |rows| {
        shows(rows, "Nothing was saved.") && !shows(rows, "Keep what you wrote?")
    });

    quit(&mut child, &mut keys, &output);
}
