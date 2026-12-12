//! `rail calendar list | agenda | show | notes` in the real binary. The daemon syncs a mocked
//! Google Calendar (one calendar, `team`) beside the mocked Gmail of `tests/cli/sync.rs`, under
//! `TZ=America/Los_Angeles`, and each command prints what the pass stored, in local time, with
//! every provider string escaped.

use std::process::{Command, Output};
use std::time::{Duration, Instant};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::sync::{API, gmail, store_tokens};
use super::{StopsDaemon, WORK_FILE_BACKEND, bounded, rail_cmd, stdout_of, write_config};

const ZONE: &str = "America/Los_Angeles";
/// The remote id of the one calendar the mock serves.
pub(super) const CALENDAR: &str = "team";
/// How long the daemon's first calendar pass may take, under load.
const SYNC_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(100);
/// A zone given as a POSIX rule, which has no IANA name to send to the daemon.
const POSIX_RULE: &str = "XST8XDT,M3.2.0,M11.1.0";
/// Enough 243-character Teams links that one reply cannot hold them all.
const MEETINGS: i64 = 2_000;
const TEAMS_LINK_CHARS: usize = 243;
const TEN_MINUTES: i64 = 600;
const HALF_HOUR: i64 = 1_800;
/// A description past the 256 KiB a reply carries.
const LONG_BODY_BYTES: usize = 300 * 1024;
/// Attendees whose names, together, pass the 256 KiB a reply carries.
const CROWD: usize = 400;
const CROWD_NAME_CHARS: usize = 1_000;

fn los_angeles() -> TimeZone {
    TimeZone::get(ZONE).unwrap()
}

/// `offset` days after today in Los Angeles. Every command gets its `--from`, so a test that
/// runs across midnight still reads the days its events are on.
fn day(offset: i64) -> Date {
    let today = Timestamp::now().to_zoned_datetime(los_angeles()).date();
    today.checked_add(offset.days()).unwrap()
}

/// `hour:minute` on `date` in Los Angeles.
fn at(date: Date, hour: i8, minute: i8) -> Timestamp {
    date.at(hour, minute, 0, 0)
        .to_zoned_datetime(los_angeles())
        .unwrap()
        .timestamp()
}

/// The agenda's heading for `date`: `Mon 2026-11-30`.
fn heading(date: Date) -> String {
    date.strftime("%a %Y-%m-%d").to_string()
}

fn timed(id: &str, summary: &str, start: Timestamp, end: Timestamp) -> Value {
    json!({
        "kind": "calendar#event", "id": id, "status": "confirmed", "summary": summary,
        "start": {"dateTime": start.to_string(), "timeZone": ZONE},
        "end": {"dateTime": end.to_string(), "timeZone": ZONE},
    })
}

fn all_day(id: &str, summary: &str, date: Date) -> Value {
    json!({
        "kind": "calendar#event", "id": id, "status": "confirmed", "summary": summary,
        "start": {"date": date.to_string()},
        "end": {"date": date.tomorrow().unwrap().to_string()},
    })
}

/// `event` with `fields` set over its own.
fn with(mut event: Value, fields: Value) -> Value {
    let Value::Object(fields) = fields else {
        panic!("the fields to set are not a JSON object: {fields}");
    };
    for (key, value) in fields {
        event[key] = value;
    }
    event
}

