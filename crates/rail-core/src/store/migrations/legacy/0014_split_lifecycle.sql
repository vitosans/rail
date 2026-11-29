-- Projection publication and dispatch failure are independent durable gates.
ALTER TABLE split_runtime ADD COLUMN dispatch_pause TEXT
    CHECK (dispatch_pause IN ('auth_failed', 'model_mismatch'));
ALTER TABLE split_runtime ADD COLUMN pause_epoch INTEGER NOT NULL DEFAULT 0
    CHECK (pause_epoch >= 0);
ALTER TABLE split_runtime ADD COLUMN credential_binding_hash TEXT NOT NULL DEFAULT '';

-- Temporary eligibility changes retain the batch's attempt history without scheduling it.
ALTER TABLE split_jobs ADD COLUMN suspended INTEGER NOT NULL DEFAULT 0
    CHECK (suspended IN (0,1));

-- Parent retirement must seek surviving children instead of scanning their entire tables.
CREATE INDEX split_predictions_by_split ON split_predictions(split_id);
CREATE INDEX split_rules_by_split ON split_rules(split_id);
CREATE INDEX split_memberships_safe_removers ON split_memberships(thread_id,split_id)
    WHERE kind='included' AND removal_safe=1;

-- Preserve the prior migration's current auth/model failure when upgrading.
UPDATE split_runtime SET dispatch_pause=(
    SELECT error_code FROM split_jobs
    WHERE state='error' AND generation=split_runtime.generation
      AND error_code IN ('auth_failed','model_mismatch')
    ORDER BY thread_id LIMIT 1
) WHERE ready=0;
UPDATE split_runtime SET pause_epoch=1 WHERE dispatch_pause IS NOT NULL;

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

-- Kept across superseding rebuilds. A mutation behind the scan cursor is not lost.
CREATE TABLE split_reconcile_dirty (
    thread_id INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE
);
