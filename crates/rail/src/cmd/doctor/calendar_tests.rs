//! `render_sync`'s calendar line: one under the sync line of each account with its calendar
//! on, by the sync line's rules, with its changes waiting to be sent counted.

use super::*;

/// The sync line of `calendar_on`'s account.
const MAIL_LINE: &str =
    "ok   sync     work: idle, last success 2023-11-14 22:13 UTC (0 messages, 0 threads, 0 bodies)";

/// An account that synced its mail, with its calendar on and in `calendar`'s state.
fn calendar_on(name: &str, calendar: CalendarSyncStatus) -> AccountSyncStatus {
    let kind = rail_core::config::AccountKind::Gmail;
    let mut s = AccountSyncStatus::new(name, "me@example.com", kind);
    s.last_success_at = Some(1_700_000_000);
    s.calendar = Some(calendar);
    s
}

fn calendar_error(code: &str, class: ErrorClass, message: &str) -> SyncErrorInfo {
    SyncErrorInfo {
        code: code.into(),
        class: Some(class),
        message: message.into(),
        at: 1_700_000_000,
        detail: None,
    }
}

/// 05 #13: a calendar that synced is an ok line right under its account's sync line, with
/// its counts and when it last synced, the name escaped as the sync line's is.
#[test]
fn a_calendar_that_synced_is_an_ok_line_under_the_sync_line() {
    let synced = calendar_on(
        "work",
        CalendarSyncStatus {
            calendars: 4,
            events: 1212,
            last_success_at: Some(1_700_000_000),
            ..CalendarSyncStatus::default()
        },
    );
    let fresh = calendar_on(
        "h\u{1b}[2Jme",
        CalendarSyncStatus {
            calendars: 1,
            events: 1,
            ..CalendarSyncStatus::default()
        },
    );
    let (text, healthy) = render_sync(&[synced, fresh]);
    assert!(healthy, "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], MAIL_LINE);
    assert_eq!(
        lines[1],
        "ok   calendar work: 4 calendars, 1212 events, synced 2023-11-14 22:13 UTC"
    );
    assert_eq!(
        lines[3],
        "ok   calendar h\\u{1b}[2Jme: 1 calendar, 1 event, never synced"
    );
    assert_eq!(lines.len(), 4, "{text}");
}

/// 05 #13: a calendar that needs a login fails the check, and names `rail calendar enable`,
/// which checks that the calendar scopes were granted.
#[test]
fn a_calendar_that_needs_a_login_fails_the_check() {
    let refused = calendar_error("needs_auth", ErrorClass::Permanent, "needs a login");
    let s = calendar_on(
        "work",
        CalendarSyncStatus {
            needs_auth: true,
            last_error: Some(refused),
            ..CalendarSyncStatus::default()
        },
    );
    let (text, healthy) = render_sync(&[s]);
    assert!(!healthy, "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            MAIL_LINE,
            "FAIL calendar work: needs a login; run `rail calendar enable work`"
        ]
    );
}

/// 05 #13: a calendar error no retry is mending fails the check, as on the sync line; the
/// provider's text goes on the row under it. The same error while a pass runs warns.
#[test]
fn a_calendar_error_no_retry_mends_fails_the_check() {
    use rail_core::ops::Untrusted;
    let empty = "the provider listed no calendars; the stored ones are kept";
    let mut error = calendar_error("permanent", ErrorClass::Permanent, empty);
    error.detail = Some(Untrusted::new("{\"items\": []}".into()));
    let s = calendar_on(
        "work",
        CalendarSyncStatus {
            calendars: 2,
            events: 5,
            last_success_at: Some(1_699_990_000),
            last_error: Some(error),
            ..CalendarSyncStatus::default()
        },
    );
    let (text, healthy) = render_sync(std::slice::from_ref(&s));
    assert!(!healthy, "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[1],
        format!(
            "FAIL calendar work: 2 calendars, 5 events, synced 2023-11-14 19:26 UTC; last error 2023-11-14 22:13 UTC: {empty}"
        )
    );
    assert!(
        lines[2].starts_with("              from outside Rail"),
        "{text}"
    );
    let mut running = s;
    if let Some(calendar) = running.calendar.as_mut() {
        calendar.pass_running = true;
    }
    let (text, healthy) = render_sync(&[running]);
    assert!(healthy, "{text}");
    assert!(
        text.lines()
            .nth(1)
            .is_some_and(|l| l.starts_with("warn calendar work:"))
    );
}

/// 05 #13: a calendar error a retry may mend is a warning, and the check passes.
#[test]
fn a_calendar_error_that_may_mend_is_a_warning() {
    let down = "could not reach Google Calendar";
    let s = calendar_on(
        "work",
        CalendarSyncStatus {
            last_error: Some(calendar_error("transient", ErrorClass::Transient, down)),
            ..CalendarSyncStatus::default()
        },
    );
    let (text, healthy) = render_sync(&[s]);
    assert!(healthy, "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            MAIL_LINE,
            "warn calendar work: 0 calendars, 0 events, never synced; last error 2023-11-14 22:13 UTC: could not reach Google Calendar"
        ]
    );
}

/// 05 #13: an account with its calendar off has no calendar line.
#[test]
fn an_account_with_its_calendar_off_has_no_calendar_line() {
    let mut s = calendar_on("work", CalendarSyncStatus::default());
    s.calendar = None;
    let (text, healthy) = render_sync(&[s]);
    assert!(healthy, "{text}");
    assert_eq!(text, format!("{MAIL_LINE}\n"));
}

/// The changes waiting to be sent, after the stored counts: those being sent count as queued,
/// and each part shows only when it counts something.
#[test]
fn a_calendar_line_counts_the_changes_queued_and_failed() {
    let with = |writes| {
        calendar_on(
            "work",
            CalendarSyncStatus {
                calendars: 4,
                events: 1212,
                last_success_at: Some(1_700_000_000),
                writes,
                ..CalendarSyncStatus::default()
            },
        )
    };
    let depth = |queued, sending, failed| CalendarQueueDepth {
        queued,
        sending,
        failed,
    };
    let cases = [
        (depth(1, 1, 1), ", 2 queued, 1 failed"),
        (depth(2, 0, 0), ", 2 queued"),
        (depth(0, 0, 3), ", 3 failed"),
        (depth(0, 0, 0), ""),
    ];
    for (writes, counts) in cases {
        let (text, healthy) = render_sync(&[with(writes)]);
        assert!(healthy, "{text}");
        assert_eq!(
            text.lines().nth(1),
            Some(
                format!(
                    "ok   calendar work: 4 calendars, 1212 events{counts}, synced 2023-11-14 22:13 UTC"
                )
                .as_str()
            )
        );
    }
}

/// A calendar that needs a login counts its waiting changes before the advice.
#[test]
fn a_calendar_that_needs_a_login_counts_its_waiting_changes_before_the_advice() {
    let s = calendar_on(
        "work",
        CalendarSyncStatus {
            needs_auth: true,
            writes: CalendarQueueDepth {
                queued: 2,
                sending: 0,
                failed: 1,
            },
            ..CalendarSyncStatus::default()
        },
    );
    let (text, healthy) = render_sync(&[s]);
    assert!(!healthy, "{text}");
    assert_eq!(
        text.lines().nth(1),
        Some(
            "FAIL calendar work: needs a login, 2 queued, 1 failed; run `rail calendar enable work`"
        )
    );
}
