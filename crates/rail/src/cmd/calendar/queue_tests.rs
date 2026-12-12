//! What `rail calendar queue | undo | retry` print and refuse, and the dropped line of
//! `rail calendar disable`, from replies built here, in `America/Los_Angeles`.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rail_core::calendar::change::CREATE_GONE;
use rail_core::calendar::model::Answer;
use rail_core::config::AccountKind;
use rail_core::ops::{
    CalendarRetryResponse, CalendarUndoResponse, CalendarWritesResponse, QueuedWrite, RowToken,
    UNDO_DOUBT, Untrusted, WriteKind, WriteScope, WriteStart, WriteState,
};

use super::*;
use crate::tui::test_util::logged;

const MINUTE: i64 = 60;
const DAY: i64 = 86_400;
/// How long a change may wait unsent.
const WRITE_DAYS: i64 = 7;

fn los_angeles() -> TimeZone {
    TimeZone::get("America/Los_Angeles").unwrap()
}

/// `hour:minute` on `day` in Los Angeles.
fn local(day: &str, hour: i8, minute: i8) -> Timestamp {
    let date: jiff::civil::Date = day.parse().unwrap();
    date.at(hour, minute, 0, 0)
        .to_zoned_datetime(los_angeles())
        .unwrap()
        .timestamp()
}

/// The tests' now: Wednesday 8 October 2025, 09:00 in Los Angeles.
fn now() -> Timestamp {
    local("2025-10-08", 9, 0)
}

fn token(row: i64) -> RowToken {
    RowToken {
        row,
        client_token: format!("t{row}"),
    }
}

/// Work's accepted answer to "Budget sync" at 08:30 today, queued to send at 09:41.
fn answer(row: i64) -> QueuedWrite {
    QueuedWrite {
        row: token(row),
        account: "work".into(),
        kind: WriteKind::Respond,
        state: WriteState::Queued,
        scope: WriteScope::One,
        label: Untrusted::new("Budget sync".into()),
        starts: Some(WriteStart::Timed {
            starts_at: local("2025-10-08", 8, 30).as_second(),
        }),
        attempts: 0,
        not_before: local("2025-10-08", 9, 41).as_second(),
        expires_at: now().as_second() + WRITE_DAYS * DAY,
        last_error: None,
        answer: Some(Answer::Accepted),
        editable: false,
    }
}

fn reply(writes: Vec<QueuedWrite>, truncated: bool) -> CalendarWritesResponse {
    CalendarWritesResponse { writes, truncated }
}

/// The one line `write` gets.
fn line(write: QueuedWrite) -> String {
    let (lines, note) = queue_output(&reply(vec![write], false), &los_angeles(), now(), &[]);
    assert_eq!(note, None);
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines[0].clone()
}

#[test]
fn a_queued_change_names_its_row_account_kind_title_start_and_when_it_sends() {
    assert_eq!(
        line(answer(12)),
        "r12  work  answer: accepted  Budget sync  Wed 2025-10-08 08:30  queued, sends 09:41"
    );
}

#[test]
fn a_queued_change_says_when_it_sends_or_since_when_it_waits() {
    let at = |day: &str, hour, minute| local(day, hour, minute).as_second();
    let cases = [
        (
            at("2025-10-09", 10, 0),
            "queued, sends Thu 2025-10-09 10:00",
        ),
        (at("2025-10-08", 8, 5), "queued, waiting since 08:05"),
        (
            at("2025-10-06", 23, 50),
            "queued, waiting since Mon 2025-10-06 23:50",
        ),
        (now().as_second(), "queued, waiting since 09:00"),
        // Today in Los Angeles but tomorrow in UTC, and yesterday here but today in UTC.
        (at("2025-10-08", 18, 0), "queued, sends 18:00"),
        (
            at("2025-10-07", 20, 0),
            "queued, waiting since Tue 2025-10-07 20:00",
        ),
    ];
    for (not_before, state) in cases {
        let shown = line(QueuedWrite {
            not_before,
            ..answer(12)
        });
        assert!(shown.ends_with(&format!("  {state}")), "{shown}");
    }
}

#[test]
fn today_is_the_local_day_of_now_after_utc_has_moved_on() {
    let evening = local("2025-10-08", 20, 0);
    let write = QueuedWrite {
        not_before: local("2025-10-08", 21, 0).as_second(),
        ..answer(12)
    };
    let (lines, _) = queue_output(&reply(vec![write], false), &los_angeles(), evening, &[]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].ends_with("  queued, sends 21:00"), "{}", lines[0]);
}

