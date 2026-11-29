-- The storage foundation may already be installed. Preserve its consent, mail
-- provenance and rules as the classifier and Teach Me start using them.
ALTER TABLE split_predictions ADD COLUMN question_template_version INTEGER NOT NULL DEFAULT 1
    CHECK (typeof(question_template_version) = 'integer' AND question_template_version BETWEEN 1 AND 4294967295);
ALTER TABLE split_thread_state ADD COLUMN personal_input_revision INTEGER;
ALTER TABLE split_memberships ADD COLUMN personal_revision INTEGER;
ALTER TABLE split_memberships ADD COLUMN personal_opposition INTEGER;
ALTER TABLE split_memberships ADD COLUMN reward_version INTEGER;
ALTER TABLE split_reconcile_dirty ADD COLUMN personal_arrival INTEGER NOT NULL DEFAULT 0;

-- Discard a v1 publication or staged cursor and fence its leases. Keep the
-- retained inputs and predictions for the product's first local recheck.
UPDATE split_runtime SET ready=0,generation=generation+1;
DELETE FROM split_reconcile_state;
UPDATE rail_split_schema SET tracking=0,recheck_accounts=NULL WHERE version=1;
