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
  event_remote    TEXT,             -- the occurrence; a create's is chosen (Google) or filled when sent (Graph)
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
  CHECK ((kind = 'create') = (event_id IS NULL)),
  CHECK (kind = 'create' OR event_remote IS NOT NULL),
  CHECK (scope = 'one' OR series_remote IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS calendar_outbox_due ON calendar_outbox(account_id, state, not_before);
CREATE INDEX IF NOT EXISTS calendar_outbox_event ON calendar_outbox(event_id) WHERE event_id IS NOT NULL;
