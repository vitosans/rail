//! An invitation's rows at the head of its open message, on the fixed clock (Fri 10 Oct 2025
//! 12:40 UTC): each row, each answer and mark, the hint, the widths, and outside text escaped.

use rail_core::calendar::invitation::InviteMethod;
use rail_core::calendar::model::Answer;
use rail_core::config::ThreadOrder;
use rail_core::ops::{
    AnsweredBy, InvitationAnswer, InvitationStart, InvitationWarning, RowToken, Untrusted,
    WriteKind, WriteMark, WriteState,
};
use rail_core::store::invitation_view::InvitationView;

use super::super::lines::{LineKind, ReaderLine, Tone};
use super::super::test_threads::{four, reader_of};
use super::super::{AnswerHint, Reader};
use crate::tui::text::width;

/// An hour after the fixed clock's now: Fri 10 Oct 2025 13:40 UTC.
pub(super) const STARTS: i64 = 1_760_103_600;
pub(super) const MEETING_SECS: i64 = 1_800;
/// The fixture's newest message, open.
const NEWEST: usize = 3;
/// The key the hint names.
pub(super) const KEY_HINT: &str = "y";
pub(super) const WIDE: u16 = 120;
const NOT_LISTED: &str = "You were invited through a group or another address. Rail can answer \
                          only if Google Calendar has this event.";
const NO_EVENT: &str = "Microsoft 365 has not put this invitation on your calendar. Rail may \
                        not be able to answer it.";

pub(super) fn text(value: &str) -> Untrusted<String> {
    Untrusted::new(value.to_string())
}

/// Budget sync, a request from sam@example.com for 13:40 to 14:10, no answer in Rail.
pub(super) fn request() -> InvitationView {
    InvitationView {
        method: InviteMethod::Request,
        summary: text("Budget sync"),
        when: Some(InvitationStart::Timed {
            starts_at: STARTS,
            ends_at: STARTS + MEETING_SECS,
        }),
        recurring: false,
        organizer: Some(text("sam@example.com")),
        organizer_unverified: false,
        outdated: false,
        answer: InvitationAnswer::NotRecorded,
        event: None,
        event_summary: None,
        event_starts: None,
        email_to: Some(text("sam@example.com")),
        warning: None,
    }
}

/// The four-message thread with `view` on its newest message, the hint naming the answer `key`.
fn reader(view: InvitationView, key: Option<&str>) -> Reader {
    hinted(view, key.map(|key| AnswerHint::Key(key.to_string())))
}

/// The four-message thread with `view` on its newest message and `hint`.
pub(super) fn hinted(view: InvitationView, hint: Option<AnswerHint>) -> Reader {
    let mut detail = four(0);
    detail.messages[NEWEST].invitation = Some(view);
    reader_of(detail, ThreadOrder::Oldest).with_answer_hint(hint)
}

/// The invitation's lines at `cols`.
pub(super) fn invitation_lines(reader: &Reader, cols: u16) -> Vec<ReaderLine> {
    let lines = reader.lines(cols);
    let invitation = |l: &&ReaderLine| matches!(l.kind, LineKind::Invitation { .. });
    lines.iter().filter(invitation).cloned().collect()
}

/// The invitation's rows at `cols`, the hint naming the answer `key`.
pub(super) fn rows(view: InvitationView, key: Option<&str>, cols: u16) -> Vec<String> {
    hinted_rows(view, key.map(|key| AnswerHint::Key(key.to_string())), cols)
}

/// The invitation's rows at `cols` with `hint`.
pub(super) fn hinted_rows(
    view: InvitationView,
    hint: Option<AnswerHint>,
    cols: u16,
) -> Vec<String> {
    let lines = invitation_lines(&hinted(view, hint), cols);
    lines.iter().map(|l| l.text().to_string()).collect()
}

/// The answer row of `view` with the key hint.
fn answer_row(view: InvitationView) -> String {
    let rows = rows(view, Some(KEY_HINT), WIDE);
    let answer = rows.into_iter().find(|r| r.starts_with("Your answer: "));
    answer.expect("a request has an answer row")
}

fn tones(line: &ReaderLine) -> Vec<Tone> {
    line.segments().iter().map(|(_, tone)| *tone).collect()
}

/// `answer` queued from the message, its row in `state`.
fn outbox(answer: Answer, state: WriteState) -> InvitationAnswer {
    let kind = WriteKind::Respond;
    let write = WriteMark {
        row: RowToken {
            row: 9,
            client_token: "t9".into(),
        },
        kind,
        state,
    };
    InvitationAnswer::Outbox { answer, write }
}

