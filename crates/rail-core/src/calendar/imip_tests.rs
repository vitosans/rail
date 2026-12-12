//! The answer to an invitation sent by mail, read back with mail-parser: its headers, its two
//! parts, and the reply object line by line, folded and unfolded.

use jiff::Timestamp;
use mail_parser::{Message, MessageParser, MimeHeaders};

use super::change::InvitationReply;
use super::imip::{NO_ATTENDEE, NO_ORGANIZER, ReplyInput, UNSENDABLE, reply};
use super::model::Answer;

const ACCOUNT: &str = "work@example.com";
const ORGANIZER: &str = "sam@example.org";
const LABEL: &str = "Budget sync";
/// The longest line of the object, in octets, its line break left out (RFC 5545 §3.1).
const MAX_LINE_OCTETS: usize = 75;

/// When the reply is built.
fn now() -> Timestamp {
    "2025-10-08T08:30:00Z".parse().unwrap()
}

/// The invitation's start, a Wednesday afternoon in UTC.
fn start() -> i64 {
    "2025-10-08T15:30:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .as_second()
}

/// An invitation to the budget sync, sent to the account by the organizer.
fn snapshot() -> InvitationReply {
    InvitationReply {
        message_remote: "m1".into(),
        thread_remote: Some("t1".into()),
        invitation_id: Some("<invite-1@example.org>".into()),
        uid: Some("budget-7@example.org".into()),
        sequence: 0,
        recurrence_id: None,
        organizer: Some(ORGANIZER.into()),
        attendee: Some(ACCOUNT.into()),
        summary: Some(LABEL.into()),
        event_remote: None,
        reply_id: "<reply-1@example.com>".into(),
    }
}

/// An acceptance of `invitation`, timed, without a note.
fn input(invitation: &InvitationReply) -> ReplyInput<'_> {
    ReplyInput {
        from: ACCOUNT,
        from_name: Some("Dana Reyes"),
        reply: invitation,
        answer: Answer::Accepted,
        label: LABEL,
        starts_at: Some(start()),
        start_date: None,
        note: None,
    }
}

fn built(input: &ReplyInput) -> Vec<u8> {
    reply(input, now()).expect("the reply builds")
}

fn parsed(raw: &[u8]) -> Message<'_> {
    MessageParser::default()
        .parse(raw)
        .expect("the reply parses")
}

/// The decoded part whose type is `text/<subtype>`, as text; empty when there is none.
fn part_text(raw: &[u8], subtype: &str) -> String {
    let message = parsed(raw);
    let found = message.parts.iter().find(|part| {
        part.content_type()
            .is_some_and(|t| t.ctype() == "text" && t.subtype() == Some(subtype))
    });
    found
        .map(|part| String::from_utf8(part.contents().to_vec()).unwrap())
        .unwrap_or_default()
}

/// The object's content lines, unfolded.
fn object(raw: &[u8]) -> Vec<String> {
    let text = part_text(raw, "calendar").replace("\r\n ", "");
    text.split_terminator("\r\n").map(str::to_string).collect()
}

/// The plain part's lines.
fn plain(raw: &[u8]) -> Vec<String> {
    let text = part_text(raw, "plain");
    text.lines().map(str::to_string).collect()
}

/// The object's lines whose name is `name`.
fn named(raw: &[u8], name: &str) -> Vec<String> {
    let prefix = |line: &String| {
        line.strip_prefix(name)
            .is_some_and(|rest| rest.starts_with([':', ';']))
    };
    object(raw).into_iter().filter(prefix).collect()
}

#[test]
fn the_reply_object_is_exactly_the_answer_and_what_identifies_the_meeting() {
    let raw = built(&input(&snapshot()));

    let version = env!("CARGO_PKG_VERSION");
    let expected = [
        "BEGIN:VCALENDAR".to_string(),
        format!("PRODID:-//Rail//Rail {version}//EN"),
        "VERSION:2.0".into(),
        "METHOD:REPLY".into(),
        "BEGIN:VEVENT".into(),
        "UID:budget-7@example.org".into(),
        "DTSTAMP:20251008T083000Z".into(),
        "ORGANIZER:mailto:sam@example.org".into(),
        "ATTENDEE;PARTSTAT=ACCEPTED:mailto:work@example.com".into(),
        "END:VEVENT".into(),
        "END:VCALENDAR".into(),
    ];
    assert_eq!(
        object(&raw),
        expected,
        "no SEQUENCE at 0, no summary or times"
    );
}

