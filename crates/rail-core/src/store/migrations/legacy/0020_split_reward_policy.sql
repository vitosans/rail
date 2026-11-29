-- Only explicit human feedback has a shown action. Older examples stay unsigned.
ALTER TABLE split_personal_examples ADD COLUMN shown INTEGER CHECK(shown IN (-1,1));
ALTER TABLE split_personal_examples ADD COLUMN fact TEXT;
ALTER TABLE split_personal_undo ADD COLUMN shown INTEGER CHECK(shown IN (-1,1));
ALTER TABLE split_personal_undo ADD COLUMN fact TEXT;
ALTER TABLE split_memberships ADD COLUMN reward_version INTEGER;

CREATE TABLE split_reward_clock (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>=0)
);
INSERT INTO split_reward_clock VALUES(1,0);
CREATE TABLE split_reward_models (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    wanted INTEGER NOT NULL, active INTEGER NOT NULL DEFAULT 0,
    last_ordinal INTEGER NOT NULL DEFAULT 0,
    weights BLOB CHECK(weights IS NULL OR (typeof(weights)='blob' AND length(weights)=553)),
    PRIMARY KEY(account_id,split_id)
);
CREATE INDEX split_reward_dirty ON split_reward_models(wanted) WHERE wanted<>active;
CREATE INDEX split_reward_events ON split_personal_examples(account_id,split_id,ordinal) WHERE shown IS NOT NULL;
CREATE INDEX split_unsigned_examples ON split_personal_examples(account_id,split_id) WHERE shown IS NULL;
CREATE TABLE split_reward_overflow (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE
);
CREATE TABLE split_reward_recheck (
    thread_id INTEGER PRIMARY KEY REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    nonce BLOB NOT NULL CHECK(length(nonce)=16)
);
CREATE TRIGGER split_reward_added AFTER INSERT ON split_personal_examples WHEN NEW.shown IS NOT NULL BEGIN
    UPDATE split_reward_clock SET revision=revision+1 WHERE id=1;
    INSERT INTO split_reward_models(account_id,split_id,wanted)
      SELECT NEW.account_id,NEW.split_id,revision FROM split_reward_clock WHERE id=1
      ON CONFLICT(account_id,split_id) DO UPDATE SET wanted=excluded.wanted;
END;
-- Withdraw a snapshot that contains a removed reward immediately, including
-- during Forget, Undo, capacity eviction, and account or criterion changes.
CREATE TRIGGER split_reward_removed AFTER DELETE ON split_personal_examples WHEN OLD.shown IS NOT NULL BEGIN
    UPDATE split_reward_clock SET revision=revision+1 WHERE id=1;
    UPDATE split_reward_models SET wanted=(SELECT revision FROM split_reward_clock WHERE id=1),
      active=0,last_ordinal=0,weights=NULL WHERE account_id=OLD.account_id AND split_id=OLD.split_id;
    DELETE FROM split_reward_models WHERE account_id=OLD.account_id AND split_id=OLD.split_id AND NOT EXISTS(
      SELECT 1 FROM split_personal_examples WHERE account_id=OLD.account_id AND split_id=OLD.split_id AND shown IS NOT NULL);
    DELETE FROM split_reward_overflow WHERE account_id=OLD.account_id AND NOT EXISTS(
      SELECT 1 FROM split_reward_models WHERE account_id=OLD.account_id);
END;
