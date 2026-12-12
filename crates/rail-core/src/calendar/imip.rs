//! The answer to a meeting invitation sent by mail (iMIP, RFC 6047 §2.4), for an invitation the
//! account's calendar does not hold: one message from the account to the organizer, with a plain
//! part for people and an iTIP REPLY (RFC 5546 §3.2.3) for their calendar. The object echoes
//! UID, SEQUENCE and RECURRENCE-ID as the invitation gave them and says only the answer, with no
//! summary or times, as the RFC allows. The reply is not signed.
//!
//! Every value from the invitation was checked when it was read, and is checked again here: one
//! outside its rule refuses the reply rather than reaching a header or the object. Header text
//! loses its control characters; text in the object is escaped and folded.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::mime::MimePart;

use super::change::InvitationReply;
use super::model::Answer;
use crate::provider::gmail::mime::{
    address, crlf, strip_controls, valid_address, valid_message_id,
};

/// Why an invitation sent to someone else cannot be answered by mail.
pub(crate) const NO_ATTENDEE: &str = "This invitation was sent to a group or another address, so Rail cannot answer it by email; answer it in Gmail.";
/// Why an invitation that names no organizer cannot be answered by mail.
pub(crate) const NO_ORGANIZER: &str =
    "This invitation names no organizer, so Rail cannot answer it by email; answer it in Gmail.";
/// Why a reply with a value outside its rule is not built.
pub(crate) const UNSENDABLE: &str = "Rail could not build the answer to this invitation";

/// Who made the object, with the version of Rail that wrote it.
const PRODID: &str = concat!("-//Rail//Rail ", env!("CARGO_PKG_VERSION"), "//EN");
/// The longest line of the object, in octets, its line break left out (RFC 5545 §3.1).
const MAX_LINE_OCTETS: usize = 75;
/// A fold: a line break and the one space that carries the line on (RFC 5545 §3.1).
const FOLD: &str = "\r\n ";
/// The end of a content line.
const CRLF: &str = "\r\n";
/// A UTC DATE-TIME in the object.
const UTC_STAMP: &str = "%Y%m%dT%H%M%SZ";
/// The plain part's when line for a timed start.
const TIMED_WHEN: &str = "%a %Y-%m-%d %H:%M UTC";
/// The plain part's when line for an all-day start.
const DATE_WHEN: &str = "%a %Y-%m-%d";

/// What a reply by mail is built from.
pub(crate) struct ReplyInput<'a> {
    /// The account's address, and the name it sends under.
    pub from: &'a str,
    pub from_name: Option<&'a str>,
    /// The invitation, as its queued answer keeps it.
    pub reply: &'a InvitationReply,
    pub answer: Answer,
    /// What the queued answer calls the invitation.
    pub label: &'a str,
    /// The start the queued answer keeps: Unix seconds, or a `YYYY-MM-DD` date.
    pub starts_at: Option<i64>,
    pub start_date: Option<&'a str>,
    /// The user's note.
    pub note: Option<&'a str>,
}

/// The invitation's values a reply writes, each checked.
struct Checked<'a> {
    organizer: &'a str,
    attendee: &'a str,
    uid: &'a str,
}

/// The reply's RFC 5322 bytes, dated `now`: from the account to the organizer, under the
/// Message-ID minted when the answer was queued, and threaded under the invitation when its
/// Message-ID is one Rail sends back.
///
/// # Errors
///
/// `NO_ATTENDEE` when the invitation does not list the account, `NO_ORGANIZER` when it names
/// no organizer, and `UNSENDABLE` for any other value outside its rule.
pub(crate) fn reply(input: &ReplyInput, now: Timestamp) -> Result<Vec<u8>, &'static str> {
    let checked = check(input)?;
    let plain = MimePart::new(
        ContentType::new("text/plain").attribute("charset", "utf-8"),
        crlf(&plain_text(input, checked.attendee)),
    );
    // Set by hand: mail-builder adds a charset only to a part with no attribute at all.
    let calendar = MimePart::new(
        ContentType::new("text/calendar")
            .attribute("method", "REPLY")
            .attribute("charset", "utf-8"),
        object(input, &checked, now),
    );
    let subject = format!(
        "{}{}",
        subject_word(input.answer),
        strip_controls(input.label)
    );
    let mut builder = MessageBuilder::new()
        .from(address(input.from_name, input.from))
        .to(Address::new_address(None::<&str>, checked.organizer))
        .subject(subject)
        .message_id(input.reply.reply_id.trim_matches(['<', '>']))
        .date(now.as_second())
        .body(MimePart::new(
            "multipart/alternative",
            vec![plain, calendar],
        ));
    let invitation = input.reply.invitation_id.as_deref();
    if let Some(id) = invitation.filter(|id| valid_message_id(id)) {
        let id = id.trim_matches(['<', '>']);
        builder = builder.in_reply_to(id).references(id);
    }
    builder.write_to_vec().map_err(|_| UNSENDABLE)
}