#[test]
fn each_state_has_its_words_and_a_failure_its_error() {
    let with = |state, error: Option<&str>| QueuedWrite {
        state,
        last_error: error.map(|e| Untrusted::new(e.into())),
        ..answer(12)
    };
    let refused = "Google Calendar refused the request: HTTP 403";
    let long = "x".repeat(ERROR_CHARS * 2);
    let cut = format!("failed: {}…", "x".repeat(ERROR_CHARS - 1));
    let cases = [
        (with(WriteState::Failed, Some(&long)), cut.as_str()),
        (with(WriteState::Sending, None), "sending"),
        (with(WriteState::Sent, None), "sent"),
        (
            with(WriteState::Failed, Some(refused)),
            "failed: Google Calendar refused the request: HTTP 403",
        ),
        (with(WriteState::Failed, None), "failed"),
        (
            with(WriteState::Failed, Some("bad\u{1b}[2Jnews")),
            "failed: bad\\u{1b}[2Jnews",
        ),
    ];
    for (write, state) in cases {
        let shown = line(write);
        assert!(shown.ends_with(&format!("08:30  {state}")), "{shown}");
    }
}

#[test]
fn a_timed_start_has_its_day_and_time_an_all_day_one_its_day_and_none_no_column() {
    let all_day = QueuedWrite {
        starts: Some(WriteStart::AllDay {
            start_date: "2025-10-10".into(),
        }),
        ..answer(3)
    };
    assert_eq!(
        line(all_day),
        "r3  work  answer: accepted  Budget sync  Fri 2025-10-10  queued, sends 09:41"
    );
    let unknown = QueuedWrite {
        starts: None,
        ..answer(3)
    };
    assert_eq!(
        line(unknown),
        "r3  work  answer: accepted  Budget sync  queued, sends 09:41"
    );
}

#[test]
fn each_kind_has_its_words_and_a_series_says_so() {
    let kind = |kind, answer_given: Option<Answer>, scope| QueuedWrite {
        kind,
        answer: answer_given,
        scope,
        ..answer(5)
    };
    let cases = [
        (
            kind(WriteKind::Respond, Some(Answer::Tentative), WriteScope::One),
            "answer: tentative",
        ),
        (
            kind(
                WriteKind::Respond,
                Some(Answer::Declined),
                WriteScope::Series,
            ),
            "answer: declined (series)",
        ),
        (kind(WriteKind::Respond, None, WriteScope::One), "answer"),
        (kind(WriteKind::Create, None, WriteScope::One), "new event"),
        (
            kind(WriteKind::Update, None, WriteScope::Series),
            "changes (series)",
        ),
        (kind(WriteKind::Delete, None, WriteScope::One), "deletion"),
    ];
    for (write, words) in cases {
        let shown = line(write);
        assert!(
            shown.starts_with(&format!("r5  work  {words}  Budget sync  ")),
            "{shown}"
        );
    }
}

#[test]
fn titles_are_escaped_and_cut_and_a_blank_one_says_no_title() {
    let odd = QueuedWrite {
        label: Untrusted::new("Budget\u{1b}[31m\nsync".into()),
        ..answer(1)
    };
    assert!(
        line(odd).contains("  Budget\\u{1b}[31m\\nsync  "),
        "escaped"
    );
    let blank = QueuedWrite {
        label: Untrusted::new(String::new()),
        ..answer(1)
    };
    assert!(line(blank).contains("  (no title)  "));
    let long = QueuedWrite {
        label: Untrusted::new("x".repeat(500)),
        ..answer(1)
    };
    let cut = format!("  {}…  ", "x".repeat(SUMMARY_CHARS - 1));
    assert!(line(long).contains(&cut));
}

#[test]
fn a_cut_listing_ends_by_saying_more_wait_and_an_empty_one_is_a_note() {
    let (lines, note) = queue_output(
        &reply(vec![answer(1), answer(2)], true),
        &los_angeles(),
        now(),
        &[],
    );
    assert_eq!(note, None);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        lines[2],
        "More changes are waiting; use --account to see one account's."
    );
    let (lines, note) = queue_output(&reply(Vec::new(), false), &los_angeles(), now(), &[]);
    assert_eq!(lines, Vec::<String>::new());
    assert_eq!(note, Some("No calendar changes are waiting."));
}

