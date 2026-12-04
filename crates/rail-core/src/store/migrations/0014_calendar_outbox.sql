-- Rail schema v14: the calendar outbox. Each row is one change the user made to a calendar,
-- queued until the account's calendar task sends it: pending, then inflight while it is sent,
-- then sent until a re-read of its calendar shows the change, or failed. Mail's outbox keeps
-- its own table: its kinds, its per-thread order and its local changes are mail's.

CREATE TABLE IF NOT EXISTS calendar_outbox (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,  -- never reused: a queued create shows as -id
  account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind            TEXT    NOT NULL CHECK (kind IN ('respond', 'create', 'update', 'delete')),
  scope           TEXT    NOT NULL DEFAULT 'one' CHECK (scope IN ('one', 'series')),
  calendar_remote TEXT    NOT NULL,
  event_id        INTEGER,          -- the stored event acted on; no FK, since events.id is never reused
  event_remote    TEXT,             -- the occurrence; a create's is chosen (Google) or filled when sent (Graph); NULL for an answer to an invitation with no stored event
  series_remote   TEXT,             -- the event's series, when it has one
  label           TEXT    NOT NULL, -- the summary when queued, for the queue and for errors
  starts_at       INTEGER,          -- the start when queued: timed ...
  start_date      TEXT,             -- ... or all-day
  payload         TEXT    NOT NULL, -- JSON: the CalendarChange
  state           TEXT    NOT NULL DEFAULT 'pending'
                    CHECK (state IN ('pending', 'inflight', 'sent', 'failed')),
  not_before      INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  inflight_at     INTEGER,          -- the first claim; kept, so a resend checks the provider first
  sent_at         INTEGER,
  rereads         INTEGER NOT NULL DEFAULT 0,  -- re-reads of its calendar since it was sent
  last_error      TEXT,
  client_token    TEXT    NOT NULL UNIQUE,
  created_at      INTEGER NOT NULL,
  message_id      INTEGER,          -- an answer to a message's invitation; no FK: message ids are reused
  ical_uid        TEXT,             -- the event's iCalendar UID, from the event or the invitation
  CHECK (kind <> 'create' OR (event_id IS NULL AND message_id IS NULL)),
  CHECK (kind = 'create' OR event_id IS NOT NULL OR message_id IS NOT NULL),
  CHECK (message_id IS NULL OR kind = 'respond'),
  CHECK (kind = 'create' OR event_remote IS NOT NULL OR (message_id IS NOT NULL AND event_id IS NULL)),
  CHECK (scope = 'one' OR series_remote IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS calendar_outbox_due ON calendar_outbox(account_id, state, not_before);
CREATE INDEX IF NOT EXISTS calendar_outbox_event ON calendar_outbox(event_id) WHERE event_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS calendar_outbox_message ON calendar_outbox(message_id) WHERE message_id IS NOT NULL;

-- The meeting invitation a message carries, written each time its body is fetched. The parsed
-- columns are replaced then; the answer columns are kept.
CREATE TABLE IF NOT EXISTS invitations (
  message_id    INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
  method        TEXT    NOT NULL CHECK (method IN ('request', 'cancel')),
  ical_uid      TEXT,              -- Gmail: the UID. Graph: none (its iCalUId differs per occurrence)
  sequence      INTEGER NOT NULL DEFAULT 0,
  recurrence_id TEXT,              -- as written, with its parameter, validated
  recurring     INTEGER NOT NULL DEFAULT 0 CHECK (recurring IN (0, 1)),
  organizer     TEXT,
  attendee      TEXT,              -- the account's own address when it is an ATTENDEE
  summary       TEXT,              -- NULL: the message's subject stands in
  starts_at     INTEGER, ends_at INTEGER, start_date TEXT, end_date TEXT,
  start_text    TEXT,              -- wall clock and zone label when the zone is unknown
  event_remote  TEXT,              -- Graph: the event the request points to
  outdated      INTEGER NOT NULL DEFAULT 0 CHECK (outdated IN (0, 1)),  -- Graph isOutOfDate
  answer        TEXT CHECK (answer IN ('accepted', 'tentative', 'declined')),
  answered_at   INTEGER,
  answered_by   TEXT CHECK (answered_by IN ('calendar', 'mail'))
);
CREATE INDEX IF NOT EXISTS invitations_by_uid ON invitations(ical_uid) WHERE ical_uid IS NOT NULL;
CREATE INDEX IF NOT EXISTS invitations_by_event ON invitations(event_remote) WHERE event_remote IS NOT NULL;
