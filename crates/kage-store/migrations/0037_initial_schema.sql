-- Kage's schema (spec §18), as an empty database gets it.
--
-- It is the first migration there is. Its number is above those of the
-- releases before 3.0.0, whose databases Kage does not take over: one that
-- has an applied version below this one is refused, with nothing changed
-- (`StoreError::OlderRelease`).
--
-- Conventions for every migration in this directory:
--   * ids are UUIDv7, minted by the application;
--   * timestamps are timestamptz in UTC, supplied by the application so
--     that tests can control the clock;
--   * enums are text with a CHECK constraint, so a new value is one ALTER
--     and not a type migration;
--   * an index on a table that is in use is built with CREATE INDEX
--     CONCURRENTLY, alone in a file that begins with `-- no-transaction`
--     (F269).

-- ---------------------------------------------------------------------
-- Proxies and personas (spec §5, §6, §7)
-- ---------------------------------------------------------------------

CREATE TABLE proxies (
    id                        uuid PRIMARY KEY,
    -- `list_url`: a list served at a URL (F70). `host`: under `egress.mode:
    -- direct` the host's own connection stands in the pool as one row per
    -- host persona, so that a persona keeps its one proxy: never synced,
    -- probed through, replaced or counted as a leak.
    provider                  text NOT NULL
        CHECK (provider IN ('webshare', 'static', 'list_url', 'host')),
    provider_ref              text NOT NULL,
    host                      text NOT NULL,
    port                      integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    -- Ciphertext (spec §19). The plaintext password is never stored.
    password                  bytea NOT NULL,
    scheme                    text NOT NULL DEFAULT 'http' CHECK (scheme IN ('http')),
    country                   text CHECK (country ~ '^[A-Z]{2}$'),
    city                      text,
    asn                       text,
    state                     text NOT NULL DEFAULT 'new'
        CHECK (state IN ('new', 'healthy', 'degraded', 'backoff', 'replacing', 'retired')),
    consecutive_failures      integer NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    backoff_until             timestamptz,
    last_health               jsonb,
    created_at                timestamptz NOT NULL,
    retired_at                timestamptz,
    -- Ciphertext too: the user name is half of the credential, and the one
    -- value that ties every proxy to one provider account.
    username                  bytea NOT NULL,
    -- Backoff cycles in a row without a passing check in between (the k of
    -- the backoff formula, and the count compared with M).
    backoff_count             integer NOT NULL DEFAULT 0 CHECK (backoff_count >= 0),
    -- When the current run of failed checks began.
    failing_since             timestamptz,
    -- The replacement Kage requested for this proxy. The monthly budget
    -- counts the rows whose request time falls in the month; a request the
    -- provider failed is cleared again and so does not count.
    replacement_requested_at  timestamptz,
    replacement_reason        text
        CHECK (replacement_reason IN ('unreachable', 'reputation', 'operator')),
    -- The provider's handle for the request, once it accepted it.
    replacement_ticket        text,
    -- What an operator declared about the proxy's exit besides its country:
    -- the locale (BCP 47) and the IANA time zone its persona is made from,
    -- which a geo lookup only verifies. Null for a provider that does not
    -- declare (Webshare), and where nothing was declared.
    locale                    text,
    timezone                  text,
    CONSTRAINT proxies_replacement_complete
        CHECK ((replacement_requested_at IS NULL) = (replacement_reason IS NULL)),
    CONSTRAINT proxies_replacement_ticket
        CHECK (replacement_ticket IS NULL OR replacement_requested_at IS NOT NULL)
);

CREATE INDEX proxies_state_idx ON proxies (state);
-- A provider may hand the id of a proxy, or its address, to a later proxy.
-- Only one live row may hold a provider's id; retired rows keep theirs as
-- history.
CREATE UNIQUE INDEX proxies_provider_ref_live_idx
    ON proxies (provider, provider_ref) WHERE state <> 'retired';
CREATE INDEX proxies_replacement_requested_idx
    ON proxies (replacement_requested_at) WHERE replacement_requested_at IS NOT NULL;

CREATE TABLE personas (
    id                    uuid PRIMARY KEY,
    proxy_id              uuid NOT NULL REFERENCES proxies (id),
    engine                text NOT NULL CHECK (engine IN ('chromium', 'firefox')),
    claimed_os            text NOT NULL CHECK (claimed_os IN ('windows', 'macos', 'linux')),
    browser_major         integer NOT NULL CHECK (browser_major > 0),
    fingerprint           jsonb NOT NULL,
    -- NULL disables the http path for this persona.
    wreq_profile          text,
    locale                text NOT NULL,
    languages             text[] NOT NULL,
    timezone              text NOT NULL,
    geolocation           jsonb,
    screen                jsonb NOT NULL,
    profile_dir           text NOT NULL,
    state                 text NOT NULL DEFAULT 'active'
        CHECK (state IN ('active', 'cooling', 'retired')),
    created_at            timestamptz NOT NULL,
    retired_at            timestamptz,
    -- The seed everything about the persona was drawn from; it never
    -- changes.
    seed                  text NOT NULL CHECK (seed ~ '^[0-9a-f]{64}$'),
    -- The User-Agent the persona's browser sends.
    user_agent            text NOT NULL CHECK (user_agent <> ''),
    hardware_concurrency  integer NOT NULL CHECK (hardware_concurrency > 0),
    -- The country of the persona's address: observed, or the provider's
    -- while no geo lookup has succeeded.
    country               text CHECK (country ~ '^[A-Z]{2}$'),
    -- Version of the tables the persona was drawn from.
    tables_version        text NOT NULL,
    cooling_reason        text
        CHECK (cooling_reason IN ('proxy_backoff', 'selftest_failed', 'geo_changed')),
    -- Warm-up visits made or skipped; warmed_at is set when the persona is
    -- ready for real work.
    warmup_visits         integer NOT NULL DEFAULT 0 CHECK (warmup_visits >= 0),
    warmed_at             timestamptz,
    retire_reason         text,
    -- The profile directory of a retired persona is archived, then deleted
    -- after its retention. profile_archive is NULL after profile_archived_at
    -- when there was no directory within reach to archive.
    profile_archived_at   timestamptz,
    profile_archive       text,
    profile_deleted_at    timestamptz,
    CONSTRAINT personas_cooling_has_a_reason
        CHECK ((state = 'cooling') = (cooling_reason IS NOT NULL)),
    CONSTRAINT personas_retired_has_a_time
        CHECK ((state = 'retired') = (retired_at IS NOT NULL)),
    CONSTRAINT personas_archive_order
        CHECK (profile_archived_at IS NULL OR retired_at IS NOT NULL),
    CONSTRAINT personas_archive_is_dated
        CHECK (profile_archive IS NULL OR profile_archived_at IS NOT NULL)
);

