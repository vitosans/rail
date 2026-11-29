-- Optional v1 objects. Created only on the writer after enabled, consented configuration is ready.
CREATE TABLE IF NOT EXISTS rail_count_v1_state(
 id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL, token BLOB NOT NULL,
 cookie INTEGER NOT NULL, seq INTEGER NOT NULL, published INTEGER NOT NULL,
 phase TEXT NOT NULL, cursor INTEGER, global_dirty INTEGER NOT NULL,
 ledger_ok INTEGER NOT NULL, totals_ok INTEGER NOT NULL, shape BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS rail_count_v1_seal(id INTEGER PRIMARY KEY CHECK(id=1), token BLOB NOT NULL, published INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS rail_count_v1_maintenance(id INTEGER PRIMARY KEY CHECK(id=1));
CREATE TABLE IF NOT EXISTS rail_count_v1_dirty(thread INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS rail_count_v1_thread(thread INTEGER PRIMARY KEY,account INTEGER NOT NULL,inbox INTEGER NOT NULL,removed INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS rail_count_v1_eligible ON rail_count_v1_thread(account,inbox,removed);
CREATE TABLE IF NOT EXISTS rail_count_v1_positive(thread INTEGER NOT NULL,raw TEXT NOT NULL,account INTEGER NOT NULL,safe INTEGER NOT NULL,
 PRIMARY KEY(thread,raw)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS rail_count_v1_grouped ON rail_count_v1_positive(account,raw,thread);
CREATE TABLE IF NOT EXISTS rail_count_v1_account(account INTEGER PRIMARY KEY,inbox INTEGER NOT NULL,removed INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS rail_count_v1_total(account INTEGER NOT NULL,raw TEXT NOT NULL,n INTEGER NOT NULL,PRIMARY KEY(account,raw)) WITHOUT ROWID;

-- Plain SQL source writes never touch this table or require the maintenance-only function.
CREATE TRIGGER IF NOT EXISTS rail_count_v1_enter BEFORE INSERT ON rail_count_v1_maintenance
 WHEN rail_count_v1_guard() IS NOT 1 BEGIN SELECT RAISE(ABORT,'count maintenance required'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_leave BEFORE DELETE ON rail_count_v1_maintenance
 WHEN rail_count_v1_guard() IS NOT 1 BEGIN SELECT RAISE(ABORT,'count maintenance required'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_move BEFORE UPDATE ON rail_count_v1_maintenance
 BEGIN SELECT RAISE(ABORT,'immutable count maintenance'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_header_insert BEFORE INSERT ON rail_count_v1_state
 WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance)
 BEGIN SELECT RAISE(ABORT,'count publication requires maintenance'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_header_update BEFORE UPDATE ON rail_count_v1_state
 WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) AND (
 OLD.id IS NOT NEW.id OR OLD.version IS NOT NEW.version OR OLD.token IS NOT NEW.token OR OLD.cookie IS NOT NEW.cookie OR OLD.shape IS NOT NEW.shape OR
 typeof(NEW.seq)<>'integer' OR NEW.seq<OLD.seq OR OLD.published IS NOT NEW.published OR OLD.phase IS NOT NEW.phase OR
 OLD.cursor IS NOT NEW.cursor OR NEW.global_dirty NOT IN(0,1) OR NEW.global_dirty<OLD.global_dirty OR
 NEW.ledger_ok NOT IN(0,1) OR NEW.ledger_ok>OLD.ledger_ok OR NEW.totals_ok NOT IN(0,1) OR NEW.totals_ok>OLD.totals_ok)
 BEGIN SELECT RAISE(ABORT,'count publication requires maintenance'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_seal_insert BEFORE INSERT ON rail_count_v1_seal
 WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) BEGIN SELECT RAISE(ABORT,'count seal is immutable'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_seal_update BEFORE UPDATE ON rail_count_v1_seal
 WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance) BEGIN SELECT RAISE(ABORT,'count seal is immutable'); END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_dirty_delete AFTER DELETE ON rail_count_v1_dirty
 WHEN NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance)
 BEGIN UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS rail_count_v1_dirty_move AFTER UPDATE ON rail_count_v1_dirty
 WHEN OLD.thread IS NOT NEW.thread AND NOT EXISTS(SELECT 1 FROM rail_count_v1_maintenance)
 BEGIN UPDATE rail_count_v1_state SET global_dirty=1 WHERE id=1; END;
