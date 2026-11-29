-- Optional split-inbox storage. The count projection fingerprints SQLite's stored DDL.
-- Preserve statement text for compatibility with databases created by the preview.

CREATE TABLE split_runtime (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    config_revision TEXT NOT NULL,
    dispatch_hash TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
    view_revision INTEGER NOT NULL DEFAULT 0 CHECK (view_revision >= 0),
    next_rule_revision INTEGER NOT NULL DEFAULT 1 CHECK (next_rule_revision > 0),
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    ready INTEGER NOT NULL DEFAULT 0 CHECK (ready IN (0, 1)),
    model TEXT NOT NULL,
    dispatch_pause TEXT
    CHECK (dispatch_pause IN ('auth_failed', 'model_mismatch')), pause_epoch INTEGER NOT NULL DEFAULT 0
    CHECK (pause_epoch >= 0), credential_binding_hash TEXT NOT NULL DEFAULT '', daily_request_limit INTEGER NOT NULL DEFAULT 100
    CHECK (daily_request_limit = 0 OR daily_request_limit BETWEEN 1 AND 10000), provider_retry_after INTEGER CHECK (provider_retry_after >= 0));

CREATE TABLE split_accounts (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE
);

CREATE TABLE split_definitions (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    question TEXT NOT NULL,
    filter TEXT NOT NULL,
    definition_hash TEXT NOT NULL,
    question_hash TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    hide_empty INTEGER NOT NULL CHECK (hide_empty IN (0, 1)),
    remove_from_unsorted INTEGER NOT NULL CHECK (remove_from_unsorted IN (0, 1)),
    lower_threshold REAL NOT NULL CHECK (lower_threshold >= 0),
    upper_threshold REAL NOT NULL CHECK (upper_threshold <= 1),
    CHECK (lower_threshold < upper_threshold)
);

CREATE TABLE split_thread_state (
    thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    incarnation TEXT NOT NULL UNIQUE,
    anchor_sender TEXT,
    anchor_domain TEXT,
    dirty_revision INTEGER NOT NULL DEFAULT 1 CHECK (dirty_revision > 0),
    prepared_revision INTEGER NOT NULL DEFAULT 0 CHECK (prepared_revision >= 0),
    input_hash TEXT,
    completeness TEXT NOT NULL DEFAULT 'partial' CHECK (completeness IN ('complete', 'partial')),
    partial_reasons_json TEXT NOT NULL DEFAULT '[]'
, personal_input_revision INTEGER, mail_evidence INTEGER);

CREATE TABLE split_predictions (
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    input_hash TEXT NOT NULL,
    question_hash TEXT NOT NULL,
    requested_model TEXT NOT NULL,
    returned_model TEXT NOT NULL,
    probability REAL NOT NULL CHECK (probability >= 0 AND probability <= 1),
    computed_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, split_id)
);

CREATE TABLE split_memberships (
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    definition_hash TEXT NOT NULL,
    input_hash TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('included', 'excluded', 'uncertain', 'pending', 'error')),
    source TEXT NOT NULL CHECK (source IN ('conversation', 'sender', 'domain', 'filter', 'jev', 'none')),
    probability REAL CHECK (probability >= 0 AND probability <= 1),
    removal_safe INTEGER NOT NULL CHECK (removal_safe IN (0, 1)), personal_revision INTEGER, personal_opposition INTEGER, reward_version INTEGER,
    PRIMARY KEY (thread_id, split_id)
);

CREATE TABLE split_rules (
    id TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK (scope IN ('conversation', 'sender', 'domain')),
    subject TEXT NOT NULL,
    thread_id INTEGER REFERENCES threads(id) ON DELETE CASCADE,
    decision TEXT NOT NULL CHECK (decision IN ('include', 'exclude', 'cleared')),
    revision INTEGER NOT NULL CHECK (revision > 0),
    updated_at INTEGER NOT NULL,
    UNIQUE (account_id, split_id, scope, subject),
    CHECK ((scope = 'conversation' AND thread_id IS NOT NULL) OR
           (scope <> 'conversation' AND thread_id IS NULL))
);

CREATE TABLE split_jobs (
    thread_id INTEGER PRIMARY KEY REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN ('queued', 'leased', 'retry', 'error', 'budget_paused')),
    generation INTEGER,
    input_hash TEXT,
    question_hashes_json TEXT NOT NULL DEFAULT '{}',
    lease_id TEXT,
    lease_until INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    request_reserved INTEGER NOT NULL DEFAULT 0 CHECK (request_reserved IN (0, 1)),
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    error_code TEXT, suspended INTEGER NOT NULL DEFAULT 0
    CHECK (suspended IN (0,1)),
    CHECK ((state = 'leased' AND lease_id IS NOT NULL AND lease_until IS NOT NULL) OR
           (state <> 'leased' AND lease_id IS NULL AND lease_until IS NULL))
);