#[test]
fn a_row_is_a_number_with_or_without_its_r() {
    assert_eq!(parse_row("12").unwrap(), 12);
    assert_eq!(parse_row("r12").unwrap(), 12);
    for bad in ["r", "x12", "-3", "", "R12", "r 12", "1.5"] {
        let error = parse_row(bad).unwrap_err().to_string();
        assert_eq!(error, format!("not a queued change: {bad}"));
    }
    let hidden = parse_row("r1\u{1b}[2J").unwrap_err().to_string();
    assert_eq!(hidden, "not a queued change: r1\\u{1b}[2J");
}

#[test]
fn rows_take_their_tokens_from_the_listing_and_an_unknown_one_stops_them_all() {
    let listing = [answer(12), answer(13)];
    assert_eq!(tokens(&listing, &[13, 12]).unwrap(), [token(13), token(12)]);
    let error = tokens(&listing, &[12, 99, 13]).unwrap_err().to_string();
    assert_eq!(error, "no queued change r99");
}

#[test]
fn an_undo_says_which_rows_it_took_back_and_which_were_too_late() {
    let answer = CalendarUndoResponse {
        undone: vec![12],
        too_late: vec![13],
        in_doubt: Vec::new(),
    };
    assert_eq!(
        undo_lines(&[12, 13], &answer),
        [
            "Took back r12.",
            "Too late to take back r13; it is being sent or was sent.",
        ]
    );
}

#[test]
fn an_undo_row_the_daemon_names_in_neither_list_was_too_late() {
    let answer = CalendarUndoResponse {
        undone: vec![12],
        too_late: Vec::new(),
        in_doubt: Vec::new(),
    };
    assert_eq!(
        undo_lines(&[14], &answer),
        ["Too late to take back r14; it is being sent or was sent."]
    );
}

#[test]
fn a_retry_says_it_sends_again_or_that_the_row_is_not_waiting() {
    let sent = CalendarRetryResponse { retried: true };
    assert_eq!(retry_line(12, &sent), "Sending r12 again.");
    let not = CalendarRetryResponse { retried: false };
    assert_eq!(retry_line(12, &not), "r12 is not waiting for a retry.");
}

#[test]
fn an_undo_of_a_new_event_an_earlier_try_may_have_added_warns_after_its_line() {
    let answer = CalendarUndoResponse {
        undone: vec![12, 13],
        too_late: vec![14],
        in_doubt: vec![12, 14],
    };
    assert_eq!(
        undo_lines(&[12, 13, 14], &answer),
        [
            "Took back r12.",
            UNDO_DOUBT,
            "Took back r13.",
            "Too late to take back r14; it is being sent or was sent.",
        ]
    );
}

/// Work's new event "Lunch", failed with `error` after a try Rail could not confirm.
fn unconfirmed(row: i64, error: &str) -> QueuedWrite {
    QueuedWrite {
        kind: WriteKind::Create,
        state: WriteState::Failed,
        label: Untrusted::new("Lunch".into()),
        last_error: Some(Untrusted::new(error.into())),
        answer: None,
        ..answer(row)
    }
}

#[test]
fn a_retry_of_a_new_event_rail_could_not_confirm_says_what_it_looks_for_first() {
    let kinds = |kind| [("work".to_string(), kind)];
    let (gmail, m365) = (kinds(AccountKind::Gmail), kinds(AccountKind::M365));
    let unsure = unconfirmed(12, "Google Calendar did not answer");
    let looks = |service: &str| {
        format!("Looking for r12 first; Rail sends it again if {service} does not have it.")
    };

    let google = Some(looks("Google Calendar"));
    assert_eq!(checking_line(&unsure, &gmail), google);
    assert_eq!(checking_line(&unsure, &m365), Some(looks("Microsoft 365")));
    let gone = unconfirmed(13, CREATE_GONE);
    let checking = Some("Checking r13 again.".to_string());
    assert_eq!(checking_line(&gone, &[]), checking);
    let editable = QueuedWrite {
        editable: true,
        ..unconfirmed(14, "x")
    };
    let queued = QueuedWrite {
        state: WriteState::Queued,
        ..unconfirmed(15, "x")
    };
    let update = QueuedWrite {
        kind: WriteKind::Update,
        ..unconfirmed(17, "x")
    };
    assert_eq!(checking_line(&unsure, &[]), None);
    let sent = CalendarRetryResponse { retried: true };
    let not = CalendarRetryResponse { retried: false };
    assert_eq!(Some(retried_line(&unsure, &sent, &gmail)), google);
    assert_eq!(retried_line(&unsure, &sent, &m365), looks("Microsoft 365"));
    let waiting = retried_line(&unsure, &not, &gmail);
    assert_eq!(waiting, "r12 is not waiting for a retry.");
    assert_eq!(retried_line(&update, &sent, &gmail), "Sending r17 again.");
    let settled = QueuedWrite {
        editable: true,
        ..gone
    };
    assert_eq!(retried_line(&settled, &sent, &[]), "Sending r13 again.");
    for plain in [editable, queued, answer(16), update] {
        assert_eq!(checking_line(&plain, &gmail), None, "r{}", plain.row.row);
    }
}

