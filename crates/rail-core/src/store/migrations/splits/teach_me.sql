CREATE TABLE split_personal_clock (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>=0)
);

CREATE TABLE split_personal_scopes (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL,
    last_include INTEGER NOT NULL DEFAULT 0,
    last_exclude INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(account_id,split_id)
);

CREATE TABLE split_personal_examples (
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    decision INTEGER NOT NULL CHECK(decision IN (-1,1)),
    features BLOB NOT NULL CHECK(typeof(features)='blob' AND length(features) BETWEEN 1 AND 512),
    ordinal INTEGER PRIMARY KEY,
    used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)),
    shown INTEGER CHECK(shown IN (-1,1)),
    fact TEXT,
    UNIQUE(thread_id,split_id)
);

CREATE TABLE split_personal_undo (
    id INTEGER PRIMARY KEY CHECK(id=1),
    token TEXT NOT NULL REFERENCES split_undo(token) ON DELETE CASCADE,
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    decision INTEGER NOT NULL CHECK(decision IN (-1,1)),
    fingerprint BLOB NOT NULL CHECK(typeof(fingerprint)='blob' AND length(fingerprint)=32),
    used INTEGER NOT NULL CHECK(used IN (0,1)),
    shown INTEGER CHECK(shown IN (-1,1)),
    fact TEXT
);

CREATE TABLE split_personal_reviews (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    token BLOB NOT NULL CHECK(length(token)=16),
    folder INTEGER NOT NULL DEFAULT 0,
    cursor INTEGER NOT NULL DEFAULT 0,
    until_row INTEGER NOT NULL,
    pages INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE split_reward_clock (
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>=0)
);

CREATE TABLE split_reward_models (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    wanted INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 0,
    last_ordinal INTEGER NOT NULL DEFAULT 0,
    weights BLOB CHECK(weights IS NULL OR (typeof(weights)='blob' AND length(weights)=553)),
    PRIMARY KEY(account_id,split_id)
);

CREATE TABLE split_reward_overflow (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE
);

CREATE TABLE split_reward_recheck (
    thread_id INTEGER PRIMARY KEY REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    nonce BLOB NOT NULL CHECK(length(nonce)=16)
);

CREATE TABLE split_bulk_teach_undo (
    id INTEGER PRIMARY KEY CHECK (id=1),
    token TEXT NOT NULL,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    before_json TEXT NOT NULL CHECK(octet_length(before_json)<=65536)
);

CREATE INDEX split_reconcile_personal_arrivals ON split_reconcile_dirty(thread_id) WHERE personal_arrival=1;

CREATE INDEX split_personal_scopes_by_split ON split_personal_scopes(split_id);

CREATE INDEX split_personal_examples_scope ON split_personal_examples(account_id,split_id,ordinal);

CREATE INDEX split_personal_examples_split ON split_personal_examples(split_id);

CREATE INDEX split_personal_review_order ON split_personal_reviews(pages,account_id);

CREATE INDEX split_reward_dirty ON split_reward_models(wanted) WHERE wanted<>active;

CREATE INDEX split_reward_events ON split_personal_examples(account_id,split_id,ordinal) WHERE shown IS NOT NULL;

CREATE INDEX split_unsigned_examples ON split_personal_examples(account_id,split_id) WHERE shown IS NULL;

CREATE TRIGGER split_personal_example_added AFTER INSERT ON split_personal_examples BEGIN
    UPDATE split_personal_clock SET revision=revision+1 WHERE id=1;
    INSERT INTO split_personal_scopes(account_id,split_id,revision,last_include,last_exclude)
      SELECT NEW.account_id,NEW.split_id,revision,
        CASE NEW.decision WHEN 1 THEN revision ELSE 0 END,
        CASE NEW.decision WHEN -1 THEN revision ELSE 0 END
      FROM split_personal_clock WHERE id=1
      ON CONFLICT(account_id,split_id) DO UPDATE SET revision=excluded.revision,
        last_include=max(last_include,excluded.last_include),last_exclude=max(last_exclude,excluded.last_exclude);
END;

CREATE TRIGGER split_personal_example_removed AFTER DELETE ON split_personal_examples BEGIN
    UPDATE split_personal_clock SET revision=revision+1 WHERE id=1;
    UPDATE split_personal_scopes SET revision=(SELECT revision FROM split_personal_clock WHERE id=1)
      WHERE account_id=OLD.account_id AND split_id=OLD.split_id;
    DELETE FROM split_personal_scopes WHERE account_id=OLD.account_id AND split_id=OLD.split_id
      AND NOT EXISTS(SELECT 1 FROM split_personal_examples WHERE account_id=OLD.account_id AND split_id=OLD.split_id);
END;

CREATE TRIGGER split_personal_criterion_changed AFTER UPDATE OF question_hash,filter,enabled ON split_definitions
WHEN OLD.question_hash<>NEW.question_hash OR OLD.filter<>NEW.filter OR NEW.enabled=0 BEGIN
    DELETE FROM split_personal_examples WHERE split_id=NEW.id;
    DELETE FROM split_personal_undo WHERE split_id=NEW.id;
END;

