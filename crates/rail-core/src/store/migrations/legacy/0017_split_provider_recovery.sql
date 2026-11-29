-- All accounts share the Jev endpoint. Only an outage needs a record.
CREATE TABLE split_provider_recovery (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    delay_seconds INTEGER NOT NULL CHECK (delay_seconds BETWEEN 1 AND 300),
    retry_at INTEGER NOT NULL,
    probe_lease_id TEXT,
    probe_until INTEGER,
    CHECK ((probe_lease_id IS NULL) = (probe_until IS NULL))
);
INSERT INTO split_provider_recovery(singleton, delay_seconds, retry_at)
SELECT 1, 2, max(next_attempt_at) FROM split_jobs
WHERE state = 'retry' AND next_attempt_at > unixepoch() AND suspended = 0
  AND error_code = 'service_unavailable'
  AND generation = (SELECT generation FROM split_runtime WHERE singleton = 1)
HAVING max(next_attempt_at) IS NOT NULL;
