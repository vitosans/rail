//! `rail calendar invitations` and `rsvp m<id>` through the daemon: an invitation in a Gmail
//! message is listed, answered, held by a busy Google Calendar and taken back; `--series` and a
//! cancellation are refused. With nothing to list, the note goes to standard error. The test
//! URL overrides exist only in debug builds.
#![cfg(debug_assertions)]

use std::process::Output;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rail_core::store::Store;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::calendar_read::{calendar, google, synced};
use super::sync::API;
use super::{StopsDaemon, WORK_FILE_BACKEND, bounded, rail_cmd, stdout_of, write_config};

const ZONE: &str = "America/Los_Angeles";
/// The calendar `google` serves, the account's primary one.
const CALENDAR: &str = "team";
/// The invitation's UID, which the mocked calendar does not hold.
pub(super) const UID: &str = "budget-sync-7f3a@example.com";
/// The UID of the meeting `m2` cancels, another one.
const CANCELLED_UID: &str = "offsite-2c1d@example.com";
/// How long the daemon may take to show a fetched invitation or a row's new state.
const LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(100);
/// How long before the test the invitation arrived.
const ARRIVED_MS_AGO: i64 = 3_600_000;

/// Tomorrow at 10:00 in Los Angeles.
pub(super) fn tomorrow_at_ten() -> Timestamp {
    let zone = TimeZone::get(ZONE).unwrap();
    let today = Timestamp::now().to_zoned_datetime(zone.clone()).date();
    let ten = today.tomorrow().unwrap().at(10, 0, 0, 0);
    ten.to_zoned_datetime(zone).unwrap().timestamp()
}

