//! What an invitation's rows say of the stored event an answer goes to, and of an organizer the
//! receiving server did not vouch for: the stored summary and time where they read otherwise
//! than the email's, wrapped whole, and the warning.

use rail_core::calendar::invitation::InviteMethod;
use rail_core::ops::{InvitationAnswer, InvitationStart, InvitationWarning};
use rail_core::store::invitation_view::InvitationView;

use super::super::AnswerHint;
use super::super::lines::{ReaderLine, Tone};
use super::tests::{
    KEY_HINT, MEETING_SECS, STARTS, WIDE, hinted, invitation_lines, request, rows, text,
};
use crate::tui::text::width;

/// The reader's sentence under an organizer the receiving server did not vouch for.
const UNVERIFIED: &str = "The organizer's address was not verified by the receiving server; \
                          check the meeting before answering.";
/// An hour after the invitation's start.
const MOVED: i64 = STARTS + 3_600;
/// Fri 10 Oct 2025 23:30 UTC: a stored meeting an hour long from then crosses midnight.
const LATE: i64 = STARTS + 35_400;
const HOUR_SECS: i64 = 3_600;
/// The reader pane's width in the wide layout (150 columns).
const READER_PANE: u16 = 66;

fn timed(starts_at: i64) -> InvitationStart {
    InvitationStart::Timed {
        starts_at,
        ends_at: starts_at + MEETING_SECS,
    }
}

/// Budget sync with a stored event called `summary` at `starts_at`, which waits for an answer.
fn linked(summary: &str, starts_at: i64) -> InvitationView {
    InvitationView {
        answer: InvitationAnswer::NeedsReply,
        event: Some(5),
        event_summary: Some(text(summary)),
        event_starts: Some(timed(starts_at)),
        email_to: None,
        ..request()
    }
}

/// The rows from the organizer's on, before the answer.
fn organizer_rows(view: InvitationView, cols: u16) -> Vec<String> {
    let rows = rows(view, Some(KEY_HINT), cols);
    let first = rows
        .iter()
        .position(|r| r.starts_with("Organizer:"))
        .unwrap();
    let end = (rows.iter().position(|r| r.starts_with("Your answer:"))).unwrap_or(rows.len() - 1);
    rows[first + 1..end].to_vec()
}

/// The rows naming the stored event at `cols`, up to the organizer's.
fn calendar_rows(view: InvitationView, cols: u16) -> Vec<String> {
    let rows = rows(view, Some(KEY_HINT), cols);
    let named = |r: &String| r.starts_with("On your calendar:");
    let first = rows.iter().position(named).unwrap_or(rows.len());
    let end = (rows.iter().position(|r| r.starts_with("Organizer:"))).unwrap_or(rows.len());
    rows[first..end].to_vec()
}

#[test]
fn a_stored_event_that_reads_otherwise_is_named_under_the_when_row() {
    assert_eq!(
        rows(linked("Q3 budget review", MOVED), Some(KEY_HINT), WIDE),
        [
            "Invitation: Budget sync",
            "When: Fri 10 Oct 2025, 13:40 to 14:10",
            "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  Q3 budget review",
            "Organizer: sam@example.com",
            "Your answer: needs reply (y answers)",
            "",
        ]
    );
}

#[test]
fn a_stored_event_named_and_timed_as_the_email_is_not_named() {
    let rows = rows(linked("Budget sync", STARTS), Some(KEY_HINT), WIDE);
    assert!(
        rows.iter().all(|r| !r.starts_with("On your calendar")),
        "{rows:#?}"
    );
}

#[test]
fn another_time_alone_names_the_stored_event() {
    let rows = rows(linked("Budget sync", MOVED), Some(KEY_HINT), WIDE);
    let row = "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  Budget sync";
    assert_eq!(rows[2], row);
}

#[test]
fn a_recurring_invitation_compares_summaries_and_leaves_the_time_out() {
    let same = InvitationView {
        recurring: true,
        ..linked("Budget sync", MOVED)
    };
    let rows_same = rows(same, Some(KEY_HINT), WIDE);
    assert!(rows_same.iter().all(|r| !r.starts_with("On your calendar")));
    let renamed = InvitationView {
        recurring: true,
        ..linked("Q3 budget review", MOVED)
    };
    let rows = rows(renamed, Some(KEY_HINT), WIDE);
    assert_eq!(rows[2], "On your calendar: Q3 budget review (repeats)");
}

#[test]
fn titles_that_part_late_are_shown_whole_with_no_note() {
    let view = InvitationView {
        summary: text("Budget sync for the whole platform team, part one"),
        ..linked("Budget sync for the whole platform team, part two", MOVED)
    };
    let rows = rows(view, Some(KEY_HINT), 90);
    assert_eq!(
        rows[2..5],
        [
            "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  Budget sync for the whole platform",
            "team, part two",
            "Organizer: sam@example.com",
        ]
    );
    let noted = |r: &String| r.contains("the title differs");
    assert!(!rows.iter().any(noted), "{rows:#?}");
}

#[test]
fn a_stored_meeting_across_midnight_keeps_its_whole_title_in_the_wide_reader_pane() {
    let view = InvitationView {
        event_starts: Some(InvitationStart::Timed {
            starts_at: LATE,
            ends_at: LATE + HOUR_SECS,
        }),
        ..linked("Q3 budget\u{1b} review", MOVED)
    };
    assert_eq!(
        calendar_rows(view, READER_PANE),
        [
            "On your calendar: Fri 10 Oct 2025, 23:30 to Sat 11 Oct 2025, 00:30",
            "Q3 budget\\u{1b} review",
        ]
    );
}

