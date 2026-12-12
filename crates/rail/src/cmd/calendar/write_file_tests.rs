//! What the event file holds as the write commands open it, and how its save is read back:
//! the folder swept first, the template and a meeting offered where the calendar makes one,
//! the session's zone, the guests, a file saved as it was written in other line ends or in bytes
//! that are not UTF-8, the template kept with its title filled in, a new event's repeat, and
//! standard input or a file past what a request can carry.

use std::fs::{File, read_dir, read_to_string, write};
use std::path::Path;
use std::time::{Duration, SystemTime};

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rail_core::calendar::model::{Response, Role};
use rail_core::daemon::MAX_FRAME_BYTES;
use rail_core::ops::{AttendeeInfo, Untrusted, WriteKind, WriteState};
use rail_core::paths::create_private_dir;
use serde_json::{Value, json};

use super::tests::{
    LUNCH, QUEUED_16, Scripted, ZONE, calendar, changes, leaves_it, listed, no_editor, queued, ran,
    retro, shown, writes,
};
use crate::cmd::calendar::write::tests::{change, listing};
use crate::tui::event_file::UNCHANGED;

const HOUR: u64 = 60 * 60;
/// Monday 2030-01-07 from 12:00 to 12:30 in `ZONE`, as Unix seconds.
const NOON: i64 = 1_894_046_400;
const HALF_PAST: i64 = 1_894_048_200;

/// An editor that keeps what its file held in `opened` and saves nothing.
fn reads(opened: &mut String) -> impl FnMut(&Path) -> Result<i32, String> + '_ {
    |path| {
        *opened = read_to_string(path).unwrap();
        Ok(0)
    }
}

/// Today in `zone`.
fn today(zone: &str) -> Date {
    Timestamp::now()
        .to_zoned_datetime(TimeZone::get(zone).unwrap())
        .date()
}

/// `address`, a required guest who accepted.
fn guest(address: &str) -> AttendeeInfo {
    AttendeeInfo {
        address: Untrusted::new(address.to_string()),
        name: None,
        role: Role::Required,
        response: Response::Accepted,
    }
}

/// Before it writes its own file, `new` deletes the files a day old: one an hour old stays.
#[tokio::test]
async fn new_in_the_editor_first_deletes_event_files_a_day_old() {
    let (daemon, now) = (
        Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)])),
        SystemTime::now(),
    );

    let ran = ran(&daemon, "", &mut leaves_it(), async |s| {
        create_private_dir(&s.events).unwrap();
        for (name, hours) in [("old.txt", 25), ("fresh.txt", 1)] {
            let file = File::create(s.events.join(name)).unwrap();
            file.set_modified(now - Duration::from_secs(hours * HOUR))
                .unwrap();
        }
        let result = s.new_event(None, None).await;
        let entries = read_dir(&s.events).unwrap();
        let names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["fresh.txt"]);
        result
    })
    .await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
}

/// `new` opens today's template in the session's zone, with `Meeting: no` only on a calendar
/// that makes meetings. At any hour one of the two zones is on another day than UTC.
#[tokio::test]
async fn new_offers_a_meeting_only_where_the_calendar_makes_one_on_todays_date() {
    let (ahead, behind) = ("Pacific/Kiritimati", "Pacific/Pago_Pago");
    let cases = [
        (Some(true), true, ahead),
        (Some(false), false, behind),
        (None, false, ahead),
    ];
    for (can_meet, offered, zone) in cases {
        let mut team = calendar(2, "Team", true);
        team.can_meet = can_meet;
        let daemon = Scripted::default().then("calendar.list", listed(vec![team]));
        let mut opened = String::new();

        let before = today(zone);
        let ran = ran(&daemon, "", &mut reads(&mut opened), async |s| {
            (s.zone, s.zone_name) = (TimeZone::get(zone).unwrap(), zone.to_string());
            s.new_event(None, None).await
        })
        .await;
        let after = today(zone);

        assert!(ran.result.is_ok(), "{:?}", ran.result);
        assert_eq!(opened.contains("\nMeeting: no\n"), offered, "{opened}");
        assert_eq!(opened.contains("Meeting:"), offered, "{opened}");
        let starts = |day: Date| opened.contains(&format!("\nStart: {day} "));
        assert!(starts(before) || starts(after), "{opened}");
    }
}

