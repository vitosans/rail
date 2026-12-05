//! `calendar.respond` to the invitation in a message. The answer goes to the stored event the
//! invitation is for when Rail holds one, as an answer from the calendar does; otherwise its
//! row names the account's primary calendar and no event, and the sender finds the event, or
//! replies by mail, when it sends the row. Either row carries a snapshot of the invitation.

use super::calendar_read::{chosen, open};
use super::calendar_respond::{event_start, not_before};
use crate::calendar::change::{CalendarChange, ChangeScope, InvitationReply};
use crate::calendar::invitation::{InviteMethod, InviteStart};
use crate::config::{AccountConfig, AccountKind, Config};
use crate::ops::{CalendarRespondRequest, EventSummary, OpError, new_message_id, respond_refusal};
use crate::paths::Paths;
use crate::store::Store;
use crate::store::calendar_outbox::NewCalendarWrite;
use crate::store::invitation_answer::InvitationHit;
use crate::store::invitations::StoredInvitation;

/// The refusal of `series` on an answer to an invitation.
const SETS_ITS_OWN_SCOPE: &str = "An invitation sets its own scope; answer it without --series.";
const CANCELLED: &str = "This event was cancelled.";
const OUTDATED: &str = "A newer invitation for this event has arrived; answer that one.";

/// The row an answer to the invitation in message `message` queues, after its checks in
/// their order: `series` refused; the invitation readable; a cancellation, an outdated
/// invitation and an account with no primary calendar stored refused; the stored event's
/// refusals. `None` when the invitation already has the answer and no note goes with it.
pub(super) fn plan(
    paths: &Paths,
    request: &CalendarRespondRequest,
    (message, series): (i64, bool),
    note: Option<String>,
    now: i64,
) -> Result<Option<NewCalendarWrite>, OpError> {
    if series {
        return Err(OpError::invalid_input(SETS_ITS_OWN_SCOPE));
    }
    let (config, store) = open(paths)?;
    let missing = || OpError::not_found(format!("no invitation in message {message}"));
    let invitation = store.invitation(message)?.ok_or_else(missing)?;
    let account = visible(&config, &store, invitation.account_id)?.ok_or_else(missing)?;
    let primary = refusal_or_primary(&store, &invitation, account)?;
    let own = own_rows(&store, &invitation, &request.client_token)?;
    let hit = store.invitation_hit(&invitation, &own)?;
    if let Some(words) = hit.as_ref().and_then(event_refusal) {
        return Err(OpError::invalid_input(words));
    }
    // A retry answers with its first try's row, even once a re-read shows its answer.
    if note.is_none() && own.is_empty() {
        let current = store.current_answer(&invitation, hit.as_ref(), &own)?;
        if current == Some(request.answer) {
            return Ok(None);
        }
    }
    let answering = Answering {
        invitation: &invitation,
        change: CalendarChange::Respond {
            answer: request.answer,
            comment: note,
            notify: true,
            invitation: Some(reply(&invitation, account)),
        },
        not_before: not_before(request, now),
        client_token: request.client_token.clone(),
    };
    let row = match hit {
        Some(hit) => {
            let event_uid = store.event_ical_uid(hit.event.id)?;
            answering.into_event(hit, event_uid)
        }
        None => answering.into_primary(primary),
    };
    Ok(Some(row))
}

/// What an answer from the calendar to the stored event `hit`, as a read shows it, is refused
/// with: an answer to an invitation is refused the same way.
fn event_refusal(hit: &InvitationHit) -> Option<&'static str> {
    let whole_series = hit.scope == ChangeScope::Series;
    respond_refusal(&EventSummary::from(hit.event.clone()), whole_series)
}

/// The account `config.toml` lists with its calendar on that is the store's account
/// `account_id`, as the calendar reads see accounts.
fn visible<'a>(
    config: &'a Config,
    store: &Store,
    account_id: i64,
) -> Result<Option<&'a AccountConfig>, OpError> {
    for account in chosen(config, None)? {
        if store.account_id(&account.address.to_ascii_lowercase())? == Some(account_id) {
            return Ok(Some(account));
        }
    }
    Ok(None)
}

