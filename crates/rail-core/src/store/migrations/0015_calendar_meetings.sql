-- Rail schema v15: whether a calendar can make a meeting link, and the key a new event is
-- created under, with what Rail knows of a try that ended without an answer. It cannot be run
-- twice, because SQLite has no ADD COLUMN IF NOT EXISTS.

ALTER TABLE calendars ADD COLUMN can_meet INTEGER CHECK (can_meet IN (0, 1));
-- NULL: not read since the upgrade

-- The key every try of one new event sends, drawn when it is queued.
ALTER TABLE calendar_outbox ADD COLUMN create_key TEXT;
-- NULL when no try ended without an answer, 'maybe' when one did. Rail writes only those two
-- values; the others are reserved.
ALTER TABLE calendar_outbox ADD COLUMN landed TEXT
    CHECK (landed IN ('maybe','check','no','gone','found'));
-- When that try ended, Unix seconds. Nothing reads it yet.
ALTER TABLE calendar_outbox ADD COLUMN doubt_at INTEGER;
-- 0, and reserved: Rail writes nothing else. Its CHECK keeps all four columns to creates: ADD
-- COLUMN cannot add a table constraint, and SQLite checks a column's CHECK on every write of
-- the row.
ALTER TABLE calendar_outbox ADD COLUMN key_reused INTEGER NOT NULL DEFAULT 0
    CHECK (kind = 'create' OR (create_key IS NULL AND landed IS NULL
        AND doubt_at IS NULL AND key_reused = 0));
CREATE UNIQUE INDEX calendar_outbox_create_key
    ON calendar_outbox(account_id, calendar_remote, create_key)
    WHERE create_key IS NOT NULL;