#[test]
fn each_answer_has_its_partstat_its_subject_word_and_its_plain_words() {
    let cases = [
        (Answer::Accepted, "ACCEPTED", "Accepted: ", "accepted"),
        (
            Answer::Tentative,
            "TENTATIVE",
            "Tentative: ",
            "tentatively accepted",
        ),
        (Answer::Declined, "DECLINED", "Declined: ", "declined"),
    ];
    let invitation = snapshot();
    for (answer, partstat, word, said) in cases {
        let raw = built(&ReplyInput {
            answer,
            ..input(&invitation)
        });

        let attendee = format!("ATTENDEE;PARTSTAT={partstat}:mailto:{ACCOUNT}");
        assert_eq!(named(&raw, "ATTENDEE"), [attendee], "{answer:?}");
        let subject = format!("{word}{LABEL}");
        assert_eq!(parsed(&raw).subject(), Some(subject.as_str()));
        let first = format!("{ACCOUNT} {said}: {LABEL}");
        assert_eq!(plain(&raw).first(), Some(&first), "{answer:?}");
    }
}

#[test]
fn a_sequence_is_written_after_the_attendee_only_when_it_is_not_zero() {
    let invitation = InvitationReply {
        sequence: 3,
        ..snapshot()
    };

    let raw = built(&input(&invitation));

    let lines = object(&raw);
    let attendee = lines.iter().position(|l| l.starts_with("ATTENDEE"));
    let sequence = lines.iter().position(|l| l == "SEQUENCE:3");
    assert!(sequence.is_some(), "{lines:?}");
    assert_eq!(sequence, attendee.map(|at| at + 1), "{lines:?}");
    let first = built(&input(&snapshot()));
    assert!(named(&first, "SEQUENCE").is_empty(), "left out at 0");
}

#[test]
fn a_recurrence_id_is_echoed_as_written_with_its_parameters() {
    let cases = [
        (
            ";TZID=Europe/London:20251008T090000",
            "RECURRENCE-ID;TZID=Europe/London:20251008T090000",
        ),
        (
            ";TZID=Pacific Standard Time:20251008T090000",
            "RECURRENCE-ID;TZID=Pacific Standard Time:20251008T090000",
        ),
        (";VALUE=DATE:20251008", "RECURRENCE-ID;VALUE=DATE:20251008"),
        (":20251008T090000Z", "RECURRENCE-ID:20251008T090000Z"),
    ];
    for (kept, line) in cases {
        let invitation = InvitationReply {
            sequence: 1,
            recurrence_id: Some(kept.into()),
            ..snapshot()
        };

        let raw = built(&input(&invitation));

        let lines = object(&raw);
        assert_eq!(named(&raw, "RECURRENCE-ID"), [line], "{kept}");
        let at = lines.iter().position(|l| l == line);
        let sequence = lines.iter().position(|l| l == "SEQUENCE:1");
        assert_eq!(at, sequence.map(|s| s + 1), "after SEQUENCE: {lines:?}");
    }
}

#[test]
fn a_note_is_escaped_in_the_comment_and_written_as_is_in_the_plain_part() {
    let note = "Late; bring A,B \\ C\nsorry";
    let invitation = snapshot();

    let raw = built(&ReplyInput {
        note: Some(note),
        ..input(&invitation)
    });

    let comment = "COMMENT:Late\\; bring A\\,B \\\\ C\\nsorry";
    assert_eq!(named(&raw, "COMMENT"), [comment]);
    let lines = object(&raw);
    assert_eq!(
        lines.iter().rev().nth(2),
        Some(&comment.to_string()),
        "last in the event: {lines:?}"
    );
    let text = part_text(&raw, "plain").replace("\r\n", "\n");
    assert!(text.ends_with(&format!("\n\n{note}\n")), "{text:?}");
}

