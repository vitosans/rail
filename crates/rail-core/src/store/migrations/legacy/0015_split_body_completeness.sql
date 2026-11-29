-- A truncated provider body can render to less than the evidence compiler's 2048 bytes.
-- The legacy compiler sent the fragment and marker but incorrectly declared it complete.
-- A current complete snapshot included every non-draft message; already-dirty snapshots
-- have no automatic authority, and the next preparation will use the corrected compiler.
CREATE TEMP TABLE rail_m15_partial (thread_id INTEGER PRIMARY KEY);
WITH marker(bytes) AS (
    SELECT CAST(char(10,10) || '[Rail kept only the first 10 MiB of this message.]' AS BLOB)
)
INSERT INTO rail_m15_partial
SELECT s.thread_id FROM split_thread_state s JOIN threads t ON t.id=s.thread_id
WHERE s.completeness='complete' AND s.input_hash IS NOT NULL
  AND s.prepared_revision=s.dirty_revision
  AND EXISTS (
      SELECT 1 FROM messages m INDEXED BY messages_by_thread, marker
      WHERE m.thread_id=s.thread_id AND m.account_id=t.account_id
        AND m.is_draft=0 AND m.body_fetched_at IS NOT NULL
        AND octet_length(m.body_text)<=2048
        AND substr(CAST(m.body_text AS BLOB),-length(marker.bytes))=marker.bytes
  );

-- Preserve the hash of the request that actually produced each probability. Restrict
-- its removal authority now, then let normal preparation replace the hash when needed.
UPDATE split_thread_state SET completeness='partial',partial_reasons_json='["body_truncated"]'
WHERE thread_id IN (SELECT thread_id FROM rail_m15_partial);
UPDATE split_memberships SET removal_safe=0
WHERE thread_id IN (SELECT thread_id FROM rail_m15_partial) AND source='jev' AND removal_safe=1;
UPDATE split_runtime SET view_revision=view_revision+1
WHERE EXISTS (SELECT 1 FROM rail_m15_partial);
DROP TABLE rail_m15_partial;
