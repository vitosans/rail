//! Operation names and the `Operation` trait that ties a name to its request and response.

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::accounts::{
    AccountAddRequest, AccountRemoveRequest, AccountRemoveResponse, BeginResponse,
    ConsentBeginRequest, LoginBeginRequest,
};
use super::actions::{
    ActionApplyRequest, ActionApplyResponse, ActionRetryRequest, ActionRetryResponse,
    ActionUndoRequest, ActionUndoResponse,
};
use super::attachment_image::{AttachmentImageRequest, AttachmentImageResponse};
use super::attachments::{
    AttachmentOpenRequest, AttachmentOpenResponse, AttachmentSaveRequest, AttachmentSaveResponse,
};
use super::body::{BodyFetchRequest, BodyFetchResponse};
use super::calendar::{
    CalendarDisableRequest, CalendarDisableResponse, CalendarEnableRequest, CalendarEventRequest,
    CalendarEventsRequest, CalendarEventsResponse, CalendarListRequest, CalendarListResponse,
    EventDetail,
};
use super::calendar_edit::{
    CalendarChangeRequest, CalendarChangeResponse, CalendarCreateRequest, CalendarDeleteRequest,
    CalendarUpdateRequest, CalendarWriteResponse,
};
use super::calendar_invite::{CalendarInvitationsRequest, CalendarInvitationsResponse};
use super::calendar_write::{
    CalendarRespondRequest, CalendarRetryRequest, CalendarRetryResponse, CalendarUndoRequest,
    CalendarUndoResponse, CalendarWritesRequest, CalendarWritesResponse, RespondOutcome,
};
use super::daemon::{
    DaemonInfo, DaemonInfoRequest, DaemonStopRequest, DaemonStopResponse, HelloRequest,
    HelloResponse,
};
use super::drafts::{
    DraftDiscardRequest, DraftDiscardResponse, DraftImportRequest, DraftImportResponse,
    DraftPushRequest, DraftPushResponse, DraftSaveRequest, DraftSaveResponse, DraftSendRequest,
    DraftSendResponse,
};
use super::guide::{GuideRequest, GuideResponse};
use super::notes::{
    CalendarNoteRequest, CalendarNotesRequest, NoteReply, NoteSetReply, NoteSetRequest, NotesReply,
};
use super::pending::{CancelRequest, WaitRequest, WaitResponse};
use super::presets::{
    PresetFetchRequest, PresetFetchResponse, PresetsListRequest, PresetsListResponse,
};
use super::remote_image::{RemoteImageRequest, RemoteImageResponse};
use super::saved::{SavedSearchListResponse, SavedSearchPutRequest, SavedSearchRemoveRequest};
use super::secrets::{SecretsConfigureRequest, SecretsConfigureResponse};
use super::snooze::{SnoozeClearRequest, SnoozeClearResponse, SnoozeSetRequest, SnoozeSetResponse};
use super::status::{AccountsListRequest, AccountsListResponse, StatusRequest, StatusResponse};
use super::sync::{
    SearchRequest, SearchResponse, SyncNowRequest, SyncNowResponse, SyncStatusRequest,
    SyncStatusResponse,
};