#[test]
fn every_line_of_the_object_ends_in_crlf_and_folds_at_75_octets() {
    let note = "é".repeat(60) + &"x".repeat(100);
    let invitation = InvitationReply {
        uid: Some(format!("{}@example.org", "u".repeat(150))),
        ..snapshot()
    };

    let raw = built(&ReplyInput {
        note: Some(&note),
        ..input(&invitation)
    });

    let text = part_text(&raw, "calendar");
    assert!(text.ends_with("\r\n"), "{text:?}");
    assert!(
        !text.replace("\r\n", "").contains(['\r', '\n']),
        "CRLF only"
    );
    let physical: Vec<&str> = text.split_terminator("\r\n").collect();
    let longest = physical.iter().map(|line| line.len()).max();
    assert_eq!(longest, Some(MAX_LINE_OCTETS), "folded at 75: {physical:?}");
    let folds = physical.iter().filter(|line| line.starts_with(' ')).count();
    assert!(folds >= 4, "the UID and the note fold: {physical:?}");
    let uid = format!("UID:{}", invitation.uid.as_deref().unwrap());
    assert_eq!(named(&raw, "UID"), [uid], "unfolds to the line");
    assert_eq!(named(&raw, "COMMENT"), [format!("COMMENT:{note}")]);
}

#[test]
fn the_message_is_alternative_with_a_plain_part_and_a_reply_part() {
    let raw = built(&input(&snapshot()));

    let message = parsed(&raw);
    let types: Vec<(String, Option<String>, Option<String>)> = message
        .parts
        .iter()
        .filter_map(|part| {
            let kind = part.content_type()?;
            Some((
                format!("{}/{}", kind.ctype(), kind.subtype().unwrap_or_default()),
                kind.attribute("method").map(str::to_string),
                kind.attribute("charset").map(str::to_string),
            ))
        })
        .collect();
    let expected = [
        ("multipart/alternative".to_string(), None, None),
        ("text/plain".into(), None, Some("utf-8".into())),
        (
            "text/calendar".into(),
            Some("REPLY".into()),
            Some("utf-8".into()),
        ),
    ];
    assert_eq!(types, expected);
}

#[test]
fn the_headers_name_the_account_the_organizer_the_minted_id_and_the_invitation() {
    let raw = built(&input(&snapshot()));

    let message = parsed(&raw);
    let from = message.from().and_then(|a| a.first());
    assert_eq!(from.and_then(|a| a.name()), Some("Dana Reyes"));
    assert_eq!(from.and_then(|a| a.address()), Some(ACCOUNT));
    let to: Vec<Option<&str>> = message
        .to()
        .map(|a| a.iter().map(|m| m.address()).collect())
        .unwrap_or_default();
    assert_eq!(to, [Some(ORGANIZER)], "the organizer alone");
    assert_eq!(message.message_id(), Some("reply-1@example.com"));
    assert_eq!(
        message.in_reply_to().as_text(),
        Some("invite-1@example.org")
    );
    let references = message.references().as_text_list().unwrap_or_default();
    assert_eq!(references, ["invite-1@example.org"]);
    let date = message.date().map(mail_parser::DateTime::to_timestamp);
    assert_eq!(date, Some(now().as_second()));
    assert!(message.cc().is_none() && message.bcc().is_none());
}

#[test]
fn an_invitation_id_rail_cannot_send_back_leaves_out_the_threading_headers() {
    for id in [Some("<two words@example.org>"), Some("no-at-sign"), None] {
        let invitation = InvitationReply {
            invitation_id: id.map(str::to_string),
            ..snapshot()
        };

        let raw = built(&input(&invitation));

        let message = parsed(&raw);
        assert!(message.in_reply_to().as_text().is_none(), "{id:?}");
        assert!(message.references().as_text_list().is_none(), "{id:?}");
        assert_eq!(message.message_id(), Some("reply-1@example.com"));
    }
}

#[test]
fn the_when_line_follows_the_queued_start() {
    let invitation = snapshot();
    let first = format!("{ACCOUNT} accepted: {LABEL}");
    let cases = [
        (
            Some(start()),
            None,
            vec![first.clone(), "Wed 2025-10-08 15:30 UTC".into()],
        ),
        (
            None,
            Some("2025-10-08"),
            vec![first.clone(), "Wed 2025-10-08".into()],
        ),
        (None, None, vec![first.clone()]),
        (None, Some("someday"), vec![first.clone()]),
    ];
    for (starts_at, start_date, lines) in cases {
        let raw = built(&ReplyInput {
            starts_at,
            start_date,
            ..input(&invitation)
        });

        assert_eq!(plain(&raw), lines, "{starts_at:?} {start_date:?}");
    }
}

