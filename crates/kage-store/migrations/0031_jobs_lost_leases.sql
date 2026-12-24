-- How often the lease of a job ran out in its worker's hands since an item
-- of the job last ended (F434): a job that takes its worker down each time
-- is ended after a few, instead of being asked for again until its deadline.
--
-- The column has a constant default, so no row is rewritten, and no CHECK,
-- which would read the whole table under the lock. The lock itself shuts out
-- everybody. Whoever waits for it holds up all who come later, so it is asked
-- for two seconds at a time, with one for the others in between, and given up
-- after five minutes: nothing is changed then, and `migrate` can be run again.
-- Two, since Postgres cancels an autovacuum that is in the way only after a
-- second (`deadlock_timeout`).

DO $$
BEGIN
    FOR try IN 1..100 LOOP
        BEGIN
            SET LOCAL lock_timeout = '2s';
            LOCK TABLE jobs IN ACCESS EXCLUSIVE MODE;
            RETURN;
        EXCEPTION WHEN lock_not_available THEN
            PERFORM pg_sleep(1);
        END;
    END LOOP;
    RAISE EXCEPTION 'another session has held the table jobs for five minutes; run migrate again once it is done'
        USING ERRCODE = 'lock_not_available';
END
$$;

ALTER TABLE jobs ADD COLUMN lost_leases integer NOT NULL DEFAULT 0;
