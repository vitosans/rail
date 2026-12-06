-- Rail schema v16: notes, the user's private text for a day (on every calendar, so it belongs
-- to no account) or for one event occurrence. They are never sent to a provider.
-- An event note is keyed by the provider's ids, with no key to events or calendars: a pass
-- deletes events that leave the window, a calendar that leaves the list or is turned off takes
-- its events, and an event that comes back gets a new row id (AUTOINCREMENT). The provider's
-- ids stay the same, so the note finds its event again and no delete touches it. Its copies of
-- the event's summary and start give a note whose event is gone a title and a time.

CREATE TABLE IF NOT EXISTS day_notes (
  day        TEXT    PRIMARY KEY,          -- 'YYYY-MM-DD', a calendar date with no zone
  body       TEXT    NOT NULL CHECK (body <> ''),
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS event_notes (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  calendar_remote TEXT    NOT NULL,
  event_remote    TEXT    NOT NULL,
  summary         TEXT    NOT NULL,        -- copies of the event, for a note whose event is gone
  all_day         INTEGER NOT NULL CHECK (all_day IN (0, 1)),
  starts_at       INTEGER,                 -- timed: UTC Unix seconds
  start_date      TEXT,                    -- all-day: 'YYYY-MM-DD'
  body            TEXT    NOT NULL CHECK (body <> ''),
  updated_at      INTEGER NOT NULL,
  UNIQUE (account_id, calendar_remote, event_remote),
  CHECK ((all_day = 0 AND starts_at IS NOT NULL AND start_date IS NULL)
      OR (all_day = 1 AND start_date IS NOT NULL AND starts_at IS NULL))
);
CREATE INDEX IF NOT EXISTS event_notes_timed ON event_notes(starts_at)  WHERE all_day = 0;
CREATE INDEX IF NOT EXISTS event_notes_dated ON event_notes(start_date) WHERE all_day = 1;

-- The copies follow the event while it is stored. A pass upserts every event of its window on
-- every poll, so the WHEN runs the body only when a copied value changed. Neither trigger
-- touches a note's body or updated_at.
CREATE TRIGGER IF NOT EXISTS event_notes_follow_update
AFTER UPDATE OF summary, all_day, starts_at, start_date ON events
WHEN old.summary IS NOT new.summary OR old.all_day IS NOT new.all_day
  OR old.starts_at IS NOT new.starts_at OR old.start_date IS NOT new.start_date
BEGIN
  UPDATE event_notes
     SET summary = new.summary, all_day = new.all_day,
         starts_at = new.starts_at, start_date = new.start_date
   WHERE event_remote = new.remote_id
     AND (account_id, calendar_remote) =
         (SELECT account_id, remote_id FROM calendars WHERE id = new.calendar_id);
END;

-- An event that comes back, perhaps changed since its note last saw it.
CREATE TRIGGER IF NOT EXISTS event_notes_follow_insert
AFTER INSERT ON events
BEGIN
  UPDATE event_notes
     SET summary = new.summary, all_day = new.all_day,
         starts_at = new.starts_at, start_date = new.start_date
   WHERE event_remote = new.remote_id
     AND (account_id, calendar_remote) =
         (SELECT account_id, remote_id FROM calendars WHERE id = new.calendar_id);
END;
