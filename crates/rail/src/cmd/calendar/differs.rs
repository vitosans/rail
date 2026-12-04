//! Whether the stored event an answer to an invitation goes to reads otherwise than the email,
//! and the note after a stored summary that differs from the email's only past its cut. The
//! command line and the reader both follow this rule.

use jiff::tz::TimeZone;
use rail_core::ops::InvitationStart;

use super::invitations::start_words;

/// Leads the note after a stored summary that differs from the email's only past its cut.
const DIFFERS_AFTER: &str = " (the title differs after ";
/// Ends that note, after the cut's length.
const DIFFERS_UNIT: &str = " characters)";

/// What the rule reads of an invitation and of the stored event it is for.
pub(crate) struct Sides<'a> {
    pub(crate) email_summary: &'a str,
    /// The stored event's summary, kept as an email's is; `None` when Rail holds no event.
    pub(crate) stored_summary: Option<&'a str>,
    pub(crate) recurring: bool,
    pub(crate) email_start: Option<&'a InvitationStart>,
    pub(crate) stored_start: Option<&'a InvitationStart>,
}

/// The stored event reads otherwise than the email: another summary, or, for an invitation
/// that does not repeat, another start as `rail calendar invitations` prints it in `zone`. A
/// start Rail cannot place never matches the stored event's.
pub(crate) fn differs(sides: &Sides<'_>, zone: &TimeZone) -> bool {
    let Some(stored) = sides.stored_summary else {
        return false;
    };
    if stored != sides.email_summary {
        return true;
    }
    if sides.recurring {
        return false;
    }
    let unplaced = matches!(sides.email_start, Some(InvitationStart::Text { .. }));
    unplaced || start_words(sides.email_start, zone) != start_words(sides.stored_start, zone)
}

/// ` (the title differs after 40 characters)` when `stored` and `email` differ but print alike
/// as `print` cuts them to `max` (characters on the command line, columns in the reader), so
/// the stored summary says it differs further on; else nothing.
pub(crate) fn differs_note(
    stored: &str,
    email: &str,
    max: usize,
    print: impl Fn(&str) -> String,
) -> String {
    if stored == email || print(stored) != print(email) {
        return String::new();
    }
    format!("{DIFFERS_AFTER}{max}{DIFFERS_UNIT}")
}