/// The wire names. They never change once released.
pub mod names {
    pub const STATUS: &str = "status";
    pub const ACCOUNTS_LIST: &str = "accounts.list";
    pub const PRESETS_LIST: &str = "presets.list";
    pub const PRESET_FETCH: &str = "preset.fetch";
    pub const ACCOUNT_ADD_BEGIN: &str = "account.add.begin";
    pub const ACCOUNT_LOGIN_BEGIN: &str = "account.login.begin";
    pub const CONSENT_BEGIN: &str = "consent.begin";
    pub const ACCOUNT_REMOVE: &str = "account.remove";
    pub const SECRETS_CONFIGURE: &str = "secrets.configure";
    pub const GUIDE_PROVIDER: &str = "guide.provider";
    pub const PENDING_WAIT: &str = "pending.wait";
    pub const PENDING_CANCEL: &str = "pending.cancel";
    pub const SYNC_STATUS: &str = "sync.status";
    pub const SYNC_NOW: &str = "sync.now";
    pub const SEARCH: &str = "search";
    pub const BODY_FETCH: &str = "body.fetch";
    pub const ACTION_APPLY: &str = "action.apply";
    pub const ACTION_UNDO: &str = "action.undo";
    pub const ACTION_RETRY: &str = "action.retry";
    pub const DRAFT_SAVE: &str = "draft.save";
    pub const DRAFT_SEND: &str = "draft.send";
    pub const DRAFT_DISCARD: &str = "draft.discard";
    pub const DRAFT_PUSH: &str = "draft.push";
    pub const DRAFT_IMPORT: &str = "draft.import";
    pub const SNOOZE_SET: &str = "snooze.set";
    pub const SNOOZE_CLEAR: &str = "snooze.clear";
    pub const ATTACHMENT_SAVE: &str = "attachment.save";
    pub const ATTACHMENT_OPEN: &str = "attachment.open";
    pub const SAVED_SEARCH_PUT: &str = "saved_search.put";
    pub const SAVED_SEARCH_REMOVE: &str = "saved_search.remove";
    pub const ATTACHMENT_IMAGE: &str = "attachment.image";
    pub const CALENDAR_ENABLE_BEGIN: &str = "calendar.enable.begin";
    pub const CALENDAR_DISABLE: &str = "calendar.disable";
    pub const CALENDAR_LIST: &str = "calendar.list";
    pub const CALENDAR_EVENTS: &str = "calendar.events";
    pub const CALENDAR_EVENT: &str = "calendar.event";
    pub const CALENDAR_WRITES: &str = "calendar.writes";
    pub const CALENDAR_UNDO: &str = "calendar.undo";
    pub const CALENDAR_RETRY: &str = "calendar.retry";
    pub const CALENDAR_RESPOND: &str = "calendar.respond";
    pub const CALENDAR_INVITATIONS: &str = "calendar.invitations";
    pub const CALENDAR_CREATE: &str = "calendar.create";
    pub const CALENDAR_UPDATE: &str = "calendar.update";
    pub const CALENDAR_DELETE: &str = "calendar.delete";
    pub const CALENDAR_CHANGE: &str = "calendar.change";
    pub const CALENDAR_NOTES: &str = "calendar.notes";
    pub const CALENDAR_NOTE: &str = "calendar.note";
    pub const CALENDAR_NOTE_SET: &str = "calendar.note.set";
    pub const IMAGE_REMOTE: &str = "image.remote";
    pub const SPLIT_LIST: &str = "split.list";
    pub const SPLIT_ENABLE: &str = "split.enable";
    pub const SPLIT_CLEANUP: &str = "split.cleanup";
    pub const SPLIT_PUT: &str = "split.put";
    pub const SPLIT_DELETE: &str = "split.delete";
    pub const SPLIT_REORDER: &str = "split.reorder";
    pub const SPLIT_ROUTE: &str = "split.route";
    pub const SPLIT_ROUTE_PREVIEW: &str = "split.route.preview";
    pub const SPLIT_RULES_LIST: &str = "split.rules.list";
    pub const SPLIT_RULES_RESET: &str = "split.rules.reset";
    pub const SPLIT_TEACH_READ: &str = "split.teach.read";
    pub const SPLIT_TEACH_APPLY: &str = "split.teach.apply";
    pub const SPLIT_TEACH_FEEDBACK: &str = "split.teach.feedback";
    pub const SPLIT_TEACH_UNDO: &str = "split.teach.undo";
    pub const SPLIT_TEACH_BULK_READ: &str = "split.teach.bulk.read";
    pub const SPLIT_TEACH_BULK_APPLY: &str = "split.teach.bulk.apply";
    pub const SPLIT_TEACH_BULK_UNDO: &str = "split.teach.bulk.undo";
    pub const SPLIT_UNDO: &str = "split.undo";
    pub const SPLIT_RETRY: &str = "split.retry";
    pub const SPLIT_SETUP_BEGIN: &str = "split.setup.begin";
    pub const SPLIT_SETUP_VERIFY: &str = "split.setup.verify";
    pub const SPLIT_SETUP_COMMIT: &str = "split.setup.commit";
    pub const SPLIT_SETUP_CANCEL: &str = "split.setup.cancel";

