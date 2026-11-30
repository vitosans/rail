-- Rail schema v13: calendars, their events and the events' attendees, as the provider last
-- returned them. A timed event is two UTC instants; an all-day event is two dates, the end
-- exclusive. A calendar is keyed by (account_id, remote_id), an event by (calendar_id,
-- remote_id); a recurring event is one row per occurrence, sharing series_remote. Each sync
-- pass upserts what it read, so an event still there keeps its id.

CREATE TABLE IF NOT EXISTS calendars (
  id           INTEGER PRIMARY KEY,
  account_id   INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  remote_id    TEXT    NOT NULL,          -- Google calendarList id; Graph calendar id
  name         TEXT    NOT NULL,
  color        TEXT,                      -- '#rrggbb' from the provider, or NULL
  is_primary   INTEGER NOT NULL DEFAULT 0 CHECK (is_primary IN (0, 1)),
  can_write    INTEGER NOT NULL DEFAULT 0 CHECK (can_write IN (0, 1)),
  selected     INTEGER NOT NULL DEFAULT 1 CHECK (selected IN (0, 1)),  -- shown in the provider's UI
  time_zone    TEXT,                      -- IANA name, or NULL
  window_start INTEGER,                   -- the last good pass's window, Unix seconds
  window_end   INTEGER,
  synced_at    INTEGER,
  UNIQUE (account_id, remote_id)
);
CREATE TABLE IF NOT EXISTS events (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  calendar_id   INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
  remote_id     TEXT    NOT NULL,         -- one occurrence's id (Google instance id, Graph id)
  series_remote TEXT,                     -- Google recurringEventId, Graph seriesMasterId
  ical_uid      TEXT,
  etag          TEXT,
  summary       TEXT    NOT NULL DEFAULT '',
  location      TEXT,
  body          TEXT,                     -- plain text (04 converts)
  all_day       INTEGER NOT NULL CHECK (all_day IN (0, 1)),
  starts_at     INTEGER,  ends_at  INTEGER,   -- timed: UTC Unix seconds
  start_date    TEXT,     end_date TEXT,      -- all-day: 'YYYY-MM-DD', end exclusive
  time_zone     TEXT,                     -- the event's own IANA zone, when known
  status        TEXT NOT NULL CHECK (status IN ('confirmed', 'tentative', 'cancelled')),
  my_response   TEXT NOT NULL CHECK (my_response IN
                  ('none', 'organizer', 'needs_action', 'accepted', 'tentative', 'declined')),
  organizer_name TEXT, organizer_address TEXT,
  join_url      TEXT,                     -- Meet or Teams link
  UNIQUE (calendar_id, remote_id),
  -- Each end is checked for NULL on its own: a comparison with NULL is NULL, which a CHECK passes.
  CHECK ((all_day = 0 AND starts_at IS NOT NULL AND ends_at IS NOT NULL AND ends_at >= starts_at
          AND start_date IS NULL AND end_date IS NULL)
      OR (all_day = 1 AND start_date IS NOT NULL AND end_date IS NOT NULL AND end_date > start_date
          AND starts_at IS NULL AND ends_at IS NULL))
);
CREATE INDEX IF NOT EXISTS events_timed  ON events(calendar_id, starts_at) WHERE all_day = 0;
CREATE INDEX IF NOT EXISTS events_dated  ON events(calendar_id, start_date) WHERE all_day = 1;
CREATE INDEX IF NOT EXISTS events_by_uid ON events(ical_uid) WHERE ical_uid IS NOT NULL;
CREATE TABLE IF NOT EXISTS event_attendees (
  event_id INTEGER NOT NULL REFERENCES events(id) ON DELETE CASCADE,
  address  TEXT NOT NULL,
  name     TEXT,
  role     TEXT NOT NULL CHECK (role IN ('required', 'optional', 'resource')),
  response TEXT NOT NULL CHECK (response IN
             ('none', 'organizer', 'needs_action', 'accepted', 'tentative', 'declined')),
  PRIMARY KEY (event_id, address)
);