/// `write`'s `queue` line where `config.toml` names only `account`, of `kind`.
fn line_on(write: QueuedWrite, account: &str, kind: AccountKind) -> String {
    let kinds = [(account.to_string(), kind)];
    let (lines, _) = queue_output(&reply(vec![write], false), &los_angeles(), now(), &kinds);
    lines.concat()
}

#[test]
fn the_queue_line_of_a_new_event_in_doubt_says_rail_could_not_tell_whether_it_was_added() {
    let said = |service| format!("answer. Rail could not tell whether {service} added it.");
    let gmail = line_on(unconfirmed(12, "No answer."), "work", AccountKind::Gmail);
    assert!(gmail.ends_with(&said("Google Calendar")), "{gmail}");
    let m365 = line_on(unconfirmed(12, "No answer."), "work", AccountKind::M365);
    assert!(m365.ends_with(&said("Microsoft 365")), "{m365}");
    let editable = QueuedWrite {
        editable: true,
        ..unconfirmed(12, "No answer.")
    };
    let editable = line_on(editable, "work", AccountKind::Gmail);
    assert!(editable.ends_with("  failed: No answer."), "{editable}");
    let escaped = line_on(unconfirmed(12, "No\u{1b}[2J."), "work", AccountKind::Gmail);
    assert!(escaped.ends_with(&said("Google Calendar").replace("answer", "No\\u{1b}[2J")));
}

#[test]
fn a_new_event_in_doubt_on_an_account_rail_has_no_kind_for_reads_as_before() {
    let home = line_on(unconfirmed(12, "No answer."), "home", AccountKind::Gmail);
    assert!(home.ends_with("  failed: No answer."), "{home}");
}

/// Two accounts' kinds from `config.toml`; none, and nothing logged, from a missing or bad one.
#[test]
fn account_kinds_come_from_config_toml_and_a_missing_or_bad_one_gives_none() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::all_in(dir.path());
    let (missing, _) = logged(|| account_kinds(&paths));
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    let work = "[[accounts]]\nname = \"work\"\nkind = \"gmail\"\naddress = \"me@example.com\"\n\
                client_id = \"c\"\nclient_secret = \"s\"\n";
    std::fs::write(paths.config_file(), format!("{work}kind = \"other\"\n")).unwrap();
    let (bad, log) = logged(|| account_kinds(&paths));
    let corp = "\n[[accounts]]\nname = \"corp\"\nkind = \"m365\"\naddress = \"c@x.io\"\n\
                client_id = \"c\"\n";
    std::fs::write(paths.config_file(), format!("{work}{corp}")).unwrap();
    let both = vec![
        ("work".to_string(), AccountKind::Gmail),
        ("corp".to_string(), AccountKind::M365),
    ];
    assert_eq!((missing, bad), (Vec::new(), Vec::new()));
    assert_eq!(account_kinds(&paths), both);
    assert!(!log.contains("me@example.com"), "{log}");
}

#[test]
fn the_dropped_line_counts_one_change_or_many() {
    assert_eq!(dropped_line(1), "1 change not sent yet was dropped.");
    assert_eq!(dropped_line(3), "3 changes not sent yet were dropped.");
}

#[test]
fn a_minute_before_now_is_waiting_and_a_minute_after_sends() {
    let before = line(QueuedWrite {
        not_before: now().as_second() - MINUTE,
        ..answer(1)
    });
    assert!(before.ends_with("queued, waiting since 08:59"), "{before}");
    let after = line(QueuedWrite {
        not_before: now().as_second() + MINUTE,
        ..answer(1)
    });
    assert!(after.ends_with("queued, sends 09:01"), "{after}");
}