CREATE TABLE split_undo (
    token TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    before_json TEXT NOT NULL,
    expected_after_json TEXT NOT NULL,
    CHECK (expires_at > created_at)
);

CREATE TABLE split_budget (
    utc_day TEXT PRIMARY KEY,
    requests_started INTEGER NOT NULL CHECK (requests_started >= 0)
);

CREATE TABLE split_reconcile_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton=1),
    rebuild_id TEXT NOT NULL,
    snapshot_hash TEXT NOT NULL,
    config_revision TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    phase TEXT NOT NULL CHECK (phase IN (
        'rules','predictions','memberships','jobs','threads','definitions','scan','dirty','complete'
    )),
    cursor INTEGER,
    active_accounts_json TEXT NOT NULL,
    definition_ids_json TEXT NOT NULL,
    retired_accounts_json TEXT NOT NULL,
    retired_definitions_json TEXT NOT NULL,
    target_ready INTEGER NOT NULL CHECK (target_ready IN (0,1)),
    published INTEGER NOT NULL DEFAULT 0 CHECK (published IN (0,1)),
    preserve_cooldown INTEGER NOT NULL CHECK (preserve_cooldown IN (0,1)),
    limit_raised INTEGER NOT NULL CHECK (limit_raised IN (0,1))
);

CREATE TABLE split_reconcile_dirty (
    thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE
, personal_arrival INTEGER NOT NULL DEFAULT 0);

CREATE TABLE split_provider_recovery (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    delay_seconds INTEGER NOT NULL CHECK (delay_seconds BETWEEN 1 AND 300),
    retry_at INTEGER NOT NULL,
    probe_lease_id TEXT,
    probe_until INTEGER,
    CHECK ((probe_lease_id IS NULL) = (probe_until IS NULL))
);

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
    used INTEGER NOT NULL DEFAULT 0 CHECK(used IN (0,1)), shown INTEGER CHECK(shown IN (-1,1)), fact TEXT,
    UNIQUE(thread_id,split_id)
);

CREATE TABLE split_personal_undo (
    id INTEGER PRIMARY KEY CHECK(id=1), token TEXT NOT NULL REFERENCES split_undo(token) ON DELETE CASCADE,
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL, decision INTEGER NOT NULL CHECK(decision IN (-1,1)),
    fingerprint BLOB NOT NULL CHECK(typeof(fingerprint)='blob' AND length(fingerprint)=32),
    used INTEGER NOT NULL CHECK(used IN (0,1))
, shown INTEGER CHECK(shown IN (-1,1)), fact TEXT);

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
    wanted INTEGER NOT NULL, active INTEGER NOT NULL DEFAULT 0,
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

CREATE INDEX split_memberships_by_view ON split_memberships(split_id, kind, thread_id);

CREATE INDEX split_rules_by_thread ON split_rules(thread_id) WHERE thread_id IS NOT NULL;

CREATE INDEX split_jobs_due ON split_jobs(state, next_attempt_at, thread_id);

CREATE INDEX split_predictions_by_split ON split_predictions(split_id);

CREATE INDEX split_rules_by_split ON split_rules(split_id);

CREATE INDEX split_memberships_safe_removers ON split_memberships(thread_id,split_id)
    WHERE kind='included' AND removal_safe=1;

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

CREATE TRIGGER split_mail_evidence_input_changed
AFTER UPDATE OF dirty_revision, incarnation, input_hash ON split_thread_state
WHEN NEW.mail_evidence IS NOT NULL AND
     (OLD.dirty_revision IS NOT NEW.dirty_revision OR OLD.incarnation IS NOT NEW.incarnation
      OR OLD.input_hash IS NOT NEW.input_hash)
BEGIN
    UPDATE split_thread_state SET mail_evidence=NULL WHERE thread_id=NEW.thread_id;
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

CREATE TABLE rail_split_schema (
    version INTEGER PRIMARY KEY CHECK (version > 0),
    tracking INTEGER NOT NULL DEFAULT 0 CHECK (tracking IN (0,1,2)),
    recheck_accounts TEXT
);
INSERT INTO rail_split_schema(version) VALUES (1);