/// The mocked Gmail of `tests/cli/sync.rs` with Google Calendar beside it: one owned
/// calendar, `team`, holding `events`.
pub(super) async fn google(events: Vec<Value>) -> MockServer {
    let server = gmail().await;
    let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
    let calendar = json!({
        "kind": "calendar#calendarListEntry", "id": CALENDAR, "summary": "Team",
        "accessRole": "owner", "primary": true, "selected": true, "timeZone": ZONE,
    });
    Mock::given(method("GET"))
        .and(path("/calendar/v3/users/me/calendarList"))
        .respond_with(ok(
            json!({"kind": "calendar#calendarList", "items": [calendar]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/calendar/v3/calendars/{CALENDAR}/events")))
        .respond_with(ok(
            json!({"kind": "calendar#events", "timeZone": ZONE, "items": events}),
        ))
        .mount(&server)
        .await;
    server
}

/// `rail` for `dir` in Los Angeles, its daemon's Gmail and Google Calendar on `server`.
fn rail_at(dir: &tempfile::TempDir, server: &MockServer) -> Command {
    let mut cmd = rail_cmd(dir);
    cmd.env("TZ", ZONE)
        .env("RAIL_TEST_GMAIL_URL", format!("{}{API}/", server.uri()))
        .env(
            "RAIL_TEST_GCAL_URL",
            format!("{}/calendar/v3/", server.uri()),
        );
    cmd
}

/// `rail calendar <args>` against `server`.
pub(super) fn calendar(dir: &tempfile::TempDir, server: &MockServer, args: &[&str]) -> Output {
    bounded(rail_at(dir, server).arg("calendar").args(args))
}

/// The account's calendar on, fresh tokens, and the daemon's first calendar pass done:
/// `rail calendar list` is asked until it says when the calendar synced. Its last output.
pub(super) fn synced(dir: &tempfile::TempDir, server: &MockServer) -> String {
    write_config(dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    store_tokens(dir);
    let deadline = Instant::now() + SYNC_LIMIT;
    loop {
        let out = calendar(dir, server, &["list"]);
        let text = stdout_of(&out);
        if text.contains("synced just now") || text.contains(" ago") {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "the calendar never synced: {out:?}"
        );
        std::thread::sleep(POLL);
    }
}

/// The agenda of `days` days from `from`, which must succeed.
pub(super) fn agenda(dir: &tempfile::TempDir, server: &MockServer, from: Date, days: u8) -> String {
    let (from, days) = (from.to_string(), days.to_string());
    let out = calendar(dir, server, &["agenda", "--from", &from, "--days", &days]);
    assert!(out.status.success(), "{out:?}");
    stdout_of(&out)
}

/// The id at the end of the agenda line that holds `summary`.
pub(super) fn id_of(agenda: &str, summary: &str) -> String {
    let line = agenda
        .lines()
        .find(|line| line.contains(summary))
        .unwrap_or_else(|| panic!("no line holds {summary:?}: {agenda}"));
    let (_, id) = line.rsplit_once(" #").expect("the line ends with its id");
    id.to_string()
}

/// `rail calendar note <when> --file <file>` with `text` in the file, which must succeed.
#[cfg(debug_assertions)]
fn noted(dir: &tempfile::TempDir, server: &MockServer, when: &str, text: &str) {
    let file = dir.path().join("note.md");
    std::fs::write(&file, text).unwrap();
    let file = file.to_string_lossy();
    let out = calendar(dir, server, &["note", when, "--file", &file]);
    assert!(out.status.success(), "{when}: {out:?}");
}

/// A day of the week ahead: an all-day offsite and a standup tomorrow, and a call from 23:00
/// the day after to 01:00 the next.
fn week() -> Vec<Value> {
    let standup = timed(
        "standup",
        "Standup \u{1b}[2J",
        at(day(1), 9, 0),
        at(day(1), 9, 30),
    );
    let late = timed("late", "Late call", at(day(2), 23, 0), at(day(3), 1, 0));
    vec![
        with(
            standup,
            json!({
                "location": "Room 4",
                "description": "Notes:\nbring the \u{1b}[31mnumbers\r\n",
                "organizer": {"email": "dana@example.com", "displayName": "Dana"},
                "attendees": [
                    {"email": "me@example.com", "self": true, "responseStatus": "accepted"},
                    {"email": "lee@example.com", "displayName": "Lee",
                     "responseStatus": "needsAction"},
                    {"email": "kim@example.com", "displayName": "Kim",
                     "responseStatus": "declined"},
                ],
                "hangoutLink": "https://meet.google.com/abc-defg-hij",
            }),
        ),
        with(
            late,
            json!({"organizer": {"email": "me@example.com", "self": true}}),
        ),
        all_day("offsite", "Company offsite", day(1)),
    ]
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn list_and_agenda_print_the_synced_calendar_by_local_day() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let server = google(week()).await;
    let list = synced(&dir, &server);
    assert!(list.starts_with("work  Team  primary  synced "), "{list}");

    let text = agenda(&dir, &server, day(0), 7);
    let lines: Vec<&str> = text.lines().collect();
    let place = |wanted: &str| {
        lines
            .iter()
            .position(|line| line.contains(wanted))
            .unwrap_or_else(|| panic!("no line holds {wanted:?}: {text}"))
    };
    for offset in 0..7 {
        let heading = heading(day(offset));
        assert!(lines.contains(&heading.as_str()), "{heading}: {text}");
    }
    assert!(!text.contains("(not synced)"), "{text}");
    let (tomorrow, offsite, standup) = (
        place(&heading(day(1))),
        place("Company offsite"),
        place("Standup"),
    );
    assert!(tomorrow < offsite && offsite < standup, "{text}");
    assert!(
        lines[offsite].starts_with("  all day      Company offsite  #"),
        "{text}"
    );
    assert!(
        lines[standup].starts_with("  09:00-09:30  Standup \\u{1b}[2J  accepted  #"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    let late = format!(" #{}", id_of(&text, "Late call"));
    let under = lines.iter().filter(|line| line.ends_with(&late)).count();
    assert_eq!(under, 2, "a call past midnight is under both days: {text}");

    let far = agenda(&dir, &server, day(200), 2);
    let not_synced = format!(
        "{}\n  (not synced)\n{}\n  (not synced)\n",
        heading(day(200)),
        heading(day(201))
    );
    assert_eq!(far, not_synced);
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn show_prints_the_event_and_its_attendees_and_an_unknown_id_fails_in_the_daemons_words() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let server = google(week()).await;
    synced(&dir, &server);
    let id = id_of(&agenda(&dir, &server, day(1), 1), "Standup");

    let out = calendar(&dir, &server, &["show", &id]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout_of(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Standup \\u{1b}[2J", "{text}");
    let when = format!("When: {} 09:00-09:30", heading(day(1)));
    for wanted in [
        when.as_str(),
        "Where: Room 4",
        "Organizer: Dana <dana@example.com>",
        "Your response: accepted",
        "Join: https://meet.google.com/abc-defg-hij",
        "Notes:",
        "bring the \\u{1b}[31mnumbers",
    ] {
        assert!(lines.contains(&wanted), "{wanted:?}: {text}");
    }
    let attendees = lines.iter().position(|line| *line == "Attendees:").unwrap();
    assert_eq!(
        lines[attendees + 1..attendees + 4],
        [
            "  me@example.com  accepted",
            "  Lee <lee@example.com>  needs reply",
            "  Kim <kim@example.com>  declined",
        ],
        "{text}"
    );
    assert_eq!(lines.last(), Some(&format!("#{id}").as_str()), "{text}");
    assert!(!text.contains('\u{1b}'), "{text:?}");

    let missing = calendar(&dir, &server, &["show", "999999"]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("no calendar event #999999"), "{stderr}");
}

/// Meeting `index` of a day full of Teams meetings, ten minutes apart from `first`.
fn teams_meeting(index: i64, first: Timestamp) -> Value {
    let start = first.as_second() + index * TEN_MINUTES;
    let instant = |secs: i64| Timestamp::from_second(secs).unwrap();
    let mut link = String::from("https://teams.microsoft.com/l/meetup-join/19%3ameeting_");
    link.push_str(&"a".repeat(TEAMS_LINK_CHARS - link.len()));
    let summary = format!("Quarterly planning review #{index:04} ok");
    let meeting = timed(
        &format!("teams-{index}"),
        &summary,
        instant(start),
        instant(start + HALF_HOUR),
    );
    with(
        meeting,
        json!({
            "location": "Building 4, Room 210",
            "organizer": {"email": "dana@example.com", "displayName": "Dana Organizer"},
            "hangoutLink": link,
        }),
    )
}

/// An all-hands with a description past the reply's 256 KiB and more attendees than its
/// attendee budget holds.
fn all_hands(date: Date) -> Value {
    let mut body = String::new();
    for line in 0.. {
        if body.len() >= LONG_BODY_BYTES {
            break;
        }
        body.push_str("Agenda line ");
        body.push_str(&line.to_string());
        body.push('\n');
    }
    let crowd: Vec<Value> = (0..CROWD)
        .map(|index| {
            json!({
                "email": format!("guest{index}@example.com"),
                "displayName": "N".repeat(CROWD_NAME_CHARS),
                "responseStatus": "accepted",
            })
        })
        .collect();
    let event = timed("all-hands", "All hands", at(date, 10, 0), at(date, 11, 0));
    with(event, json!({"description": body, "attendees": crowd}))
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn a_truncated_agenda_and_a_cut_event_say_what_rail_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let first = at(day(20), 0, 0);
    let mut events: Vec<Value> = (0..MEETINGS).map(|i| teams_meeting(i, first)).collect();
    events.push(all_hands(day(40)));
    let server = google(events).await;
    synced(&dir, &server);

    let text = agenda(&dir, &server, day(20), 15);
    let last = text.lines().last().unwrap_or_default();
    let shown: i64 = last
        .strip_prefix("Showing the first ")
        .and_then(|rest| rest.strip_suffix(" events; use --days or --account to see the rest."))
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("the last line names what was shown: {last:?}"));
    assert!(shown > 0 && shown < MEETINGS, "{shown} shown");
    assert!(
        text.contains("Quarterly planning review #0000 ok"),
        "the earliest are kept"
    );

    let id = id_of(&agenda(&dir, &server, day(40), 1), "All hands");
    let out = calendar(&dir, &server, &["show", &id]);
    assert!(out.status.success(), "{out:?}");
    let shown = stdout_of(&out);
    let lines: Vec<&str> = shown.lines().collect();
    assert!(
        lines.contains(&"(the description goes on; Rail shows the first 256 KiB)"),
        "the body says it was cut"
    );
    let left_out: usize = lines
        .iter()
        .find_map(|line| {
            line.strip_prefix("  and ")?
                .strip_suffix(" more attendees Rail does not show")?
                .parse()
                .ok()
        })
        .expect("the attendee list says how many it left out");
    assert!(left_out > 0 && left_out < CROWD, "{left_out} left out");
}

/// `notes` lists only the days of its span, and a span with no note says so on stderr, exit 0.
#[cfg(debug_assertions)]
#[tokio::test]
async fn notes_reads_only_its_span_and_says_none_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let server = google(Vec::new()).await;
    synced(&dir, &server);
    let (before, first, next) = (day(1), day(2), day(3));
    noted(&dir, &server, &first.to_string(), "First.");
    noted(&dir, &server, &next.to_string(), "Second.");
    let notes = |from: Date| {
        let from = from.to_string();
        calendar(&dir, &server, &["notes", "--from", &from, "--days", "1"])
    };

    let (one, none) = (notes(first), notes(before));

    assert!(one.status.success(), "{one:?}");
    let listed = format!("{}\n  note         First.\n", heading(first));
    assert_eq!(stdout_of(&one), listed);
    assert_eq!(String::from_utf8_lossy(&one.stderr), "");
    assert!(none.status.success(), "{none:?}");
    assert_eq!(stdout_of(&none), "");
    let said = format!("No notes from {0} to {0}.\n", heading(before));
    assert_eq!(String::from_utf8_lossy(&none.stderr), said);
}

/// `show` asks for the note of the event it shows, by the event's number: the note here is
/// the profile's first, `k1`, on an event whose number is not 1.
#[cfg(debug_assertions)]
#[tokio::test]
async fn show_reads_the_note_of_the_event_it_shows() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    let events = vec![
        all_day("offsite", "Offsite", day(1)),
        all_day("retro", "Retro", day(1)),
    ];
    let server = google(events).await;
    synced(&dir, &server);
    let listed = agenda(&dir, &server, day(1), 1);
    let [offsite, retro] = [id_of(&listed, "Offsite"), id_of(&listed, "Retro")];
    let (with_note, bare) = if offsite == "1" {
        (retro, offsite)
    } else {
        (offsite, retro)
    };
    assert_ne!(with_note, "1", "{listed}");
    let text = "Bring the sheet.\n\tAnd the pens.";
    noted(&dir, &server, &with_note, text);
    let first_note = stdout_of(&calendar(&dir, &server, &["note", "k1", "--print"]));
    let printed = format!("{text}\n");
    assert_eq!(first_note, printed, "the profile's first note is k1");

    let (shown, other) = (
        calendar(&dir, &server, &["show", &with_note]),
        calendar(&dir, &server, &["show", &bare]),
    );

    assert!(shown.status.success(), "{shown:?}");
    let tail = format!("\n\nYour note:\n{text}\n\n#{with_note}\n");
    assert!(stdout_of(&shown).ends_with(&tail), "{}", stdout_of(&shown));
    assert!(other.status.success(), "{other:?}");
    assert!(!stdout_of(&other).contains("Your note:"), "{other:?}");
}

/// `notes` refuses a `--from` that is not a day, or whose span runs past the dates Rail
/// handles, before any daemon starts: exit 1 and nothing on stdout. Each case has its own
/// profile, and every case is checked before the test fails, so each says what it got.
#[test]
fn notes_refuses_a_bad_from_before_any_daemon_starts() {
    let cases = [
        ("nope", "not a day: nope"),
        ("9999-12-31", "the days run past the dates Rail handles"),
    ];
    let mut wrong = Vec::new();

    for (from, words) in cases {
        let dir = tempfile::tempdir().unwrap();
        let _daemon = StopsDaemon(&dir);
        write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
        let args = ["calendar", "notes", "--from", from];
        let out = bounded(rail_cmd(&dir).env("TZ", ZONE).args(args));
        let said = String::from_utf8_lossy(&out.stderr).contains(words);
        if out.status.code() != Some(1) || !out.stdout.is_empty() || !said {
            wrong.push(format!("--from {from}: {out:?}"));
        }
        if dir.path().join("run").join("rail.sock").exists() {
            wrong.push(format!("--from {from} started the daemon"));
        }
    }

    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Agenda and show need the system zone's IANA name, for the daemon reads the days in it.
#[test]
fn agenda_and_show_without_a_named_time_zone_say_to_set_tz() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, &format!("{WORK_FILE_BACKEND}calendar = true\n"));
    for args in [&["agenda"][..], &["show", "1"]] {
        let out = bounded(
            rail_cmd(&dir)
                .env("TZ", POSIX_RULE)
                .arg("calendar")
                .args(args),
        );
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("TZ=America/Los_Angeles"), "{stderr}");
    }
}

/// With no calendar to read, list and agenda say how to turn one on and exit 0; naming an
/// account whose calendar is off is the daemon's `NotFound` with its hint.
#[test]
fn with_no_calendar_on_list_and_agenda_say_how_to_turn_one_on() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    let note = "No calendars to show. Turn an account's calendar on with rail calendar enable \
                <account>; one just turned on shows after its first sync.\n";
    for args in [&["list"][..], &["agenda"]] {
        let out = bounded(rail_cmd(&dir).env("TZ", ZONE).arg("calendar").args(args));
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert_eq!(stdout_of(&out), "", "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), note, "{args:?}");
    }
    let named = bounded(rail_cmd(&dir).args(["calendar", "list", "--account", "work"]));
    assert_eq!(named.status.code(), Some(1), "{named:?}");
    let stderr = String::from_utf8_lossy(&named.stderr);
    assert!(
        stderr.contains("the calendar of \"work\" is off"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint: run `rail calendar enable work`"),
        "{stderr}"
    );
}

/// With no calendar on, `agenda` says so before it works out its days or asks for notes, so a
/// span past the dates Rail handles is never reached.
#[test]
fn with_no_calendar_on_agenda_says_so_before_it_reads_the_days() {
    let dir = tempfile::tempdir().unwrap();
    let _daemon = StopsDaemon(&dir);
    write_config(&dir, WORK_FILE_BACKEND);
    let note = "No calendars to show. Turn an account's calendar on with rail calendar enable \
                <account>; one just turned on shows after its first sync.\n";

    let args = ["calendar", "agenda", "--from", "9999-12-31"];
    let out = bounded(rail_cmd(&dir).env("TZ", ZONE).args(args));

    assert!(out.status.success(), "{out:?}");
    assert_eq!(stdout_of(&out), "");
    assert_eq!(String::from_utf8_lossy(&out.stderr), note);
}
