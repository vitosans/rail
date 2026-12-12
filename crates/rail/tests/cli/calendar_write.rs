//! Adding, changing and deleting events in the real binary. With the work account's calendar on
//! and the mocked Google Calendar of `calendar_read`, whose one calendar the account owns, `n`
//! opens the editor on a new event's file, the editor names the event "Lunch", and `y` in the
//! review box queues it. `z` within the grace takes it back before it is sent, so the mocked
//! calendar is never asked to add it, and so does `x` on the new event while it waits. On an
//! event the account organizes, `e` asks which part of
//! a repeating event to change and opens its file, and `x` asks before it deletes; after the
//! grace the mocked calendar gets the change, or the deletion, while Rail runs. A new event
//! the calendar refuses is listed in `:errors`, where `e` opens its saved text again; one an
//! earlier try added and that is gone since is listed with only `Enter`, which checks again.
//! `rail calendar new`, `edit` and `delete` refuse what they cannot do before the daemon is
//! asked, and `new --file` adds an event with no question.

use super::{StopsDaemon, WORK_FILE_BACKEND, rail_cmd, write_config};

/// `rail calendar <args>` in `dir`, with neither standard input nor output a terminal, which
/// must fail with nothing on standard output; its standard error.
fn refused(dir: &tempfile::TempDir, args: &[&str]) -> String {
    let out = rail_cmd(dir).arg("calendar").args(args).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
    assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// No daemon was started for `dir`: nothing was asked of one, so nothing was queued.
fn no_daemon(dir: &tempfile::TempDir) -> bool {
    !dir.path().join("run").join("rail.sock").exists()
}

/// Without a terminal, `new` with no `--file`, `edit` and `delete` are refused before the
/// daemon is asked; `rail calendar queue` then lists nothing.
#[test]
fn new_without_a_file_edit_and_delete_need_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let _stop = StopsDaemon(&dir);

    let new = refused(&dir, &["new", "--calendar", "3"]);
    let edit = refused(&dir, &["edit", "812", "--series"]);
    let change = refused(&dir, &["edit", "--change", "r12"]);
    let delete = refused(&dir, &["delete", "812"]);

    let new_words = "rail calendar new opens your editor, so it needs a terminal; pass --file \
                     PATH or --file - to read the event instead";
    assert!(new.contains(new_words), "{new}");
    for words in [&edit, &change] {
        let edit_words = "rail calendar edit opens your editor, so it needs a terminal";
        assert!(words.contains(edit_words), "{words}");
    }
    let delete_words = "refusing to delete an event without asking: stdin and stdout are not \
                        both a terminal; nothing was deleted";
    assert!(delete.contains(delete_words), "{delete}");
    let hint = "hint: run `rail calendar delete` yourself in a terminal";
    assert!(delete.contains(hint), "{delete}");
    let own_line = |line: &str| line.trim_start().starts_with(hint);
    assert!(delete.lines().any(own_line), "{delete}");
    assert!(no_daemon(&dir));
    if cfg!(debug_assertions) {
        let queue = rail_cmd(&dir).args(["calendar", "queue"]).output().unwrap();
        assert!(queue.status.success(), "{queue:?}");
        assert!(queue.stdout.is_empty(), "{queue:?}");
    }
}

/// An id below 1 names no stored event: `show`, `edit` and `delete` refuse it in the daemon's
/// words before any request, ahead of the terminal check.
#[test]
fn show_edit_and_delete_refuse_an_id_below_one_before_asking_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let _stop = StopsDaemon(&dir);
    let cases: [(&[&str], &str); 4] = [
        (&["show", "--", "-12"], "no calendar event #-12"),
        (&["show", "0"], "no calendar event #0"),
        (&["edit", "--", "-12"], "no calendar event #-12"),
        (&["delete", "--", "-12"], "no calendar event #-12"),
    ];

    for (args, words) in cases {
        let stderr = refused(&dir, args);
        assert!(stderr.contains(words), "{args:?}: {stderr}");
        assert!(no_daemon(&dir), "{args:?} asked the daemon");
    }
}

