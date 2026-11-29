-- One small optional fact per existing split thread. Replacing its input
-- discards the old fact; there is no chronological history to compact.
ALTER TABLE split_thread_state ADD COLUMN mail_evidence INTEGER;
CREATE TRIGGER split_mail_evidence_input_changed
AFTER UPDATE OF dirty_revision, incarnation, input_hash ON split_thread_state
WHEN NEW.mail_evidence IS NOT NULL AND
     (OLD.dirty_revision IS NOT NEW.dirty_revision OR OLD.incarnation IS NOT NEW.incarnation
      OR OLD.input_hash IS NOT NEW.input_hash)
BEGIN
    UPDATE split_thread_state SET mail_evidence=NULL WHERE thread_id=NEW.thread_id;
END;
