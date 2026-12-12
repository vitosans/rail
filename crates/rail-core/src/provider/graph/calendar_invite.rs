//! Answering an invitation in mail that names no stored event through Microsoft 365: the event
//! Graph put on the calendar for the invitation's message, answered as any invitation is.
//! Graph never sends the answer by mail for Rail.

use serde::Deserialize;

use super::calendar::GraphCalendar;
use super::graph_id;
use crate::calendar::change::ChangeScope;
use crate::provider::ProviderError;
use crate::provider::calendar::{
    EventTarget, InvitationOutcome, InvitationRequest, InvitationSent,
};

/// The navigation that brings the meeting's event with the message.
const EXPAND_EVENT: &str = "microsoft.graph.eventMessage/event";
/// The invitation's message has an id Rail does not send to Microsoft 365.
const BAD_ID: &str = "an id is not one Rail sends to Microsoft 365";
/// Graph has no event for the invitation, and the invitation named none.
const NOT_ON_CALENDAR: &str = "Microsoft 365 did not put this invitation on your calendar, so Rail cannot answer it. An administrator may have turned that off; answer it in Outlook.";

/// An invitation's message with its event expanded: only the ids.
#[derive(Deserialize)]
struct Invited {
    id: Option<String>,
    event: Option<InvitedEvent>,
}

#[derive(Deserialize)]
struct InvitedEvent {
    id: Option<String>,
}

impl GraphCalendar {
    /// Answer `request`'s invitation through the event Graph holds for its message, else the
    /// event the invitation named when it was read. The event found is returned even when the
    /// answer to it then fails.
    pub(super) async fn invitation(&self, request: &InvitationRequest<'_>) -> InvitationOutcome {
        let found = match self.invited(request).await {
            Ok(found) => found,
            Err(error) => {
                return InvitationOutcome {
                    found: None,
                    result: Err(error),
                };
            }
        };
        let target = EventTarget {
            calendar_remote: request.calendar_remote.to_string(),
            event_remote: found.clone(),
            series_remote: None,
            scope: ChangeScope::One,
        };
        let answered = self
            .answer(
                &target,
                request.answer,
                request.comment,
                request.notify,
                request.check_first,
            )
            .await;
        InvitationOutcome {
            found: Some(found.clone()),
            result: answered.map(|()| InvitationSent::Calendar {
                event_remote: found,
            }),
        }
    }

    /// The event of the invitation's message as Graph expands it; with none (the message gone,
    /// no event, an event id Rail does not send, or an answer for another message), the event
    /// the invitation named. A message id Rail does not send is refused before any request.
    async fn invited(&self, request: &InvitationRequest<'_>) -> Result<String, ProviderError> {
        let message = request.reply.message_remote.as_str();
        if !graph_id(message) {
            return Err(ProviderError::permanent(BAD_ID));
        }
        let path = format!("me/messages/{message}");
        let query = [("$expand", EXPAND_EVENT.to_string())];
        let expanded = match self.get::<Invited>(&path, &query, &[]).await {
            Ok(invited) if invited.id.as_deref() == Some(message) => {
                invited.event.and_then(|event| event.id)
            }
            Ok(_) | Err(ProviderError::NotFound) => None,
            Err(error) => return Err(error),
        };
        expanded
            .filter(|id| graph_id(id))
            .or_else(|| request.reply.event_remote.clone())
            .ok_or_else(|| ProviderError::permanent(NOT_ON_CALENDAR))
    }
}