    /// Every user operation, in the order of the specs' tables.
    pub const ALL: [&str; 72] = [
        STATUS,
        ACCOUNTS_LIST,
        PRESETS_LIST,
        PRESET_FETCH,
        ACCOUNT_ADD_BEGIN,
        ACCOUNT_LOGIN_BEGIN,
        CONSENT_BEGIN,
        ACCOUNT_REMOVE,
        SECRETS_CONFIGURE,
        GUIDE_PROVIDER,
        PENDING_WAIT,
        PENDING_CANCEL,
        SYNC_STATUS,
        SYNC_NOW,
        SEARCH,
        BODY_FETCH,
        ACTION_APPLY,
        ACTION_UNDO,
        ACTION_RETRY,
        DRAFT_SAVE,
        DRAFT_SEND,
        DRAFT_DISCARD,
        DRAFT_PUSH,
        DRAFT_IMPORT,
        SNOOZE_SET,
        SNOOZE_CLEAR,
        ATTACHMENT_SAVE,
        ATTACHMENT_OPEN,
        SAVED_SEARCH_PUT,
        SAVED_SEARCH_REMOVE,
        ATTACHMENT_IMAGE,
        CALENDAR_ENABLE_BEGIN,
        CALENDAR_DISABLE,
        CALENDAR_LIST,
        CALENDAR_EVENTS,
        CALENDAR_EVENT,
        CALENDAR_WRITES,
        CALENDAR_UNDO,
        CALENDAR_RETRY,
        CALENDAR_RESPOND,
        CALENDAR_INVITATIONS,
        CALENDAR_CREATE,
        CALENDAR_UPDATE,
        CALENDAR_DELETE,
        CALENDAR_CHANGE,
        CALENDAR_NOTES,
        CALENDAR_NOTE,
        CALENDAR_NOTE_SET,
        IMAGE_REMOTE,
        SPLIT_LIST,
        SPLIT_ENABLE,
        SPLIT_CLEANUP,
        SPLIT_PUT,
        SPLIT_DELETE,
        SPLIT_REORDER,
        SPLIT_ROUTE,
        SPLIT_ROUTE_PREVIEW,
        SPLIT_RULES_LIST,
        SPLIT_RULES_RESET,
        SPLIT_TEACH_READ,
        SPLIT_TEACH_APPLY,
        SPLIT_TEACH_FEEDBACK,
        SPLIT_TEACH_UNDO,
        SPLIT_TEACH_BULK_READ,
        SPLIT_TEACH_BULK_APPLY,
        SPLIT_TEACH_BULK_UNDO,
        SPLIT_UNDO,
        SPLIT_RETRY,
        SPLIT_SETUP_BEGIN,
        SPLIT_SETUP_VERIFY,
        SPLIT_SETUP_COMMIT,
        SPLIT_SETUP_CANCEL,
    ];

    /// The daemon's own methods: the handshake and its lifecycle. Not user operations.
    pub const HELLO: &str = "hello";
    pub const DAEMON_INFO: &str = "daemon.info";
    pub const DAEMON_STOP: &str = "daemon.stop";

    /// The notification the daemon sends to the connection that began a pending operation.
    pub const PENDING_FINISHED: &str = "pending.finished";

    /// Sent, to connections that asked with `sync.now { watch: true }`, on every status change.
    /// It may also be sent with the status unchanged when the store changed under an open
    /// reader (an inline picture's body refresh wrote a body), so a front end reads it again.
    pub const SYNC_PROGRESS: &str = "sync.progress";

    /// Sent, on the same watch as `sync.progress`, when Gmail refused an action for good.
    pub const ACTION_FAILED: &str = "action.failed";
    /// Sent, on the same watch as `sync.progress`, when snoozed threads came back to the inbox.
    pub const SNOOZE_WOKE: &str = "snooze.woke";
    pub const SPLIT_CHANGED: &str = "split.changed";
    pub const SPLIT_STATUS: &str = "split.status";
    pub const SPLIT_TRAINING: &str = "split.training";
}