/// `new --file -` against the mocked Google Calendar, whose test URL only a debug build reads.
#[cfg(debug_assertions)]
mod from_a_file {
    use std::io::Write as _;
    use std::process::{Output, Stdio};
    use std::time::Duration;

    use serde_json::{Value, json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::calendar_read::{CALENDAR, google, synced};
    use super::super::sync::API;
    use super::super::{StopsDaemon, finish_within, rail_cmd, stdout_of};

    pub(super) const ZONE: &str = "America/Los_Angeles";
    pub(super) const LUNCH: &str = "Title: Lunch\nStart: 2030-01-07 12:00\nEnd: 2030-01-07 12:30\n";

    /// `rail calendar new --file - <args>` in `dir` against `server`, `text` on its standard
    /// input.
    pub(super) fn new_from(
        dir: &tempfile::TempDir,
        server: &MockServer,
        args: &[&str],
        text: &str,
    ) -> Output {
        let mut child = rail_cmd(dir)
            .env("TZ", ZONE)
            .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
            .env(
                "RAIL_TEST_GCAL_URL",
                format!("{}/calendar/v3/", server.uri()),
            )
            .args(["calendar", "new", "--file", "-"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(text.as_bytes()).unwrap();
        drop(input);
        finish_within(child, Duration::from_secs(30))
    }

    fn stderr_of(out: &Output) -> String {
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    pub(super) fn ok(body: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    /// The account's one calendar takes the event from standard input with no question, and
    /// Google's insert succeeds, since an online daemon sends it at once; a file with an
    /// unknown header is refused with its line.
    #[tokio::test]
    async fn new_from_standard_input_adds_the_event_and_a_bad_line_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let server = google(Vec::new()).await;
        let added = json!({
            "kind": "calendar#event", "id": "lunch", "status": "confirmed", "summary": "Lunch",
            "etag": "\"1\"",
            "start": {"dateTime": "2030-01-07T12:00:00-08:00"},
            "end": {"dateTime": "2030-01-07T12:30:00-08:00"},
            "organizer": {"email": "me@example.com", "self": true},
        });
        Mock::given(method("POST"))
            .and(path(format!("/calendar/v3/calendars/{CALENDAR}/events")))
            .respond_with(ok(added))
            .mount(&server)
            .await;
        let _stop = StopsDaemon(&dir);
        synced(&dir, &server);

        let out = new_from(&dir, &server, &[], LUNCH);
        let bad = new_from(
            &dir,
            &server,
            &[],
            "Title: Lunch\nStart: 2030-01-07 12:00\nZone: x\n",
        );

        assert!(out.status.success(), "{out:?}");
        let added = stdout_of(&out);
        assert!(
            added.starts_with("Added \"Lunch\" to Team (work). Queued as r"),
            "{added}"
        );
        assert_eq!(bad.status.code(), Some(1), "{bad:?}");
        assert!(
            stderr_of(&bad).contains("line 3: unknown header"),
            "{bad:?}"
        );
        assert_eq!(stdout_of(&bad), "");
    }

    /// Two calendars the account can write to: `new` without `--calendar` names neither.
    #[tokio::test]
    async fn new_with_two_writable_calendars_and_no_calendar_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let server = google(Vec::new()).await;
        let entry = |id: &str, summary: &str| {
            json!({
                "kind": "calendar#calendarListEntry", "id": id, "summary": summary,
                "accessRole": "owner", "primary": id == CALENDAR, "selected": true,
                "timeZone": ZONE,
            })
        };
        let both = json!({
            "kind": "calendar#calendarList",
            "items": [entry(CALENDAR, "Team"), entry("home", "Home")],
        });
        Mock::given(method("GET"))
            .and(path("/calendar/v3/users/me/calendarList"))
            .respond_with(ok(both))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/calendar/v3/calendars/home/events"))
            .respond_with(ok(
                json!({"kind": "calendar#events", "timeZone": ZONE, "items": []}),
            ))
            .mount(&server)
            .await;
        let _stop = StopsDaemon(&dir);
        synced(&dir, &server);

        let out = new_from(&dir, &server, &[], LUNCH);

        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let words = "several calendars take new events; choose one with --calendar (rail \
                     calendar list shows their ids)";
        assert!(stderr_of(&out).contains(words), "{out:?}");
    }

    /// `list` ends each calendar's line with the id `new --calendar` takes.
    #[tokio::test]
    async fn list_ends_each_calendar_line_with_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let server = google(Vec::new()).await;
        let _stop = StopsDaemon(&dir);

        let list = synced(&dir, &server);

        let tail = list.trim_end().rsplit_once("  #");
        let id = tail.map(|(_, id)| id.parse::<i64>());
        assert!(id.is_some_and(|id| id.is_ok_and(|id| id > 0)), "{list}");
    }
}

/// `new --calendar` and `queue` against the mocked Google Calendar, with `from_a_file`'s helpers.
#[cfg(debug_assertions)]
#[path = "calendar_new_file.rs"]
mod new_file;

/// `rail calendar edit` and `delete` in a pseudo-terminal, with `terminal`'s helpers.
#[cfg(all(target_os = "linux", debug_assertions))]
#[path = "calendar_commands.rs"]
mod commands;

/// The flows in a pseudo-terminal like `pty`, whose helpers they reuse, so Linux and debug only.
#[cfg(all(target_os = "linux", debug_assertions))]
mod terminal {
    use std::path::Path;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use jiff::tz::TimeZone;
    use jiff::{Timestamp, ToSpan};
    use rail_core::ops::UNDO_GRACE;
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path, path_regex};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::super::bulk::type_keys;
    use super::super::calendar_read::{CALENDAR, google};
    use super::super::calendar_tui::{COLS, ROWS, THREAD, shows, wait_shown};
    use super::super::pty::{
        Running, collect, screen, script_available, text, wait_for_exit, wait_until,
    };
    use super::super::sync::{API, store_tokens};
    use super::super::{StopsDaemon, WORK_FILE_BACKEND, rail_env, write_config};

    /// An editor that names the event "Lunch" and exits 0: it rewrites the file's `Title:`
    /// line in place.
    const NAMES_IT_LUNCH: &str = "sed -i 's/^Title:.*/Title: Lunch/' \"$1\"\n";
    /// What `n` says before `calendar.list` has answered.
    const STILL_READING: &str = "Rail is still reading your calendars";
    /// How many times `n` is pressed while the calendars are read, and the pause after each.
    const TRIES: usize = 5;
    const PAUSE: Duration = Duration::from_millis(500);
    /// The editor script's name in the test's directory.
    const EDITOR: &str = "editor.sh";
    /// An editor that moves the event to Room 5: it rewrites the file's `Where:` line in place.
    pub(super) const TO_ROOM_5: &str = "sed -i 's/^Where:.*/Where: Room 5/' \"$1\"\n";
    /// An editor for a flow that never opens one: it fails.
    pub(super) const NEVER_OPENED: &str = "exit 1\n";
    /// An editor that names the new event "Lunch" as `NAMES_IT_LUNCH` does, then on its next
    /// run copies the file it was given, unchanged, beside itself as `<script>.seen`.
    const LUNCH_THEN_COPIES: &str = r#"if [ -e "$0.ran" ]; then
    cp "$1" "$0.part" && mv "$0.part" "$0.seen"
else
    sed -i 's/^Title:.*/Title: Lunch/' "$1" && : > "$0.ran"
fi
"#;
    /// The inspector's organizer line, which names `e` and `x` once the calendars are read.
    const ORGANIZER_KEYS: &str = "Organizer: you (e edits, x deletes)";
    /// How long past the grace a queued change may take to reach the mocked calendar, and how
    /// often its requests are looked at meanwhile.
    const AFTER_GRACE: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(200);

    fn review_box(rows: &[String]) -> bool {
        shows(rows, "Title: Lunch") && shows(rows, "y save")
    }

    /// `n` until the review box opens: while the calendars are still read, `n` says so and
    /// is pressed again after a pause.
    fn press_n_until_the_box(keys: &mut std::process::ChildStdin, output: &Arc<Mutex<Vec<u8>>>) {
        for _ in 0..TRIES {
            type_keys(keys, b"n");
            wait_shown("the review box or the reading notice", output, |rows| {
                review_box(rows) || shows(rows, STILL_READING)
            });
            if review_box(&screen(&text(output), COLS, ROWS)) {
                return;
            }
            std::thread::sleep(PAUSE);
        }
        panic!("the review box never opened: {}", text(output));
    }

    /// Rail in `dir` against `server` in a `COLS` x `ROWS` pseudo-terminal, in UTC, with the
    /// script at `editor` as `VISUAL`.
    fn spawn_rail(
        dir: &tempfile::TempDir,
        server: &wiremock::MockServer,
        editor: &Path,
    ) -> Running {
        let command = format!(
            "stty cols {COLS} rows {ROWS}; exec '{}'",
            env!("CARGO_BIN_EXE_rail")
        );
        let visual = format!("/bin/sh {}", shell_words::quote(&editor.to_string_lossy()));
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

    /// `n` on the calendar opens the editor on the only calendar the account can write to,
    /// and the review box shows the saved title. `y` queues the event: the box closes, the
    /// notice names it and says `z` undoes it, and the event file is gone. `z` takes it back.
    #[tokio::test]
    async fn n_adds_an_event_through_the_editor_and_z_takes_it_back() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
        store_tokens(&dir);
        let server = google(Vec::new()).await;
        let editor = dir.path().join("editor.sh");
        std::fs::write(&editor, NAMES_IT_LUNCH).unwrap();
        let mut child = spawn_rail(&dir, &server, &editor);
        let mut keys = child.0.stdin.take().unwrap();
        let output = collect(child.0.stdout.take().unwrap());
        wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
        type_keys(&mut keys, b"C");
        // The grid's hints name `n` once a calendar has synced, which is when it adds.
        wait_shown("the grid's hints", &output, |rows| shows(rows, "n new"));
        press_n_until_the_box(&mut keys, &output);
        type_keys(&mut keys, b"y");
        wait_shown("the event queued", &output, |rows| {
            !shows(rows, "y save") && shows(rows, "added \"Lunch\" · z undoes")
        });
        let events = dir.path().join("cache").join("events");
        let left = std::fs::read_dir(&events).unwrap().count();
        assert_eq!(left, 0, "the event file outlived the save");
        type_keys(&mut keys, b"z");
        wait_shown("the event taken back", &output, |rows| {
            shows(rows, "undone")
        });
        let events_path = format!("/calendar/v3/calendars/{CALENDAR}/events");
        let requests = server.received_requests().await.unwrap_or_default();
        let added =
            (requests.iter()).any(|r| r.method.as_str() == "POST" && r.url.path() == events_path);
        assert!(!added, "the mocked calendar was asked to add the event");
        type_keys(&mut keys, b"q");
        let status = wait_for_exit(&mut child, &output);
        assert!(status.success(), "{:?}", text(&output));
    }

    /// Rail on the calendar screen: its process, its keys and what it drew.
    struct OnCalendar {
        child: Running,
        keys: ChildStdin,
        output: Arc<Mutex<Vec<u8>>>,
    }

    /// Rail in `dir` with the work account's calendar on, against `server`, the script
    /// `editor` as `VISUAL`: the inbox drawn, then `C`.
    fn on_calendar(dir: &tempfile::TempDir, server: &MockServer, editor: &str) -> OnCalendar {
        write_config(dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
        store_tokens(dir);
        let script = dir.path().join(EDITOR);
        std::fs::write(&script, editor).unwrap();
        let mut child = spawn_rail(dir, server, &script);
        let mut keys = child.0.stdin.take().unwrap();
        let output = collect(child.0.stdout.take().unwrap());
        wait_shown("the inbox", &output, |rows| shows(rows, THREAD));
        type_keys(&mut keys, b"C");
        OnCalendar {
            child,
            keys,
            output,
        }
    }

    /// The account's own all-day event `summary`, from yesterday to tomorrow in UTC, the zone
    /// Rail runs in here, so still on the cursor's day if the test crosses midnight; `fields`
    /// are set over it.
    pub(super) fn own_event(id: &str, summary: &str, fields: Value) -> Value {
        let today = Timestamp::now().to_zoned_datetime(TimeZone::UTC).date();
        let mut event = json!({
            "kind": "calendar#event", "id": id, "status": "confirmed", "summary": summary,
            "etag": "\"1\"",
            "start": {"date": today.yesterday().unwrap().to_string()},
            "end": {"date": today.checked_add(2.days()).unwrap().to_string()},
            "organizer": {"email": "me@example.com", "self": true},
        });
        let Value::Object(fields) = fields else {
            panic!("the fields to set are not a JSON object: {fields}");
        };
        for (key, value) in fields {
            event[key] = value;
        }
        event
    }

    /// Any one event's path on the mocked calendar, as a pattern.
    fn any_event() -> String {
        format!("^/calendar/v3/calendars/{CALENDAR}/events/[^/]+$")
    }

    /// Google takes a change to any event: a fresh read gives `event`, and a `PATCH` or a
    /// `DELETE` succeeds, so a send after the grace is clean.
    pub(super) async fn takes_changes(server: &MockServer, event: &Value) {
        let read = ResponseTemplate::new(200).set_body_json(event);
        for verb in ["GET", "PATCH"] {
            Mock::given(method(verb))
                .and(path_regex(any_event()))
                .respond_with(read.clone())
                .mount(server)
                .await;
        }
        Mock::given(method("DELETE"))
            .and(path_regex(any_event()))
            .respond_with(ResponseTemplate::new(204))
            .mount(server)
            .await;
    }

    /// Google answers a new event on the calendar with `answer`.
    async fn adds_with(server: &MockServer, answer: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path(format!("/calendar/v3/calendars/{CALENDAR}/events")))
            .respond_with(answer)
            .mount(server)
            .await;
    }

    /// `J` chooses the day's only event, `title`, once the month's read has drawn it, and
    /// `Enter` opens it. `e` and `x` wait for its organizer line to name them: before the
    /// calendars are read, both only say so.
    fn open_own_event(screen: &mut OnCalendar, title: &'static str) {
        wait_shown("the event in its cell", &screen.output, move |rows| {
            shows(rows, title)
        });
        type_keys(&mut screen.keys, b"J\r");
        wait_shown("the organizer's keys", &screen.output, |rows| {
            shows(rows, ORGANIZER_KEYS)
        });
    }

    /// `n` names the new event "Lunch" in the editor and `y` queues it. After the grace the
    /// calendar's answer fails it, the notice says so, and `:errors` opens.
    fn add_lunch_then_errors(screen: &mut OnCalendar) {
        wait_shown("the grid's hints", &screen.output, |rows| {
            shows(rows, "n new")
        });
        press_n_until_the_box(&mut screen.keys, &screen.output);
        type_keys(&mut screen.keys, b"y");
        wait_shown("the event queued", &screen.output, |rows| {
            shows(rows, "added \"Lunch\" · z undoes")
        });
        wait_shown("the failure", &screen.output, |rows| {
            shows(rows, "Not sent: the new event \"Lunch\".")
        });
        type_keys(&mut screen.keys, b":errors\r");
    }

    /// The first `verb` request on `path` the mocked calendar got, looked for until the grace
    /// and `AFTER_GRACE` have passed since the change was queued.
    pub(super) async fn sent(server: &MockServer, verb: &str, path: &str) -> Request {
        let deadline = Instant::now() + UNDO_GRACE + AFTER_GRACE;
        loop {
            let requests = server.received_requests().await.unwrap_or_default();
            let wanted = |r: &Request| r.method.as_str() == verb && r.url.path() == path;
            if let Some(request) = requests.into_iter().find(wanted) {
                return request;
            }
            assert!(
                Instant::now() < deadline,
                "the calendar never got {verb} {path}"
            );
            tokio::time::sleep(POLL).await;
        }
    }

    /// No event file is left in `dir`'s cache.
    pub(super) fn no_event_file(dir: &tempfile::TempDir) {
        let events = dir.path().join("cache").join("events");
        let left = std::fs::read_dir(&events).unwrap().count();
        assert_eq!(left, 0, "an event file outlived its flow");
    }

    /// `q` quits cleanly.
    fn quit(mut screen: OnCalendar) {
        type_keys(&mut screen.keys, b"q");
        let status = wait_for_exit(&mut screen.child, &screen.output);
        assert!(status.success(), "{:?}", text(&screen.output));
    }

    /// `q` closes what is over the grid (the inspector, or `:errors`), then quits.
    fn close_then_quit(mut screen: OnCalendar) {
        type_keys(&mut screen.keys, b"q");
        wait_shown("the grid's hints", &screen.output, |rows| {
            shows(rows, "Enter open")
        });
        quit(screen);
    }

    /// Within the grace, `x` on the new event still waiting opens its box at once, and `y` takes
    /// it back: the notice says so, and until the grace and `AFTER_GRACE` have passed the
    /// mocked calendar is never asked to add it.
    #[tokio::test]
    async fn x_on_a_waiting_new_event_takes_it_back_before_it_is_sent() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let server = google(Vec::new()).await;
        let mut screen = on_calendar(&dir, &server, NAMES_IT_LUNCH);
        wait_shown("the grid's hints", &screen.output, |rows| {
            shows(rows, "n new")
        });
        press_n_until_the_box(&mut screen.keys, &screen.output);
        type_keys(&mut screen.keys, b"y");
        let queued = Instant::now();
        wait_shown("the new event in its cell", &screen.output, |rows| {
            let cell = |row: &String| row.contains("Lunch") && !row.contains("z undoes");
            !shows(rows, "y save") && rows.iter().any(cell)
        });
        type_keys(&mut screen.keys, b"J\r");
        wait_shown("the waiting new event chosen", &screen.output, |rows| {
            shows(rows, "New event: queued") && shows(rows, ORGANIZER_KEYS)
        });
        type_keys(&mut screen.keys, b"x");
        wait_shown("the new event's box", &screen.output, |rows| {
            shows(rows, "Remove the new event")
        });
        type_keys(&mut screen.keys, b"y");
        wait_shown("the new event taken back", &screen.output, |rows| {
            shows(rows, "removed the new event \"Lunch\"")
        });
        let events = format!("/calendar/v3/calendars/{CALENDAR}/events");
        while queued.elapsed() < UNDO_GRACE + AFTER_GRACE {
            let requests = server.received_requests().await.unwrap_or_default();
            let added =
                (requests.iter()).any(|r| r.method.as_str() == "POST" && r.url.path() == events);
            assert!(!added, "the mocked calendar was asked to add the event");
            tokio::time::sleep(POLL).await;
        }
        close_then_quit(screen);
    }