CREATE TRIGGER split_personal_incarnation_changed AFTER UPDATE OF incarnation ON split_thread_state
WHEN OLD.incarnation<>NEW.incarnation BEGIN
    DELETE FROM split_personal_examples WHERE thread_id=NEW.thread_id;
    DELETE FROM split_personal_undo WHERE thread_id=NEW.thread_id;
    UPDATE split_memberships SET personal_revision=NULL WHERE thread_id=NEW.thread_id AND personal_revision IS NOT NULL;
END;

CREATE TRIGGER split_personal_review_added AFTER INSERT ON split_personal_examples BEGIN
    INSERT OR REPLACE INTO split_personal_reviews(account_id,token,until_row)
        VALUES(NEW.account_id,randomblob(16),(SELECT coalesce(max(rowid),0) FROM message_folders));
END;

CREATE TRIGGER split_personal_review_removed AFTER DELETE ON split_personal_examples BEGIN
    DELETE FROM split_personal_reviews WHERE account_id=OLD.account_id;
    INSERT INTO split_personal_reviews(account_id,token,until_row)
        SELECT OLD.account_id,randomblob(16),(SELECT coalesce(max(rowid),0) FROM message_folders)
        WHERE EXISTS(SELECT 1 FROM split_personal_examples WHERE account_id=OLD.account_id)
          AND EXISTS(SELECT 1 FROM accounts WHERE id=OLD.account_id);
END;

CREATE TRIGGER split_reward_added AFTER INSERT ON split_personal_examples WHEN NEW.shown IS NOT NULL BEGIN
    UPDATE split_reward_clock SET revision=revision+1 WHERE id=1;
    INSERT INTO split_reward_models(account_id,split_id,wanted)
      SELECT NEW.account_id,NEW.split_id,revision FROM split_reward_clock WHERE id=1
      ON CONFLICT(account_id,split_id) DO UPDATE SET wanted=excluded.wanted;
END;

CREATE TRIGGER split_reward_removed AFTER DELETE ON split_personal_examples WHEN OLD.shown IS NOT NULL BEGIN
    UPDATE split_reward_clock SET revision=revision+1 WHERE id=1;
    UPDATE split_reward_models SET wanted=(SELECT revision FROM split_reward_clock WHERE id=1),
      active=0,last_ordinal=0,weights=NULL WHERE account_id=OLD.account_id AND split_id=OLD.split_id;
    DELETE FROM split_reward_models WHERE account_id=OLD.account_id AND split_id=OLD.split_id AND NOT EXISTS(
      SELECT 1 FROM split_personal_examples WHERE account_id=OLD.account_id AND split_id=OLD.split_id AND shown IS NOT NULL);
    DELETE FROM split_reward_overflow WHERE account_id=OLD.account_id AND NOT EXISTS(
      SELECT 1 FROM split_reward_models WHERE account_id=OLD.account_id);
END;

CREATE TRIGGER split_bulk_teach_superseded AFTER UPDATE OF next_rule_revision,config_revision,generation ON split_runtime
WHEN OLD.next_rule_revision<>NEW.next_rule_revision OR OLD.config_revision<>NEW.config_revision OR OLD.generation<>NEW.generation BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1;
END;

CREATE TRIGGER split_bulk_teach_consent_removed AFTER DELETE ON split_accounts BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1 AND (EXISTS(
        SELECT 1 FROM json_each(before_json,'$.examples.removed') p
        WHERE json_extract(p.value,'$.account')=OLD.account_id
    ) OR EXISTS(
        SELECT 1 FROM json_each(before_json,'$.previous') p JOIN threads t ON t.id=CAST(p.key AS INTEGER)
        WHERE t.account_id=OLD.account_id
    ));
END;

CREATE TRIGGER split_bulk_teach_reincarnated AFTER UPDATE OF incarnation ON split_thread_state
WHEN OLD.incarnation<>NEW.incarnation BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1 AND (
        json_type(before_json,'$.previous."'||OLD.thread_id||'"') IS NOT NULL OR EXISTS(
        SELECT 1 FROM json_each(before_json,'$.examples.removed') p
        WHERE json_extract(p.value,'$.thread')=OLD.thread_id));
END;

CREATE TRIGGER split_bulk_teach_thread_removed AFTER DELETE ON split_thread_state BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1 AND (
        json_type(before_json,'$.previous."'||OLD.thread_id||'"') IS NOT NULL OR EXISTS(
        SELECT 1 FROM json_each(before_json,'$.examples.removed') p
        WHERE json_extract(p.value,'$.thread')=OLD.thread_id));
END;

CREATE TRIGGER split_bulk_teach_criterion_changed AFTER UPDATE OF question_hash,filter,enabled ON split_definitions
WHEN OLD.question_hash<>NEW.question_hash OR OLD.filter<>NEW.filter OR NEW.enabled=0 BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1 AND (split_id=NEW.id OR EXISTS(
        SELECT 1 FROM json_each(before_json,'$.examples.removed') p
        WHERE json_extract(p.value,'$.split')=NEW.id));
END;

CREATE TRIGGER split_bulk_teach_criterion_removed AFTER DELETE ON split_definitions BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1 AND EXISTS(
        SELECT 1 FROM json_each(before_json,'$.examples.removed') p
        WHERE json_extract(p.value,'$.split')=OLD.id);
END;

INSERT INTO split_personal_clock VALUES(1,0);
INSERT INTO split_reward_clock VALUES(1,0);