#[test]
fn a_request_heads_its_open_message_with_four_rows_and_a_blank_one() {
    let reader = reader(request(), Some(KEY_HINT));
    let lines = reader.lines(90);
    let first = lines
        .iter()
        .position(|l| matches!(l.kind, LineKind::Invitation { .. }))
        .expect("the invitation's rows are drawn");
    let shown: Vec<&str> = lines[first..first + 5]
        .iter()
        .map(ReaderLine::text)
        .collect();
    assert_eq!(
        shown,
        [
            "Invitation: Budget sync",
            "When: Fri 10 Oct 2025, 13:40 to 14:10",
            "Organizer: sam@example.com",
            "Your answer: none in Rail yet (y answers)",
            "",
        ]
    );
    let kind = LineKind::Invitation { message: NEWEST };
    assert!(lines[first..first + 5].iter().all(|l| l.kind == kind));
    assert_eq!(
        lines[first - 1].kind,
        LineKind::Gap,
        "after the message's gap"
    );
    assert_eq!(lines[first + 5].text(), "Thursday works.", "then the body");
    assert_eq!(tones(&lines[first]), [Tone::Muted, Tone::Strong]);
    for line in &lines[first + 1..first + 4] {
        assert_eq!(tones(line), [Tone::Muted], "{line:?}");
    }
    assert_eq!(lines[first + 4].segments(), []);
}

#[test]
fn an_untitled_invitation_reads_no_title() {
    let view = InvitationView {
        summary: text(""),
        ..request()
    };
    assert_eq!(rows(view, Some(KEY_HINT), 90)[0], "Invitation: (no title)");
}

#[test]
fn a_message_without_an_invitation_has_no_rows() {
    let reader = reader_of(four(0), ThreadOrder::Oldest);
    assert_eq!(invitation_lines(&reader, 90), []);
}

#[test]
fn each_answer_and_mark_reads_its_words() {
    use Answer::{Accepted, Declined, Tentative};
    use InvitationAnswer::{NeedsReply, NotRecorded};
    use WriteState::{Failed, Queued, Sending, Sent};
    let by_mail = |answer| InvitationAnswer::Answered {
        answer,
        by: AnsweredBy::Mail,
    };
    let by_calendar = |answer| InvitationAnswer::Answered {
        answer,
        by: AnsweredBy::Calendar,
    };
    let failed = "declined (not sent, see :errors in the calendar)";
    let answers = [
        (NotRecorded, "none in Rail yet (y answers)"),
        (NeedsReply, "needs reply (y answers)"),
        (outbox(Accepted, Queued), "accepted (queued)"),
        (outbox(Tentative, Sending), "answered tentative (sending)"),
        (outbox(Declined, Failed), failed),
        (outbox(Accepted, Sent), "accepted"),
        (by_mail(Accepted), "accepted (emailed)"),
        (by_calendar(Declined), "declined"),
    ];
    for (answer, words) in answers {
        let view = InvitationView {
            answer,
            ..request()
        };
        assert_eq!(answer_row(view), format!("Your answer: {words}"));
    }
}

#[test]
fn an_outdated_request_was_replaced_and_names_no_key() {
    let view = InvitationView {
        outdated: true,
        answer: InvitationAnswer::NeedsReply,
        ..request()
    };
    assert_eq!(
        answer_row(view),
        "Your answer: replaced by a newer invitation"
    );
}

#[test]
fn a_cancelled_invitation_has_no_answer_row() {
    let view = InvitationView {
        method: InviteMethod::Cancel,
        warning: Some(InvitationWarning::NotListed),
        ..request()
    };
    assert_eq!(
        rows(view, Some(KEY_HINT), 90),
        [
            "Cancelled: Budget sync",
            "When: Fri 10 Oct 2025, 13:40 to 14:10",
            "Organizer: sam@example.com",
            "",
        ]
    );
}

#[test]
fn the_hint_says_when_the_accounts_calendar_is_off_and_is_left_out_with_no_key() {
    let off = hinted_rows(request(), Some(AnswerHint::CalendarOff("work".into())), 90);
    assert_eq!(
        off[3],
        "Your answer: none in Rail yet (calendar off for work)"
    );
    let unbound = InvitationView {
        answer: InvitationAnswer::NeedsReply,
        ..request()
    };
    assert_eq!(rows(unbound, None, 90)[3], "Your answer: needs reply");
}

