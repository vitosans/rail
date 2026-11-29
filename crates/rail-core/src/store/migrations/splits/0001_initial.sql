-- Optional split inboxes, installed in the caller's transaction on activation.
CREATE TABLE rail_split_schema (
    version INTEGER PRIMARY KEY CHECK (version > 0),
    tracking INTEGER NOT NULL DEFAULT 0 CHECK (tracking IN (0, 1, 2)),
    recheck_accounts TEXT,
    product_layout INTEGER NOT NULL DEFAULT 1 CHECK (product_layout = 1)
);

-- The daemon records each account's approval. The timestamp is in Unix seconds.
CREATE TABLE split_accounts (
    account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    consent_version INTEGER NOT NULL CHECK (typeof(consent_version) = 'integer' AND consent_version > 0),
    approved_at INTEGER NOT NULL CHECK (typeof(approved_at) = 'integer' AND approved_at >= 0),
    payload_version INTEGER NOT NULL CHECK (typeof(payload_version) = 'integer' AND payload_version > 0)
);

CREATE TABLE split_runtime (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    config_revision TEXT NOT NULL,
    dispatch_hash TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
    view_revision INTEGER NOT NULL DEFAULT 0 CHECK (view_revision >= 0),
    next_rule_revision INTEGER NOT NULL DEFAULT 1 CHECK (next_rule_revision > 0),
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    ready INTEGER NOT NULL DEFAULT 0 CHECK (ready IN (0, 1)),
    dispatch_pause TEXT CHECK (dispatch_pause = 'auth_failed'),
    pause_epoch INTEGER NOT NULL DEFAULT 0 CHECK (pause_epoch >= 0),
    credential_binding_hash TEXT NOT NULL DEFAULT '',
    daily_request_limit INTEGER NOT NULL DEFAULT 100
        CHECK (daily_request_limit = 0 OR daily_request_limit BETWEEN 1 AND 10000),
    provider_retry_after INTEGER CHECK (provider_retry_after >= 0)
);

CREATE TABLE split_definitions (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    question TEXT NOT NULL,
    filter TEXT NOT NULL,
    definition_hash TEXT NOT NULL,
    question_hash TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    hide_empty INTEGER NOT NULL CHECK (hide_empty IN (0, 1)),
    remove_from_unsorted INTEGER NOT NULL CHECK (remove_from_unsorted IN (0, 1))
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
    partial_reasons_json TEXT NOT NULL DEFAULT '[]',
    mail_evidence INTEGER,
    personal_input_revision INTEGER
);

-- Only bodies fetched with known MIME provenance can contribute to classification.
CREATE TABLE split_verified_bodies (
    message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
);

CREATE TRIGGER split_mail_evidence_input_changed
AFTER UPDATE OF dirty_revision, incarnation, input_hash ON split_thread_state
WHEN NEW.mail_evidence IS NOT NULL AND
     (OLD.dirty_revision IS NOT NEW.dirty_revision OR
      OLD.incarnation IS NOT NEW.incarnation OR
      OLD.input_hash IS NOT NEW.input_hash)
BEGIN
    UPDATE split_thread_state SET mail_evidence = NULL WHERE thread_id = NEW.thread_id;
END;

CREATE TABLE split_predictions (
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    input_hash TEXT NOT NULL,
    question_hash TEXT NOT NULL,
    probability REAL NOT NULL CHECK (probability BETWEEN 0 AND 1),
    computed_at INTEGER NOT NULL,
    question_template_version INTEGER NOT NULL DEFAULT 1
    CHECK (typeof(question_template_version) = 'integer' AND question_template_version BETWEEN 1 AND 4294967295),
    PRIMARY KEY (thread_id, split_id)
);
CREATE INDEX split_predictions_by_split ON split_predictions(split_id);

CREATE TABLE split_memberships (
    thread_id INTEGER NOT NULL REFERENCES split_thread_state(thread_id) ON DELETE CASCADE,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    definition_hash TEXT NOT NULL,
    input_hash TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('included', 'excluded', 'uncertain', 'pending', 'error')),
    source TEXT NOT NULL CHECK (source IN ('conversation', 'sender', 'domain', 'filter', 'model', 'personal', 'none')),
    probability REAL CHECK (probability BETWEEN 0 AND 1),
    removal_safe INTEGER NOT NULL CHECK (removal_safe IN (0, 1)),
    personal_revision INTEGER,
    personal_opposition INTEGER,
    reward_version INTEGER,
    PRIMARY KEY (thread_id, split_id)
);
CREATE INDEX split_memberships_by_view ON split_memberships(split_id, kind, thread_id);
CREATE INDEX split_memberships_safe_removers ON split_memberships(thread_id, split_id)
    WHERE kind = 'included' AND removal_safe = 1;

CREATE TABLE split_rules (
    id TEXT PRIMARY KEY NOT NULL,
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
CREATE INDEX split_rules_by_thread ON split_rules(thread_id) WHERE thread_id IS NOT NULL;
CREATE INDEX split_rules_by_split ON split_rules(split_id);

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
    error_code TEXT,
    suspended INTEGER NOT NULL DEFAULT 0 CHECK (suspended IN (0, 1)),
    CHECK ((state = 'leased' AND lease_id IS NOT NULL AND lease_until IS NOT NULL) OR
           (state <> 'leased' AND lease_id IS NULL AND lease_until IS NULL))
);
CREATE INDEX split_jobs_due ON split_jobs(state, next_attempt_at, thread_id);

CREATE TABLE split_undo (
    token TEXT PRIMARY KEY NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    before_json TEXT NOT NULL,
    expected_after_json TEXT NOT NULL,
    CHECK (expires_at > created_at)
);

CREATE TABLE split_budget (
    utc_day TEXT PRIMARY KEY NOT NULL,
    requests_started INTEGER NOT NULL CHECK (requests_started >= 0)
);

CREATE TABLE split_reconcile_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    rebuild_id TEXT NOT NULL,
    snapshot_hash TEXT NOT NULL,
    config_revision TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation >= 0),
    phase TEXT NOT NULL CHECK (phase IN (
        'rules', 'predictions', 'memberships', 'jobs', 'threads', 'definitions', 'scan', 'dirty', 'complete'
    )),
    cursor INTEGER,
    active_accounts_json TEXT NOT NULL,
    definition_ids_json TEXT NOT NULL,
    retired_accounts_json TEXT NOT NULL,
    retired_definitions_json TEXT NOT NULL,
    target_ready INTEGER NOT NULL CHECK (target_ready IN (0, 1)),
    published INTEGER NOT NULL DEFAULT 0 CHECK (published IN (0, 1)),
    preserve_cooldown INTEGER NOT NULL CHECK (preserve_cooldown IN (0, 1)),
    limit_raised INTEGER NOT NULL CHECK (limit_raised IN (0, 1))
);

CREATE TABLE split_reconcile_dirty (
    thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    personal_arrival INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE split_provider_recovery (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    delay_seconds INTEGER NOT NULL CHECK (delay_seconds BETWEEN 1 AND 300),
    retry_at INTEGER NOT NULL,
    probe_lease_id TEXT,
    probe_until INTEGER,
    CHECK ((probe_lease_id IS NULL) = (probe_until IS NULL))
);