/// Sam's `method` (REQUEST or CANCEL) to me@example.com for half an hour of `summary`, the
/// meeting `uid`, from `start`.
pub(super) fn calendar_ics(method: &str, uid: &str, summary: &str, start: Timestamp) -> String {
    let utc = |at: Timestamp| at.strftime("%Y%m%dT%H%M%SZ").to_string();
    let (from, to) = (utc(start), utc(start.checked_add(30.minutes()).unwrap()));
    let stamp = utc(Timestamp::now());
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//Invite//EN\r\nMETHOD:{method}\r\n\
         BEGIN:VEVENT\r\nUID:{uid}\r\nSEQUENCE:0\r\nDTSTAMP:{stamp}\r\nDTSTART:{from}\r\n\
         DTEND:{to}\r\nSUMMARY:{summary}\r\nORGANIZER;CN=Sam:mailto:sam@example.com\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.com\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// An unnamed part of `content_type` holding `data` inline, as Gmail serves a small part.
fn part(id: &str, content_type: &str, data: &str) -> Value {
    let mime = content_type.split(';').next().unwrap_or(content_type);
    json!({
        "partId": id, "mimeType": mime, "filename": "",
        "headers": [{"name": "Content-Type", "value": content_type}],
        "body": {"size": data.len(), "data": URL_SAFE_NO_PAD.encode(data)},
    })
}

/// Message `id` as Gmail serves it: Sam's `ics` (its `method`), the text beside its calendar
/// part, and Gmail's own `Authentication-Results` vouching for Sam's domain.
pub(super) fn calendar_mail(id: &str, method: &str, ics: &str) -> Value {
    let arrived = Timestamp::now().as_millisecond() - ARRIVED_MS_AGO;
    let content_type = format!("text/calendar; charset=UTF-8; method={method}");
    let calendar_part = part("1", &content_type, ics);
    json!({
        "id": id, "threadId": format!("t-{id}"), "labelIds": ["INBOX"], "snippet": "",
        "historyId": "10", "internalDate": arrived.to_string(), "sizeEstimate": 10,
        "payload": {
            "partId": "", "mimeType": "multipart/alternative", "filename": "",
            "headers": [
                {"name": "Subject", "value": format!("Invitation from Sam ({id})")},
                {"name": "From", "value": "Sam <sam@example.com>"},
                {"name": "To", "value": "me@example.com"},
                {"name": "Authentication-Results",
                 "value": "mx.google.com; dmarc=pass header.from=example.com"},
            ],
            "body": {"size": 0},
            "parts": [part("0", "text/plain; charset=UTF-8", "Join us"), calendar_part],
        },
    })
}

/// Gmail serving `mail` as message `id`.
pub(super) async fn serve_mail(server: &MockServer, id: &str, mail: Value) {
    Mock::given(path(format!("{API}/messages/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(mail))
        .with_priority(1)
        .mount(server)
        .await;
}

/// Google Calendar, and Gmail listing Sam's invitation to "Budget sync" in `m1` and the
/// cancellation of another meeting in `m2`; every lookup of the invitation's UID is answered
/// 503, so an answer to it stays in the queue for the next try, a minute on.
async fn invited(start: Timestamp) -> MockServer {
    let server = google(Vec::new()).await;
    let request = calendar_ics("REQUEST", UID, "Budget sync", start);
    let cancel = calendar_ics("CANCEL", CANCELLED_UID, "Offsite", start);
    serve_mail(&server, "m1", calendar_mail("m1", "REQUEST", &request)).await;
    serve_mail(&server, "m2", calendar_mail("m2", "CANCEL", &cancel)).await;
    let both =
        json!({"messages": [{"id": "m1", "threadId": "t-m1"}, {"id": "m2", "threadId": "t-m2"}]});
    Mock::given(method("GET"))
        .and(path(format!("{API}/messages")))
        .and(query_param("includeSpamTrash", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(both))
        .with_priority(1)
        .mount(&server)
        .await;
    let busy = json!({"error": {
        "code": 503, "message": "busy",
        "errors": [{"domain": "global", "reason": "backendError", "message": "busy"}],
    }});
    Mock::given(method("GET"))
        .and(path(format!("/calendar/v3/calendars/{CALENDAR}/events")))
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

/// `rail calendar invitations` until its output holds a line ending with `ending`; that line.
fn listed_until(dir: &tempfile::TempDir, server: &MockServer, ending: &str) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let out = calendar(dir, server, &["invitations"]);
        assert!(out.status.success(), "{out:?}");
        let text = stdout_of(&out);
        if let Some(line) = text.lines().find(|line| line.contains(ending)) {
            assert_eq!(text.lines().count(), 1, "{text}");
            return line.to_string();
        }
        assert!(
            Instant::now() < deadline,
            "never listed {ending:?}: {out:?}"
        );
        std::thread::sleep(POLL);
    }
}

/// `rail calendar queue` until row `row`'s line holds `state`; that line.
fn queued_until(dir: &tempfile::TempDir, server: &MockServer, row: &str, state: &str) -> String {
    let prefix = format!("r{row}  ");
    let deadline = Instant::now() + LIMIT;
    loop {
        let out = calendar(dir, server, &["queue"]);
        assert!(out.status.success(), "{out:?}");
        let text = stdout_of(&out);
        let line = text.lines().find(|line| line.starts_with(&prefix));
        if let Some(line) = line.filter(|line| line.contains(state)) {
            return line.to_string();
        }
        assert!(Instant::now() < deadline, "r{row} never {state:?}: {text}");
        std::thread::sleep(POLL);
    }
}

/// `rsvp m<id> accept`, which prints the queued row and where the answer may go; the row.
fn accept(dir: &tempfile::TempDir, server: &MockServer, id: &str) -> String {
    let out = calendar(dir, server, &["rsvp", &format!("m{id}"), "accept"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout_of(&out);
    let row = (text.split("Queued as r").nth(1))
        .and_then(|rest| rest.split(':').next())
        .unwrap_or_else(|| panic!("no row in {text:?}"))
        .to_string();
    let said = format!(
        "Accepted \"Budget sync\" (m{id}). Queued as r{row}: rail calendar queue shows it, rail \
         calendar undo r{row} takes it back while it waits.\nIf Google Calendar does not have \
         the event, Rail emails your answer to sam@example.com.\n"
    );
    assert_eq!(text, said);
    row
}

/// Whether Google Calendar was asked for the event holding the invitation's UID.
async fn uid_looked_up(server: &MockServer) -> bool {
    let requests = server.received_requests().await.unwrap_or_default();
    requests.iter().any(|request| {
        (request.url.query_pairs()).any(|(key, value)| key == "iCalUID" && value == UID)
    })
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `rail calendar queue` lists nothing.
fn nothing_queued(dir: &tempfile::TempDir, server: &MockServer) -> bool {
    let out = calendar(dir, server, &["queue"]);
    out.status.success() && stdout_of(&out).is_empty()
}

/// `rsvp m<id> accept --series` is refused before anything is asked, and queues nothing.
fn series_is_refused(dir: &tempfile::TempDir, server: &MockServer, id: &str) {
    let out = calendar(
        dir,
        server,
        &["rsvp", &format!("m{id}"), "accept", "--series"],
    );

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(stdout_of(&out), "");
    let refusal = "--series does not apply to an invitation: Rail answers what the invitation \
                   covers.";
    assert!(stderr_of(&out).contains(refusal), "{out:?}");
    assert!(nothing_queued(dir, server), "--series queued an answer");
}

/// The store id of the message Gmail calls `remote`, once Rail holds an invitation from it.
fn invitation_message(dir: &tempfile::TempDir, remote: &str) -> i64 {
    let db = dir.path().join("data").join("rail.db");
    let sql = "SELECT i.message_id FROM invitations i JOIN messages m ON m.id = i.message_id
               WHERE m.remote_id = ?1";
    let deadline = Instant::now() + LIMIT;
    loop {
        let store = Store::open_reader(&db).ok();
        let found = store.and_then(|store| {
            (store.conn())
                .query_row(sql, [remote], |row| row.get::<_, i64>(0))
                .ok()
        });
        if let Some(id) = found {
            return id;
        }
        assert!(Instant::now() < deadline, "no invitation from {remote}");
        std::thread::sleep(POLL);
    }
}

/// The cancellation in `m2` is not listed, so `rsvp` reads nothing for it; the daemon is asked
/// all the same, and refuses it in its own words. Nothing is queued.
fn a_cancellation_is_refused_by_the_daemon(dir: &tempfile::TempDir, server: &MockServer) {
    let message = invitation_message(dir, "m2");

    let out = calendar(dir, server, &["rsvp", &format!("m{message}"), "accept"]);

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(stdout_of(&out), "");
    assert!(
        stderr_of(&out).contains("This event was cancelled."),
        "{out:?}"
    );
    assert!(nothing_queued(dir, server), "a cancellation was queued");
}

#[tokio::test]
async fn an_invitation_in_mail_is_listed_answered_and_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let start = tomorrow_at_ten();
    let server = invited(start).await;
    synced(&dir, &server);

    let line = listed_until(&dir, &server, "  no answer in Rail  m");
    let (_, id) = line.rsplit_once("  m").unwrap();
    let local = start.to_zoned_datetime(TimeZone::get(ZONE).unwrap());
    let when = local.strftime("%a %Y-%m-%d %H:%M");
    let expected = format!("{when}  Budget sync  from sam@example.com  no answer in Rail  m{id}");
    assert_eq!(line, expected);

    series_is_refused(&dir, &server, id);
    let row = accept(&dir, &server, id);
    let held = queued_until(&dir, &server, &row, "  queued, sends ");
    assert!(held.contains("  answer: accepted  Budget sync  "), "{held}");
    assert!(
        uid_looked_up(&server).await,
        "the send never looked the UID up"
    );
    listed_until(&dir, &server, &format!("  accepted (queued)  m{id}"));
    let out = calendar(&dir, &server, &["undo", &format!("r{row}")]);
    assert_eq!(stdout_of(&out), format!("Took back r{row}.\n"), "{out:?}");
    listed_until(&dir, &server, &format!("  no answer in Rail  m{id}"));

    a_cancellation_is_refused_by_the_daemon(&dir, &server);
    let out = calendar(&dir, &server, &["rsvp", "m999999", "accept"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let said = stderr_of(&out);
    assert!(said.contains("no invitation in message 999999"), "{said}");
}

/// `rail calendar invitations` for `dir` with `config`, against a daemon that has no mail.
fn invitations_with(dir: &tempfile::TempDir, config: &str) -> Output {
    write_config(dir, config);
    bounded(
        rail_cmd(dir)
            .env("TZ", ZONE)
            .args(["calendar", "invitations"]),
    )
}

#[test]
fn with_the_calendar_on_and_no_invitations_the_note_goes_to_standard_error() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);

    let out = invitations_with(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout_of(&out), "");
    assert_eq!(stderr_of(&out), "No invitations in the last 31 days.\n");
}

#[test]
fn with_no_calendar_on_the_note_on_standard_error_says_how_to_turn_one_on() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);

    let out = invitations_with(&dir, &format!("{WORK_FILE_BACKEND}calendar = false\n"));

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(stdout_of(&out), "");
    let note = "No account has the calendar on; rail calendar enable <account> turns it on.\n";
    assert_eq!(stderr_of(&out), note);
}
