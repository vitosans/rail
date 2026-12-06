//! `rail calendar new --file -` against the mocked Google Calendar of `calendar_read`. With two
//! calendars the account can write to, `--calendar` names the one the event goes to, its times
//! in the system zone. A new event whose id Google says is taken, where the read of that id
//! answers with no event, fails with Rail unable to tell whether it was added, and `rail
//! calendar queue` says so in the words of the account's calendar service; `retry` looks for it
//! first, and `undo` warns that it may be there.

use std::time::{Duration, Instant};

use rail_core::ops::UNDO_DOUBT;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::super::calendar_read::{CALENDAR, google, synced};
use super::super::{StopsDaemon, rail_cmd, stdout_of};
use super::from_a_file::{LUNCH, ZONE, new_from, ok};

/// How long the daemon may take to send a new event or give up on it, and how often to look.
const SETTLE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

/// Google lists Team and Home, both the account's own, and Home holds no events.
async fn team_and_home(server: &MockServer) {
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
        .mount(server)
        .await;
    let none = json!({"kind": "calendar#events", "timeZone": ZONE, "items": []});
    Mock::given(method("GET"))
        .and(path("/calendar/v3/calendars/home/events"))
        .respond_with(ok(none))
        .mount(server)
        .await;
}

/// The first `POST` the mocked calendar got, looked for until `SETTLE` has passed.
async fn first_post(server: &MockServer) -> Request {
    let deadline = Instant::now() + SETTLE;
    loop {
        let requests = server.received_requests().await.unwrap_or_default();
        if let Some(post) = requests.into_iter().find(|r| r.method.as_str() == "POST") {
            return post;
        }
        assert!(Instant::now() < deadline, "the calendar never got a POST");
        tokio::time::sleep(POLL).await;
    }
}

/// `--calendar` with Home's id adds the event to Home, not Team, its times in the system zone.
#[tokio::test]
async fn new_with_a_calendar_adds_the_event_to_that_calendar() {
    let dir = tempfile::tempdir().unwrap();
    let server = google(Vec::new()).await;
    team_and_home(&server).await;
    let added = json!({
        "kind": "calendar#event", "id": "lunch", "status": "confirmed", "summary": "Lunch",
        "etag": "\"1\"",
        "start": {"dateTime": "2030-01-07T12:00:00-08:00"},
        "end": {"dateTime": "2030-01-07T12:30:00-08:00"},
        "organizer": {"email": "me@example.com", "self": true},
    });
    Mock::given(method("POST"))
        .and(path_regex("^/calendar/v3/calendars/[^/]+/events$"))
        .respond_with(ok(added))
        .mount(&server)
        .await;
    let _stop = StopsDaemon(&dir);
    let list = synced(&dir, &server);
    let home = (list.lines().find(|line| line.contains("Home")))
        .and_then(|line| line.trim_end().rsplit_once("  #"))
        .map(|(_, id)| id.to_string());
    let home = home.unwrap_or_else(|| panic!("no Home in {list}"));

    let out = new_from(&dir, &server, &["--calendar", &home], LUNCH);

    assert!(out.status.success(), "{out:?}");
    let said = stdout_of(&out);
    let home_line = said.starts_with("Added \"Lunch\" to Home (work).");
    assert!(home_line, "{said}");
    let post = first_post(&server).await;
    assert_eq!(post.url.path(), "/calendar/v3/calendars/home/events");
    let body: Value = serde_json::from_slice(&post.body).unwrap();
    assert_eq!(body["start"]["timeZone"], ZONE, "{body}");
}

/// `undo` of a new event Rail could not confirm takes it back, and warns that an earlier try may
/// have added it.
#[tokio::test]
async fn an_undo_of_a_new_event_rail_could_not_confirm_warns_that_it_may_be_there() {
    let dir = tempfile::tempdir().unwrap();
    let _stop = StopsDaemon(&dir);
    let (_server, line) = in_doubt(&dir).await;
    let row = line.split_whitespace().next().unwrap_or_default();

    let out = rail_cmd(&dir).args(["calendar", "undo", row]).output();

    let out = out.unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(stdout_of(&out), format!("Took back {row}.\n{UNDO_DOUBT}\n"));
}

/// A new event added in `dir` whose id Google says is taken, the read of that id answering with
/// no event, so the row fails with Rail unable to tell whether it was added: the mocked calendar
/// and the row's line once `queue` says so in Google's name.
async fn in_doubt(dir: &tempfile::TempDir) -> (MockServer, String) {
    let server = google(Vec::new()).await;
    let taken = json!({"error": {
        "code": 409,
        "message": "The requested identifier already exists.",
        "errors": [{"domain": "global", "reason": "duplicate"}],
    }});
    Mock::given(method("POST"))
        .and(path(format!("/calendar/v3/calendars/{CALENDAR}/events")))
        .respond_with(ResponseTemplate::new(409).set_body_json(taken))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(format!(
            "^/calendar/v3/calendars/{CALENDAR}/events/[^/]+$"
        )))
        .respond_with(ok(json!(["not", "an", "event"])))
        .mount(&server)
        .await;
    synced(dir, &server);
    let out = new_from(dir, &server, &[], LUNCH);
    assert!(out.status.success(), "{out:?}");
    let words = "Rail could not tell whether Google Calendar added it.";
    let deadline = Instant::now() + SETTLE;
    loop {
        let mut queue = rail_cmd(dir);
        let read = queue.env("TZ", ZONE).args(["calendar", "queue"]).output();
        let listed = stdout_of(&read.unwrap());
        if let Some(line) = listed.lines().find(|line| line.contains(words)) {
            return (server, line.to_string());
        }
        assert!(Instant::now() < deadline, "{listed}");
        tokio::time::sleep(POLL).await;
    }
}

/// Google says the new event's id is taken and then answers its read with no event: the row
/// fails with Rail unable to tell whether it was added, which `queue` says in Google's name.
#[tokio::test]
async fn the_queue_says_rail_could_not_tell_whether_a_new_event_was_added() {
    let dir = tempfile::tempdir().unwrap();
    let _stop = StopsDaemon(&dir);

    let (_server, line) = in_doubt(&dir).await;

    assert!(line.contains(" new event "), "{line}");
}

/// `retry` of that row says Rail looks for the event first, in Google's name, as `config.toml`
/// names the account, and exits 0.
#[tokio::test]
async fn a_retry_of_a_new_event_rail_could_not_confirm_says_it_looks_for_it_first() {
    let dir = tempfile::tempdir().unwrap();
    let _stop = StopsDaemon(&dir);
    let (_server, line) = in_doubt(&dir).await;
    let row = line.split_whitespace().next().unwrap_or_default();

    let out = rail_cmd(&dir).args(["calendar", "retry", row]).output();

    let out = out.unwrap();
    assert!(out.status.success(), "{out:?}");
    let then = "Rail sends it again if Google Calendar does not have it.";
    let looking = format!("Looking for {row} first; {then}\n");
    assert_eq!(stdout_of(&out), looking);
}