CREATE INDEX personas_state_idx ON personas (state);
-- One persona per proxy among those that are not retired: a proxy's
-- persona can be retired and another generated behind the same address
-- (`kage persona regenerate`), and retired rows stay as history.
CREATE UNIQUE INDEX personas_proxy_live_idx ON personas (proxy_id) WHERE state <> 'retired';
CREATE INDEX personas_proxy_idx ON personas (proxy_id);
-- What the retention job looks for.
CREATE INDEX personas_archive_due_idx ON personas (retired_at)
    WHERE state = 'retired' AND profile_archived_at IS NULL;
CREATE INDEX personas_delete_due_idx ON personas (profile_archived_at)
    WHERE profile_archived_at IS NOT NULL AND profile_deleted_at IS NULL;

CREATE TABLE persona_domain_state (
    persona_id               uuid NOT NULL REFERENCES personas (id) ON DELETE CASCADE,
    domain                   text NOT NULL,
    cooldown_until           timestamptz,
    requests_today           integer NOT NULL DEFAULT 0 CHECK (requests_today >= 0),
    -- The calendar day, in the persona's time zone, that requests_today counts.
    counter_day              date,
    last_request_at          timestamptz,
    last_outcome             text CHECK (last_outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied')),
    block_count_24h          integer NOT NULL DEFAULT 0 CHECK (block_count_24h >= 0),
    -- When the window that block_count_24h counts began.
    block_window_started_at  timestamptz,
    -- The attempts that led the persona to a page of the domain and were
    -- counted for it, the last few, newest last (F396): whoever comes to
    -- count one of them a second time finds it here.
    led_by                   uuid[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (persona_id, domain)
);

CREATE INDEX persona_domain_state_domain_idx ON persona_domain_state (domain);

-- ---------------------------------------------------------------------
-- API keys and sessions (spec §5, §16.2)
-- ---------------------------------------------------------------------

CREATE TABLE api_keys (
    id                   uuid PRIMARY KEY,
    name                 text NOT NULL,
    -- SHA-256 of the secret. The secret itself is shown once and never stored.
    secret_hash          bytea NOT NULL CHECK (octet_length(secret_hash) = 32),
    scopes               text[] NOT NULL
        CHECK (scopes <@ ARRAY['fetch', 'jobs', 'crawl', 'sessions', 'admin']::text[]),
    requests_per_minute  integer NOT NULL CHECK (requests_per_minute > 0),
    max_concurrent       integer NOT NULL CHECK (max_concurrent > 0),
    -- NULL means no daily budget.
    daily_page_budget    integer CHECK (daily_page_budget > 0),
    disabled_at          timestamptz,
    created_at           timestamptz NOT NULL,
    last_used_at         timestamptz
);

CREATE TABLE sessions (
    api_key_id    uuid NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    -- Supplied by the caller or minted by the server; unique per key.
    id            text NOT NULL CHECK (id ~ '^[A-Za-z0-9_.-]{1,64}$'),
    persona_id    uuid NOT NULL REFERENCES personas (id),
    created_at    timestamptz NOT NULL,
    last_used_at  timestamptz NOT NULL,
    expires_at    timestamptz NOT NULL,
    -- The host the session was opened for, normalized (F248): the scout of
    -- the host's site is chosen among the personas that hold no open session
    -- for it. NULL: opened for no host. No index: the scout's choice matches
    -- the host to its site by suffix, which none can serve.
    domain        text,
    PRIMARY KEY (api_key_id, id)
);

CREATE INDEX sessions_expires_at_idx ON sessions (expires_at);
CREATE INDEX sessions_persona_idx ON sessions (persona_id);

-- ---------------------------------------------------------------------
-- Jobs and the requests they make (spec §5, §16.6)
-- ---------------------------------------------------------------------

CREATE TABLE jobs (
    id                 uuid PRIMARY KEY,
    api_key_id         uuid NOT NULL REFERENCES api_keys (id),
    kind               text NOT NULL CHECK (kind IN ('batch', 'flow', 'crawl')),
    state              text NOT NULL DEFAULT 'queued' CHECK (state IN (
        'queued', 'running', 'paused', 'succeeded', 'partial', 'failed', 'cancelled')),
    spec               jsonb NOT NULL,
    idempotency_key    text,
    webhook_url        text,
    -- Ciphertext of the webhook HMAC secret.
    webhook_secret     bytea,
    items_total        integer NOT NULL DEFAULT 0 CHECK (items_total >= 0),
    items_succeeded    integer NOT NULL DEFAULT 0 CHECK (items_succeeded >= 0),
    items_failed       integer NOT NULL DEFAULT 0 CHECK (items_failed >= 0),
    cancel_requested   boolean NOT NULL DEFAULT false,
    error              text,
    created_at         timestamptz NOT NULL,
    started_at         timestamptz,
    finished_at        timestamptz,
    -- Items that never ran because the job was cancelled.
    items_cancelled    integer NOT NULL DEFAULT 0 CHECK (items_cancelled >= 0),
    -- A keyed hash of the request that came with the idempotency key, and
    -- until when the key names this job.
    idempotency_hash   bytea
        CHECK (idempotency_hash IS NULL OR octet_length(idempotency_hash) = 32),
    idempotency_until  timestamptz,
    origin             text NOT NULL DEFAULT 'api'
        CHECK (origin IN ('api', 'sync_overflow')),
    -- When the job stops waiting for what holds its items.
    deadline           timestamptz,
    -- While paused: when the waiting items may be tried again, and what
    -- they wait for.
    paused_until       timestamptz,
    paused_reason      text,
    -- The claim of the worker that runs the job. A job whose lease ran out
    -- is taken up again (SELECT ... FOR UPDATE SKIP LOCKED).
    lease_until        timestamptz,
    worker             uuid,
    -- The personas that visit each site for the job, so that a batch stays
    -- with its visitor across a pause and a restart. Never returned.
    visitors           jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- What a crawl keeps about itself besides its frontier: its counters,
    -- its sitemaps, and the tab of each of its visitors. Null for every
    -- other job.
    crawl              jsonb,
    -- How often the lease ran out in its worker's hands since an item of
    -- the job last ended (F434): a job that takes its worker down each time
    -- is ended after a few, instead of being asked for again until its
    -- deadline.
    lost_leases        integer NOT NULL DEFAULT 0,
    -- NULL keys never collide, so jobs without a key are unconstrained.
    UNIQUE (api_key_id, idempotency_key)
);

CREATE INDEX jobs_state_created_idx ON jobs (state, created_at);
CREATE INDEX jobs_open_idx ON jobs (created_at, id)
    WHERE state IN ('queued', 'running', 'paused');
CREATE INDEX jobs_finished_idx ON jobs (finished_at) WHERE finished_at IS NOT NULL;
CREATE INDEX jobs_key_created_idx ON jobs (api_key_id, created_at);
-- `JobRepo::open_carried_of_key` counts a key's fetches carried on as jobs
-- for every fetch the cache does not hold (F250). The predicate is the
-- query's own, word for word, so that the planner can use the index.
CREATE INDEX jobs_key_open_carried_idx ON jobs (api_key_id)
    WHERE origin = 'sync_overflow' AND state IN ('queued', 'running', 'paused');

CREATE TABLE requests (
    id           uuid PRIMARY KEY,
    -- NULL for Kage's own traffic (health checks, warm-up).
    api_key_id   uuid REFERENCES api_keys (id) ON DELETE SET NULL,
    job_id       uuid REFERENCES jobs (id) ON DELETE CASCADE,
    session_id   text,
    url          text NOT NULL,
    method       text NOT NULL,
    domain       text NOT NULL,
    spec         jsonb NOT NULL,
    created_at   timestamptz NOT NULL,
    finished_at  timestamptz,
    outcome      text CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied')),
    -- The camouflage level (spec §25). It decides the path (§8.1).
    level        smallint NOT NULL CHECK (level BETWEEN 0 AND 3),
    -- When the flow of the request was let act: click, type, press or select
    -- (F388). Written before its first such input; a request that has it is
    -- never run again. NULL: it has not acted.
    acted_at     timestamptz
);

CREATE INDEX requests_domain_created_idx ON requests (domain, created_at);
CREATE INDEX requests_created_idx ON requests (created_at);
CREATE INDEX requests_job_idx ON requests (job_id) WHERE job_id IS NOT NULL;
-- A key's daily page budget is counted from the requests it made since
-- midnight, and a key reads back only its own results.
CREATE INDEX requests_key_created_idx ON requests (api_key_id, created_at)
    WHERE api_key_id IS NOT NULL;

CREATE TABLE attempts (
    id           uuid PRIMARY KEY,
    request_id   uuid NOT NULL REFERENCES requests (id) ON DELETE CASCADE,
    n            integer NOT NULL CHECK (n >= 1),
    persona_id   uuid REFERENCES personas (id),
    engine       text CHECK (engine IN ('chromium', 'firefox')),
    render       text NOT NULL CHECK (render IN ('http', 'browser')),
    started_at   timestamptz NOT NULL,
    finished_at  timestamptz NOT NULL,
    status       integer CHECK (status BETWEEN 100 AND 999),
    final_url    text,
    outcome      text NOT NULL CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied')),
    block        jsonb,
    timing       jsonb NOT NULL,
    -- The seed of the attempt: with the persona's own seed it replays the
    -- behavior of a browser attempt and the pauses of an http attempt.
    seed         text CHECK (seed ~ '^[0-9a-f]{64}$'),
    -- Why the attempt ended as it did when the site did not say: for
    -- example proxy_failed, navigation_failed, sidecar_unreachable.
    reason       text,
    -- How long the persona would have gone on scrolling the page at most,
    -- in milliseconds: drawn for the attempt from its seed, and kept so
    -- that the visit can be replayed whatever the configuration says by
    -- then. Null on the http path and for a flow.
    patience_ms  bigint CHECK (patience_ms IS NULL OR patience_ms >= 0),
    -- The exit an attempt at level 0 left from, never an address.
    exit         text CHECK (exit IN ('host', 'pool')),
    -- Whether the body was cut at `max_body_bytes` (spec §9, F122).
    truncated    boolean NOT NULL DEFAULT false,
    -- The addresses the attempt went through before its `final_url`: the one
    -- asked for and every redirect after it (spec §14, F53). A request taken
    -- up again judges each of them before it asks anything. Empty: no
    -- response came, or none but to the address asked for.
    redirects    text[] NOT NULL DEFAULT '{}',
    -- Whether no attempt was to follow this one (F455): the pipeline's own
    -- word, written with the attempt. A request taken up again whose result
    -- was never written ends by it.
    is_final     boolean NOT NULL DEFAULT false,
    UNIQUE (request_id, n),
    -- An attempt at level 0 is a plain client's: it has no persona and no
    -- engine, and says which exit it left from. Every other attempt is a
    -- persona's.
    CONSTRAINT attempts_persona_or_exit CHECK (
        (persona_id IS NOT NULL AND engine IS NOT NULL AND exit IS NULL)
        OR (persona_id IS NULL AND engine IS NULL AND exit IS NOT NULL)
    )
);

CREATE INDEX attempts_persona_started_idx ON attempts (persona_id, started_at);

CREATE TABLE results (
    id          uuid PRIMARY KEY,
    request_id  uuid NOT NULL UNIQUE REFERENCES requests (id) ON DELETE CASCADE,
    outcome     text NOT NULL CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied')),
    status      integer CHECK (status BETWEEN 100 AND 999),
    headers     jsonb NOT NULL,
    final_url   text,
    redirects   text[] NOT NULL,
    extract     jsonb,
    xhr         jsonb,
    -- Pointers into the artifacts table; bodies are never inlined here.
    artifacts   jsonb NOT NULL,
    persona     jsonb,
    block       jsonb,
    cached      boolean NOT NULL DEFAULT false,
    created_at  timestamptz NOT NULL,
    -- Why the request ended without the site's verdict, or without any
    -- attempt: for example domain_paused, egress_unsafe,
    -- bandwidth_exhausted, no_persona.
    reason      text,
    -- When the page of a result that was served from the cache was fetched:
    -- the time of the visit that filled the entry. Null for a result that
    -- was fetched for its own request.
    cached_at   timestamptz,
    -- What the result keeps of the visit that got its page, besides the page
    -- (spec §16.5), one document: `pacing` (the profile that applied, whether
    -- the request's own was ignored, how long the request waited), `behavior`
    -- (what the persona was asked to do on the page and what the browser says
    -- it did), `console` (the browser's log, when the request asked for it;
    -- bounded), `side_effects` (events a capture fired in the page) and
    -- `capture_notes`. A member is absent when there is nothing to say; null
    -- for a result that keeps none of it.
    visit       jsonb,
    -- What a crawl took from the page of the result (where it ended, its
    -- links, its text), kept from the moment the result is stored until the
    -- crawl has recorded the page: a crawl that changes hands between the
    -- two still knows the page's links (F49). Null for every other result,
    -- and set to null once the page is recorded.
    reading     jsonb,
    -- Whether the body was cut at `max_body_bytes` (spec §9, F122).
    truncated   boolean NOT NULL DEFAULT false,
    CONSTRAINT results_cached_at_check CHECK (cached = (cached_at IS NOT NULL))
);

CREATE INDEX results_created_idx ON results (created_at);

-- One row per stored blob reference. The bytes live on disk under the
-- artifacts directory, keyed by (content_hash, encoding); several rows may
-- share one blob, which is deleted when its last row expires.
CREATE TABLE artifacts (
    id            uuid PRIMARY KEY,
    -- SHA-256 of the content before compression.
    content_hash  text NOT NULL CHECK (content_hash ~ '^[0-9a-f]{64}$'),
    kind          text NOT NULL
        CHECK (kind IN ('raw_body', 'dom_html', 'screenshot', 'pdf', 'xhr_body')),
    content_type  text NOT NULL,
    size_bytes    bigint NOT NULL CHECK (size_bytes >= 0),
    stored_bytes  bigint NOT NULL CHECK (stored_bytes >= 0),
    encoding      text NOT NULL CHECK (encoding IN ('identity', 'gzip')),
    request_id    uuid REFERENCES requests (id) ON DELETE SET NULL,
    created_at    timestamptz NOT NULL,
    expires_at    timestamptz NOT NULL
);

CREATE INDEX artifacts_blob_idx ON artifacts (content_hash, encoding);
CREATE INDEX artifacts_expires_idx ON artifacts (expires_at);
-- A purge by key and time (F33) and the retention of finished jobs both
-- look artifacts up by their request.
CREATE INDEX artifacts_request_idx ON artifacts (request_id) WHERE request_id IS NOT NULL;

CREATE TABLE job_items (
    id           uuid PRIMARY KEY,
    job_id       uuid NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    -- Position in the job; results are paginated in this order.
    seq          bigint NOT NULL CHECK (seq >= 0),
    state        text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    input        jsonb NOT NULL,
    -- The request that carries the item out, named before it is written: a
    -- worker that stops between the two finds the item again and begins the
    -- request under the id it wrote down, instead of a second one. It is
    -- therefore no reference; a request that was deleted (retention, a
    -- purge) leaves an item whose result is gone.
    request_id   uuid,
    error        text,
    created_at   timestamptz NOT NULL,
    started_at   timestamptz,
    finished_at  timestamptz,
    -- The site the item belongs to: a batch works one site's items in order.
    site         text,
    -- Not to be taken up before this moment.
    not_before   timestamptz,
    -- How often a worker took the item up.
    claims       integer NOT NULL DEFAULT 0 CHECK (claims >= 0),
    -- How the item's fetch ended, when it had one.
    outcome      text CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied')),
    -- What the item reports besides its result (a flow step's action,
    -- duration and error).
    output       jsonb,
    -- What an item that was put off waits for (spec §16.6, F268):
    -- `no_persona`, `domain_paused`, `budget_exhausted` and the like, beside
    -- `not_before`. Null for one that waits for nothing but its turn.
    waits_for    text,
    UNIQUE (job_id, seq)
);

-- Workers claim queued items in order (SELECT ... FOR UPDATE SKIP LOCKED).
CREATE INDEX job_items_queued_idx ON job_items (job_id, seq) WHERE state = 'queued';
CREATE INDEX job_items_running_idx ON job_items (job_id) WHERE state = 'running';
CREATE INDEX job_items_request_idx ON job_items (request_id) WHERE request_id IS NOT NULL;
-- `JobRepo::waiting_on_sites` counts the open items of a key's jobs on the
-- sites of a request, for every fetch above level 0 (spec §16.7, F316). The
-- predicate is the query's own, word for word.
CREATE INDEX job_items_open_site_idx ON job_items (job_id, site)
    WHERE state IN ('queued', 'running');

-- ---------------------------------------------------------------------
-- The crawl frontier (spec §13)
-- ---------------------------------------------------------------------

CREATE TABLE crawl_frontier (
    id                   uuid PRIMARY KEY,
    job_id               uuid NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    -- The URL exactly as discovered: this is what gets requested.
    url                  text NOT NULL,
    -- Its normalized form (spec §13): one entry per key per crawl.
    url_key              text NOT NULL,
    depth                integer NOT NULL CHECK (depth >= 0),
    state                text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'fetching', 'done', 'failed', 'skipped')),
    discovered_from      text,
    content_hash         text,
    -- 64-bit SimHash, stored as its two's-complement bit pattern.
    simhash              bigint,
    created_at           timestamptz NOT NULL,
    fetched_at           timestamptz,
    -- Its position in the crawl: the order in which the crawl came to know
    -- its addresses. Entries name each other by it.
    seq                  bigint NOT NULL DEFAULT 0 CHECK (seq >= 0),
    -- The site it belongs to: its registrable domain.
    site                 text NOT NULL DEFAULT '',
    -- How the crawl came to know it.
    source               text NOT NULL DEFAULT 'link'
        CHECK (source IN ('seed', 'sitemap', 'link')),
    -- Why it is not read, when it is not.
    skip_reason          text,
    -- The page it was found on, and whether its link stood in what the
    -- site repeats on every page.
    found_on             bigint,
    furniture            boolean NOT NULL DEFAULT false,
    -- The entries the page links to, in the order a reader meets them.
    links                jsonb NOT NULL DEFAULT '[]'::jsonb,
    -- How many of them, from the first, are links of the text; the rest
    -- are links of the menu only (a reader goes back for a link of the
    -- text before it takes one of the menu).
    text_links           integer NOT NULL DEFAULT 0 CHECK (text_links >= 0),
    -- Those of its links that spell their target otherwise than the crawl
    -- first met it: pairs of a position and the address as written.
    spellings            jsonb NOT NULL DEFAULT '[]'::jsonb,
    -- Where the page ended when a redirect led elsewhere, and whether that
    -- is off the crawl's sites.
    final_url            text,
    left_site            boolean NOT NULL DEFAULT false,
    -- The page it says the same as, word for word; the page it nearly
    -- says the same as, and in how many of 64 bits they differ.
    duplicate_of         bigint,
    near_duplicate_of    bigint,
    near_duplicate_bits  integer
        CHECK (near_duplicate_bits IS NULL OR near_duplicate_bits BETWEEN 0 AND 64),
    -- What a sitemap says about when the page changed.
    lastmod              timestamptz,
    -- The job item that carries its page.
    item_id              uuid,
    CONSTRAINT crawl_frontier_job_seq_key UNIQUE (job_id, seq),
    CONSTRAINT crawl_frontier_skip_reason_check
        CHECK ((state = 'skipped') = (skip_reason IS NOT NULL)),
    CONSTRAINT crawl_frontier_near_duplicate_check
        CHECK ((near_duplicate_of IS NULL) = (near_duplicate_bits IS NULL))
);

-- One entry per address of a crawl, by the SHA-256 of its key: an entry of
-- an index holds 2704 bytes at most, and a link may have 8 KiB (F520).
-- `decode` gives the bytes of the text; `convert_to` is not immutable, so
-- no index takes it.
CREATE UNIQUE INDEX crawl_frontier_url_key_idx ON crawl_frontier
    (job_id, sha256(decode(replace(url_key, '\', '\\'), 'escape')));

-- The order of reading is the crawl's own (spec §13), not an order of
-- rows: no index serves it.
CREATE INDEX crawl_frontier_content_idx ON crawl_frontier (job_id, content_hash)
    WHERE content_hash IS NOT NULL;
CREATE INDEX crawl_frontier_item_idx ON crawl_frontier (item_id) WHERE item_id IS NOT NULL;

-- ---------------------------------------------------------------------
-- Webhooks (spec §16.6)
-- ---------------------------------------------------------------------

-- One row per event of a job on its way to the job's webhook. Pending
-- rows are claimed with SELECT ... FOR UPDATE SKIP LOCKED and survive a
-- restart.
CREATE TABLE webhook_deliveries (
    id               uuid PRIMARY KEY,
    job_id           uuid NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    event            text NOT NULL
        CHECK (event IN ('job.completed', 'job.failed', 'job.progress')),
    -- scheme://host:port of the receiver: one delivery in flight per origin.
    origin           text NOT NULL,
    -- The body exactly as it is sent and signed.
    body             text NOT NULL,
    state            text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'delivered', 'failed', 'superseded')),
    attempts         integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at  timestamptz,
    -- Held by the sender while an attempt is under way.
    lease_until      timestamptz,
    created_at       timestamptz NOT NULL,
    finished_at      timestamptz,
    CHECK ((state = 'pending') = (next_attempt_at IS NOT NULL))
);

CREATE INDEX webhook_deliveries_due_idx ON webhook_deliveries (next_attempt_at, id)
    WHERE state = 'pending';
CREATE INDEX webhook_deliveries_job_idx ON webhook_deliveries (job_id, created_at);

-- The delivery log: one row per attempt.
CREATE TABLE webhook_attempts (
    delivery_id  uuid NOT NULL REFERENCES webhook_deliveries (id) ON DELETE CASCADE,
    n            integer NOT NULL CHECK (n >= 1),
    started_at   timestamptz NOT NULL,
    duration_ms  integer NOT NULL CHECK (duration_ms >= 0),
    status       integer CHECK (status BETWEEN 100 AND 999),
    -- Why the attempt failed when the receiver did not answer.
    error        text,
    PRIMARY KEY (delivery_id, n)
);

-- ---------------------------------------------------------------------
-- The opt-in response cache (spec §15)
-- ---------------------------------------------------------------------

CREATE TABLE response_cache (
    -- Hash of what the key of spec §15 is made of.
    cache_key   text PRIMARY KEY,
    url_key     text NOT NULL,
    result_id   uuid NOT NULL REFERENCES results (id) ON DELETE CASCADE,
    cached_at   timestamptz NOT NULL,
    expires_at  timestamptz NOT NULL,
    -- The key an entry serves; null for a site whose policy shares its
    -- pages between keys. The key is part of `cache_key` too: this column
    -- is for whoever looks at the table.
    api_key_id  uuid REFERENCES api_keys (id) ON DELETE CASCADE
);

CREATE INDEX response_cache_expires_idx ON response_cache (expires_at);
-- The foreign key deletes the entry with its result: without this index
-- every result the retention job or a purge deletes reads the whole cache
-- (F381).
CREATE INDEX response_cache_result_idx ON response_cache (result_id);

-- ---------------------------------------------------------------------
-- What the http path remembers for a persona (spec §6.4, §9)
-- ---------------------------------------------------------------------

-- The cookie jar: one row per cookie, keyed by the proxy the cookies were
-- earned behind. A persona lives behind exactly one proxy for the life of
-- both.
--
-- Cookies never survive their address: a new address that presents the old
-- cookies links the two for the site. The rows go when the proxy row goes,
-- the http path refuses to load the jar of a retired proxy, and retiring a
-- persona deletes them outright.
--
-- Values are stored in clear, like the browser profile directories that
-- hold the same cookies. Kage performs no logins, so these are consent,
-- session and bot-management cookies, not credentials.
CREATE TABLE http_cookies (
    proxy_id      uuid NOT NULL REFERENCES proxies (id) ON DELETE CASCADE,
    -- The host that set the cookie, or its Domain attribute: lowercase, no
    -- leading dot.
    domain        text NOT NULL CHECK (domain <> '' AND domain = lower(domain)),
    -- No Domain attribute: sent to exactly this host, not to subdomains.
    host_only     boolean NOT NULL,
    path          text NOT NULL CHECK (path LIKE '/%'),
    name          text NOT NULL,
    value         text NOT NULL,
    secure        boolean NOT NULL,
    http_only     boolean NOT NULL,
    -- NULL when the cookie carried no SameSite attribute.
    same_site     text CHECK (same_site IN ('strict', 'lax', 'none')),
    -- NULL for a session cookie.
    expires_at    timestamptz,
    created_at    timestamptz NOT NULL,
    last_used_at  timestamptz NOT NULL,
    -- Position in creation order within the jar: cookies of equal path
    -- length are sent oldest first, and two can share a timestamp.
    ordinal       integer NOT NULL CHECK (ordinal >= 0),
    -- The persona the jar belongs to. A jar is only ever loaded for the
    -- persona it was written for, so a persona generated behind the same
    -- address never sees its predecessor's cookies even if a row were left
    -- behind. NULL: written without a persona (`kage selftest http --proxy`,
    -- which keeps no cookies).
    persona_id    uuid REFERENCES personas (id) ON DELETE CASCADE,
    PRIMARY KEY (proxy_id, domain, host_only, path, name)
);

CREATE INDEX http_cookies_persona_idx ON http_cookies (persona_id) WHERE persona_id IS NOT NULL;

-- What the http path changed and the persona's browser has not been given.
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
CREATE TABLE http_cookie_changes (
    proxy_id            uuid NOT NULL REFERENCES proxies (id) ON DELETE CASCADE,
    persona_id          uuid REFERENCES personas (id) ON DELETE CASCADE,
    domain              text NOT NULL CHECK (domain <> '' AND domain = lower(domain)),
    host_only           boolean NOT NULL,
    path                text NOT NULL CHECK (path LIKE '/%'),
    name                text NOT NULL,
    -- Whether the cookie the browser held is Secure, or the changed one
    -- where it held none.
    secure              boolean NOT NULL,
    -- NULL when the browser held no such cookie, as far as Kage knew.
    held_value          text,
    -- NULL also for a session cookie.
    held_expires_at     timestamptz,
    -- Whether the change was sent to the browser with no answer read, and
    -- what was sent: NULL for a deletion. It may have arrived.
    offered             boolean NOT NULL,
    offered_value       text,
    offered_expires_at  timestamptz,
    offered_secure      boolean,
    -- Whether the cookie took a new place in the order cookies are sent in
    -- since the browser held it (F447): it was gone and set again, or its
    -- value changed in Chrome.
    moved               boolean NOT NULL DEFAULT false,
    PRIMARY KEY (proxy_id, domain, host_only, path, name),
    CHECK (held_value IS NOT NULL OR held_expires_at IS NULL),
    CHECK (offered OR offered_value IS NULL),
    CHECK (offered_value IS NOT NULL OR offered_expires_at IS NULL),
    CHECK ((offered_value IS NULL) = (offered_secure IS NULL))
);

CREATE INDEX http_cookie_changes_persona_idx ON http_cookie_changes (persona_id)
    WHERE persona_id IS NOT NULL;

-- The assets a persona has fetched (F26): the validators and how long each
-- stays fresh, never a body. A browser keeps its cache when it is closed.
--
-- The rows are the persona's alone and die with it: a validator is something
-- the site handed out and gets back, so in another persona's hands it would
-- link the two, as a cookie would.
--
-- There is no key for the site of the page an asset was fetched for, as a
-- browser's partitioned cache has: only a page's own site's assets are
-- fetched, so the asset's address names that site already.
CREATE TABLE http_assets (
    persona_id     uuid NOT NULL REFERENCES personas (id) ON DELETE CASCADE,
    -- The asset's address, its query included. It is part of the primary
    -- key, whose entries may not outgrow a third of a page.
    url            text NOT NULL CHECK (octet_length(url) <= 2048),
    -- The address's host, for the operator's clearing by domain.
    host           text NOT NULL,
    -- The validators, as the site sent them; NULL where it sent none.
    etag           text CHECK (octet_length(etag) <= 1024),
    last_modified  text CHECK (octet_length(last_modified) <= 1024),
    -- Until when the asset is not asked for again; NULL: revalidated every
    -- time.
    fresh_until    timestamptz,
    -- The response's header lines that is worked out from (`Cache-Control`,
    -- `Pragma`, `Expires`, `Date`, `Age`): a 304 replaces only those it
    -- carries.
    policy         text NOT NULL CHECK (octet_length(policy) <= 1024),
    -- The headers the response varies by, each with a digest of what the
    -- request carried, keyed with a key derived from the master key and the
    -- persona: never a value of a request. NULL when it varies by nothing.
    varied_by      text CHECK (octet_length(varied_by) <= 2048),
    -- When the site last answered for it: the oldest go first when a
    -- persona's rows reach their limit.
    stored_at      timestamptz NOT NULL,
    PRIMARY KEY (persona_id, url),
    -- A row that spares no request is not kept.
    CHECK (fresh_until IS NOT NULL OR etag IS NOT NULL OR last_modified IS NOT NULL)
);

-- ---------------------------------------------------------------------
-- The scout and the plain exit of a site (spec §14, §25)
-- ---------------------------------------------------------------------

-- The persona that asks for what no reader asks for (a site's sitemaps):
-- one per site, so that one address is marked and no other. It never reads
-- the site. The row goes with the persona.
CREATE TABLE site_scouts (
    -- The site: a registrable domain.
    site        text PRIMARY KEY,
    persona_id  uuid NOT NULL REFERENCES personas (id) ON DELETE CASCADE,
    -- When the persona first asked.
    since       timestamptz NOT NULL
);

CREATE INDEX site_scouts_persona_idx ON site_scouts (persona_id);

-- The one address a site's plain traffic (level 0) leaves from under the
-- pool: chosen once per site, preferably a proxy that carries no persona,
-- and the site's from then on. A row whose proxy is retired says "choose
-- again"; one whose proxy is not usable says "wait".
CREATE TABLE site_exits (
    site       text PRIMARY KEY,
    proxy_id   uuid NOT NULL REFERENCES proxies (id),
    chosen_at  timestamptz NOT NULL
);

CREATE INDEX site_exits_proxy_idx ON site_exits (proxy_id);

-- The sites a plain exit was ever chosen for (F74). `site_exits` holds the
-- exit a site has now and forgets it when the exit is released: once its
-- entry is given a country, its proxy carries a persona. The site has then
-- seen that address as a program, and is never read from it as a person:
-- this table is what says so, for good (a proxy's row is never deleted). It
-- names the proxy and not the persona, since a proxy outlives the personas
-- that are made for it, and the address the proxy left by, since an address
-- outlives the proxy's row.
CREATE TABLE plain_exit_sites (
    site       text NOT NULL,
    proxy_id   uuid NOT NULL REFERENCES proxies (id),
    -- The address the exit left by then, as its last probe that got through
    -- saw it; empty when none ever did. One proxy may have several: a
    -- vendor moves it, and the site has met each.
    exit_ip    text NOT NULL,
    since      timestamptz NOT NULL,
    PRIMARY KEY (site, proxy_id, exit_ip)
);

CREATE INDEX plain_exit_sites_proxy_idx ON plain_exit_sites (proxy_id);
CREATE INDEX plain_exit_sites_exit_ip_idx ON plain_exit_sites (exit_ip);

-- ---------------------------------------------------------------------
-- The scheduler's breakers and the forwarder's bytes (spec §7.5, §8, §11)
-- ---------------------------------------------------------------------

CREATE TABLE domain_breakers (
    domain             text PRIMARY KEY,
    state              text NOT NULL DEFAULT 'closed' CHECK (state IN ('closed', 'open')),
    block_count_1h     integer NOT NULL DEFAULT 0 CHECK (block_count_1h >= 0),
    window_started_at  timestamptz,
    paused_until       timestamptz,
    updated_at         timestamptz NOT NULL,
    -- How often the breaker opened since the domain last answered well (each
    -- time doubles the next pause), and when the one trial request after a
    -- pause left.
    trips              integer NOT NULL DEFAULT 0 CHECK (trips >= 0),
    trial_started_at   timestamptz
);

-- Bytes through the forwarder, per hour, persona and domain: both
-- directions of everything a persona's browser or http client exchanged
-- with its proxy. `domain` is the host being fetched while the bytes
-- passed, or '(idle)' outside an attempt (a browser's own traffic).
CREATE TABLE bandwidth_usage (
    hour        timestamptz NOT NULL,
    -- NULL for the bytes of a plain client (level 0).
    persona_id  uuid REFERENCES personas (id) ON DELETE CASCADE,
    domain      text NOT NULL,
    bytes_up    bigint NOT NULL DEFAULT 0 CHECK (bytes_up >= 0),
    bytes_down  bigint NOT NULL DEFAULT 0 CHECK (bytes_down >= 0),
    -- The bytes of the host's own connection are not the provider's: the
    -- budget of the proxy plan counts `pool` only.
    egress      text NOT NULL DEFAULT 'pool' CHECK (egress IN ('pool', 'host')),
    CHECK (date_trunc('hour', hour AT TIME ZONE 'UTC') = hour AT TIME ZONE 'UTC'),
    CONSTRAINT bandwidth_usage_hour_persona_domain_egress
        UNIQUE NULLS NOT DISTINCT (hour, persona_id, domain, egress)
);

CREATE INDEX bandwidth_usage_persona_idx ON bandwidth_usage (persona_id, hour);

-- ---------------------------------------------------------------------
-- The audit trail, health events and self-tests (spec §7.4, §8.3, §19)
-- ---------------------------------------------------------------------

CREATE TABLE audit_events (
    id          uuid PRIMARY KEY,
    at          timestamptz NOT NULL,
    actor       text NOT NULL CHECK (actor IN ('api_key', 'cli', 'system')),
    -- Set to NULL when the key is deleted: the trail outlives its actors.
    api_key_id  uuid REFERENCES api_keys (id) ON DELETE SET NULL,
    action      text NOT NULL,
    target      text,
    outcome     text NOT NULL CHECK (outcome IN ('success', 'failure', 'denied')),
    details     jsonb NOT NULL,
    CHECK (actor = 'api_key' OR api_key_id IS NULL)
);

CREATE INDEX audit_events_at_idx ON audit_events (at);
-- The trail is read newest first by one key's actions as well as whole
-- (GET /v1/admin/audit).
CREATE INDEX audit_events_key_idx ON audit_events (api_key_id, id)
    WHERE api_key_id IS NOT NULL;

-- Health of proxies, personas, policies and the system. Operator alerts are
-- stored here too.
CREATE TABLE health_events (
    id            uuid PRIMARY KEY,
    at            timestamptz NOT NULL,
    subject_kind  text NOT NULL
        CHECK (subject_kind IN ('proxy', 'persona', 'policy', 'sidecar', 'system')),
    subject_id    uuid,
    kind          text NOT NULL,
    severity      text NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    details       jsonb NOT NULL
);

CREATE INDEX health_events_at_idx ON health_events (at);
CREATE INDEX health_events_subject_idx ON health_events (subject_kind, subject_id, at);

CREATE TABLE selftest_runs (
    id           uuid PRIMARY KEY,
    persona_id   uuid NOT NULL REFERENCES personas (id) ON DELETE CASCADE,
    engine       text NOT NULL CHECK (engine IN ('chromium', 'firefox')),
    render       text NOT NULL CHECK (render IN ('http', 'browser')),
    started_at   timestamptz NOT NULL,
    finished_at  timestamptz NOT NULL,
    passed       boolean NOT NULL,
    score        real,
    findings     jsonb NOT NULL
);

CREATE INDEX selftest_runs_persona_idx ON selftest_runs (persona_id, render, started_at DESC);
CREATE INDEX selftest_runs_started_idx ON selftest_runs (started_at);