    /// `e` on an occurrence of a series the account organizes asks which part to change; `s`
    /// switches to the whole series and `Enter` opens its file. The editor moves it to Room 5,
    /// the review box shows the change, and `y` queues it for the series, the file gone. After
    /// the grace the calendar gets a `PATCH` on the series' event that moves it to Room 5.
    #[tokio::test]
    async fn e_changes_a_whole_series_through_the_scope_box_and_the_editor() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let fields = json!({"location": "Room 4", "recurringEventId": "retro"});
        let retro = own_event("retro_1", "Retro", fields);
        let server = google(vec![retro.clone()]).await;
        takes_changes(&server, &retro).await;
        let mut screen = on_calendar(&dir, &server, TO_ROOM_5);
        open_own_event(&mut screen, "Retro");
        type_keys(&mut screen.keys, b"e");
        wait_shown("the scope box", &screen.output, |rows| {
            shows(rows, "Edit a repeating event")
        });
        type_keys(&mut screen.keys, b"s\r");
        wait_shown("the change to review", &screen.output, |rows| {
            shows(rows, "Where: Room 5 (was Room 4)") && shows(rows, "y save")
        });
        type_keys(&mut screen.keys, b"y");
        wait_shown("the change queued", &screen.output, |rows| {
            let saved = "saved your changes to \"Retro\" for the series · z undoes";
            !shows(rows, "y save") && shows(rows, saved)
        });
        no_event_file(&dir);
        let series = format!("/calendar/v3/calendars/{CALENDAR}/events/retro");
        let patch = sent(&server, "PATCH", &series).await;
        let body: Value = serde_json::from_slice(&patch.body).unwrap();
        assert_eq!(body["location"], "Room 5", "{body}");
        close_then_quit(screen);
    }

    /// `x` on an event the account organizes opens the delete box, and `y` queues the
    /// deletion: the box closes and the notice names the event and says `z` undoes it. After
    /// the grace the calendar gets a `DELETE` on the event.
    #[tokio::test]
    async fn x_deletes_the_chosen_event_after_the_box() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let demo = own_event("demo", "Demo", json!({}));
        let server = google(vec![demo.clone()]).await;
        takes_changes(&server, &demo).await;
        let mut screen = on_calendar(&dir, &server, NEVER_OPENED);
        open_own_event(&mut screen, "Demo");
        type_keys(&mut screen.keys, b"x");
        wait_shown("the delete box", &screen.output, |rows| {
            shows(rows, "Delete event") && shows(rows, "y delete")
        });
        type_keys(&mut screen.keys, b"y");
        wait_shown("the deletion queued", &screen.output, |rows| {
            !shows(rows, "Delete event") && shows(rows, "deleted \"Demo\" · z undoes")
        });
        let event = format!("/calendar/v3/calendars/{CALENDAR}/events/demo");
        sent(&server, "DELETE", &event).await;
        close_then_quit(screen);
    }

    /// A new event the calendar refuses on its first try is listed in `:errors` with `e`, and
    /// `e` opens the editor on its saved text; left unchanged, nothing is saved and the file
    /// is gone.
    #[tokio::test]
    async fn e_in_errors_opens_a_refused_new_event_on_its_saved_text() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let server = google(Vec::new()).await;
        adds_with(&server, ResponseTemplate::new(400)).await;
        let mut screen = on_calendar(&dir, &server, LUNCH_THEN_COPIES);
        add_lunch_then_errors(&mut screen);
        wait_shown("the refusal in :errors", &screen.output, |rows| {
            shows(rows, "Recent errors") && shows(rows, "(Enter retries, e edits)")
        });
        type_keys(&mut screen.keys, b"e");
        let seen = dir.path().join(format!("{EDITOR}.seen"));
        wait_until("the editor on the saved event", &screen.output, || {
            seen.exists()
        });
        let opened = std::fs::read_to_string(&seen).unwrap();
        assert!(
            opened.lines().any(|line| line == "Title: Lunch"),
            "{opened}"
        );
        wait_shown("nothing saved", &screen.output, |rows| {
            shows(rows, "No changes, so nothing was saved.")
        });
        no_event_file(&dir);
        quit(screen);
    }

    /// A new event whose id the calendar says is taken, by an event deleted since, fails on its
    /// first try. `:errors` lists it in Rail's words with only `Enter`, which checks again.
    #[tokio::test]
    async fn a_new_event_gone_since_an_earlier_try_offers_only_a_check_in_errors() {
        if !script_available() {
            eprintln!("skipping: util-linux `script` is not installed");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let server = google(Vec::new()).await;
        let taken = json!({"error": {
            "code": 409,
            "message": "The requested identifier already exists.",
            "errors": [{"domain": "global", "reason": "duplicate"}],
        }});
        adds_with(&server, ResponseTemplate::new(409).set_body_json(taken)).await;
        Mock::given(method("GET"))
            .and(path_regex(any_event()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "cancelled"})))
            .mount(&server)
            .await;
        let mut screen = on_calendar(&dir, &server, NAMES_IT_LUNCH);
        add_lunch_then_errors(&mut screen);
        wait_shown("the gone event in :errors", &screen.output, |rows| {
            let gone = "moved in Google Calendar since. (Enter checks again)";
            shows(rows, "Recent errors") && shows(rows, gone) && !shows(rows, "e edits")
        });
        close_then_quit(screen);
    }
}