/// One operation: its wire name and the types it takes and returns.
pub trait Operation {
    const NAME: &'static str;
    type Request: Serialize + DeserializeOwned + JsonSchema + Send + Sync + 'static;
    type Response: Serialize + DeserializeOwned + JsonSchema + Send + Sync + 'static;
}

macro_rules! operation {
    ($(#[$doc:meta])* $marker:ident, $name:expr, $request:ty, $response:ty) => {
        $(#[$doc])*
        pub struct $marker;

        impl Operation for $marker {
            const NAME: &'static str = $name;
            type Request = $request;
            type Response = $response;
        }
    };
}

operation!(
    /// Everything `rail doctor` reports, plus the daemon's own state.
    Status,
    names::STATUS,
    StatusRequest,
    StatusResponse
);
operation!(
    SplitList,
    names::SPLIT_LIST,
    super::splits::SplitListRequest,
    super::splits::SplitListResponse
);
operation!(
    SplitEnable,
    names::SPLIT_ENABLE,
    super::splits::SplitEnableRequest,
    super::splits::SplitEnableResponse
);
operation!(
    SplitCleanup,
    names::SPLIT_CLEANUP,
    super::splits::SplitCleanupRequest,
    super::splits::SplitCleanupResponse
);
operation!(
    SplitPut,
    names::SPLIT_PUT,
    super::splits::SplitPutRequest,
    super::splits::SplitPutResponse
);
operation!(
    SplitDelete,
    names::SPLIT_DELETE,
    super::splits::SplitDeleteRequest,
    super::splits::SplitDeleteResponse
);
operation!(
    SplitReorder,
    names::SPLIT_REORDER,
    super::splits::SplitReorderRequest,
    super::splits::SplitReorderResponse
);
operation!(
    SplitRoute,
    names::SPLIT_ROUTE,
    super::splits::SplitRouteRequest,
    super::splits::SplitRouteResponse
);
operation!(
    SplitRoutePreview,
    names::SPLIT_ROUTE_PREVIEW,
    super::splits::SplitRoutePreviewRequest,
    super::splits::SplitRoutePreviewResponse
);
operation!(
    SplitRulesList,
    names::SPLIT_RULES_LIST,
    super::splits::SplitRulesListRequest,
    super::splits::SplitRulesListResponse
);
operation!(
    SplitRulesReset,
    names::SPLIT_RULES_RESET,
    super::splits::SplitRulesResetRequest,
    super::splits::SplitRulesResetResponse
);
operation!(
    SplitTeachRead,
    names::SPLIT_TEACH_READ,
    super::splits::SplitTeachReadRequest,
    super::splits::SplitTeachReadResponse
);
operation!(
    SplitTeachApply,
    names::SPLIT_TEACH_APPLY,
    super::splits::SplitTeachApplyRequest,
    super::splits::SplitRouteResponse
);
operation!(
    SplitTeachFeedback,
    names::SPLIT_TEACH_FEEDBACK,
    super::splits::SplitTeachFeedbackRequest,
    super::splits::SplitRouteResponse
);
operation!(
    SplitTeachUndo,
    names::SPLIT_TEACH_UNDO,
    super::splits::SplitTeachUndoRequest,
    super::splits::SplitUndoResponse
);
operation!(
    SplitTeachBulkRead,
    names::SPLIT_TEACH_BULK_READ,
    super::splits::SplitTeachBulkReadRequest,
    super::splits::SplitTeachBulkReadResponse
);
operation!(
    SplitTeachBulkApply,
    names::SPLIT_TEACH_BULK_APPLY,
    super::splits::SplitTeachBulkApplyRequest,
    super::splits::SplitRouteResponse
);
operation!(
    SplitTeachBulkUndo,
    names::SPLIT_TEACH_BULK_UNDO,
    super::splits::SplitTeachBulkUndoRequest,
    super::splits::SplitUndoResponse
);
operation!(
    SplitUndo,
    names::SPLIT_UNDO,
    super::splits::SplitUndoRequest,
    super::splits::SplitUndoResponse
);
operation!(
    SplitRetry,
    names::SPLIT_RETRY,
    super::splits::SplitRetryRequest,
    super::splits::SplitRetryResponse
);
operation!(
    SplitSetupBegin,
    names::SPLIT_SETUP_BEGIN,
    super::splits::SplitSetupBeginRequest,
    super::splits::SplitSetupBeginResponse
);
operation!(
    SplitSetupVerify,
    names::SPLIT_SETUP_VERIFY,
    super::splits::SplitSetupVerifyRequest,
    super::splits::SplitSetupVerifyResponse
);
operation!(
    SplitSetupCommit,
    names::SPLIT_SETUP_COMMIT,
    super::splits::SplitSetupCommitRequest,
    super::splits::SplitSetupCommitResponse
);
operation!(
    SplitSetupCancel,
    names::SPLIT_SETUP_CANCEL,
    super::splits::SplitSetupCancelRequest,
    super::splits::SplitSetupCancelResponse
);
operation!(
    /// Configured accounts, token presence and `ai_send` policy.
    AccountsList,
    names::ACCOUNTS_LIST,
    AccountsListRequest,
    AccountsListResponse
);
operation!(
    /// Presets in the known directories.
    PresetsList,
    names::PRESETS_LIST,
    PresetsListRequest,
    PresetsListResponse
);
operation!(
    /// One preset from an `https` URL or a file.
    PresetFetch,
    names::PRESET_FETCH,
    PresetFetchRequest,
    PresetFetchResponse
);
operation!(
    /// Validate a new account, start its login and return the URL; persists on completion.
    AccountAddBegin,
    names::ACCOUNT_ADD_BEGIN,
    AccountAddRequest,
    BeginResponse
);
operation!(
    /// Log in again to an account already in `config.toml`.
    AccountLoginBegin,
    names::ACCOUNT_LOGIN_BEGIN,
    LoginBeginRequest,
    BeginResponse
);
operation!(
    /// Microsoft admin consent for one concrete tenant.
    ConsentBegin,
    names::CONSENT_BEGIN,
    ConsentBeginRequest,
    BeginResponse
);
operation!(
    /// Remove an account's config entry and tokens; its mail rows stay.
    AccountRemove,
    names::ACCOUNT_REMOVE,
    AccountRemoveRequest,
    AccountRemoveResponse
);
operation!(
    /// Choose the token backend and optionally move existing tokens.
    SecretsConfigure,
    names::SECRETS_CONFIGURE,
    SecretsConfigureRequest,
    SecretsConfigureResponse
);
operation!(
    /// Step-by-step provider setup for an agent.
    GuideProvider,
    names::GUIDE_PROVIDER,
    GuideRequest,
    GuideResponse
);
operation!(
    /// Wait, at most five minutes per call, for a begun login or consent.
    PendingWait,
    names::PENDING_WAIT,
    WaitRequest,
    WaitResponse
);
operation!(
    /// Cancel a begun login or consent. A save in progress is never cancelled.
    PendingCancel,
    names::PENDING_CANCEL,
    CancelRequest,
    WaitResponse
);
operation!(
    /// Every account's sync status, or one account's.
    SyncStatus,
    names::SYNC_STATUS,
    SyncStatusRequest,
    SyncStatusResponse
);
operation!(
    /// Wake one account's sync, or every account's.
    SyncNow,
    names::SYNC_NOW,
    SyncNowRequest,
    SyncNowResponse
);
operation!(
    /// Search the store and the provider's whole mailbox.
    Search,
    names::SEARCH,
    SearchRequest,
    SearchResponse
);
operation!(
    /// Fetch bodies the store does not hold yet; one outcome per message, never a body.
    BodyFetch,
    names::BODY_FETCH,
    BodyFetchRequest,
    BodyFetchResponse
);
operation!(
    /// Change threads now in the store and queue the change for Gmail. Terminal-only.
    ActionApply,
    names::ACTION_APPLY,
    ActionApplyRequest,
    ActionApplyResponse
);
operation!(
    /// Take back queued changes that have not been sent. Terminal-only.
    ActionUndo,
    names::ACTION_UNDO,
    ActionUndoRequest,
    ActionUndoResponse
);
operation!(
    /// Send a refused change again. Terminal-only.
    ActionRetry,
    names::ACTION_RETRY,
    ActionRetryRequest,
    ActionRetryResponse
);
operation!(
    /// Create or update a draft, checked before anything is stored. Terminal-only.
    DraftSave,
    names::DRAFT_SAVE,
    DraftSaveRequest,
    DraftSaveResponse
);
operation!(
    /// Queue a draft to be sent once the undo grace is over. Terminal-only.
    DraftSend,
    names::DRAFT_SEND,
    DraftSendRequest,
    DraftSendResponse
);
operation!(
    /// Delete a draft that is not being sent. Terminal-only.
    DraftDiscard,
    names::DRAFT_DISCARD,
    DraftDiscardRequest,
    DraftDiscardResponse
);
operation!(
    /// Queue a draft's save to Gmail's Drafts, after the undo grace. Terminal-only.
    DraftPush,
    names::DRAFT_PUSH,
    DraftPushRequest,
    DraftPushResponse
);
operation!(
    /// Make a local draft of a Gmail draft, keeping its Gmail ids. Terminal-only.
    DraftImport,
    names::DRAFT_IMPORT,
    DraftImportRequest,
    DraftImportResponse
);
operation!(
    /// Write a message's attachments into a directory the client resolved; answers one outcome
    /// and a path per part, never bytes. Terminal-only.
    AttachmentSave,
    names::ATTACHMENT_SAVE,
    AttachmentSaveRequest,
    AttachmentSaveResponse
);
operation!(
    /// Write one attachment into a private cache directory for the system opener; answers its
    /// path, never bytes. Terminal-only.
    AttachmentOpen,
    names::ATTACHMENT_OPEN,
    AttachmentOpenRequest,
    AttachmentOpenResponse
);
operation!(
    /// Write one inline picture into Rail's image cache for the reader; answers its path,
    /// never bytes. Terminal-only.
    AttachmentImage,
    names::ATTACHMENT_IMAGE,
    AttachmentImageRequest,
    AttachmentImageResponse
);
operation!(
    /// Sign an account in again with the calendar permissions added, read its calendar list
    /// once, then turn its calendar on. Terminal-only.
    CalendarEnableBegin,
    names::CALENDAR_ENABLE_BEGIN,
    CalendarEnableRequest,
    BeginResponse
);
operation!(
    /// Turn an account's calendar off and remove its stored calendars and events; the tokens
    /// stay. Terminal-only.
    CalendarDisable,
    names::CALENDAR_DISABLE,
    CalendarDisableRequest,
    CalendarDisableResponse
);
operation!(
    /// The stored calendars of the accounts with their calendar on. Terminal-only.
    CalendarList,
    names::CALENDAR_LIST,
    CalendarListRequest,
    CalendarListResponse
);
operation!(
    /// The stored events that overlap a span of local days, earliest first. Terminal-only.
    CalendarEvents,
    names::CALENDAR_EVENTS,
    CalendarEventsRequest,
    CalendarEventsResponse
);
operation!(
    /// One stored event with its description and attendees. Terminal-only.
    CalendarEvent,
    names::CALENDAR_EVENT,
    CalendarEventRequest,
    EventDetail
);
operation!(
    /// The calendar outbox of the accounts with their calendar on: every queued, sending,
    /// sent and failed change, by row. Terminal-only.
    CalendarWrites,
    names::CALENDAR_WRITES,
    CalendarWritesRequest,
    CalendarWritesResponse
);
operation!(
    /// Take back queued calendar changes that are not being sent yet, or that failed.
    /// Terminal-only.
    CalendarUndo,
    names::CALENDAR_UNDO,
    CalendarUndoRequest,
    CalendarUndoResponse
);
operation!(
    /// Queue a failed calendar change again, due now. Terminal-only.
    CalendarRetry,
    names::CALENDAR_RETRY,
    CalendarRetryRequest,
    CalendarRetryResponse
);
operation!(
    /// Answer an invitation on a stored event: queue the answer, with an optional note, for
    /// the account's calendar task to send. Terminal-only.
    CalendarRespond,
    names::CALENDAR_RESPOND,
    CalendarRespondRequest,
    RespondOutcome
);
operation!(
    /// The meeting invitations in the mail of the accounts with their calendar on: requests
    /// received in the last 31 days or for an event still to come (a named message's whatever
    /// its age), newest first, each with what its answer is now. Terminal-only.
    CalendarInvitations,
    names::CALENDAR_INVITATIONS,
    CalendarInvitationsRequest,
    CalendarInvitationsResponse
);
operation!(
    /// Queue a new event on a calendar the account can write to. Terminal-only.
    CalendarCreate,
    names::CALENDAR_CREATE,
    CalendarCreateRequest,
    CalendarWriteResponse
);
operation!(
    /// Queue a change to an event the account organizes. Terminal-only.
    CalendarUpdate,
    names::CALENDAR_UPDATE,
    CalendarUpdateRequest,
    CalendarWriteResponse
);
operation!(
    /// Queue the deletion of an event the account organizes. Terminal-only.
    CalendarDelete,
    names::CALENDAR_DELETE,
    CalendarDeleteRequest,
    CalendarWriteResponse
);
operation!(
    /// A queued new event or failed change, given back to be edited again. Terminal-only.
    CalendarChangeRead,
    names::CALENDAR_CHANGE,
    CalendarChangeRequest,
    CalendarChangeResponse
);
operation!(
    /// The notes of a span of local days, by their first lines. Terminal-only.
    CalendarNotes,
    names::CALENDAR_NOTES,
    CalendarNotesRequest,
    NotesReply
);
operation!(
    /// One note, whole: a day's, an event's, or a kept note's by its id. Terminal-only.
    CalendarNote,
    names::CALENDAR_NOTE,
    CalendarNoteRequest,
    NoteReply
);
operation!(
    /// Write or remove a note, unless it changed since the text was begun. Terminal-only.
    CalendarNoteSet,
    names::CALENDAR_NOTE_SET,
    NoteSetRequest,
    NoteSetReply
);
operation!(
    /// Write one picture a mail names by its web address into Rail's image cache for the
    /// reader; answers its path, never bytes. Terminal-only.
    ImageRemote,
    names::IMAGE_REMOTE,
    RemoteImageRequest,
    RemoteImageResponse
);
operation!(
    /// Save a search, or rename one, in `config.toml`; answers the whole new list.
    /// Terminal-only.
    SavedSearchPut,
    names::SAVED_SEARCH_PUT,
    SavedSearchPutRequest,
    SavedSearchListResponse
);
operation!(
    /// Remove a saved search; the mail it finds is not touched. Terminal-only.
    SavedSearchRemove,
    names::SAVED_SEARCH_REMOVE,
    SavedSearchRemoveRequest,
    SavedSearchListResponse
);
operation!(
    /// The handshake: protocol and Rail versions.
    Hello,
    names::HELLO,
    HelloRequest,
    HelloResponse
);
operation!(
    /// The daemon's pid, version, socket and load, without touching config or store.
    DaemonInfoOp,
    names::DAEMON_INFO,
    DaemonInfoRequest,
    DaemonInfo
);
operation!(
    /// Ask the daemon to exit once running saves finish.
    DaemonStop,
    names::DAEMON_STOP,
    DaemonStopRequest,
    DaemonStopResponse
);
operation!(
    /// Archive threads now and put them back at a time. Terminal-only.
    SnoozeSet,
    names::SNOOZE_SET,
    SnoozeSetRequest,
    SnoozeSetResponse
);
operation!(
    /// Put snoozed threads back now. Terminal-only.
    SnoozeClear,
    names::SNOOZE_CLEAR,
    SnoozeClearRequest,
    SnoozeClearResponse
);
