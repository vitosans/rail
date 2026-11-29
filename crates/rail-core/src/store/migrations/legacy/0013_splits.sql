-- Proposed additive migration. Parent tables are existing Rail tables.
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
    daily_request_limit INTEGER NOT NULL CHECK (daily_request_limit BETWEEN 1 AND 10000)
);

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
);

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
    removal_safe INTEGER NOT NULL CHECK (removal_safe IN (0, 1)),
    PRIMARY KEY (thread_id, split_id)
);
CREATE INDEX split_memberships_by_view ON split_memberships(split_id, kind, thread_id);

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
CREATE INDEX split_rules_by_thread ON split_rules(thread_id) WHERE thread_id IS NOT NULL;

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
    CHECK ((state = 'leased' AND lease_id IS NOT NULL AND lease_until IS NOT NULL) OR
           (state <> 'leased' AND lease_id IS NULL AND lease_until IS NULL))
);
CREATE INDEX split_jobs_due ON split_jobs(state, next_attempt_at, thread_id);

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
