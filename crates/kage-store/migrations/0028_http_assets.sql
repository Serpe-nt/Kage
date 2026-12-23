-- What the http path remembers of the assets a persona has fetched (spec
-- §9, F26): the validators and how long each stays fresh, never a body.
--
-- One row per persona and address. A browser keeps its cache when it is
-- closed; before this table a restart of Kage emptied every persona's. The
-- rows are the persona's alone and die with it: a validator is something
-- the site handed out and gets back, so in another persona's hands it
-- would link the two, as a cookie would.
--
-- There is no key for the site of the page an asset was fetched for, as a
-- browser's partitioned cache has: only a page's own site's assets are
-- fetched, so the asset's address names that site already.

CREATE TABLE http_assets (
    persona_id    uuid NOT NULL REFERENCES personas (id) ON DELETE CASCADE,
    -- The asset's address, its query included. It is part of the primary
    -- key, whose entries may not outgrow a third of a page.
    url           text NOT NULL CHECK (octet_length(url) <= 2048),
    -- The address's host, for the operator's clearing by domain.
    host          text NOT NULL,
    -- The validators, as the site sent them; NULL where it sent none.
    etag          text CHECK (octet_length(etag) <= 1024),
    last_modified text CHECK (octet_length(last_modified) <= 1024),
    -- Until when the asset is not asked for again; NULL: revalidated every
    -- time.
    fresh_until   timestamptz,
    -- The response's header lines that is worked out from (`Cache-Control`,
    -- `Pragma`, `Expires`, `Date`, `Age`): a 304 replaces only those it
    -- carries.
    policy        text NOT NULL CHECK (octet_length(policy) <= 1024),
    -- The headers the response varies by, each with a digest of what the
    -- request carried, keyed with a key derived from the master key and the
    -- persona: never a value of a request. NULL when it varies by nothing.
    varied_by     text CHECK (octet_length(varied_by) <= 2048),
    -- When the site last answered for it: the oldest go first when a
    -- persona's rows reach their limit.
    stored_at     timestamptz NOT NULL,
    PRIMARY KEY (persona_id, url),
    -- A row that spares no request is not kept.
    CHECK (fresh_until IS NOT NULL OR etag IS NOT NULL OR last_modified IS NOT NULL)
);
