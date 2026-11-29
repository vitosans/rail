-- A logical group owns a single expiring, digest-only before-image.
CREATE TABLE split_bulk_teach_undo (
    id INTEGER PRIMARY KEY CHECK (id=1),
    token TEXT NOT NULL,
    split_id TEXT NOT NULL REFERENCES split_definitions(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    before_json TEXT NOT NULL CHECK(octet_length(before_json)<=65536)
);
CREATE TRIGGER split_bulk_teach_superseded AFTER UPDATE OF next_rule_revision,config_revision,generation ON split_runtime
WHEN OLD.next_rule_revision<>NEW.next_rule_revision OR OLD.config_revision<>NEW.config_revision OR OLD.generation<>NEW.generation BEGIN
    DELETE FROM split_bulk_teach_undo WHERE id=1;
END;
-- A capacity victim can belong to an account outside the selected group.
-- Remove its compact recovery metadata when that account withdraws consent.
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
