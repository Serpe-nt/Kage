-- no-transaction
-- The items of a job that have not ended, by their site (F316).
-- `JobRepo::waiting_on_sites` counts those of a key's open jobs on the sites
-- of a request, for every fetch above level 0 (spec §16.7); without this
-- index it read all of them, whatever their site. The predicate is the
-- query's own, word for word, so that the planner can use the index. Built
-- beside the writes of a table in use (F269).

CREATE INDEX CONCURRENTLY job_items_open_site_idx ON job_items (job_id, site)
    WHERE state IN ('queued', 'running');
