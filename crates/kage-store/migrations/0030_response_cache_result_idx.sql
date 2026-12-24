-- no-transaction
-- What serves a result from the cache, by that result (F381). The foreign
-- key deletes the entry with its result, and without this index every result
-- the retention job or a purge deleted read the whole cache. Built beside
-- the writes of a table in use (F269).

CREATE INDEX CONCURRENTLY response_cache_result_idx ON response_cache (result_id);