/// The remote id of the account's primary calendar, after the refusals of a cancellation, an
/// outdated invitation and an account whose calendars Rail has not read.
fn refusal_or_primary(
    store: &Store,
    invitation: &StoredInvitation,
    account: &AccountConfig,
) -> Result<String, OpError> {
    if invitation.method == InviteMethod::Cancel {
        return Err(OpError::invalid_input(CANCELLED));
    }
    if invitation.outdated {
        return Err(OpError::invalid_input(OUTDATED));
    }
    let calendars = store.calendars(invitation.account_id)?;
    let primary = calendars.into_iter().find(|calendar| calendar.is_primary);
    primary.map(|calendar| calendar.remote_id).ok_or_else(|| {
        OpError::invalid_input(format!(
            "Rail has not read {}'s calendars yet; try again after the next sync.",
            account.name
        ))
    })
}

/// The rows an earlier try of the same request queued, found by its token.
fn own_rows(
    store: &Store,
    invitation: &StoredInvitation,
    token: &str,
) -> Result<Vec<i64>, OpError> {
    let rows = store.calendar_writes(&[invitation.account_id])?;
    Ok((rows.into_iter())
        .filter(|row| row.client_token == token)
        .map(|row| row.id)
        .collect())
}

/// The snapshot of `invitation` its row carries, with a Message-ID minted for a reply by mail
/// at the account's domain. Only Gmail's thread is kept: a reply by mail goes into it.
fn reply(invitation: &StoredInvitation, account: &AccountConfig) -> InvitationReply {
    let is_gmail = invitation.account_kind == AccountKind::Gmail;
    InvitationReply {
        message_remote: invitation.message_remote.clone(),
        thread_remote: is_gmail.then(|| invitation.thread_remote.clone()),
        invitation_id: invitation.invitation_id.clone(),
        uid: invitation.ical_uid.clone(),
        sequence: invitation.sequence,
        recurrence_id: invitation.recurrence_id.clone(),
        organizer: invitation.organizer.clone(),
        attendee: invitation.attendee.clone(),
        summary: invitation.summary.clone(),
        event_remote: invitation.event_remote.clone(),
        reply_id: new_message_id(&account.address),
    }
}

/// One answer to an invitation as its row carries it.
struct Answering<'a> {
    invitation: &'a StoredInvitation,
    change: CalendarChange,
    not_before: i64,
    client_token: String,
}

impl Answering<'_> {
    /// The row for the stored event `hit`, as an answer from the calendar names it, with the
    /// message and the event's UID (`event_uid`), else the invitation's.
    fn into_event(self, hit: InvitationHit, event_uid: Option<String>) -> NewCalendarWrite {
        let (starts_at, start_date) = event_start(&hit.event.time);
        NewCalendarWrite {
            account_id: self.invitation.account_id,
            scope: hit.scope,
            calendar_remote: hit.calendar_remote,
            event_id: Some(hit.event.id),
            event_remote: Some(hit.event.remote_id),
            series_remote: hit.event.series_remote,
            label: hit.event.summary,
            starts_at,
            start_date,
            message_id: Some(self.invitation.message_id),
            ical_uid: event_uid.or_else(|| self.invitation.ical_uid.clone()),
            change: self.change,
            not_before: self.not_before,
            client_token: self.client_token,
            create_key: None,
        }
    }

    /// The row on the primary calendar `primary` for an invitation with no stored event: no
    /// event yet, and the invitation's label and start.
    fn into_primary(self, primary: String) -> NewCalendarWrite {
        let (starts_at, start_date) = match &self.invitation.starts {
            Some(InviteStart::Instant { start, .. }) => (Some(start.as_second()), None),
            Some(InviteStart::Date { start, .. }) => (None, Some(start.to_string())),
            Some(InviteStart::Text { .. }) | None => (None, None),
        };
        NewCalendarWrite {
            account_id: self.invitation.account_id,
            scope: ChangeScope::One,
            calendar_remote: primary,
            event_id: None,
            event_remote: None,
            series_remote: None,
            label: self.invitation.label(),
            starts_at,
            start_date,
            message_id: Some(self.invitation.message_id),
            ical_uid: self.invitation.ical_uid.clone(),
            change: self.change,
            not_before: self.not_before,
            client_token: self.client_token,
            create_key: None,
        }
    }
}
