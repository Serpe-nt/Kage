-- What the http path changed and the persona's browser has not been given
-- (spec §6.4).
--
-- One row per cookie of a jar that a response of the http path stored or
-- deleted since the browser's cookies were last read or written. The row
-- goes when the browser has the change or refused it, when the browser's own
-- cookies replace what the jar holds, when nothing is left of the change,
-- and, the oldest first, when a jar has more than 3000. A row whose cookie
-- is no longer in `http_cookies` is a deletion.
--
-- `held_*` is what the browser held when the http path first changed the
-- cookie, or when the change was last sent to it. The change is handed over
-- only while the browser still holds that, or what it was sent
-- (`offered_*`): a browser that moved on since has the newer cookie, or
-- nobody knows which is newer, and then the browser's stands.
--
-- Jars written before this table have no rows: nothing in them is handed
-- to a browser until the http path changes it.

CREATE TABLE http_cookie_changes (
    proxy_id         uuid NOT NULL REFERENCES proxies (id) ON DELETE CASCADE,
    persona_id       uuid REFERENCES personas (id) ON DELETE CASCADE,
    domain           text NOT NULL CHECK (domain <> '' AND domain = lower(domain)),
    host_only        boolean NOT NULL,
    path             text NOT NULL CHECK (path LIKE '/%'),
    name             text NOT NULL,
    -- Whether the cookie the browser held is Secure, or the changed one
    -- where it held none.
    secure           boolean NOT NULL,
    -- NULL when the browser held no such cookie, as far as Kage knew.
    held_value       text,
    -- NULL also for a session cookie.
    held_expires_at  timestamptz,
    -- Whether the change was sent to the browser with no answer read, and
    -- what was sent: NULL for a deletion. It may have arrived.
    offered             boolean NOT NULL,
    offered_value       text,
    offered_expires_at  timestamptz,
    offered_secure      boolean,
    PRIMARY KEY (proxy_id, domain, host_only, path, name),
    CHECK (held_value IS NOT NULL OR held_expires_at IS NULL),
    CHECK (offered OR offered_value IS NULL),
    CHECK (offered_value IS NOT NULL OR offered_expires_at IS NULL),
    CHECK ((offered_value IS NULL) = (offered_secure IS NULL))
);

CREATE INDEX http_cookie_changes_persona_idx ON http_cookie_changes (persona_id)
    WHERE persona_id IS NOT NULL;
