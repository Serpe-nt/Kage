-- A key's fetches carried on as jobs that are under way (QA round four's
-- F250). `JobRepo::open_carried_of_key` counts them for every fetch the
-- cache does not hold (`jobs.max_open_carried_per_key`); without this index
-- it read every job of the key that was retained. The predicate is the
-- query's own, word for word, so that the planner can use the index.

CREATE INDEX jobs_key_open_carried_idx ON jobs (api_key_id)
    WHERE origin = 'sync_overflow' AND state IN ('queued', 'running', 'paused');
