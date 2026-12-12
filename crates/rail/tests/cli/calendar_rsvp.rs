//! `rail calendar queue | undo | retry` in the real binary, against a daemon whose account has
//! its calendar on and nothing queued: the empty note, a zone with no IANA name, a row the queue
//! does not hold, and an account the config does not name. Then `rail calendar rsvp` against
//! a mocked Google Calendar: answers the queue lists, takes back, and sends again.

use super::{StopsDaemon, WORK_FILE_BACKEND, bounded, rail_cmd, stdout_of, write_config};

const ZONE: &str = "America/Los_Angeles";
/// A zone given as a POSIX rule, which has no IANA name to send to the daemon.
const POSIX_RULE: &str = "XST8XDT,M3.2.0,M11.1.0";
/// What Rail says when the system zone has no IANA name.
const NO_IANA_NAME: &str =
    "the system time zone has no IANA name; set TZ to one, such as TZ=America/Los_Angeles";

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn queue_with_nothing_waiting_says_so_on_stderr_and_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).env("TZ", ZONE).args(["calendar", "queue"]));
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert_eq!(stderr_of(&out), "No calendar changes are waiting.\n");
}

#[test]
fn queue_in_a_zone_with_no_iana_name_fails_with_the_tz_advice() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(
        rail_cmd(&dir)
            .env("TZ", POSIX_RULE)
            .args(["calendar", "queue"]),
    );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains(NO_IANA_NAME),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn retry_of_a_row_not_queued_fails_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "retry", "r99"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("no queued change r99"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn undo_of_a_row_not_queued_fails_and_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "undo", "r99"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("no queued change r99"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn undo_of_a_negative_number_says_it_is_not_a_row() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "undo", "-3"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("not a queued change: -3"),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn queue_for_an_account_not_in_the_config_fails_with_the_daemons_words() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out =
        bounded(
            rail_cmd(&dir)
                .env("TZ", ZONE)
                .args(["calendar", "queue", "--account", "nobody"]),
        );
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert!(
        stderr_of(&out).contains("no account named or addressed \"nobody\""),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn rsvp_to_an_event_not_stored_fails_with_the_daemons_words() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    let out = bounded(rail_cmd(&dir).args(["calendar", "rsvp", "9999", "accept"]));
    assert_eq!(out.status.code(), Some(1), "stderr: {}", stderr_of(&out));
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("no calendar event #9999"),
        "{}",
        stderr_of(&out)
    );
}

/// `rsvp` through the daemon's calendar task to the mocked Google Calendar. The test URL
/// overrides exist only in debug builds.
#[cfg(debug_assertions)]
mod queue_flow {
    use std::time::{Duration, Instant};

    use jiff::civil::Date;
    use jiff::tz::TimeZone;
    use jiff::{Timestamp, ToSpan};
    use serde_json::{Value, json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{ZONE, stderr_of};
    use crate::calendar_read::{agenda, calendar, google, id_of, synced};
    use crate::{StopsDaemon, stdout_of};

    /// The calendar `google` serves.
    const CALENDAR: &str = "team";
    /// How long the queue may take to show a row's new state.
    const QUEUE_LIMIT: Duration = Duration::from_secs(60);
    const POLL: Duration = Duration::from_millis(100);

    /// Today in Los Angeles.
    fn today() -> Date {
        Timestamp::now()
            .to_zoned_datetime(TimeZone::get(ZONE).unwrap())
            .date()
    }

    /// An invitation tomorrow at `hour` in Los Angeles that the account has not answered, as
    /// both the events list and the event's own read give it.
    fn invitation(id: &str, summary: &str, hour: i8) -> Value {
        let zone = TimeZone::get(ZONE).unwrap();
        let tomorrow = today().tomorrow().unwrap().at(hour, 0, 0, 0);
        let start = tomorrow.to_zoned_datetime(zone).unwrap().timestamp();
        let end = start.checked_add(30.minutes()).unwrap();
        json!({
            "kind": "calendar#event", "id": id, "status": "confirmed", "summary": summary,
            "etag": "\"1\"",
            "start": {"dateTime": start.to_string(), "timeZone": ZONE},
            "end": {"dateTime": end.to_string(), "timeZone": ZONE},
            "organizer": {"email": "dana@example.com"},
            "attendees": [
                {"email": "dana@example.com", "organizer": true, "responseStatus": "accepted"},
                {"email": "me@example.com", "self": true, "responseStatus": "needsAction"},
            ],
        })
    }

    /// Google's error envelope for `status` with `reason`.
    fn refusal(status: u16, reason: &str) -> ResponseTemplate {
        let error = json!({"error": {
            "code": status, "message": "refused",
            "errors": [{"domain": "global", "reason": reason, "message": "refused"}],
        }});
        ResponseTemplate::new(status).set_body_json(error)
    }

    /// The event's read, and every answer written to it refused with `patched`.
    async fn serve(server: &MockServer, event: &Value, patched: ResponseTemplate) {
        let id = event["id"].as_str().unwrap();
        let at = format!("/calendar/v3/calendars/{CALENDAR}/events/{id}");
        Mock::given(method("GET"))
            .and(path(at.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(event))
            .mount(server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(at.as_str()))
            .respond_with(patched)
            .mount(server)
            .await;
    }

    /// `rail calendar queue` until `done` holds for the line of row `row` (`None` when no
    /// line names it); that line.
    fn queue_until(
        dir: &tempfile::TempDir,
        server: &MockServer,
        row: &str,
        done: impl Fn(Option<&str>) -> bool,
    ) -> Option<String> {
        let prefix = format!("r{row}  ");
        let deadline = Instant::now() + QUEUE_LIMIT;
        loop {
            let out = calendar(dir, server, &["queue"]);
            assert!(out.status.success(), "{out:?}");
            let text = stdout_of(&out);
            let line = text.lines().find(|line| line.starts_with(&prefix));
            if done(line) {
                return line.map(str::to_string);
            }
            assert!(Instant::now() < deadline, "r{row} never got there: {text}");
            std::thread::sleep(POLL);
        }
    }

    /// `rsvp <id> accept`, which prints the line of one queued row; the row.
    fn accept(dir: &tempfile::TempDir, server: &MockServer, id: &str, summary: &str) -> String {
        let out = calendar(dir, server, &["rsvp", id, "accept"]);
        assert!(out.status.success(), "{out:?}");
        let text = stdout_of(&out);
        let row = (text.split("Queued as r").nth(1))
            .and_then(|rest| rest.split(':').next())
            .unwrap_or_else(|| panic!("no row in {text:?}"))
            .to_string();
        let said = format!(
            "Accepted \"{summary}\" (#{id}). Queued as r{row}: rail calendar queue shows it, \
             rail calendar undo r{row} takes it back while it waits.\n"
        );
        assert_eq!(text, said);
        row
    }

    /// Once the busy calendar has put row `row` back in the queue, `undo <named>` takes it
    /// back and the queue no longer lists it.
    fn take_back(dir: &tempfile::TempDir, server: &MockServer, row: &str, named: &str) {
        let waiting = |line: Option<&str>| {
            line.is_some_and(|line| {
                line.contains("  answer: accepted  ") && line.contains("  queued, sends ")
            })
        };
        queue_until(dir, server, row, waiting);
        let out = calendar(dir, server, &["undo", named]);
        assert_eq!(stdout_of(&out), format!("Took back r{row}.\n"), "{out:?}");
        queue_until(dir, server, row, |line| line.is_none());
    }

    #[tokio::test]
    async fn a_series_answer_to_an_event_that_does_not_repeat_fails_with_the_daemons_words() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let server = google(vec![invitation("inv-a", "Invite A", 10)]).await;
        synced(&dir, &server);
        let id = id_of(&agenda(&dir, &server, today(), 3), "Invite A");

        let out = calendar(&dir, &server, &["rsvp", &id, "accept", "--series"]);

        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(stdout_of(&out), "");
        let said = stderr_of(&out);
        assert!(said.contains("This event does not repeat."), "{said}");
    }

    #[tokio::test]
    async fn an_answer_is_queued_taken_back_failed_and_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        let events = [
            ("inv-a", "Invite A", 10),
            ("inv-b", "Invite B", 11),
            ("inv-c", "Invite C", 12),
        ]
        .map(|(id, summary, hour)| invitation(id, summary, hour));
        let server = google(events.to_vec()).await;
        let busy = || refusal(503, "backendError").insert_header("Retry-After", "0");
        serve(&server, &events[0], busy()).await;
        serve(&server, &events[1], busy()).await;
        serve(&server, &events[2], refusal(403, "forbidden")).await;
        synced(&dir, &server);
        let listed = agenda(&dir, &server, today(), 3);
        let [a, b, c] = ["Invite A", "Invite B", "Invite C"].map(|summary| id_of(&listed, summary));

        let row_a = accept(&dir, &server, &a, "Invite A");
        take_back(&dir, &server, &row_a, &format!("r{row_a}"));
        let row_b = accept(&dir, &server, &b, "Invite B");
        take_back(&dir, &server, &row_b, &row_b);

        let row_c = accept(&dir, &server, &c, "Invite C");
        let failed = |line: Option<&str>| line.is_some_and(|line| line.contains("  failed: "));
        queue_until(&dir, &server, &row_c, failed);
        let at = format!("/calendar/v3/calendars/{CALENDAR}/events/inv-c");
        Mock::given(method("PATCH"))
            .and(path(at.as_str()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"kind": "calendar#event"})),
            )
            .with_priority(1)
            .mount(&server)
            .await;
        let out = calendar(&dir, &server, &["retry", &format!("r{row_c}")]);
        assert_eq!(
            stdout_of(&out),
            format!("Sending r{row_c} again.\n"),
            "{out:?}"
        );
        let sent = |line: Option<&str>| line.is_none_or(|line| line.ends_with("  sent"));
        queue_until(&dir, &server, &row_c, sent);
    }
}