/// `edit` offers `Meeting: no` only on a calendar that makes meetings, and lists every guest but
/// the account itself; saved as it opened, nothing is saved.
#[tokio::test]
async fn edit_offers_a_meeting_where_the_calendar_makes_one_and_leaves_the_account_out() {
    let mut detail = retro(false);
    detail.attendees = vec![guest("me@example.com"), guest("ann@example.com")];
    for (can_meet, offered) in [(Some(true), true), (Some(false), false)] {
        let mut team = calendar(2, "Team", true);
        team.can_meet = can_meet;
        let daemon = Scripted::default()
            .then("calendar.event", shown(&detail))
            .then("calendar.list", listed(vec![team]));
        let mut opened = String::new();

        let ran = ran(&daemon, "", &mut reads(&mut opened), async |s| {
            s.edit_event(12, false).await
        })
        .await;

        assert_eq!((ran.out.as_str(), ran.err), ("", format!("{UNCHANGED}\n")));
        assert_eq!(opened.contains("\nMeeting: no\n"), offered, "{opened}");
        assert_eq!(opened.contains("Meeting:"), offered, "{opened}");
        assert!(opened.contains("\nGuests: ann@example.com\n"), "{opened}");
    }
}

/// What an editor that only reworks its file's text does to the text.
type Rework = fn(&str) -> String;

/// The text with CRLF line ends.
fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// The text without its trailing newlines.
fn trimmed(text: &str) -> String {
    text.trim_end_matches('\n').to_string()
}

/// A file saved in CRLF line ends, or without its trailing newlines, is the text first written:
/// `new` adds nothing, and a waiting new event opened again saves nothing.
#[tokio::test]
async fn a_file_saved_with_crlf_or_no_trailing_newline_is_left_as_written() {
    let reworks: [Rework; 2] = [crlf, trimmed];
    for rework in reworks {
        let mut editor = |path: &Path| -> Result<i32, String> {
            let text = read_to_string(path).unwrap();
            write(path, rework(&text)).unwrap();
            Ok(0)
        };
        let team = || listed(vec![calendar(2, "Team", true)]);
        let fresh = Scripted::default().then("calendar.list", team());
        let waiting = Scripted::default()
            .then(
                "calendar.writes",
                listing(WriteKind::Create, WriteState::Queued),
            )
            .then(
                "calendar.change",
                change(WriteKind::Create, None, Some(LUNCH), None),
            )
            .then("calendar.list", team());

        let new = ran(&fresh, "", &mut editor, async |s| {
            s.new_event(None, None).await
        })
        .await;
        let again = ran(&waiting, "", &mut editor, async |s| s.edit_change(12).await).await;

        assert_eq!(new.err, "Nothing written, so no event was added.\n");
        assert_eq!(again.err, format!("{UNCHANGED}\n"));
        assert_eq!(fresh.asked(), ["calendar.list"]);
        let reopened = ["calendar.writes", "calendar.change", "calendar.list"];
        assert_eq!(waiting.asked(), reopened);
    }
}

/// The session's zone is the file's: a new event's times are read in it, and an edit's file
/// shows the event's times in it.
#[tokio::test]
async fn the_file_is_read_and_written_in_the_sessions_zone() {
    let team = || listed(vec![calendar(2, "Team", true)]);
    let fresh = Scripted::default()
        .then("calendar.list", team())
        .then("calendar.create", queued(16));
    let shown_retro = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", team());
    let mut opened = String::new();

    let new = ran(&fresh, "y\n", &mut writes(LUNCH, 0), async |s| {
        s.new_event(None, None).await
    })
    .await;
    let edit = ran(&shown_retro, "", &mut reads(&mut opened), async |s| {
        s.edit_event(12, false).await
    })
    .await;

    assert!(new.result.is_ok(), "{:?}", new.result);
    assert!(edit.result.is_ok(), "{:?}", edit.result);
    let sent = fresh.request("calendar.create");
    let times = json!({"kind": "timed", "starts_at": NOON, "ends_at": HALF_PAST});
    assert_eq!(sent["zone"], json!(ZONE));
    assert_eq!(sent["draft"]["times"], times);
    let when = "\nStart: 2030-01-07 12:00\nEnd: 2030-01-07 12:30\n";
    assert!(opened.contains(when), "{opened}");
}

/// The review says how many guests a save emails: a new event's, and a guest an edit adds.
#[tokio::test]
async fn the_review_says_how_many_guests_a_save_emails() {
    let invited = "Title: Lunch\nStart: 2030-01-07 12:00\nEnd: 2030-01-07 12:30\nGuests: \
                   ann@example.com\n";
    let fresh = Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]));
    let shown_retro = Scripted::default()
        .then("calendar.event", shown(&retro(false)))
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]));

    let new = ran(&fresh, "n\n", &mut writes(invited, 0), async |s| {
        s.new_event(None, None).await
    })
    .await;
    let mut adds_ann = changes("Guests:", "Guests: ann@example.com");
    let edit = ran(&shown_retro, "n\n", &mut adds_ann, async |s| {
        s.edit_event(12, false).await
    })
    .await;

    let emails = "\n\nSaving emails an invitation to 1 guest.\nSave? [y/N] ";
    assert!(new.out.ends_with(emails), "{}", new.out);
    let sends = "\n\nSaving sends the change to 1 guest.\nSave? [y/N] ";
    assert!(edit.out.ends_with(sends), "{}", edit.out);
}