/// The values `input` writes, or why it cannot be answered by mail.
fn check<'a>(input: &ReplyInput<'a>) -> Result<Checked<'a>, &'static str> {
    let reply = input.reply;
    let attendee = reply.attendee.as_deref().ok_or(NO_ATTENDEE)?;
    let organizer = reply.organizer.as_deref().ok_or(NO_ORGANIZER)?;
    let uid = reply.uid.as_deref().ok_or(UNSENDABLE)?;
    let occurrence_fits = reply
        .recurrence_id
        .as_deref()
        .is_none_or(|written| written.starts_with([';', ':']) && !has_controls(written));
    let fits = [input.from, attendee, organizer]
        .into_iter()
        .all(valid_address)
        && !uid.is_empty()
        && !has_controls(uid)
        && reply.sequence >= 0
        && occurrence_fits
        && valid_message_id(&reply.reply_id);
    if !fits {
        return Err(UNSENDABLE);
    }
    Ok(Checked {
        organizer,
        attendee,
        uid,
    })
}

fn has_controls(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// The plain part: who answered what, when the meeting is, and the note.
fn plain_text(input: &ReplyInput, attendee: &str) -> String {
    let label = strip_controls(input.label);
    let mut lines = vec![format!("{attendee} {}: {label}", said(input.answer))];
    lines.extend(when(input.starts_at, input.start_date));
    if let Some(note) = input.note {
        lines.push(String::new());
        lines.push(note.to_string());
    }
    lines.push(String::new());
    lines.join("\n")
}

/// The meeting's start as the plain part says it: the instant in UTC, else the date; none for a
/// start that is neither or does not read.
fn when(starts_at: Option<i64>, start_date: Option<&str>) -> Option<String> {
    if let Some(at) = starts_at.and_then(|second| Timestamp::from_second(second).ok()) {
        return Some(
            at.to_zoned_datetime(TimeZone::UTC)
                .strftime(TIMED_WHEN)
                .to_string(),
        );
    }
    let date: Date = start_date?.parse().ok()?;
    Some(date.strftime(DATE_WHEN).to_string())
}

/// The REPLY object, every line folded and ended with CRLF.
fn object(input: &ReplyInput, checked: &Checked, now: Timestamp) -> String {
    let reply = input.reply;
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        format!("PRODID:{PRODID}"),
        "VERSION:2.0".into(),
        "METHOD:REPLY".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{}", escaped(checked.uid)),
        format!("DTSTAMP:{}", now.strftime(UTC_STAMP)),
        format!("ORGANIZER:mailto:{}", checked.organizer),
        format!(
            "ATTENDEE;PARTSTAT={}:mailto:{}",
            partstat(input.answer),
            checked.attendee
        ),
    ];
    if reply.sequence != 0 {
        lines.push(format!("SEQUENCE:{}", reply.sequence));
    }
    if let Some(written) = &reply.recurrence_id {
        lines.push(format!("RECURRENCE-ID{written}"));
    }
    if let Some(note) = input.note {
        lines.push(format!("COMMENT:{}", escaped(note)));
    }
    lines.push("END:VEVENT".into());
    lines.push("END:VCALENDAR".into());
    lines.iter().map(|line| folded(line)).collect()
}

/// `text` as an iCalendar TEXT value (RFC 5545 §3.3.11): `\`, `;` and `,` escaped, each line
/// break written `\n`, any other control character left out.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.replace("\r\n", "\n").chars() {
        match ch {
            '\\' | ';' | ',' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' => out.push_str("\\n"),
            _ if ch.is_control() => {}
            _ => out.push(ch),
        }
    }
    out
}

/// `line` with its CRLF, folded so that no line passes `MAX_LINE_OCTETS` octets: each fold is a
/// CRLF and one space, and never falls inside a character.
fn folded(line: &str) -> String {
    let folds = line.len() / MAX_LINE_OCTETS;
    let mut out = String::with_capacity(line.len() + folds * FOLD.len() + CRLF.len());
    let mut width = 0;
    for ch in line.chars() {
        let octets = ch.len_utf8();
        if width + octets > MAX_LINE_OCTETS {
            out.push_str(FOLD);
            width = 1;
        }
        out.push(ch);
        width += octets;
    }
    out.push_str(CRLF);
    out
}

/// The word the subject starts with.
fn subject_word(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "Accepted: ",
        Answer::Tentative => "Tentative: ",
        Answer::Declined => "Declined: ",
    }
}

/// What the plain part says the attendee did.
fn said(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "accepted",
        Answer::Tentative => "tentatively accepted",
        Answer::Declined => "declined",
    }
}

/// The attendee's participation status in the object.
fn partstat(answer: Answer) -> &'static str {
    match answer {
        Answer::Accepted => "ACCEPTED",
        Answer::Tentative => "TENTATIVE",
        Answer::Declined => "DECLINED",
    }
}
