//! The meeting a Microsoft 365 message is about. An `eventMessageRequest` or plain
//! `eventMessage` costs one more GET when the account's calendar is on:
//! `me/messages/{id}?$expand=microsoft.graph.eventMessage/event`, with the event's times in
//! UTC. Its `meetingMessageType` says request or cancellation; any other type is no invitation.
//! When Rail cannot learn the meeting (the calendar off, the GET failed, an answer for another
//! message or without a type), a request is still a request and nothing more, and a plain
//! `eventMessage` says nothing, so a stored invitation stays. Graph's `iCalUId` differs per
//! occurrence, so none is kept.

use serde::Deserialize;

use super::calendar::UTC_TIMES;
use super::calendar_map::{Times, times};
use super::calendar_wire::EventWire;
use super::wire::Recipient;
use super::{COST_REQUEST, GraphProvider, graph_id};
use crate::calendar::ics::MAX_ATTENDEES;
use crate::calendar::invitation::{
    InvitationFacts, InviteMethod, InviteStart, invitation_summary, invited_address,
};
use crate::calendar::model::EventTime;

/// The type of a message asking the user to a meeting.
const EVENT_MESSAGE_REQUEST: &str = "#microsoft.graph.eventMessageRequest";
/// The type of any other message about a meeting: a cancellation, or a response.
const EVENT_MESSAGE: &str = "#microsoft.graph.eventMessage";
/// The navigation that brings the meeting's event with the message.
const EXPAND_EVENT: &str = "microsoft.graph.eventMessage/event";

/// A meeting message with its event expanded.
#[derive(Deserialize)]
struct MeetingWire {
    id: Option<String>,
    #[serde(rename = "meetingMessageType")]
    meeting_message_type: Option<String>,
    /// Optional, so that a `null` reads as not given instead of failing the whole answer.
    #[serde(rename = "isOutOfDate")]
    is_out_of_date: Option<bool>,
    event: Option<EventWire>,
}

impl GraphProvider {
    /// The invitation message `id` of type `odata_type` carries, and whether Rail could not
    /// tell. A failed GET is logged by message id and class only.
    pub(super) async fn meeting(
        &self,
        id: &str,
        odata_type: Option<&str>,
    ) -> (Option<InvitationFacts>, bool) {
        let unlearned = match odata_type {
            Some(EVENT_MESSAGE_REQUEST) => {
                (Some(InvitationFacts::new(InviteMethod::Request)), false)
            }
            Some(EVENT_MESSAGE) => (None, true),
            _ => return (None, false),
        };
        if self.calendar.is_none() {
            return unlearned;
        }
        let query = [("$expand", EXPAND_EVENT.to_string())];
        let path = format!("me/messages/{id}");
        let read = self
            .api
            .get_json_with::<MeetingWire>(&path, &query, COST_REQUEST, &[UTC_TIMES])
            .await;
        match read {
            Ok(wire) if wire.id.as_deref() == Some(id) => learned(wire).unwrap_or(unlearned),
            Ok(_) => unlearned,
            Err(error) => {
                tracing::warn!(id = %id, class = ?error.class(), "Rail could not read the meeting a message is about; the body is kept");
                unlearned
            }
        }
    }
}

/// What the expanded message says; `None` when it gives no `meetingMessageType`.
fn learned(wire: MeetingWire) -> Option<(Option<InvitationFacts>, bool)> {
    let method = match wire.meeting_message_type.as_deref()? {
        "meetingRequest" => InviteMethod::Request,
        "meetingCancelled" => InviteMethod::Cancel,
        _ => return Some((None, false)),
    };
    let facts = InvitationFacts {
        outdated: wire.is_out_of_date.unwrap_or(false),
        ..InvitationFacts::new(method)
    };
    let facts = match wire.event {
        Some(event) => with_event(facts, event),
        None => facts,
    };
    Some((Some(facts), false))
}

/// `facts` with what the meeting's `event` says.
fn with_event(facts: InvitationFacts, event: EventWire) -> InvitationFacts {
    let starts = match times(&event) {
        Ok(Times::Ready(EventTime::Timed { start, end, .. })) => {
            Some(InviteStart::Instant { start, end })
        }
        Ok(Times::Ready(EventTime::AllDay { start, end })) => {
            Some(InviteStart::Date { start, end })
        }
        // An all-day event the UTC preference moved off midnight needs a calendar re-read.
        Ok(Times::Moved { .. }) | Err(_) => None,
    };
    // Graph's event resource (learn.microsoft.com/graph/api/resources/event, v1.0): an
    // occurrence or exception of a series carries `seriesMasterId`; the series master has none
    // and `type` "seriesMaster". Unverified against a real account: which of them the event of
    // an invitation to a whole series is.
    let recurring =
        event.series_master_id.is_some() || event.kind.as_deref() == Some("seriesMaster");
    InvitationFacts {
        recurring,
        organizer: event.organizer.as_ref().and_then(address),
        attendees: event
            .attendees
            .unwrap_or_default()
            .iter()
            .take(MAX_ATTENDEES)
            .filter_map(|attendee| {
                invited_address(attendee.email_address.as_ref()?.address.as_deref()?)
            })
            .collect(),
        summary: event.subject.as_deref().and_then(invitation_summary),
        starts,
        event_remote: event.id.filter(|id| graph_id(id)),
        ..facts
    }
}

fn address(recipient: &Recipient) -> Option<String> {
    invited_address(recipient.email_address.as_ref()?.address.as_deref()?)
}