#[test]
fn a_new_hint_rebuilds_the_rows_and_the_same_one_keeps_them() {
    let mut reader = reader(request(), Some(KEY_HINT));
    let before = reader.lines(90);
    reader.set_answer_hint(Some(AnswerHint::Key(KEY_HINT.to_string())));
    assert!(std::rc::Rc::ptr_eq(&before, &reader.lines(90)), "unchanged");
    reader.set_answer_hint(Some(AnswerHint::Key("Y".to_string())));
    let rows: Vec<String> = invitation_lines(&reader, 90)
        .iter()
        .map(|l| l.text().to_string())
        .collect();
    assert_eq!(rows[3], "Your answer: none in Rail yet (Y answers)");
}

#[test]
fn a_seventy_character_organizer_wraps_whole_at_forty_columns() {
    let address = format!("{}@example.com", "a".repeat(58));
    assert_eq!(address.len(), 70);
    let view = InvitationView {
        organizer: Some(text(&address)),
        ..request()
    };
    let rows = rows(view, Some(KEY_HINT), 40);
    let first = rows
        .iter()
        .position(|r| r.starts_with("Organizer:"))
        .unwrap();
    let last = rows
        .iter()
        .position(|r| r.starts_with("Your answer:"))
        .unwrap();
    let organizer = &rows[first..last];
    assert!(organizer.len() > 1, "{rows:#?}");
    assert!(organizer.iter().all(|r| width(r) <= 40), "{rows:#?}");
    assert!(
        organizer.iter().all(|r| !r.contains('…')),
        "never cut: {rows:#?}"
    );
    let joined: String = organizer.concat();
    assert_eq!(joined.replace(' ', ""), format!("Organizer:{address}"));
}

#[test]
fn control_and_direction_characters_in_the_texts_are_escaped() {
    let view = InvitationView {
        summary: text("Budget\u{1b}[31m sync\u{202e}"),
        organizer: Some(text("sam\u{1b}@example.com")),
        when: Some(InvitationStart::Text {
            text: text("2025-10-08 08:30 Pacific\u{1b} Time"),
        }),
        ..request()
    };
    let rows = rows(view, Some(KEY_HINT), WIDE);
    assert_eq!(rows[0], "Invitation: Budget\\u{1b}[31m sync\\u{202e}");
    assert_eq!(rows[1], "When: Wed 8 Oct 2025, 08:30 (Pacific\\u{1b} Time)");
    assert_eq!(rows[2], "Organizer: sam\\u{1b}@example.com");
    assert!(
        rows.iter()
            .all(|r| !r.contains('\u{1b}') && !r.contains('\u{202e}'))
    );
}

#[test]
fn a_warning_follows_the_answer_of_a_request_still_open() {
    for (warning, words) in [
        (InvitationWarning::NotListed, NOT_LISTED),
        (InvitationWarning::NoEvent, NO_EVENT),
    ] {
        let view = InvitationView {
            warning: Some(warning),
            ..request()
        };
        let rows = rows(view, Some(KEY_HINT), WIDE);
        assert_eq!(rows.len(), 6, "{rows:#?}");
        assert_eq!(rows[4], words);
    }
    let replaced = InvitationView {
        warning: Some(InvitationWarning::NoEvent),
        outdated: true,
        ..request()
    };
    let rows = rows(replaced, Some(KEY_HINT), WIDE);
    assert_eq!(rows.len(), 5, "{rows:#?}");
    assert!(!rows.contains(&NO_EVENT.to_string()));
}

#[test]
fn every_row_but_the_organizers_is_cut_to_the_width() {
    let view = InvitationView {
        warning: Some(InvitationWarning::NotListed),
        ..request()
    };
    let rows = rows(view, Some(KEY_HINT), 20);
    assert_eq!(
        rows,
        [
            "Invitation: Budget …",
            "When: Fri 10 Oct 20…",
            "Organizer:",
            "sam@example.com",
            "Your answer: none i…",
            "You were invited th…",
            "",
        ]
    );
}

#[test]
fn the_rows_fit_the_narrowest_widths() {
    for cols in [0, 1, 2] {
        let reader = reader(request(), Some(KEY_HINT));
        let lines = invitation_lines(&reader, cols);
        assert!(!lines.is_empty(), "{cols}");
        let most = usize::from(cols.max(1));
        assert!(
            lines.iter().all(|l| width(l.text()) <= most),
            "{cols}: {lines:?}"
        );
    }
}
