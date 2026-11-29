-- Schema ownership checks compare these trigger definitions byte for byte with older databases.
-- Preserve the SQL text, including its whitespace, when editing this file.
CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_hit
         AFTER UPDATE OF reward_version ON split_memberships
         WHEN OLD.reward_version IS NOT NEW.reward_version AND EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1) BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
         INSERT INTO rail_count_v1_dirty(thread) VALUES(NEW.thread_id) ON CONFLICT DO NOTHING; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_insert AFTER INSERT ON split_reward_models
             WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1) AND 1 AND NEW.active<>0 BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account) VALUES(NEW.account_id)
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_delete BEFORE DELETE ON split_reward_models
             WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1) AND 1 AND OLD.active<>0 BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account) VALUES(OLD.account_id)
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_old BEFORE UPDATE ON split_reward_models
             WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1) AND (OLD.active IS NOT NEW.active OR OLD.account_id IS NOT NEW.account_id
                    OR OLD.split_id IS NOT NEW.split_id) AND OLD.active<>0 BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account) VALUES(OLD.account_id)
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_new AFTER UPDATE ON split_reward_models
             WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1) AND (OLD.active IS NOT NEW.active OR OLD.account_id IS NOT NEW.account_id
                    OR OLD.split_id IS NOT NEW.split_id) AND NEW.active<>0 AND (OLD.active=0 OR NEW.account_id IS NOT OLD.account_id) BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account) VALUES(NEW.account_id)
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_displaced_ins
             BEFORE INSERT ON split_reward_models WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1)
             AND EXISTS(SELECT 1 FROM split_reward_models WHERE active<>0 AND (rowid=NEW.rowid OR (account_id=NEW.account_id AND split_id=NEW.split_id))) BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account)
             SELECT account_id FROM split_reward_models WHERE active<>0 AND (rowid=NEW.rowid OR (account_id=NEW.account_id AND split_id=NEW.split_id))
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;

CREATE TRIGGER IF NOT EXISTS rail_count_v1_personal_reward_displaced_upd
             BEFORE UPDATE OF rowid,account_id,split_id ON split_reward_models WHEN EXISTS(SELECT 1 FROM split_runtime WHERE singleton=1 AND enabled=1 AND ready=1)
             AND EXISTS(SELECT 1 FROM split_reward_models WHERE active<>0 AND (rowid=NEW.rowid OR (account_id=NEW.account_id AND split_id=NEW.split_id))) BEGIN UPDATE rail_count_v1_state SET seq=CASE WHEN seq<9223372036854775807 THEN seq+1 ELSE seq END WHERE id=1;
             INSERT INTO rail_count_v1_personal_pending(account)
             SELECT account_id FROM split_reward_models WHERE active<>0 AND (rowid=NEW.rowid OR (account_id=NEW.account_id AND split_id=NEW.split_id))
             ON CONFLICT(account) DO UPDATE SET removed=0,cursor=NULL; END;
