//! The meeting invitation a message in a thread carries, as the reader shows it. It is read
//! with the thread, so each re-read after a status push brings its answer up to date. Every
//! text in it came from an email, or from the provider's copy of the event.

use std::collections::HashSet;
use std::fmt;

use rusqlite::params;

use super::invitation_answer::invitation_hints;
use super::invitations::StoredInvitation;
use super::view::{MessageView, ids_json};
use super::{Store, StoreError};
use crate::calendar::invitation::{InviteMethod, stored_summary};
use crate::ops::calendar_invite::{invitation_start, stored_start, untrusted_line};
use crate::ops::{InvitationAnswer, InvitationStart, InvitationWarning, Untrusted};

/// An invitation in the reader: what it is, when, who organizes it, its answer now, and what
/// Rail knows before an answer.
#[derive(Clone, PartialEq, Eq)]
pub struct InvitationView {
    pub method: InviteMethod,
    /// The invitation's summary, else the message's subject.
    pub summary: Untrusted<String>,
    /// When the invited event takes place, when the invitation says.
    pub when: Option<InvitationStart>,
    pub recurring: bool,
    pub organizer: Option<Untrusted<String>>,
    /// Gmail: the receiving server did not vouch for the organizer's domain, so anyone may
    /// have written it (`StoredInvitation::organizer_unverified`).
    pub organizer_unverified: bool,
    /// A newer invitation for the same event replaces it (`StoredInvitation::outdated`).
    pub outdated: bool,
    pub answer: InvitationAnswer,
    /// The stored event the invitation is for, when Rail holds it.
    pub event: Option<i64>,
    /// That event's own summary, kept as an email's is: what an answer goes to, which a
    /// forged email may not describe truly.
    pub event_summary: Option<Untrusted<String>>,
    /// That event's own time.
    pub event_starts: Option<InvitationStart>,
    /// The address an answer goes to by mail, when it would go so.
    pub email_to: Option<Untrusted<String>>,
    pub warning: Option<InvitationWarning>,
}

impl fmt::Debug for InvitationView {
    /// Flags, states and ids; the summary's length, and whether there is an organizer, an
    /// address to answer by mail, or a stored event's summary and time.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InvitationView")
            .field("method", &self.method)
            .field("summary_len", &self.summary.get().len())
            .field("when", &self.when)
            .field("recurring", &self.recurring)
            .field("has_organizer", &self.organizer.is_some())
            .field("organizer_unverified", &self.organizer_unverified)
            .field("outdated", &self.outdated)
            .field("answer", &self.answer)
            .field("event", &self.event)
            .field("has_event_summary", &self.event_summary.is_some())
            .field("has_event_starts", &self.event_starts.is_some())
            .field("has_email_to", &self.email_to.is_some())
            .field("warning", &self.warning)
            .finish()
    }
}

impl Store {
    /// Each of `messages` that carries an invitation gets its view, read on the connection
    /// the thread read uses: one read for each such message.
    pub(super) fn invitation_views(&self, messages: &mut [MessageView]) -> Result<(), StoreError> {
        let ids: Vec<i64> = messages.iter().map(|m| m.id).collect();
        let mut stmt = self.conn.prepare(
            "SELECT message_id FROM invitations WHERE message_id IN (SELECT value FROM json_each(?1))",
        )?;
        let carrying = stmt
            .query_map(params![ids_json(&ids)], |r| r.get::<_, i64>(0))?
            .collect::<Result<HashSet<i64>, _>>()?;
        for message in messages.iter_mut().filter(|m| carrying.contains(&m.id)) {
            message.invitation = match self.invitation(message.id)? {
                Some(stored) => Some(self.invitation_view(stored)?),
                None => None,
            };
        }
        Ok(())
    }

    /// What the reader shows of `invitation`: its stored event, if Rail holds one, decides its
    /// answer and its hints, as `calendar.invitations` decides them.
    fn invitation_view(&self, invitation: StoredInvitation) -> Result<InvitationView, StoreError> {
        let hit = self.invitation_hit(&invitation, &[])?;
        let answer = self.answer_state(&invitation, hit.as_ref())?;
        let hints = invitation_hints(&invitation, hit.as_ref());
        let organizer_unverified = invitation.organizer_unverified();
        let event = hit.map(|hit| hit.event);
        Ok(InvitationView {
            method: invitation.method,
            summary: untrusted_line(invitation.label()),
            when: invitation.starts.map(invitation_start),
            recurring: invitation.recurring,
            organizer: invitation.organizer.map(untrusted_line),
            organizer_unverified,
            outdated: invitation.outdated,
            answer,
            event: event.as_ref().map(|event| event.id),
            event_starts: event.as_ref().map(|event| stored_start(&event.time)),
            event_summary: event.map(|event| untrusted_line(stored_summary(&event.summary))),
            email_to: hints.email_to.map(untrusted_line),
            warning: hints.warning,
        })
    }
}
