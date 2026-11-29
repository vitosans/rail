-- Keep the singleton and its installed count triggers in place. The fences watch
-- routing fields, so copying the limit does not invalidate any conversation.
ALTER TABLE split_runtime RENAME COLUMN daily_request_limit TO previous_daily_request_limit;
ALTER TABLE split_runtime ADD COLUMN daily_request_limit INTEGER NOT NULL DEFAULT 100
    CHECK (daily_request_limit = 0 OR daily_request_limit BETWEEN 1 AND 10000);
UPDATE split_runtime SET daily_request_limit = previous_daily_request_limit;
ALTER TABLE split_runtime DROP COLUMN previous_daily_request_limit;
ALTER TABLE split_runtime ADD COLUMN provider_retry_after INTEGER CHECK (provider_retry_after >= 0);
-- Version 15 kept a provider wait on the individual job that received it.
UPDATE split_runtime SET provider_retry_after = (
    SELECT max(next_attempt_at)
    FROM split_jobs
    WHERE state = 'retry' AND next_attempt_at > unixepoch()
      AND error_code = 'rate_limited' AND generation = split_runtime.generation
) WHERE singleton = 1;
