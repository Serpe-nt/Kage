-- Whether a changed cookie took a new place in the order cookies are sent in
-- since the persona's browser held it (spec §6.4, F447): it was gone and set
-- again, or its value changed in Chrome. A row of before has `false`, and its
-- cookie is handed over as it was: it keeps its place in the browser.
--
-- The column has a constant default, so no row is rewritten. The lock shuts
-- out everybody, and whoever waits for it holds up all who come later: it is
-- asked for two seconds at a time, with one for the others in between, and
-- given up after five minutes, as 0031 does it.

DO $$
BEGIN
    FOR try IN 1..100 LOOP
        BEGIN
            SET LOCAL lock_timeout = '2s';
            LOCK TABLE http_cookie_changes IN ACCESS EXCLUSIVE MODE;
            RETURN;
        EXCEPTION WHEN lock_not_available THEN
            PERFORM pg_sleep(1);
        END;
    END LOOP;
    RAISE EXCEPTION 'another session has held the table http_cookie_changes for five minutes; run migrate again once it is done'
        USING ERRCODE = 'lock_not_available';
END
$$;

ALTER TABLE http_cookie_changes ADD COLUMN moved boolean NOT NULL DEFAULT false;