/// A file saved in bytes that are not UTF-8 is a mistake to fix, not a file that is gone: Rail
/// asks to edit it again, and a no saves nothing.
#[tokio::test]
async fn a_file_that_is_not_utf8_asks_to_edit_it_again() {
    let daemon = Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]));
    let mut runs = 0;
    let mut garbles = |path: &Path| -> Result<i32, String> {
        runs += 1;
        write(path, b"Title: \xff\xfe\n").unwrap();
        Ok(0)
    };

    let ran = ran(&daemon, "n\n", &mut garbles, async |s| {
        s.new_event(None, None).await
    })
    .await;

    assert!(ran.out.ends_with("\nEdit again? [y/N] "), "{}", ran.out);
    assert_eq!(ran.error(), "nothing was saved");
    assert_eq!(runs, 1);
    assert_eq!(daemon.asked(), ["calendar.list"]);
    let before = ran.out.split("Edit again?").next().unwrap_or_default();
    let why = before.contains("could not read the event file back: ");
    assert!(why, "{}", ran.out);
}

/// `new` with the template kept and only its title filled in, as one edits it, adds the event:
/// the template's `Repeat: no` is a new event's own, so the draft repeats nothing.
#[tokio::test]
async fn new_with_the_template_kept_and_its_title_filled_in_adds_the_event() {
    let daemon = Scripted::default()
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.create", queued(16));
    let mut titles = |path: &Path| -> Result<i32, String> {
        let text = read_to_string(path).unwrap();
        write(path, text.replacen("Title:\n", "Title: Lunch\n", 1)).unwrap();
        Ok(0)
    };

    let ran = ran(&daemon, "y\n", &mut titles, async |s| {
        s.new_event(None, None).await
    })
    .await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    let review = "Calendar: Team (work)\nTitle: Lunch\nStart: ";
    assert!(ran.out.starts_with(review), "{}", ran.out);
    let added = format!("\nSave? [y/N] Added \"Lunch\" to Team (work). {QUEUED_16}\n");
    assert!(ran.out.ends_with(&added), "{}", ran.out);
    assert_eq!(daemon.asked(), ["calendar.list", "calendar.create"]);
    let sent = daemon.request("calendar.create");
    assert_eq!(sent["draft"]["repeat"], Value::Null);
}

/// `new --file -` takes a repeat rule, as a new event may repeat: the draft carries it.
#[tokio::test]
async fn new_from_standard_input_sends_its_repeat_rule() {
    let weekly = format!("{LUNCH}Repeat: weekly\n");
    let daemon = Scripted::default()
        .then("calendar.list", listed(vec![calendar(2, "Team", true)]))
        .then("calendar.create", queued(16));

    let ran = ran(&daemon, &weekly, &mut no_editor, async |s| {
        s.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    assert!(ran.result.is_ok(), "{:?}", ran.result);
    assert_eq!(daemon.asked(), ["calendar.list", "calendar.create"]);
    let repeat = json!({"every": "weekly", "end": {"kind": "never"}});
    assert_eq!(daemon.request("calendar.create")["draft"]["repeat"], repeat);
}

/// `new --file -` reads no more than a request could carry: a byte past it is refused before
/// any request, and input at the limit is read and judged as a file.
#[tokio::test]
async fn new_from_standard_input_longer_than_a_request_can_carry_is_refused() {
    let on_team =
        || Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]));
    let (long, full) = (on_team(), on_team());
    let (past, at) = ("a".repeat(MAX_FRAME_BYTES + 1), "a".repeat(MAX_FRAME_BYTES));

    let past = ran(&long, &past, &mut no_editor, async |s| {
        s.new_event(None, Some(Path::new("-"))).await
    })
    .await;
    let at = ran(&full, &at, &mut no_editor, async |s| {
        s.new_event(None, Some(Path::new("-"))).await
    })
    .await;

    let refused = "the event file is longer than 1024 KiB; nothing was saved";
    assert_eq!(past.error(), refused);
    assert_eq!(long.asked(), ["calendar.list"]);
    assert!(!at.error().contains("longer than"), "{}", at.error());
}

/// `new --file PATH` reads no more of the file than a request could carry: one a byte past it
/// is refused before any request.
#[tokio::test]
async fn new_from_a_file_longer_than_a_request_can_carry_is_refused() {
    let daemon = Scripted::default().then("calendar.list", listed(vec![calendar(2, "Team", true)]));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.txt");
    write(&path, "a".repeat(MAX_FRAME_BYTES + 1)).unwrap();

    let ran = ran(&daemon, "", &mut no_editor, async |s| {
        s.new_event(None, Some(&path)).await
    })
    .await;

    let refused = "the event file is longer than 1024 KiB; nothing was saved";
    assert_eq!(ran.error(), refused);
    assert_eq!(daemon.asked(), ["calendar.list"]);
}