#[test]
fn a_stored_all_day_event_over_days_keeps_its_whole_title_in_the_wide_reader_pane() {
    let view = InvitationView {
        event_starts: Some(InvitationStart::AllDay {
            start_date: "2025-10-11".into(),
            end_date: "2025-10-14".into(),
        }),
        ..linked("Q3 budget\u{1b} review", MOVED)
    };
    assert_eq!(
        calendar_rows(view, READER_PANE),
        [
            "On your calendar: Sat 11 Oct 2025 to Mon 13 Oct 2025, all day  Q3",
            "budget\\u{1b} review",
        ]
    );
}

#[test]
fn an_untitled_stored_event_reads_no_title_timed_and_repeating() {
    let timed = calendar_rows(linked("", MOVED), WIDE);
    let words = "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10  (no title)";
    assert_eq!(timed, [words]);
    let repeating = InvitationView {
        recurring: true,
        ..linked("", MOVED)
    };
    let shown = calendar_rows(repeating, WIDE);
    assert_eq!(shown, ["On your calendar: (no title) (repeats)"]);
}

#[test]
fn a_cancel_or_a_replaced_request_names_no_stored_event() {
    let cancel = InvitationView {
        method: InviteMethod::Cancel,
        ..linked("Q3 budget review", MOVED)
    };
    let replaced = InvitationView {
        outdated: true,
        ..linked("Q3 budget review", MOVED)
    };
    for view in [cancel, replaced] {
        let rows = rows(view, Some(KEY_HINT), WIDE);
        assert!(
            rows.iter().all(|r| !r.starts_with("On your calendar")),
            "{rows:#?}"
        );
    }
}

#[test]
fn the_stored_summary_is_escaped() {
    let rows = rows(linked("Q3\u{1b}[2J review", MOVED), Some(KEY_HINT), WIDE);
    assert!(rows[2].ends_with("  Q3\\u{1b}[2J review"), "{rows:#?}");
}

#[test]
fn an_unverified_organizer_is_warned_of_whole_under_its_row_on_every_invitation() {
    let unverified = |view: InvitationView| InvitationView {
        organizer_unverified: true,
        ..view
    };
    let cancel = InvitationView {
        method: InviteMethod::Cancel,
        ..request()
    };
    let views = [request(), cancel, linked("Q3 budget review", MOVED)];
    for (view, cols) in views.into_iter().flat_map(|v| [(v.clone(), 90), (v, 40)]) {
        let shown = organizer_rows(unverified(view), cols);
        assert!(shown.len() > 1, "{shown:#?}");
        assert!(
            shown
                .iter()
                .all(|r| width(r) <= usize::from(cols) && !r.contains('…'))
        );
        assert_eq!(shown.join(" "), UNVERIFIED, "{cols}");
    }
    assert!(
        organizer_rows(request(), 90).is_empty(),
        "a verified organizer: none"
    );
}

/// With the stored event named and the warning shown, every row fits the narrowest widths. The
/// stored title is wrapped, never cut: at 51 and 52 columns the break falls in the gap after the
/// time and the title starts the next row, and at 66 (the wide layout's reader pane) it breaks
/// after its second word.
#[test]
fn the_stored_event_and_the_warning_fit_the_narrowest_widths() {
    let view = InvitationView {
        organizer_unverified: true,
        ..linked("Q3 budget review", MOVED)
    };
    for cols in [0, 1, 2, 20, 40, 51, 52, 66] {
        let rows = rows(view.clone(), Some(KEY_HINT), cols);
        let most = usize::from(cols.max(1));
        assert!(rows.iter().all(|r| width(r) <= most), "{cols}: {rows:#?}");
    }
    let when = "On your calendar: Fri 10 Oct 2025, 14:40 to 15:10";
    for cols in [51, 52] {
        let stored = calendar_rows(view.clone(), cols);
        assert_eq!(stored, [when, "Q3 budget review"], "{cols}");
    }
    let stored = calendar_rows(view.clone(), READER_PANE);
    assert_eq!(stored, [format!("{when}  Q3 budget"), "review".to_string()]);
}

fn tones(line: &ReaderLine) -> Vec<Tone> {
    line.segments().iter().map(|(_, tone)| *tone).collect()
}

/// Under the bold summary every row is muted: the stored event, the unverified sentence and
/// the warning among them, wrapped or not; a cancel's title is bold the same way.
#[test]
fn the_stored_event_and_both_warnings_are_muted_like_every_row_under_the_title() {
    let view = InvitationView {
        organizer_unverified: true,
        warning: Some(InvitationWarning::NotListed),
        ..linked("Q3 budget review", MOVED)
    };
    let reader = hinted(view, Some(AnswerHint::Key(KEY_HINT.to_string())));
    let lines = invitation_lines(&reader, 40);
    let joined = (lines.iter().map(ReaderLine::text))
        .collect::<Vec<_>>()
        .join(" ");
    for shown in [
        "On your calendar:",
        UNVERIFIED,
        "You were invited through a group",
    ] {
        assert!(joined.contains(shown), "{shown}: {joined}");
    }
    let (title, rest) = lines.split_first().expect("the title row");
    assert_eq!(tones(title), [Tone::Muted, Tone::Strong]);
    let (blank, under) = rest.split_last().expect("the blank row");
    assert!(blank.segments().is_empty(), "{blank:?}");
    for line in under {
        assert_eq!(tones(line), [Tone::Muted], "{line:?}");
    }
    let cancel = InvitationView {
        method: InviteMethod::Cancel,
        ..request()
    };
    let lines = invitation_lines(&hinted(cancel, None), WIDE);
    assert_eq!(tones(&lines[0]), [Tone::Muted, Tone::Strong]);
}