#[test]
fn control_characters_leave_the_subject_and_the_plain_part() {
    let label = "Budget\u{1b}[31m sync\r\nBcc: x@example.net";
    let invitation = snapshot();

    let raw = built(&ReplyInput {
        label,
        starts_at: None,
        ..input(&invitation)
    });

    let message = parsed(&raw);
    let stripped = "Budget[31m syncBcc: x@example.net";
    assert_eq!(
        message.subject(),
        Some(format!("Accepted: {stripped}").as_str())
    );
    assert!(message.bcc().is_none(), "no header was added");
    assert_eq!(plain(&raw), [format!("{ACCOUNT} accepted: {stripped}")]);
}

#[test]
fn an_invitation_without_an_attendee_or_an_organizer_is_refused_with_its_words() {
    let cases = [
        (None, Some(ORGANIZER), NO_ATTENDEE),
        (Some(ACCOUNT), None, NO_ORGANIZER),
        (None, None, NO_ATTENDEE),
    ];
    for (attendee, organizer, words) in cases {
        let invitation = InvitationReply {
            attendee: attendee.map(str::to_string),
            organizer: organizer.map(str::to_string),
            ..snapshot()
        };

        let refused = reply(&input(&invitation), now());

        assert_eq!(refused, Err(words), "{attendee:?} {organizer:?}");
    }
}

/// Snapshots each with one value outside its rule.
fn hostile() -> [InvitationReply; 9] {
    [
        InvitationReply {
            organizer: Some("sam@example.org\r\nBcc: x@example.net".into()),
            ..snapshot()
        },
        InvitationReply {
            attendee: Some("two@example.com, three@example.com".into()),
            ..snapshot()
        },
        InvitationReply {
            uid: None,
            ..snapshot()
        },
        InvitationReply {
            uid: Some(String::new()),
            ..snapshot()
        },
        InvitationReply {
            uid: Some("a\r\nATTENDEE:mailto:x@example.net".into()),
            ..snapshot()
        },
        InvitationReply {
            recurrence_id: Some(":20251008T090000Z\r\nSTATUS:CANCELLED".into()),
            ..snapshot()
        },
        InvitationReply {
            recurrence_id: Some("20251008T090000Z".into()),
            ..snapshot()
        },
        InvitationReply {
            sequence: -1,
            ..snapshot()
        },
        InvitationReply {
            reply_id: "<not an id>".into(),
            ..snapshot()
        },
    ]
}

#[test]
fn values_outside_their_rules_are_refused_before_anything_is_built() {
    for invitation in &hostile() {
        let refused = reply(&input(invitation), now());

        assert_eq!(refused, Err(UNSENDABLE), "{invitation:?}");
    }
    let invitation = snapshot();
    let bad_from = ReplyInput {
        from: "work@example.com>",
        ..input(&invitation)
    };
    assert_eq!(reply(&bad_from, now()), Err(UNSENDABLE));
    assert!(reply(&input(&invitation), now()).is_ok(), "the same, sound");
}

#[test]
fn a_uid_is_written_back_escaped_as_text() {
    let invitation = InvitationReply {
        uid: Some("a,b;c\\d@example.org".into()),
        ..snapshot()
    };

    let raw = built(&input(&invitation));

    assert_eq!(named(&raw, "UID"), ["UID:a\\,b\\;c\\\\d@example.org"]);
}

#[test]
fn the_calendar_docs_carry_the_words_an_emailed_answer_is_refused_with() {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/calendar.md"
    ))
    .expect("docs/calendar.md at the workspace root");

    assert!(
        docs.contains("\n## Invitations in mail\n"),
        "docs/calendar.md lacks its \"Invitations in mail\" section"
    );
    for words in [NO_ATTENDEE, NO_ORGANIZER] {
        assert!(docs.contains(words), "docs/calendar.md lacks `{words}`");
    }
}
