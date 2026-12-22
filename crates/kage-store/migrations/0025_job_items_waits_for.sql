-- What an item of a job that was put off waits for (spec §16.6, F268):
-- `no_persona`, `domain_paused`, `budget_exhausted` and the like, kept
-- beside `not_before`. Whoever takes the job up again knows by it what the
-- item waits for, and an item its job's deadline ends says it. Null for an
-- item that waits for nothing but its turn, and for one that was put off
-- before this column existed. A column without a default is added at once,
-- however large the table is.

ALTER TABLE job_items ADD COLUMN waits_for text;
