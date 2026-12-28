/**
 * The types of the Kage API, generated from crates/kage-api/openapi.json
 * by openapi-typescript. Do not edit: run `just openapi`.
 */

export interface paths {
    "/healthz": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * Liveness probe: answers as long as the process is running. It checks no
         *     dependency; readiness is a separate endpoint (spec §16.1).
         */
        get: operations["healthz"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/metrics": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * Prometheus metrics (spec §20): Kage's own series, the personas' states
         *     and self-test scores, and the sidecars' series merged in.
         */
        get: operations["metrics"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/readyz": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * Readiness probe: the database answers, at least one persona is ready
         *     behind a usable proxy, and at least one sidecar answers that speaks
         *     Kage's own contract (spec §16.1). `503` otherwise, and from the moment
         *     the server is told to stop. A sidecar that speaks another contract is
         *     named in `mismatched_sidecars`; with the other engine's of this release
         *     beside it, Kage is ready all the same.
         */
        get: operations["readyz"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/audit": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * Read the audit trail, newest first: every admin call through the API
         *     and every change an operator made at the command line.
         */
        get: operations["list_audit"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/keys": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /** List the API keys. */
        get: operations["list_keys"];
        put?: never;
        /** Make an API key. Its token is in the answer and nowhere else. */
        post: operations["create_key"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/keys/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        post?: never;
        /**
         * Disable an API key. It stops authenticating at once, and its jobs are
         *     stopped: a running one within `jobs.lease`, as by a cancel, any other at
         *     once, and it asks for no page. The key's row and its audit trail
         *     stay. Disabling a disabled key changes nothing.
         */
        delete: operations["revoke_key"];
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/keys/{id}/rotate": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Give an API key a new secret. The old token stops working at once; the
         *     new one is in the answer and nowhere else.
         */
        post: operations["rotate_key"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/personas": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /** List the personas. */
        get: operations["list_personas"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/personas/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /** One persona. */
        get: operations["get_persona"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/personas/{id}/regenerate": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Replace a persona with a new one behind the same proxy. The new
         *     persona inherits nothing. The old one stays when the new one cannot be
         *     generated.
         */
        post: operations["regenerate_persona"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/personas/{id}/retire": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Retire a persona: its sessions end and its http cookies are deleted at
         *     once, its profile is archived and later deleted, and its proxy gets a
         *     new persona at the manager's next sweep. Retiring a retired persona
         *     changes nothing.
         */
        post: operations["retire_persona"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/personas/{id}/selftest": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Run the self-tests of a persona, in the server.
         * @description The http path is tested when the persona has one and an echo is
         *     configured; the browser path in the persona's own context, through the
         *     scheduler's gate and the forwarder. A failed test cools the persona
         *     until one passes; a passed one ends a cooling that waited for it. This
         *     may take a minute or two.
         */
        post: operations["selftest_persona"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/policies/reload": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Read the policy files again, now. An invalid file changes nothing: the
         *     policies in force stay, and the answer says what is wrong.
         */
        post: operations["reload_policies"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/pool": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /** The pool and the bandwidth budget at a glance. */
        get: operations["get_pool"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/proxies": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /** List the proxies. */
        get: operations["list_proxies"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/proxies/{id}/health": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /** Probe a proxy now: reachability, latency, the exit address, a leak. */
        post: operations["check_proxy"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/proxies/{id}/replace": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Ask the provider to replace a proxy, inside the replacement budget.
         *     The proxy's persona is retired when the proxy is. A refusal by the
         *     budget or by the provider is an `outcome`, not an error.
         */
        post: operations["replace_proxy"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/purge": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Delete a key's stored results before their retention ends (spec §19):
         *     its fetches with their results and attempts, its finished jobs with
         *     their items, and the rows of everything they kept (documents, bodies,
         *     screenshots, PDFs). From then on nobody can read them; their files go
         *     with the first sweep (`artifacts.sweep_interval`) that finds them an
         *     hour old. A job that has not ended is left alone, with every result it
         *     has by then: to delete it as well, cancel it first and purge once it has
         *     ended. The key itself, its sessions and its audit trail stay.
         */
        post: operations["purge"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/admin/sites/{site}/scout": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Give a site another scout: the persona that asks it for its sitemaps,
         *     and whose proxy is the site's level 0 exit where the pool has no plain
         *     exit of its own. For a site whose scout is not ready (its proxy is down,
         *     it is cooling), so that crawls go without its sitemaps, or level 0
         *     waits, until the scout is back. The new one is chosen as Kage chooses a scout,
         *     never the one the site had: one address more has then asked the site.
         */
        post: operations["replace_site_scout"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/artifacts/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * What was kept of a page, streamed.
         * @description The media type is the stored one. A text body that is kept compressed
         *     is sent compressed (`Content-Encoding: gzip`) to a client that takes
         *     it, and unpacked for one that does not.
         */
        get: operations["get_artifact"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/fetch": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Fetch one page.
         * @description The answer is `200` with the result whenever a fetch was made, whatever
         *     the site did: a block is `outcome`, with `block` saying who and how. A
         *     request that cannot be made as asked is a problem document with a
         *     stable `code`. How much is asked of a site is the caller's to decide:
         *     past what its visitors read there in a day the answer says so in
         *     `advisories`, and the page is fetched all the same. A fetch that takes longer than the server's wall time
         *     (180 s unless configured) is answered `202` and carried on as a job
         *     (`job_id`); `GET /v1/results/{id}` has its result when it ends, also
         *     after a restart of the server.
         */
        post: operations["fetch"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/jobs": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * The jobs this key made, newest first.
         * @description Each as `GET /v1/jobs/{id}` shows it, but for the deliveries of its
         *     webhook, which are left out here (`webhook.deliveries` is empty). A
         *     fetch of the key that is carried on as a job is among them (`origin`
         *     `sync_overflow`). Only the key's own jobs are listed, whatever its
         *     scopes: an operator lists every key's with `kage job list`. A job
         *     accepted while the pages are read moves no other job from its page.
         */
        get: operations["list_jobs"];
        put?: never;
        /**
         * Accept a job.
         * @description A `batch` (pages fetched one after another), a `flow` (a script of
         *     steps in one browser) or a `crawl` (a site read from its seeds along
         *     its links; it needs the `crawl` scope besides `jobs`).
         *
         *     `201` with the job, which then runs in the background: read it with
         *     `GET /v1/jobs/{id}` and its items with `GET /v1/jobs/{id}/items`, or
         *     name a `webhook` to be told. A job that asks a site for more pages than
         *     its visitors read there in a day is accepted like any other, and says so
         *     in `advisories`. With an `Idempotency-Key` header the same
         *     request within a day is answered `200` with the job it made the first
         *     time (`Idempotency-Replayed: true`), and another request under that key
         *     is `409 idempotency_key_reused`. Nothing is stored for a job that is
         *     refused.
         */
        post: operations["create_job"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/jobs/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * A job: its state, how far it has come, and how the deliveries of its
         *     webhook stand.
         */
        get: operations["get_job"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/jobs/{id}/cancel": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Stop a job.
         * @description What waits is cancelled at once; an item that waits for its persona is
         *     taken out of the queue; a page that is being fetched at this moment is
         *     finished, so at most one more item per visitor ends after the cancel.
         *     A flow stops at the step under way: the step is finished and no other
         *     begins; its items are `cancelled`. The answer is the job as it stands;
         *     it is `cancelled` once the pages under way are over, and a flow's job
         *     without a wait for its step. A job that has
         *     ended is answered as it ended. A cancel may be sent again: it changes
         *     nothing more.
         */
        post: operations["cancel_job"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/jobs/{id}/items": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * The items of a job, in the job's order, each with its stored result.
         * @description A result here is what `GET /v1/results/{request_id}` returns without
         *     the document and the body, which are artifacts (named in `artifacts`).
         *     An item of a flow is one of its steps; the last item is the page the
         *     flow ended on. An item of a crawl is a page the crawl asked for, in
         *     the order it asked, with what the page was to the crawl in `crawl`;
         *     the list grows while the crawl reads.
         */
        get: operations["list_job_items"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/policies/domains/{domain}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * What Kage would do with a request for a host.
         * @description The policy is resolved as a request's would be: the host's own entry,
         *     then its parent domains', then the defaults. Nothing is fetched and no
         *     name is looked up.
         */
        get: operations["preview_policy"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/results/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * The result of a fetch, by the request's id.
         * @description `200` with the result once the fetch has ended; `202` while it runs.
         *     A request whose job ended without it (cancelled, expired, interrupted, its
         *     worker lost) has ended too: `200` with what ended it. So has a fetch that
         *     was answered `500`: `provider_error` with the reason `internal`.
         *     What the visit did (`pacing`, `behavior`, `console`, `side_effects`) is
         *     kept with the result and said here as the synchronous answer said it
         *     (F36); `console` when the request asked for it.
         */
        get: operations["get_result"];
        put?: never;
        post?: never;
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/sessions": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        get?: never;
        put?: never;
        /**
         * Open a session, or return the open one.
         * @description `201` for a new session, `200` for one that is open under the id. The
         *     persona is the ready one with the fewest open sessions among those the
         *     hints and the domain's policy allow, and never the scout of the domain's
         *     site, the persona that asks it for sitemaps and reads none of its pages
         *     (`site.scout`), nor one whose address was the site's level 0 exit before
         *     (`egress.plain_exit`). While a session for a domain is open its persona
         *     becomes the scout of the domain's site only if the site cannot do
         *     without one (level 0 leaves by the scout's proxy) and nobody else is
         *     left; it is then one the fewest keys hold, the key with the most
         *     sessions for the site not counted, so where that key puts its sessions
         *     does not move the draw (other keys can still raise the odds against one
         *     persona by opening sessions on the others: its session is then refused
         *     once, and another is opened). One that was open keeps the domain it
         *     was opened for, if any. A key has at most `sessions.max_open_per_key`
         *     sessions open; naming one that is open is never refused for it.
         */
        post: operations["open_session"];
        delete?: never;
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
    "/v1/sessions/{id}": {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        /**
         * Look at a session. Looking is not using: the session's idle time does
         *     not start again.
         */
        get: operations["get_session"];
        put?: never;
        post?: never;
        /** End a session. Its persona goes on; the id is free again. */
        delete: operations["end_session"];
        options?: never;
        head?: never;
        patch?: never;
        trace?: never;
    };
}
export type webhooks = Record<string, never>;
export interface components {
    schemas: {
        /**
         * @description Something the caller should know of a request that was accepted. It
         *     changes nothing: the request is fetched as asked.
         */
        Advisory: {
            /** @description What it is about, as a stable name. */
            code: components["schemas"]["AdvisoryCode"];
            /** @description The same in words. */
            detail: string;
            /** @description Those sites, the most days first; at most 20 of them. */
            sites: components["schemas"]["SiteVolume"][];
            /**
             * Format: int64
             * @description How many sites of the request it is true of.
             * @example 1
             */
            sites_total: number;
        };
        /**
         * @description What an advisory is about. The names are stable.
         * @enum {string}
         */
        AdvisoryCode: "volume_over_a_day";
        /** @description Any JSON value. */
        AnyJson: unknown;
        /** @description End the flow unless a condition holds: exactly one of the two is given. */
        AssertStep: {
            /** @description This CSS selector must match an element. */
            selector?: string | null;
            /** @description The page's text must contain this. */
            text_contains?: string | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /**
         * @description One try at a request: by one persona, or at level 0 by the plain
         *     client from its exit. Every member but `seed` is always sent; one that
         *     does not apply is null.
         */
        AttemptView: {
            engine: components["schemas"]["EngineField"] | null;
            exit: components["schemas"]["ExitField"] | null;
            /**
             * Format: int32
             * @description 1 for the first attempt.
             */
            n: number;
            /** @description How it ended. */
            outcome: components["schemas"]["OutcomeField"];
            /** @description The persona that made it, as in `persona.id`; null at level 0. */
            persona: string | null;
            /**
             * @description Why it ended as it did when the site did not say, for example
             *     `proxy_failed`, `proxy_refused` (the persona's proxy refused the
             *     tunnel to the target, as a provider that will not carry a site
             *     does: neither the site's answer nor a failure of the proxy),
             *     `forwarder_refused` (Kage's own forwarder refused the credential
             *     the persona's client presented: neither the site's answer nor the
             *     proxy's), `persona_gone` (the persona was retired or began to cool
             *     before its page had come: neither the site's answer nor the
             *     proxy's), `too_many_redirects` (more redirects than
             *     `http.max_redirects`, at every level), `redirect_denied` (a
             *     redirect to an address a crawl's `deny` names: not followed at
             *     levels 0 and 1), `redirect_scout` (a level-1 redirect to a site whose
             *     scout, which reads none of its pages, the persona is, or that knows its
             *     address as a plain exit: not followed, and the attempt made again by
             *     another persona), `cors_refused` (the site does not let the page's
             *     script send its request, or follow its redirect, to another origin, or
             *     a redirect leads a page on `https` to plain `http`: not tried again),
             *     `answer_too_large` (what a browser captured is more than Kage reads
             *     of it, 128 MiB: not tried again), `invalid_selector` (the browser
             *     takes `wait.selector`, or a flow step's `selector`, for no CSS: no
             *     site was asked, and it is not tried again), or
             *     `hop_exit_unavailable` (a level-0 redirect to another site whose
             *     own plain exit could not carry traffic: the hop was not asked for).
             */
            reason: string | null;
            /** @description The path it took. */
            render: components["schemas"]["RenderTaken"];
            /** @description The seed its behavior and pauses were drawn from. Admin keys only. */
            seed?: string | null;
            /**
             * Format: int32
             * @description The status of the response, when one arrived.
             */
            status: number | null;
            /**
             * Format: int64
             * @description How long it took, in milliseconds.
             */
            total_ms: number;
            /**
             * @description Whether the body of its response was cut at `max_body_bytes`
             *     (spec §9).
             */
            truncated: boolean;
        };
        /** @description A page of the audit trail. */
        AuditPage: {
            /** @description The events, newest first. */
            events: components["schemas"]["AuditView"][];
            /**
             * Format: uuid
             * @description Pass it as `cursor` for the events before these; null at the end.
             */
            next_cursor: string | null;
        };
        /** @description One entry of the audit trail. */
        AuditView: {
            /** @description What was done, for example `admin.persona.retire`. */
            action: string;
            /** @description Who did it: `api_key`, `cli` or `system`. */
            actor: string;
            /**
             * Format: uuid
             * @description The key, when the actor was one.
             */
            api_key_id: string | null;
            /**
             * Format: date-time
             * @description When it happened.
             */
            at: string;
            /** @description What came of it. Never a secret. */
            details: components["schemas"]["AnyJson"];
            /**
             * Format: uuid
             * @description The event's id; ids sort by time.
             */
            id: string;
            /** @description `success`, `failure` or `denied`. */
            outcome: string;
            /** @description What it was done to. */
            target: string | null;
        };
        /** @description Go back one page in the tab's history. */
        BackStep: {
            /** @description See `click`. */
            human?: boolean | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /**
         * @description A fetch request as an item of a batch: whatever it leaves out comes from the batch's defaults, the level among it; every item ends with one (level_required). A session is the job's: session_id stands beside the items, never in one.
         * @example {
         *       "behavior": {
         *         "dwell_ms": 3000,
         *         "scroll_depth": 0.3
         *       },
         *       "include": [
         *         "dom",
         *         "headers",
         *         "xhr"
         *       ],
         *       "level": 3,
         *       "persona": {
         *         "countries": [
         *           "DE",
         *           "AT"
         *         ],
         *         "engines": [
         *           "chromium"
         *         ]
         *       },
         *       "timeout_ms": 60000,
         *       "url": "https://example.org/listing?page=2",
         *       "wait": {
         *         "until": "network_idle"
         *       }
         *     }
         */
        BatchItem: {
            behavior?: components["schemas"]["BehaviorField"] | null;
            /**
             * @description The body of a `POST`, as text; needs level 0 or 1 and a
             *     `Content-Type` header.
             */
            body?: string | null;
            /**
             * Format: int64
             * @description For how many seconds the result may be served from the response
             *     cache: a later request that asks for the same is answered with it,
             *     without a visit, while it is no older than that request's own
             *     `cache_ttl_s`. 0 is never. Left out, the site's policy decides
             *     (never, unless the operator set `cache.ttl`). At most the site's
             *     `cache.max_ttl` (a day unless configured): more is refused with
             *     `cache_ttl_too_long`. Not in a session.
             * @example 600
             */
            cache_ttl_s?: number | null;
            extract?: components["schemas"]["ExtractField"] | null;
            /**
             * @description Headers of the request's own; at most 32, and only at level 0 or 1.
             *     A browser sends its own headers and cannot be given others without a
             *     page noticing. At level 1 headers that are the persona's identity or
             *     the transport's are refused by name (`User-Agent`,
             *     `Accept-Language`, `Accept-Encoding`, `Cookie`, `Origin`, `Sec-*`,
             *     `Proxy-*`, `Host` and others), and so is `Authorization`, a
             *     credential of the caller's own, which level 0 sends; a `Referer`
             *     names the page the request comes from. At level 0 they are the
             *     caller's request as given, `User-Agent`, `Cookie` and `Authorization`
             *     included: only the transport's, `Proxy-*`, the forwarding family and
             *     `Accept-Encoding` are refused. At both levels a redirect to another
             *     origin (`http` and `https`, a host and its `www.`, and two ports are
             *     others) takes along only `Accept`, `Cache-Control`,
             *     `Content-Language`, `Content-Type`, `DNT`, `Pragma`, `Range` and
             *     `X-Requested-With`; at level 0 also `User-Agent` and
             *     `Accept-Language`, at level 1 also the `Referer`, shortened as a
             *     browser does. Every other header stays behind, an `X-Api-Key` too:
             *     name the final address. A caller's `Cookie` and `Authorization` are
             *     neither stored nor logged.
             */
            headers?: {
                [key: string]: string;
            };
            /**
             * @description The parts of the result to return and to keep. Default: `dom` and
             *     `headers` at level 2 and 3, `raw` and `headers` at 0 and 1.
             */
            include?: components["schemas"]["Include"][] | null;
            /**
             * Format: int32
             * @description The camouflage level (spec §25), required: 0, a plain HTTP client
             *     that says it is Kage (`User-Agent: kage/<version>` unless the
             *     request names its own), with no persona and no cookie jar; 1, a
             *     persona's http client, a browser's wire fingerprint with no page
             *     behaviour (Firefox personas in this release; refused with
             *     `level_unavailable` where no persona the request and the site's
             *     policy allow has a verified profile for its browser version); 2, a
             *     persona's browser that loads the page, sends no input and leaves; 3,
             *     a persona's browser as a person. Below 3 Kage is not pretending to
             *     be a person. A site's policy may set a floor (`level_below_policy`);
             *     a request is never raised and never escalated.
             * @example 3
             */
            level?: number;
            /**
             * Format: int64
             * @description The largest body and document kept, in bytes; a longer one is cut.
             *     The operator's limit (`http.max_body_bytes`, 10 MB unless set) caps
             *     it: a request may ask for less, never for more, and a larger value
             *     is taken as that limit. Kage may not recognise a block page that
             *     this cuts at level 0 or 1, or with `raw` in `include`; any other
             *     page is judged before it is cut.
             */
            max_body_bytes?: number | null;
            /**
             * Format: int32
             * @description Retries after the first attempt, each by another persona. Default:
             *     the policy's (2), and 0 for a `POST`, at every site: Kage sends it once
             *     unless a number is given here, or in a batch's `defaults`. At level 0
             *     only a failure that is not the site's answer (the network, a timeout, a
             *     server error) is tried again, from the same exit; a block is the
             *     answer.
             */
            max_retries?: number | null;
            /**
             * @description `GET`, `HEAD` or `POST`. Anything but `GET` needs level 0 or 1.
             * @example GET
             */
            method?: string;
            pacing?: components["schemas"]["PacingField"] | null;
            pdf?: components["schemas"]["PdfField"] | null;
            persona?: components["schemas"]["PersonaHints"] | null;
            /**
             * @description What the request is on the http path; anything but `navigation`
             *     needs level 1 and a `Referer` header naming the page that makes the
             *     request.
             */
            request_kind?: components["schemas"]["RequestKindField"];
            screenshot?: components["schemas"]["ScreenshotField"] | null;
            /**
             * Format: int64
             * @description The longest one attempt may take, in milliseconds: at least 15000
             *     in a browser (level 2 and 3), at least 1000 at 0 and 1, at most
             *     300000. Default: 60000 in a browser, 30000 on the http path.
             */
            timeout_ms?: number | null;
            /**
             * @description The page: an `http` or `https` URL of at most 8192 bytes. Hosts
             *     that name no public site, and the ports the browsers refuse to
             *     connect to (25, 6667, …: spec §19), are refused (`ssrf_denied`).
             * @example https://example.org/listing?page=2
             */
            url: string;
            wait?: components["schemas"]["WaitField"] | null;
            xhr?: components["schemas"]["XhrField"] | null;
        };
        /**
         * @description A batch: pages fetched one after another the way a visitor reads them.
         *
         *     Per site a batch has one visitor: one persona reads its pages of that
         *     site in the order given, in sittings, with the pauses a person makes,
         *     and comes back after its breaks; another persona takes over only when
         *     that one cannot go on (it was blocked there, reached its daily cap, or
         *     is gone). A site therefore sees one household reading, not a list being
         *     dealt out to several addresses. That costs time: under the `human`
         *     pacing about an hour for 50 pages of one site and a day for 300, which
         *     is the daily cap of one persona, and a batch that meets the night ends
         *     in the morning. `visitors` trades that for speed (about 20 minutes for
         *     50 pages with three), and a faster `pacing` does where the policy does
         *     not lock it. Sites of one batch are independent and are read side by
         *     side.
         * @example {
         *       "defaults": {
         *         "behavior": {
         *           "dwell_ms": 3000,
         *           "scroll_depth": 0.3
         *         },
         *         "include": [
         *           "dom",
         *           "headers"
         *         ],
         *         "level": 3
         *       },
         *       "type": "batch",
         *       "urls": [
         *         "https://example.org/listing?page=1",
         *         "https://example.org/listing?page=2"
         *       ],
         *       "webhook": {
         *         "progress_every": 10,
         *         "secret": "a secret of sixteen bytes or more",
         *         "url": "https://hooks.example.org/kage"
         *       }
         *     }
         */
        BatchJob: {
            defaults?: components["schemas"]["FreeForm"] | null;
            /**
             * @description Pages that differ from `defaults`: each a fetch request of its own,
             *     with whatever it sets taking the place of the default. They come
             *     after `urls`.
             */
            items?: components["schemas"]["BatchItem"][];
            /**
             * @description An open session of this key: every item is fetched by the
             *     session's persona and by no other, with a fetch's rules (the
             *     `sessions` scope, `session_not_found`, `session_persona_conflict`).
             *     The job counts as use of the session while it is worked; one that
             *     is `paused` does not.
             */
            session_id?: string | null;
            /**
             * @description Pages fetched as `defaults` says, in this order.
             * @example [
             *       "https://example.org/listing?page=1"
             *     ]
             */
            urls?: string[];
            /**
             * Format: int32
             * @description How many personas read one site for the batch at a time; 1 unless
             *     said, at most the `domain_concurrency` of the pacing in force for
             *     the site (3 under `human`). More is refused, not reduced. Under
             *     the pool each reads from an address of its own, so more visitors
             *     read more in a day without one address reading more than a person
             *     does. Under `egress.mode: direct` every persona has the host's one
             *     address: more visitors are more pages from it. With a `session_id`
             *     no more than 1: a session is one persona.
             * @example 1
             */
            visitors?: number | null;
            webhook?: components["schemas"]["WebhookField"] | null;
        };
        /**
         * @description What the persona does on a browser page, where the request wants less
         *     than the domain policy's default. What is left out is the policy's.
         *     Ignored, and reported as ignored, when the policy sets
         *     `behavior_locked`.
         *
         *     What it costs: with the policy's default a page takes about 35 s
         *     (median), which is about 100 pages an hour per persona. `scroll_depth:
         *     0.3, dwell_ms: 3000` is about 11 s a page and still looks like someone
         *     skimming a listing; `scroll_depth: 0, dwell_ms: 3000` is about 5 s.
         *     There is no bare load: on every visit the pointer comes over the page
         *     at least once, however short that is, and the dwell never falls below
         *     the policy's `min_dwell` (2 s unless a domain says otherwise). A flow is
         *     no visit: a short stay on one of its pages may pass without a movement.
         */
        BehaviorField: {
            /**
             * Format: int64
             * @description The median of the time spent on the page after it loaded, in
             *     milliseconds. Each attempt's dwell is drawn around it and is never
             *     shorter than the policy's `min_dwell`. Default: the persona's own
             *     human dwell (a median of about 6 s), never shorter either.
             * @example 3000
             */
            dwell_ms?: number | null;
            /**
             * Format: double
             * @description How far down the page to scroll, from 0 to 1; 0 for no scrolling.
             *     Default: drawn between 0.6 and 0.9. Scrolling with its reading
             *     pauses is most of a page's time.
             * @example 0.3
             */
            scroll_depth?: number | null;
        };
        /**
         * @description Whose the behavior on the page was.
         * @enum {string}
         */
        BehaviorSource: "policy" | "request";
        /** @description What the persona did on the page of the last browser attempt. */
        BehaviorView: {
            /** @description Whose it was. */
            applied: components["schemas"]["BehaviorSource"];
            consent?: components["schemas"]["ConsentView"] | null;
            /**
             * Format: int64
             * @description The time spent on the page after it loaded, in milliseconds. For a
             *     flow, the sum over the pages it arrived at.
             */
            dwell_ms: number | null;
            /**
             * Format: int64
             * @description Movements of the pointer, an idle hand's included; for a flow, over
             *     all of it.
             */
            moves: number | null;
            /**
             * Format: int64
             * @description Notches of the wheel; for a flow, over all of it.
             */
            notches: number | null;
            /**
             * Format: int64
             * @description The patience the persona had with this page, in milliseconds: how
             *     long it would have gone on scrolling at most. Kage draws it anew
             *     for every page; `timeout_ms` bounds reaching the page and nothing
             *     after it. Null for a flow, which scrolls where its steps say.
             */
            patience_ms: number | null;
            /**
             * @description Whether the request asked for behavior that the policy's lock
             *     overrode.
             */
            request_ignored: boolean;
            /**
             * Format: double
             * @description How far the persona meant to scroll the page, from 0 to 1; 0 for
             *     no scrolling.
             */
            scroll_depth: number | null;
            scroll_ended_by: components["schemas"]["ScrollEndField"] | null;
            /**
             * Format: double
             * @description How far down the document it came, from 0 to 1; null when the page
             *     was not scrolled or the browser did not say.
             */
            scroll_reached: number | null;
            /** @description The seed all of it was drawn from. Admin keys only. */
            seed?: string | null;
        };
        /** @description Who blocked, and how (spec §12). */
        BlockView: {
            /**
             * Format: float
             * @description How sure the signature is, from 0 to 1.
             */
            confidence: number;
            /** @description The markers that matched. */
            evidence: string[];
            /** @description The kind of block, for example `managed_challenge`. */
            type: string;
            /** @description The vendor, for example `cloudflare`. */
            vendor: string;
        };
        /** @description A screenshot or PDF that is not what was asked for. */
        CaptureNoteView: {
            /** @description `screenshot` or `pdf`. */
            capture: string;
            /**
             * @description `cut`: the file holds the first part of the page, from its top left
             *     corner. `not_taken`: there is no file. `options_ignored`: the file
             *     was made without an option the browser cannot follow.
             */
            kind: string;
            /** @description Why, in a sentence. */
            message: string;
        };
        /**
         * @description What of the request would change an advisory.
         * @enum {string}
         */
        ChangedBy: "visitors" | "pacing";
        /** @description What readiness was found to be. */
        Checks: {
            /** @description The database answers. */
            database: boolean;
            /**
             * @description At least one persona is ready (active, warmed up) behind a proxy
             *     that can carry traffic.
             */
            persona: boolean;
            /**
             * @description At least one browser sidecar answers, and speaks the contract of
             *     this Kage. Also `false` under `egress.mode: proxies` while no proxy
             *     provider is configured and the pool is empty: Kage has nothing to
             *     fetch through then and asks no sidecar.
             */
            sidecar: boolean;
        };
        /**
         * @description The operating system a persona claims.
         * @enum {string}
         */
        ClaimedOsField: "windows" | "macos" | "linux";
        /**
         * @description An answer to a consent dialog (F89).
         * @enum {string}
         */
        ConsentAnswerField: "reject" | "accept";
        /**
         * @description How the persona's look for a consent dialog ended (F89).
         * @enum {string}
         */
        ConsentOutcomeField: "not_seen" | "answered" | "no_control" | "not_on_control" | "still_shown";
        /**
         * @description What the persona saw of a consent dialog on the page and what it
         *     answered (spec §16.5, F89). The answer is a click of its own hand, and
         *     the site keeps it in the persona's profile: the next visit sees no
         *     dialog.
         */
        ConsentView: {
            answered: components["schemas"]["ConsentAnswerField"] | null;
            /** @description The answer the site's policy asked for. */
            asked: components["schemas"]["ConsentAnswerField"];
            /**
             * Format: int32
             * @description The layer of the dialog the persona answered or left it on: 1 the
             *     first; 2 the settings layer it opened by hand because the first
             *     showed no refusal (one click more); null when no dialog showed.
             * @example 1
             */
            layer: number | null;
            /** @description How it ended. */
            outcome: components["schemas"]["ConsentOutcomeField"];
            /**
             * @description The platform whose dialog showed (`onetrust`, `didomi`, ...), or
             *     `text` for one recognised by what its buttons say; null when none
             *     showed.
             * @example onetrust
             */
            platform: string | null;
        };
        /** @description One entry of the browser's log. */
        ConsoleView: {
            /** @description `log`, `info`, `warning`, `error` or `debug`. */
            level: string;
            /** @description Where the entry comes from. */
            source: string;
            /** @description The text. */
            text: string;
            /** @description The URL it names, if any. */
            url: string | null;
        };
        /** @description How far a job has come. */
        Counters: {
            /**
             * Format: int32
             * @description Items that never ran because the job was cancelled.
             */
            cancelled: number;
            /**
             * Format: int32
             * @description Items that failed.
             */
            failed: number;
            /**
             * Format: int32
             * @description Items that are not over yet.
             */
            pending: number;
            /**
             * Format: int32
             * @description Items that succeeded.
             */
            succeeded: number;
            /**
             * Format: int32
             * @description Items the job consists of.
             */
            total: number;
        };
        /** @description What a page of a crawl was to the crawl. */
        CrawlItemView: {
            /**
             * Format: int32
             * @description How many pages back in its tab the persona went before the click.
             */
            backs: number | null;
            /**
             * @description The SHA-256 of what the page says, without what the site repeats on
             *     every page, as hexadecimal.
             */
            content_hash: string | null;
            /**
             * Format: int32
             * @description The least number of links from a seed the crawl knew when it asked
             *     for the page.
             */
            depth: number;
            /**
             * @description The page read before it that says the same word for word. Its own
             *     links were not followed from here: they are that page's.
             */
            duplicate_of: string | null;
            /** @description Where the page ended when a redirect led elsewhere. */
            final_url: string | null;
            /**
             * @description How the crawl came to know the address: `seed`, `sitemap` or `link`.
             * @example link
             */
            found_by: string;
            /** @description The page its link was first seen on. */
            found_on: string | null;
            /**
             * Format: date-time
             * @description When the site's sitemap says the page last changed.
             */
            lastmod: string | null;
            links: components["schemas"]["LinksView"] | null;
            near_duplicate_of: components["schemas"]["NearDuplicateView"] | null;
            reached: components["schemas"]["ReachedField"] | null;
            scroll: components["schemas"]["ScrollView"] | null;
        };
        /**
         * @description A crawl: a site read from its seeds along its links, the way a reader
         *     goes through it.
         *
         *     One persona reads one site. Its first page is typed; every later page
         *     is reached by a click on a link of the page that is open or of one a few
         *     steps back in its tab, and only when the tab holds nothing more an
         *     address is typed. It rests between pages, takes its breaks and sleeps
         *     like every other visit, so a crawl takes the time a reader takes: under
         *     the `human` pacing about an hour for 50 pages of one site. `visitors`
         *     and a faster `pacing` in `defaults` trade that for speed, as in a batch.
         *
         *     Every page the crawl asks for is an item of the job, in the order it was
         *     asked for, with its depth, where its link was found, how it was reached
         *     and what it repeats.
         * @example {
         *       "defaults": {
         *         "include": [
         *           "dom",
         *           "headers"
         *         ],
         *         "level": 3
         *       },
         *       "deny": [
         *         "/login",
         *         "\\?sort="
         *       ],
         *       "max_depth": 3,
         *       "max_pages": 50,
         *       "seeds": [
         *         "https://example.org/"
         *       ],
         *       "type": "crawl"
         *     }
         */
        CrawlJob: {
            /**
             * @description Regular expressions on the normalized address (spec §13). With any,
             *     a page is read only when one of them matches. At most 32, each at
             *     most 512 bytes.
             * @example [
             *       "^https://example\\.org/articles/"
             *     ]
             */
            allow?: string[];
            defaults?: components["schemas"]["FreeForm"] | null;
            /**
             * @description Regular expressions on the normalized address, at most 32, each at
             *     most 512 bytes: a page one of them matches is never read, whatever
             *     `allow` says, and neither is such a sitemap. Nor is one reached by way
             *     of a redirect to such an address: where Kage's own client asks (a page
             *     at levels 0 and 1, a sitemap at level 0) the address is not asked for;
             *     a browser follows by itself, and what it read is dropped after the
             *     fact. Such a page ends `provider_error` with the reason
             *     `redirect_denied`, such a sitemap `failed`.
             * @example [
             *       "/login"
             *     ]
             */
            deny?: string[];
            /**
             * Format: int32
             * @description How many links from a seed a page may be, by the shortest way the
             *     crawl finds: `crawl.default_max_depth` (3) unless said, at most 32.
             *     0 reads the seeds only.
             * @example 3
             */
            max_depth?: number | null;
            /**
             * Format: int32
             * @description How many pages the crawl asks the sites for at most, a page that
             *     failed included: `crawl.default_max_pages` (100, or `jobs.max_items`
             *     where that is fewer) unless said, at most `jobs.max_items`.
             * @example 100
             */
            max_pages?: number | null;
            /**
             * @description Whether the crawl stays on the sites of its seeds (their registrable
             *     domains); true unless said. With false it follows a link to any
             *     site, each with a visitor of its own, inside the same limits; every
             *     address passes the guard against private networks before it is
             *     asked for.
             */
            same_site_only?: boolean | null;
            /**
             * @description Where the crawl starts: 1 to `crawl.max_seeds` (100) addresses. A
             *     seed is read whatever `allow` says; one that `deny` matches is
             *     refused.
             * @example [
             *       "https://example.org/"
             *     ]
             */
            seeds: string[];
            /**
             * @description An open session of this key: its persona reads every page, and no
             *     other, with a fetch's rules.
             */
            session_id?: string | null;
            /**
             * @description Sitemaps to read first, wherever a seed's site keeps them, as those
             *     of `use_sitemaps` are and before them; that one need not be set.
             *     Each is of the site of a seed (its registrable domain), at most
             *     `crawl.max_sitemaps` (10) of one site, and is refused as a seed is:
             *     an address the guard denies or one that `deny` matches.
             * @example [
             *       "https://example.org/maps/news.xml"
             *     ]
             */
            sitemaps?: string[];
            /**
             * @description Whether the `/sitemap.xml` of every seed's origin is read first and
             *     the pages it names become places to start from; false unless said. A
             *     reader does not ask for `/sitemap.xml`: a site that watches for the
             *     request sees it. It is therefore made by another persona than the
             *     one that reads the site (a scout), and never when there is none.
             */
            use_sitemaps?: boolean | null;
            /**
             * Format: int32
             * @description How many personas read one site for the crawl at a time; 1 unless
             *     said, at most the `domain_concurrency` of the pacing in force for
             *     the site. More is refused, not reduced. With a `session_id` no more
             *     than 1: a session is one persona.
             * @example 1
             */
            visitors?: number | null;
            webhook?: components["schemas"]["WebhookField"] | null;
        };
        /** @description How far a crawl has come (spec §13). */
        CrawlView: {
            /**
             * Format: int32
             * @description The depth of the deepest page read.
             */
            depth_reached: number;
            /**
             * Format: int64
             * @description Addresses the crawl knows: its seeds, what sitemaps named and what
             *     pages linked to, each once however often and however spelled.
             */
            discovered: number;
            /**
             * Format: int64
             * @description Addresses found after the crawl knew `crawl.max_frontier` of them:
             *     counted and forgotten.
             */
            dropped: number;
            /**
             * Format: int64
             * @description Pages that say word for word what a page read before them says.
             */
            duplicates: number;
            /**
             * @description Why the crawl stopped reading: `completed` (nothing inside its
             *     scope is left), `max_pages`, `cancelled`, `expired` or `failed` (it
             *     could not go on, and the job's `error` says why); null until the job
             *     has ended.
             * @example completed
             */
            ended: string | null;
            /**
             * Format: int64
             * @description Pages that could not be read: the fetch failed, the site answered
             *     with an error status, or its document could not be read. For the last
             *     two the item is a fetch that succeeded: its result has the status, or
             *     names `extract` in `missing`.
             */
            failed: number;
            /**
             * Format: int64
             * @description Pages read.
             */
            fetched: number;
            /**
             * Format: int64
             * @description Pages being read now: in the scheduler for their visitor or being
             *     fetched.
             */
            fetching: number;
            /**
             * Format: int32
             * @description The furthest a page may be from a seed.
             */
            max_depth: number;
            /**
             * Format: int32
             * @description The most pages the crawl asks for.
             */
            max_pages: number;
            /**
             * Format: int64
             * @description Pages that say nearly what a page read before them says.
             */
            near_duplicates: number;
            /**
             * Format: int32
             * @description Pages asked of the sites so far: what `max_pages` counts. A page
             *     that waits for its site or its visitor is counted once it goes to
             *     the scheduler again.
             */
            pages: number;
            /** @description How the pages were reached. */
            reached: components["schemas"]["ReachedCounts"];
            /**
             * @description The sitemaps of a crawl that reads them (`use_sitemaps`,
             *     `sitemaps`).
             */
            sitemaps: components["schemas"]["SitemapView"][];
            /**
             * @description Addresses the crawl knows and does not read, by reason: `off_site`,
             *     `too_deep`, `denied`, `not_allowed`, `not_a_page` (a file),
             *     `hidden` (no reader can see the link), `already_read` (another
             *     address redirected there), `ssrf_denied`,
             *     `invalid_url` (no request can be made for it: longer than 8192
             *     bytes).
             */
            skipped: components["schemas"]["FreeForm"];
            /**
             * Format: int64
             * @description Of them, pages that wait to be read: a page the crawl began and
             *     that waits for its site or its visitor included.
             */
            waiting: number;
        };
        /**
         * @description One event on its way to the job's webhook: one row per event, with how
         *     many attempts it took and what the last one came to. Every attempt is
         *     kept in the store.
         */
        DeliveryView: {
            /**
             * Format: int32
             * @description Attempts made so far.
             */
            attempts: number;
            /**
             * Format: date-time
             * @description When the event happened.
             */
            created_at: string;
            /**
             * Format: uuid
             * @description The event's id, which the receiver sees as `X-Kage-Delivery`.
             */
            id: string;
            /**
             * Format: date-time
             * @description When the last attempt began.
             */
            last_attempt_at: string | null;
            /**
             * @description Why the last attempt failed when the receiver did not answer:
             *     `timeout`, `connect`, `tls` (the handshake was refused either way),
             *     `unresolved`, `address_denied`, `transport`; or why it was not asked:
             *     `origin_not_allowed` (its origin is no longer in
             *     `webhooks.allowed_origins`), `secret_unreadable` (the master key is
             *     another), …; or `internal`: the attempt failed inside Kage.
             */
            last_error: string | null;
            /**
             * Format: int32
             * @description The status of the last attempt, when the receiver answered.
             */
            last_status: number | null;
            /**
             * Format: date-time
             * @description When the next attempt is due, while pending.
             */
            next_attempt_at: string | null;
            /**
             * @description `pending`, `delivered`, `failed`, or `superseded` (a progress event
             *     that a later one overtook).
             * @example delivered
             */
            state: string;
            /**
             * @description `job.completed`, `job.failed` or `job.progress`.
             * @example job.completed
             */
            type: string;
        };
        /** @description The file a browser saved instead of showing a page. */
        DownloadView: {
            /**
             * @description The name the browser would save it under, at most 255 characters: the
             *     one the site gives it, else the last part of its address, else one of
             *     the browser's own. Not to be trusted as a path. Null when the browser
             *     named none.
             */
            file_name: string | null;
        };
        /**
         * @description What ends a request before all its pages can be read.
         * @enum {string}
         */
        EndsBy: "session" | "deadline";
        /**
         * @description The end of a request that comes before its pages of a site can all be
         *     read, whatever the order they are read in.
         */
        EndsFirst: {
            /**
             * Format: date-time
             * @description When, at the latest. A session ends sooner when it is not used for
             *     `sessions.idle_ttl`, which a job waiting for its persona's next day
             *     does not do.
             */
            at: string;
            /** @description What ends it. */
            by: components["schemas"]["EndsBy"];
            /**
             * Format: int64
             * @description The fewest of the pages of the site, those of this request and those
             *     counted before it, that are not read by then.
             * @example 600
             */
            unread: number;
        };
        /**
         * @description A browser engine.
         * @enum {string}
         */
        EngineField: "chromium" | "firefox";
        /**
         * @description The stable codes of the API's errors (spec §16.1). The name is
         *     what a problem document carries as `code`.
         * @enum {string}
         */
        ErrorCode: "missing_key" | "invalid_key" | "key_disabled" | "scope_missing" | "rate_limited" | "concurrency_limited" | "jobs_limited" | "sessions_limited" | "budget_exhausted" | "invalid_request" | "validation_failed" | "invalid_url" | "ssrf_denied" | "header_denied" | "header_invalid" | "header_not_placeable" | "level_required" | "level_below_policy" | "level_unavailable" | "level_include_conflict" | "level_kind_conflict" | "level_needs_http" | "session_needs_persona" | "request_kind_needs_referer" | "preflight_required" | "mixed_content" | "timeout_too_short" | "cache_ttl_too_long" | "invalid_pacing" | "invalid_session_id" | "session_not_found" | "session_persona_conflict" | "no_matching_persona" | "not_found" | "method_not_allowed" | "result_not_found" | "artifact_not_found" | "persona_not_found" | "proxy_not_found" | "key_not_found" | "job_not_found" | "idempotency_key_reused" | "webhook_origin_not_allowed" | "driver_input_denied" | "conflict" | "payload_too_large" | "uri_too_long" | "headers_too_large" | "unsupported_media_type" | "request_timeout" | "unavailable" | "internal";
        /**
         * @description Where a plain client's attempt (level 0) left from: never an address.
         * @enum {string}
         */
        ExitField: "host" | "pool";
        /** @description What of a page is extracted; with `include: ["extract"]`. */
        ExtractField: {
            /** @description Whether the links of the page are listed. */
            links?: boolean;
            /** @description Whether the main content is also written as markdown. */
            markdown?: boolean;
        };
        /** @description Capture the page as it is at this point of the flow. */
        ExtractStep: {
            extract?: components["schemas"]["ExtractField"] | null;
            /**
             * @description What to capture: `dom`, `raw`, `headers`, `extract`, `xhr`,
             *     `console`. `dom` and `headers` unless said.
             */
            include?: components["schemas"]["Include"][] | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
            xhr?: components["schemas"]["XhrField"] | null;
        };
        /**
         * @description What a page says (spec §14): read from the document the visit captured,
         *     never by a second request.
         */
        ExtractView: {
            /** @description `<link rel="canonical">`, as an absolute address. */
            canonical: string | null;
            /** @description `<meta name="description">`. */
            description: string | null;
            /**
             * @description The headings of the main content, in order. When it holds no `h1`, the
             *     page's first one that a reader sees stands before them: a headline is
             *     often beside the content, and is in neither `text` nor `markdown` then.
             *     One in a navigation, a side bar, a footer, a dialog or an element with
             *     the role `banner` is left out; one in the `<header>` of the page itself
             *     gives way to any other before or in the content.
             */
            headings: components["schemas"]["HeadingView"][];
            /**
             * @description Every JSON-LD block that parses, a top-level array as its members;
             *     at most 64.
             */
            jsonld: components["schemas"]["FreeForm"][];
            /**
             * Format: int32
             * @description JSON-LD blocks left out: not JSON, too large, or beyond the 64.
             */
            jsonld_skipped: number;
            /** @description The language the document says it is in (`<html lang>`). */
            lang: string | null;
            /**
             * @description The links a reader can see, in document order; null when the
             *     request said `extract.links: false`.
             */
            links: components["schemas"]["LinkView"][] | null;
            /** @description Whether the page held more links than are listed. */
            links_truncated: boolean;
            /**
             * @description The main content as markdown: headings, lists, fenced code with its
             *     language, tables, absolute links. Null when the request said
             *     `extract.markdown: false`.
             */
            markdown: string | null;
            /**
             * @description Every `<meta name>` with content, by name in lower case: its values
             *     in document order.
             */
            meta: {
                [key: string]: string[];
            };
            /**
             * @description When the page says it was last changed, read the same way; the marks of
             *     a `<time>` are the `itemprop` `dateModified` and the classes `updated`
             *     and `modified`.
             */
            modified_at: string | null;
            /**
             * @description The OpenGraph properties (`og:`, `article:` and their kin), by
             *     name.
             */
            opengraph: {
                [key: string]: string[];
            };
            /**
             * @description When the page says it was published: from its JSON-LD, else its
             *     `article:` metadata, else other metadata, else the first `<time>`
             *     that says it is that date: by `itemprop` (`datePublished`), by its
             *     class (`published`, `entry-date`) or by `pubdate`. A `<time>` without
             *     such a mark, or without a `datetime`, is not read. In UTC when the page
             *     named a zone, as written when not.
             */
            published_at: string | null;
            /**
             * @description The main content as text: what a reader would read, without the
             *     navigation, the side bars and the footer.
             */
            text: string;
            /**
             * @description Whether the main content has fewer words than `extract.thin_words`
             *     (80 unless configured): the document gave a reader next to nothing.
             *     On the http path that usually means scripts or a wall.
             */
            thin_content: boolean;
            /** @description The document's `<title>`. */
            title: string | null;
            truncated: components["schemas"]["TruncatedField"] | null;
            /** @description The Twitter card properties, by name. */
            twitter: {
                [key: string]: string[];
            };
            /**
             * Format: int64
             * @description How many words the main content has: what stands between white spaces,
             *     and every letter of a script that is written without them (Chinese,
             *     Japanese, Thai, Lao, Khmer, Burmese).
             */
            word_count: number;
        };
        /** @description The answer to a fetch that is not finished: `202`. */
        FetchAccepted: {
            /**
             * @description As in the answer to a fetch that ended in time; absent when there is
             *     nothing to say, and from `GET /v1/results/{id}`.
             */
            advisories?: components["schemas"]["Advisory"][];
            /**
             * Format: uuid
             * @description The request's id.
             */
            id: string;
            /**
             * Format: uuid
             * @description The job that carries the fetch on: `GET /v1/jobs/{id}` says where
             *     it stands (it may be `paused`, for a site or for its persona), and
             *     `POST /v1/jobs/{id}/cancel` stops it. Null for a result that is
             *     asked for while a job's item is still being fetched.
             */
            job_id: string | null;
            /**
             * @description Where the result will be: `GET` it until it is `finished`.
             * @example /v1/results/0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e
             */
            result: string;
            /** @description Always `running`. */
            state: components["schemas"]["ResultState"];
        };
        /**
         * @description One fetch (spec §16.4).
         * @example {
         *       "behavior": {
         *         "dwell_ms": 3000,
         *         "scroll_depth": 0.3
         *       },
         *       "include": [
         *         "dom",
         *         "headers",
         *         "xhr"
         *       ],
         *       "level": 3,
         *       "persona": {
         *         "countries": [
         *           "DE",
         *           "AT"
         *         ],
         *         "engines": [
         *           "chromium"
         *         ]
         *       },
         *       "timeout_ms": 60000,
         *       "url": "https://example.org/listing?page=2",
         *       "wait": {
         *         "until": "network_idle"
         *       }
         *     }
         */
        FetchRequest: {
            behavior?: components["schemas"]["BehaviorField"] | null;
            /**
             * @description The body of a `POST`, as text; needs level 0 or 1 and a
             *     `Content-Type` header.
             */
            body?: string | null;
            /**
             * Format: int64
             * @description For how many seconds the result may be served from the response
             *     cache: a later request that asks for the same is answered with it,
             *     without a visit, while it is no older than that request's own
             *     `cache_ttl_s`. 0 is never. Left out, the site's policy decides
             *     (never, unless the operator set `cache.ttl`). At most the site's
             *     `cache.max_ttl` (a day unless configured): more is refused with
             *     `cache_ttl_too_long`. Not in a session.
             * @example 600
             */
            cache_ttl_s?: number | null;
            extract?: components["schemas"]["ExtractField"] | null;
            /**
             * @description Headers of the request's own; at most 32, and only at level 0 or 1.
             *     A browser sends its own headers and cannot be given others without a
             *     page noticing. At level 1 headers that are the persona's identity or
             *     the transport's are refused by name (`User-Agent`,
             *     `Accept-Language`, `Accept-Encoding`, `Cookie`, `Origin`, `Sec-*`,
             *     `Proxy-*`, `Host` and others), and so is `Authorization`, a
             *     credential of the caller's own, which level 0 sends; a `Referer`
             *     names the page the request comes from. At level 0 they are the
             *     caller's request as given, `User-Agent`, `Cookie` and `Authorization`
             *     included: only the transport's, `Proxy-*`, the forwarding family and
             *     `Accept-Encoding` are refused. At both levels a redirect to another
             *     origin (`http` and `https`, a host and its `www.`, and two ports are
             *     others) takes along only `Accept`, `Cache-Control`,
             *     `Content-Language`, `Content-Type`, `DNT`, `Pragma`, `Range` and
             *     `X-Requested-With`; at level 0 also `User-Agent` and
             *     `Accept-Language`, at level 1 also the `Referer`, shortened as a
             *     browser does. Every other header stays behind, an `X-Api-Key` too:
             *     name the final address. A caller's `Cookie` and `Authorization` are
             *     neither stored nor logged.
             */
            headers?: {
                [key: string]: string;
            };
            /**
             * @description The parts of the result to return and to keep. Default: `dom` and
             *     `headers` at level 2 and 3, `raw` and `headers` at 0 and 1.
             */
            include?: components["schemas"]["Include"][] | null;
            /**
             * Format: int32
             * @description The camouflage level (spec §25), required: 0, a plain HTTP client
             *     that says it is Kage (`User-Agent: kage/<version>` unless the
             *     request names its own), with no persona and no cookie jar; 1, a
             *     persona's http client, a browser's wire fingerprint with no page
             *     behaviour (Firefox personas in this release; refused with
             *     `level_unavailable` where no persona the request and the site's
             *     policy allow has a verified profile for its browser version); 2, a
             *     persona's browser that loads the page, sends no input and leaves; 3,
             *     a persona's browser as a person. Below 3 Kage is not pretending to
             *     be a person. A site's policy may set a floor (`level_below_policy`);
             *     a request is never raised and never escalated.
             * @example 3
             */
            level: number;
            /**
             * Format: int64
             * @description The largest body and document kept, in bytes; a longer one is cut.
             *     The operator's limit (`http.max_body_bytes`, 10 MB unless set) caps
             *     it: a request may ask for less, never for more, and a larger value
             *     is taken as that limit. Kage may not recognise a block page that
             *     this cuts at level 0 or 1, or with `raw` in `include`; any other
             *     page is judged before it is cut.
             */
            max_body_bytes?: number | null;
            /**
             * Format: int32
             * @description Retries after the first attempt, each by another persona. Default:
             *     the policy's (2), and 0 for a `POST`, at every site: Kage sends it once
             *     unless a number is given here, or in a batch's `defaults`. At level 0
             *     only a failure that is not the site's answer (the network, a timeout, a
             *     server error) is tried again, from the same exit; a block is the
             *     answer.
             */
            max_retries?: number | null;
            /**
             * @description `GET`, `HEAD` or `POST`. Anything but `GET` needs level 0 or 1.
             * @example GET
             */
            method?: string;
            pacing?: components["schemas"]["PacingField"] | null;
            pdf?: components["schemas"]["PdfField"] | null;
            persona?: components["schemas"]["PersonaHints"] | null;
            /**
             * @description What the request is on the http path; anything but `navigation`
             *     needs level 1 and a `Referer` header naming the page that makes the
             *     request.
             */
            request_kind?: components["schemas"]["RequestKindField"];
            screenshot?: components["schemas"]["ScreenshotField"] | null;
            /**
             * @description An open session of this key: the request is made by the session's
             *     persona and by no other. Needs the `sessions` scope, and a level
             *     with a persona (`session_needs_persona` at 0). A fetch never opens a
             *     session; `POST /v1/sessions` does.
             * @example proj-a-42
             */
            session_id?: string | null;
            /**
             * Format: int64
             * @description The longest one attempt may take, in milliseconds: at least 15000
             *     in a browser (level 2 and 3), at least 1000 at 0 and 1, at most
             *     300000. Default: 60000 in a browser, 30000 on the http path.
             */
            timeout_ms?: number | null;
            /**
             * @description The page: an `http` or `https` URL of at most 8192 bytes. Hosts
             *     that name no public site, and the ports the browsers refuse to
             *     connect to (25, 6667, …: spec §19), are refused (`ssrf_denied`).
             * @example https://example.org/listing?page=2
             */
            url: string;
            wait?: components["schemas"]["WaitField"] | null;
            xhr?: components["schemas"]["XhrField"] | null;
        };
        /** @description The result of a fetch (spec §16.5). */
        FetchResult: {
            /**
             * @description What the caller should know of the request; absent when there is
             *     nothing. `volume_over_a_day`: with this page the key has begun more
             *     pages of the site today than its visitors read there in a day. Only
             *     in the answer to the fetch itself: `GET /v1/results/{id}` and an item
             *     of a job never have it, and a page served from the cache is no visit.
             */
            advisories?: components["schemas"]["Advisory"][];
            /**
             * @description What was stored of the page, by kind (`dom_html`, `raw_body`,
             *     `screenshot`, `pdf`): ids for `GET /v1/artifacts/{id}`. There may be
             *     no `pdf` though one was asked for and the fetch succeeded: the browser
             *     could not print the page a flow ended on, or a page's print waited for
             *     an image that did not come. `missing` says so, and `capture_notes` says
             *     why.
             */
            artifacts: {
                [key: string]: string;
            };
            /** @description Every attempt, in order. */
            attempts: components["schemas"]["AttemptView"][];
            behavior: components["schemas"]["BehaviorView"] | null;
            block: components["schemas"]["BlockView"] | null;
            /**
             * @description Whether the result was served from the response cache: nothing was
             *     asked of the site, `attempts` is empty, and the page is the one a
             *     visit at `cached_at` got.
             */
            cached: boolean;
            /**
             * Format: date-time
             * @description When the page of a result served from the cache was fetched.
             */
            cached_at: string | null;
            /**
             * @description The screenshot or PDF that is not what was asked for, and why. The
             *     page itself is whole. A PDF of a firefox persona has one where the
             *     paper, the orientation or the backgrounds are not those asked for.
             *     Empty when there is nothing to say.
             */
            capture_notes: components["schemas"]["CaptureNoteView"][];
            /**
             * @description The browser's log; with `include: ["console"]`. At most the first
             *     1000 entries, each text cut at 4096 bytes.
             */
            console: components["schemas"]["ConsoleView"][] | null;
            /**
             * Format: date-time
             * @description When the result was stored.
             */
            created_at: string;
            /**
             * @description The document as the browser had it after the page settled; with
             *     `include: ["dom"]`. Null on the http path, which has no DOM: the
             *     document is `raw_body` there.
             */
            dom_html: string | null;
            download: components["schemas"]["DownloadView"] | null;
            extract: components["schemas"]["ExtractView"] | null;
            /** @description The URL after redirects. */
            final_url: string | null;
            /** @description The headers of the main response; with `include: ["headers"]`. */
            headers: components["schemas"]["HeaderView"][] | null;
            /**
             * Format: uuid
             * @description The request's id, as in `X-Request-Id`; `GET /v1/results/{id}`
             *     returns this document again.
             */
            id: string;
            /**
             * Format: int64
             * @description The level the request was made at (spec §25); null for an item of a
             *     job that ended before its request was stored.
             * @example 3
             */
            level: number | null;
            /**
             * @description What `include` asked for and the result does not have though the site
             *     answered, each with why; a page that is a block may lack a part too.
             *     Empty when nothing is missing, and where no answer of the site was
             *     read: `outcome` and `reason` say why then. A `dom_html` or `raw_body`
             *     that could not be stored is not listed in the answer to the fetch
             *     that still has it, only in the result read later.
             */
            missing: components["schemas"]["MissingView"][];
            /**
             * @description How the request ended. A block is an outcome, not an HTTP error:
             *     the status of this answer is 200 whenever a fetch was made.
             */
            outcome: components["schemas"]["OutcomeField"];
            pacing: components["schemas"]["PacingView"] | null;
            persona: components["schemas"]["PersonaView"] | null;
            /**
             * @description The body of the main response as text, read in the encoding a
             *     browser takes for it: its byte order mark, the `charset` of its
             *     `Content-Type`, its `<meta>` or XML declaration, else what its bytes
             *     look like to a browser (windows-1252, `Shift_JIS` and others). JSON is
             *     UTF-8 without a byte order mark that says otherwise, and so is XML that
             *     declares nothing. With `include: ["raw"]`.
             *     Null when the body is not text: `artifacts.raw_body` has its
             *     bytes, always. Where Chrome has a page only as text (one a service
             *     worker answered, one above 8 MB unpacked), that artifact is the text
             *     in UTF-8 with a byte order mark in front. For a file a browser saved instead of showing a page
             *     (the reason `download`, levels 2 and 3) it is that file, with
             *     `include: ["dom"]` too: there is no document then, and `download`
             *     names the file. Null, with no artifact, for a body too large
             *     for the browser to hand over, which does not affect the page: for a
             *     Chrome persona above some 16 MB unpacked; for a Firefox persona above
             *     16 MB unpacked, above 10 MiB as sent, or of a size the browser does
             *     not tell, where its cache does not hold it either; and for a PDF
             *     Chrome shows that is above 16 MB or came with a
             *     `Content-Encoding`.
             */
            raw_body: string | null;
            /**
             * @description Why it ended without the site's verdict, as a stable name:
             *     `no_persona` (no persona can start in time), `level_unavailable`
             *     (level 1 that only personas of a browser major without a verified
             *     http profile may serve, never asked again; ADR 0017),
             *     `known_as_plain_exit` (the site knows the address of every persona
             *     that could read it as a plain exit of level 0, never asked again:
             *     add a proxy with an address of its own),
             *     `domain_paused`,
             *     `server_errors` (the site paused itself with its own 5xx and
             *     timeouts, at any level: the pause ends after the fetch would have
             *     waited; `retry_at` is its end),
             *     `store` (the database could not be written as the site was to be
             *     asked, and nothing was asked of it: ask again at `retry_at`),
             *     `egress_unsafe`,
             *     `bandwidth_exhausted`, `proxy_failed`, `proxy_refused` (the
             *     persona's proxy refused the tunnel to the target: nothing was
             *     asked of the site, and the proxy is not set aside for it),
             *     `forwarder_refused` (Kage's own forwarder refused the credential
             *     the persona's client presented), `persona_gone` (the persona was
             *     retired or began to cool before its page had come: nothing is counted
             *     against the site), `too_many_redirects` (more
             *     redirects than `http.max_redirects`, at every level),
             *     `redirect_denied` (a crawl's page redirected to an address its
             *     `deny` names, `final_url`: nothing of it is kept),
             *     `redirect_scout` (a redirect led to a site whose scout the persona is,
             *     or that knows its address as a plain exit: the request was a `POST`, or
             *     no other persona could make it), `cors_refused` (the site does not let
             *     the page's script send its request, or follow its redirect, to another
             *     origin, or a redirect leads a page on `https` to plain `http`),
             *     `tab_closed` (a flow whose tab closed before it was done, as a page
             *     can in Firefox: not tried again), `browser_ended` (the browser ended
             *     under a flow), `flow_acted` (a flow that had clicked, typed, pressed
             *     a key or selected was stopped, by what `outcome` says: it is never
             *     run again by itself, so that Kage sends nothing twice; whether to send
             *     the job again is the caller's to say), `post_not_repeated` (a `POST`
             *     that failed as `outcome` says, or whose end was lost with a server, and
             *     that a `GET` would be asked again for: it may have arrived, and the
             *     request gave no `max_retries`), `flow_not_permitted` (Kage
             *     could not write down in time that a flow was about to act: it sent
             *     nothing), `backup_restored` (the operator ended the open flows of a
             *     restored backup: whether this one had acted is not known),
             *     `answer_too_large` (what the browser captured of the page, or of all
             *     the steps of a flow, is more than the 128 MiB Kage reads of it: nothing
             *     of it is kept, and it is not tried again. The site was asked, and what
             *     a flow had clicked or sent by then is done. Ask for less: fewer steps
             *     that capture, a smaller `xhr.max_bytes`), `invalid_selector` (the
             *     browser takes `wait.selector`, or a flow step's `selector`, for no CSS:
             *     no site was asked, and it is not tried again), `timeout`, `interrupted` (the
             *     server stopped while the page was being read), `worker_lost` (its job
             *     lost five workers in a row), `hop_exit_unavailable` (a level-0 redirect
             *     to another site whose own plain exit could not carry traffic now: the
             *     hop was not asked for, and never from another address) and others.
             */
            reason: string | null;
            /**
             * @description The URLs whose redirects led to `final_url`, in order: those of the
             *     document the result is about. A page that sent the tab on by itself (a
             *     `meta` refresh, a script) is not among them, nor is what led to it.
             */
            redirects: string[];
            /**
             * Format: date-time
             * @description When asking again is worth it, when Kage knows: the end of a
             *     domain's pause or of a persona's cooldown.
             */
            retry_at: string | null;
            /** @description The session the request was made in. */
            session_id: string | null;
            /**
             * @description Events a capture fired in the page (`resize` for a full-page
             *     screenshot on chromium, `beforeprint` and `afterprint` for a PDF), or
             *     may have fired, where a print was asked for and gave no file.
             */
            side_effects: string[];
            /**
             * @description Always `finished` here; a fetch still under way is a
             *     [`FetchAccepted`].
             */
            state: components["schemas"]["ResultState"];
            /**
             * Format: int32
             * @description The status of the last response.
             */
            status: number | null;
            /** @description Time per phase of the last attempt. */
            timing: components["schemas"]["TimingView"];
            /**
             * @description Whether the body of the main response was cut at `max_body_bytes`
             *     (the request's, or `http.max_body_bytes` of the configuration):
             *     `raw_body`, `dom_html`, the stored bodies and `extract` hold its
             *     first part. Such a result is not put into the cache.
             */
            truncated: boolean;
            xhr: components["schemas"]["XhrView"] | null;
        };
        /** @description What a flow may change of how its persona behaves. */
        FlowBehaviorField: {
            /**
             * Format: int64
             * @description The median of the time the persona stays on a page after arriving
             *     there, before the next step, in milliseconds. Left out: the
             *     persona's own. Never below the policy's `min_dwell` (2 s unless
             *     set), and ignored where the policy locks behavior. A flow always
             *     dwells after it arrives and always pauses between its actions:
             *     nothing turns that off.
             */
            dwell_ms?: number | null;
            /** @description Now and then type a neighbouring key, notice, delete and retype. */
            typos?: boolean | null;
        };
        /**
         * @description A flow: a script of steps one persona performs in its browser, as one
         *     visit, at level 2 or 3.
         *
         *     The persona arrives by a typed navigation, stays on every page it comes
         *     to for a while with its pointer moving, and pauses between its actions
         *     as a person does, so a flow takes longer than its steps: plan about ten
         *     seconds for every page it visits. Every `goto` meets the policy of its
         *     own site as a fetch of that address would: its floor (`min_level`, at
         *     acceptance), its breaker, its pacing and its hours. A flow whose page turns
         *     out to be a wall is a blocked attempt, booked to the site that showed the
         *     wall: the persona leaves, and another one runs the flow again from its
         *     first step, inside the policy's retry budget (never in a session), unless
         *     it had clicked, typed, pressed a key or selected (`flow_acted`). A step
         *     that fails on a page that is no wall is the script's failure and is not
         *     retried. The job's items are the steps, in order, and one last item for the
         *     page the flow ended on.
         * @example {
         *       "actions": [
         *         {
         *           "action": "goto",
         *           "url": "https://example.org/"
         *         },
         *         {
         *           "action": "click",
         *           "selector": "#next"
         *         },
         *         {
         *           "action": "wait_for",
         *           "selector": "#items"
         *         },
         *         {
         *           "action": "extract",
         *           "include": [
         *             "dom"
         *           ]
         *         }
         *       ],
         *       "include": [
         *         "dom",
         *         "headers"
         *       ],
         *       "level": 3,
         *       "type": "flow"
         *     }
         */
        FlowJob: {
            /** @description The steps, at most 100. The first is a `goto`. */
            actions: components["schemas"]["FlowStepField"][];
            behavior?: components["schemas"]["FlowBehaviorField"] | null;
            extract?: components["schemas"]["ExtractField"] | null;
            /**
             * @description What is returned and kept of the page the flow ends on: `dom` and
             *     `headers` unless said.
             */
            include?: components["schemas"]["Include"][] | null;
            /**
             * Format: int32
             * @description The camouflage level (spec §25), required: 2 or 3, since a flow is a
             *     browser's. At 2 the persona's idle hand rests while it dwells and
             *     its dwell is the policy's `min_dwell` drawn upward; `behavior` is
             *     level 3's.
             * @example 3
             */
            level: number;
            /**
             * Format: int64
             * @description The largest body and document kept, in bytes. The operator's
             *     limit (`http.max_body_bytes`, 10 MB unless set) caps it: a flow may
             *     ask for less, never for more. Kage may not recognise a block page
             *     that this cuts where a step captures a page, or with `raw` in
             *     `include`; any other last page is judged before it is cut.
             */
            max_body_bytes?: number | null;
            /**
             * Format: int32
             * @description How often the flow is run again by another persona after a block or
             *     another failure that may be tried again. Default: the policy's (2).
             *     In a session it is not, whatever is said here.
             */
            max_retries?: number | null;
            pacing?: components["schemas"]["PacingField"] | null;
            pdf?: components["schemas"]["PdfField"] | null;
            persona?: components["schemas"]["PersonaHints"] | null;
            screenshot?: components["schemas"]["ScreenshotField"] | null;
            /**
             * @description An open session of this key: its persona runs the flow, and no
             *     other; a flow in a session is not run again by itself, whatever ended
             *     it.
             */
            session_id?: string | null;
            /**
             * Format: int64
             * @description The whole time one run of the flow may take, in milliseconds:
             *     180000 unless said, at least 15000, at most 300000.
             */
            timeout_ms?: number | null;
            webhook?: components["schemas"]["WebhookField"] | null;
            xhr?: components["schemas"]["XhrField"] | null;
        };
        /**
         * @description One step of a flow, chosen by `action` (spec §10.5).
         *
         *     The steps that touch the page (`click`, `type`, `press`, `scroll`,
         *     `select`, `hover`, `back`) are done with the persona's own mouse and
         *     keyboard. The first step that fails ends the flow.
         */
        FlowStepField: (components["schemas"]["GotoStep"] & {
            /** @enum {string} */
            action: "goto";
        }) | (components["schemas"]["TargetStep"] & {
            /** @enum {string} */
            action: "click";
        }) | (components["schemas"]["TypeStep"] & {
            /** @enum {string} */
            action: "type";
        }) | (components["schemas"]["PressStep"] & {
            /** @enum {string} */
            action: "press";
        }) | (components["schemas"]["ScrollStep"] & {
            /** @enum {string} */
            action: "scroll";
        }) | (components["schemas"]["WaitForStep"] & {
            /** @enum {string} */
            action: "wait_for";
        }) | (components["schemas"]["SelectStep"] & {
            /** @enum {string} */
            action: "select";
        }) | (components["schemas"]["TargetStep"] & {
            /** @enum {string} */
            action: "hover";
        }) | (components["schemas"]["BackStep"] & {
            /** @enum {string} */
            action: "back";
        }) | (components["schemas"]["ExtractStep"] & {
            /** @enum {string} */
            action: "extract";
        }) | (components["schemas"]["ScreenshotStep"] & {
            /** @enum {string} */
            action: "screenshot";
        }) | (components["schemas"]["PdfStep"] & {
            /** @enum {string} */
            action: "pdf";
        }) | (components["schemas"]["AssertStep"] & {
            /** @enum {string} */
            action: "assert";
        });
        /** @description A JSON object with any members; what they are is said where it is used. */
        FreeForm: {
            [key: string]: unknown;
        };
        /**
         * @description Load a page. The first step of every flow. The browser loads it as an
         *     address typed: there is no `human` to choose.
         */
        GotoStep: {
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
            /** @description The page: an `http` or `https` URL that passes the SSRF guard. */
            url: string;
        };
        /** @description One response header. A list keeps the order and repeated names. */
        HeaderView: {
            /** @description The name as received. */
            name: string;
            /**
             * @description The value. Of a `Set-Cookie` only the cookie's name and attributes:
             *     its value reads `[redacted]` unless the operator exposes it.
             */
            value: string;
        };
        /** @description A heading of a page's main content. */
        HeadingView: {
            /** @description Its `id`, when it has one: the fragment that links to it. */
            id: string | null;
            /**
             * Format: int32
             * @description 1 for `h1` to 6 for `h6`.
             */
            level: number;
            /** @description Its text. */
            text: string;
        };
        /**
         * @description A part of the result a request asks for.
         * @enum {string}
         */
        Include: "dom" | "raw" | "headers" | "extract" | "xhr" | "screenshot" | "pdf" | "console";
        /**
         * @description Where an item stands.
         * @enum {string}
         */
        ItemStateField: "queued" | "running" | "succeeded" | "failed" | "cancelled";
        /**
         * @description One item of a job: a page of a batch or of a crawl, or a step of a
         *     flow.
         */
        JobItemView: {
            crawl: components["schemas"]["CrawlItemView"] | null;
            /**
             * @description Why it failed, or was not attempted: an outcome's name, a reason
             *     such as `domain_paused`, `cancelled` or `worker_lost`, or a step's
             *     own error.
             */
            error: string | null;
            /**
             * Format: date-time
             * @description When it ended.
             */
            finished_at: string | null;
            /**
             * Format: date-time
             * @description Not taken up before this moment: what it waits for is not over.
             */
            not_before: string | null;
            outcome: components["schemas"]["OutcomeField"] | null;
            /**
             * Format: uuid
             * @description The id its result is stored under: `GET /v1/results/{id}` returns
             *     it with the document and the body.
             */
            request_id: string | null;
            result: components["schemas"]["FetchResult"] | null;
            /**
             * Format: int64
             * @description Its position in the job, from 0.
             */
            seq: number;
            /**
             * Format: date-time
             * @description When it was first taken up.
             */
            started_at: string | null;
            /** @description Where it stands. */
            state: components["schemas"]["ItemStateField"];
            step: components["schemas"]["StepView"] | null;
            /** @description The page, for an item of a batch or of a crawl. */
            url: string | null;
        };
        /** @description A page of a job's items. */
        JobItemsPage: {
            /** @description The items, in the job's order. */
            items: components["schemas"]["JobItemView"][];
            /** @description What to pass as `cursor` for the next page; null on the last. */
            next_cursor: string | null;
        };
        /** @description A job, chosen by `type`. */
        JobRequest: (components["schemas"]["BatchJob"] & {
            /** @enum {string} */
            type: "batch";
        }) | (components["schemas"]["FlowJob"] & {
            /** @enum {string} */
            type: "flow";
        }) | (components["schemas"]["CrawlJob"] & {
            /** @enum {string} */
            type: "crawl";
        });
        /**
         * @description Where a job stands (spec §16.6).
         * @enum {string}
         */
        JobStateField: "queued" | "running" | "paused" | "succeeded" | "partial" | "failed" | "cancelled";
        /**
         * @description The kind of a job.
         * @enum {string}
         */
        JobTypeField: "batch" | "flow" | "crawl";
        /** @description A job (spec §16.6). */
        JobView: {
            /**
             * @description What the caller should know of the job, as it was when the job was
             *     accepted; absent when there was nothing. `volume_over_a_day`: the
             *     job asks a site for more pages than its visitors read there in a
             *     day. The job runs as asked all the same.
             */
            advisories?: components["schemas"]["Advisory"][];
            /** @description Whether a cancel was asked for. */
            cancel_requested: boolean;
            crawl: components["schemas"]["CrawlView"] | null;
            /**
             * Format: date-time
             * @description When the job was accepted.
             */
            created_at: string;
            /**
             * Format: date-time
             * @description When it stops waiting for what holds its items: the items left then
             *     fail with what they were waiting for.
             */
            deadline: string | null;
            /**
             * @description What ended the job as a whole, when something did: for example
             *     `key_disabled` (a job that was running when its key was disabled is
             *     stopped as by a cancel), `worker_lost` for a job that lost five workers in a
             *     row with none of its items ended in between, or `expired: waiting`
             *     for a crawl whose deadline came with pages left to read.
             */
            error: string | null;
            /**
             * Format: date-time
             * @description When it ended.
             */
            finished_at: string | null;
            /**
             * Format: uuid
             * @description The job's id.
             */
            id: string;
            /** @description How far it has come. */
            items: components["schemas"]["Counters"];
            /**
             * @description Where its items are read, page by page.
             * @example /v1/jobs/0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e/items
             */
            items_url: string;
            /**
             * @description `api` for a job that was submitted, `sync_overflow` for a fetch
             *     that outlasted its wall time and is carried on as a job.
             * @example api
             */
            origin: string;
            paused: components["schemas"]["PausedView"] | null;
            /** @description The session the job runs in, when it names one. */
            session_id: string | null;
            /**
             * Format: date-time
             * @description When work on it began; null for a job that never ran.
             */
            started_at: string | null;
            /** @description Where it stands. */
            state: components["schemas"]["JobStateField"];
            /** @description What kind of job it is. */
            type: components["schemas"]["JobTypeField"];
            /**
             * Format: int32
             * @description How many personas read one site for a batch or a crawl at a time.
             */
            visitors: number | null;
            webhook: components["schemas"]["WebhookView"] | null;
        };
        /** @description A page of a key's jobs. */
        JobsPage: {
            /** @description The jobs, newest first. */
            jobs: components["schemas"]["JobView"][];
            /** @description What to pass as `cursor` for the next page; null on the last. */
            next_cursor: string | null;
        };
        /** @description A key with its token, which is shown this once. */
        KeyCreated: {
            /** @description The key. */
            key: components["schemas"]["KeyView"];
            /**
             * @description The token: `Authorization: Bearer <token>`. Kage keeps only a hash
             *     of its secret and cannot show it again.
             * @example kage_0199c1f26b7a7c3e9d412f8a5b6c7d8e_k3J...
             */
            token: string;
        };
        /** @description The keys. */
        KeyList: {
            /** @description The keys, oldest first, disabled ones included. */
            keys: components["schemas"]["KeyView"][];
        };
        /** @description What a new key is to be. */
        KeyRequest: {
            /**
             * Format: int32
             * @description Pages per day (UTC); no budget when left out.
             */
            daily_page_budget?: number | null;
            /**
             * Format: int32
             * @description Requests in flight at once; 4 when left out.
             */
            max_concurrent?: number | null;
            /**
             * @description A name for humans: 1 to 100 characters.
             * @example project-a
             */
            name: string;
            /**
             * Format: int32
             * @description Requests per minute; 60 when left out.
             */
            requests_per_minute?: number | null;
            /** @description What the key may do; at least one scope. */
            scopes: components["schemas"]["ScopeField"][];
        };
        /** @description An API key. Its secret is not here: only its hash is stored. */
        KeyView: {
            /** @description Whether it may authenticate requests. */
            active: boolean;
            /**
             * Format: date-time
             * @description When it was made.
             */
            created_at: string;
            /**
             * Format: int32
             * @description Pages per day (UTC); null for no budget.
             */
            daily_page_budget: number | null;
            /**
             * Format: date-time
             * @description When it was disabled.
             */
            disabled_at: string | null;
            /**
             * Format: uuid
             * @description The key's id; the `<keyid>` of its token, with hyphens.
             */
            id: string;
            /**
             * Format: date-time
             * @description When it last authenticated a request, to the minute.
             */
            last_used_at: string | null;
            /**
             * Format: int32
             * @description Requests in flight at once.
             */
            max_concurrent: number;
            /** @description Its name. */
            name: string;
            /**
             * Format: int32
             * @description Requests per minute.
             */
            requests_per_minute: number;
            /** @description What it may do. */
            scopes: components["schemas"]["ScopeField"][];
        };
        /** @description A link of a page. */
        LinkView: {
            /** @description The tokens of its `rel`, in lower case. */
            rel: string[];
            /**
             * @description Whether it leads to a page of the site the document was loaded
             *     from (the same registrable domain).
             */
            same_site: boolean;
            /** @description Its text. */
            text: string;
            /** @description Where it leads, as an absolute address. */
            url: string;
        };
        /** @description The links of a page as the crawl took them. */
        LinksView: {
            /**
             * Format: int32
             * @description Links a reader can follow, each address once.
             */
            found: number;
            /**
             * Format: int32
             * @description Of those, the addresses the crawl did not know before this page.
             */
            new: number;
        };
        /** @description Body of a liveness response. */
        Liveness: {
            /** @description Current liveness status. */
            status: components["schemas"]["LivenessStatus"];
        };
        /**
         * @description Whether the process can answer requests.
         * @enum {string}
         */
        LivenessStatus: "ok";
        /** @description A sidecar that speaks another contract than Kage. */
        MismatchedSidecar: {
            /** @description The engine it runs. */
            engine: components["schemas"]["EngineField"];
            /**
             * @description The contract version this Kage speaks.
             * @example 2.0.0
             */
            kage_contract: string;
            /**
             * @description The contract version it says it speaks.
             * @example 2.1.1
             */
            sidecar_contract: string;
        };
        /** @description One part a request asked for and its result does not have. */
        MissingView: {
            /**
             * @description Why, a stable name. `no_document`: the site answered with a file or
             *     with no content, so there was no page to read, picture or print.
             *     `unreadable`: the page did not let itself be read or pictured, or Kage
             *     failed to read what `extract` is taken from.
             *     `not_kept`: the browser no longer held the body, it is too large to be
             *     read, or Kage could not store the part.
             *     `print_unavailable`: the browser could not print the page.
             *     `timeout`: the time of the request was over before the body was read.
             *     `download_held`: the browser held the file back for a person to
             *     decide on.
             */
            reason: string;
            /**
             * @description The part: `dom_html`, `raw_body`, `screenshot` or `pdf`; `extract`
             *     where the document could not be read; `xhr` where Kage could not store
             *     the body of an answer to the page's scripts.
             */
            what: string;
        };
        /** @description The page a page nearly repeats. */
        NearDuplicateView: {
            /**
             * Format: int32
             * @description In how many of the 64 bits of their fingerprints the two differ.
             */
            bits: number;
            /** @description The page read before it that says nearly the same. */
            url: string;
        };
        /**
         * @description How an attempt or a request ended (spec §2).
         * @enum {string}
         */
        OutcomeField: "ok" | "challenge_passed" | "challenge_failed" | "captcha" | "rate_limited" | "forbidden" | "soft_block" | "provider_error" | "timeout" | "ssrf_denied";
        /** @description The pacing a request asks for (decision D9). Give `profile` or `custom`. */
        PacingField: {
            custom?: components["schemas"]["FreeForm"] | null;
            /**
             * @description The name of a profile of `policies/pacing-profiles.yaml`.
             * @example human
             */
            profile?: string | null;
        };
        /** @description The pacing that applied (spec §11). */
        PacingView: {
            /** @description The profile's name; `custom` for one sent with the request. */
            applied: string;
            /**
             * @description Whether the request asked for pacing that the policy's lock
             *     overrode.
             */
            request_ignored: boolean;
            /**
             * Format: int64
             * @description How long the request waited for personas and their slots.
             */
            waited_ms: number;
        };
        /**
         * @description A paper size.
         * @enum {string}
         */
        PaperFormatField: "a4" | "letter";
        /** @description What a paused job waits for. */
        PausedView: {
            /**
             * @description What stands in the way: `domain_paused`, `bandwidth_exhausted`,
             *     `egress_unsafe`, `budget_exhausted`, `no_persona` (its visitor
             *     is on a break or asleep, or no persona is ready),
             *     `plain_exit_unavailable` (level 0 under the pool: the site's plain
             *     exit cannot carry traffic now), `server_errors`
             *     (the site paused itself with its own 5xx and timeouts in a row, at
             *     any level; nothing of Kage's is wrong),
             *     `request_under_way` (a page's request was being run by a worker
             *     that lost the job, which ends it within its attempt), `store` (the
             *     database could not be read or written) or `error` (the job's worker
             *     failed inside and the job is tried again in 30 s).
             * @example domain_paused
             */
            reason: string;
            /**
             * Format: date-time
             * @description When the job looks again.
             */
            until: string | null;
        };
        /**
         * @description How a PDF is printed. Printing fires `beforeprint` and `afterprint` in
         *     the page, as printing by hand does; the result names both.
         */
        PdfField: {
            /**
             * @description The paper size. A firefox persona's browser prints on its own paper
             *     instead: US Letter where it claims Windows or macOS, by the country
             *     of its locale where it claims Linux. `capture_notes` of the result
             *     says so where that is not the one asked for.
             */
            format?: components["schemas"]["PaperFormatField"];
            /**
             * @description Landscape orientation. A firefox persona's browser always prints
             *     upright, and it is said so where this was true.
             */
            landscape?: boolean;
            /**
             * @description Print background graphics. A firefox persona's browser always
             *     does, and it is said so where it was false.
             */
            print_background?: boolean;
        };
        /** @description Print a PDF at this point of the flow. */
        PdfStep: {
            options?: components["schemas"]["PdfField"] | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /** @description A persona, as an operator sees it. */
        PersonaAdminView: {
            /**
             * Format: int32
             * @description The major version of its browser.
             */
            browser_major: number;
            /** @description Whether its browser is open now. */
            browser_open: boolean;
            /** @description The operating system it claims. */
            claimed_os: components["schemas"]["ClaimedOsField"];
            /**
             * @description The hosts it stays away from now, by name, each until its own
             *     moment: what a refusal there cost it. Only where one persona is
             *     asked for by its id. A host it may go to is not listed, and neither
             *     this nor a cooldown's end changes `state`.
             */
            cooldowns?: components["schemas"]["PersonaCooldownView"][] | null;
            /** @description Why it cools: `proxy_backoff`, `selftest_failed` or `geo_changed`. */
            cooling_reason: string | null;
            /** @description The country its address is in. */
            country: string | null;
            /**
             * Format: date-time
             * @description When it was generated.
             */
            created_at: string;
            /** @description Its engine. */
            engine: components["schemas"]["EngineField"];
            fingerprint?: components["schemas"]["FreeForm"] | null;
            /**
             * @description The emulation profile of its http path; null for a browser-only
             *     persona.
             */
            http_profile: string | null;
            /**
             * Format: uuid
             * @description The persona's id.
             */
            id: string;
            /** @description Its languages, most preferred first. */
            languages: string[];
            /** @description Its locale. */
            locale: string;
            /**
             * Format: uuid
             * @description The proxy it lives behind.
             */
            proxy_id: string;
            /** @description Whether real work may use it: active and warmed up. */
            ready: boolean;
            /** @description Why it was retired. */
            retire_reason: string | null;
            /**
             * Format: date-time
             * @description When it was retired.
             */
            retired_at: string | null;
            /** @description Its screen: `width`, `height`, `dpr`, `color_depth`. */
            screen: components["schemas"]["FreeForm"];
            /** @description `active`, `cooling` or `retired`. */
            state: string;
            /** @description Its time zone. */
            timezone: string;
            /** @description What its browser sends as `User-Agent`. */
            user_agent: string;
            /**
             * Format: date-time
             * @description When it was warmed up.
             */
            warmed_at: string | null;
            /**
             * Format: int32
             * @description Warm-up visits made.
             */
            warmup_visits: number;
        };
        /** @description A host a persona stays away from after a refusal. */
        PersonaCooldownView: {
            /**
             * Format: date-time
             * @description When the persona may be sent there again.
             */
            cooling_until: string;
            /**
             * @description The host whose page refused the persona, in lower case: one of the
             *     site's, or the host a redirect led to.
             */
            domain: string;
        };
        /** @description Which personas a request would have. */
        PersonaHints: {
            /**
             * @description Countries the request would rather be fetched from, as two-letter
             *     codes. A preference, not a filter: the result says where the
             *     persona was. Against a session's persona it is a condition.
             * @example [
             *       "DE",
             *       "AT"
             *     ]
             */
            countries?: string[];
            /** @description The engines the request accepts; empty for any the policy allows. */
            engines?: components["schemas"]["EngineField"][];
        };
        /** @description The personas. */
        PersonaList: {
            /** @description The personas, oldest first. */
            personas: components["schemas"]["PersonaAdminView"][];
        };
        /** @description The persona that made a request, as its caller may know it. */
        PersonaView: {
            /** @description The operating system it claims. */
            claimed_os: components["schemas"]["ClaimedOsField"];
            /**
             * @description The country its address is in.
             * @example DE
             */
            country: string | null;
            /** @description Its engine. */
            engine: components["schemas"]["EngineField"];
            /**
             * @description For a key without the `admin` scope a handle (`p_` and 16
             *     hexadecimal characters) that is the same for this key and this
             *     persona every time and means nothing to another key; for an admin
             *     key the persona's id.
             * @example p_3f9a6c0d12e4b87a
             */
            id: string;
        };
        /** @description What is in force after a reload. */
        PoliciesView: {
            /**
             * @description Consent platforms whose dialogs are recognised by their own markup
             *     (`consent-dialogs.yaml`); without the file 0, and no dialog is
             *     answered.
             */
            consent_platforms: number;
            /** @description Domains with an entry of their own. */
            domains: number;
            /** @description Pacing profiles. */
            pacing_profiles: number;
            /** @description Block signature rules. */
            signature_rules: number;
        };
        /** @description The policy in force for a host. */
        PolicyPreview: {
            /**
             * Format: int64
             * @description The lowest level a request for the host may name (spec §25): one
             *     below it is refused with `level_below_policy`, never raised.
             * @example 0
             */
            min_level: number;
            /**
             * @description The pacing profile the policy names, in the format of
             *     `policies/pacing-profiles.yaml`.
             */
            pacing_profile: components["schemas"]["FreeForm"];
            /**
             * Format: date-time
             * @description Until when the host is paused because too many requests to it were
             *     blocked; null when it is not. A request made before then ends as
             *     `provider_error` with reason `domain_paused`.
             */
            paused_until: string | null;
            /**
             * @description Every field of the policy as it resolves for the host: `host`,
             *     `matched` (the entry that applies), `inherits`, `min_level`,
             *     `countries`, `engines`, `pacing`, `pacing_locked`, `cache` (as it
             *     holds under the configuration's `cache.max_ttl`),
             *     `consent` (what a persona answers a consent
             *     dialog), `active_hours`, `min_dwell`, `behavior_locked`,
             *     `retries`, `breaker_threshold`, `breaker_pause`, `cooldowns`.
             */
            policy: components["schemas"]["FreeForm"];
        };
        /** @description The pool at a glance. */
        PoolView: {
            bandwidth: components["schemas"]["FreeForm"] | null;
            /**
             * @description The personas: how many per state and per engine, how many are
             *     ready, and how many browsers are open. After a change of `egress.mode`
             *     `ready` counts the personas of both modes, while `/readyz` counts only
             *     those of the mode in force.
             */
            personas: components["schemas"]["FreeForm"];
            provider: components["schemas"]["FreeForm"] | null;
            /**
             * @description The proxies: by state, how many are usable, how many are of a
             *     provider that is no longer configured (`former_provider`: in use,
             *     and nothing syncs them), whether a leak is on record, and the
             *     replacement budget of the current term.
             */
            proxies: components["schemas"]["FreeForm"];
        };
        /** @description Press one key. */
        PressStep: {
            /** @description See `click`. */
            human?: boolean | null;
            /**
             * @description The key as `KeyboardEvent.key` names it, for example `Enter`. With
             *     `human: false` also a combination, for example `Control+A`. Refused
             *     (`validation_failed`) are the keys the browser takes for itself: `F1`,
             *     `F3`, `F6`, `F7`, `F10`, `F11`, `F12` and `ContextMenu`, whatever is
             *     held with them, `Alt` with nothing after it, and `Tab` with `Control`.
             */
            key: string;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /** @description A problem document (RFC 9457). */
        Problem: components["schemas"]["FreeForm"] & {
            /** @description The stable code clients branch on. */
            code: components["schemas"]["ErrorCode"];
            /** @description What happened this time. */
            detail: string;
            /**
             * Format: uuid
             * @description The id of the request, as in `X-Request-Id`.
             */
            request_id?: string | null;
            /**
             * Format: int32
             * @description The HTTP status.
             */
            status: number;
            /** @description What the code means; the same for every occurrence. */
            title: string;
            /** @description Identifies the kind of problem: `urn:kage:problem:<code>`. */
            type: string;
        };
        /**
         * @description A proxy, as an operator sees it. Its user name and password are never
         *     returned.
         */
        ProxyAdminView: {
            /**
             * Format: date-time
             * @description Until when it is left alone.
             */
            backoff_until: string | null;
            /**
             * @description Whether it carries a persona: not a declared entry without a
             *     country, and not one that leaves by another proxy's address.
             */
            carries_persona: boolean;
            /** @description The city the provider states; informational. */
            city: string | null;
            /**
             * Format: int32
             * @description Failed probes in a row.
             */
            consecutive_failures: number;
            /**
             * @description The country the provider states: for a declared list and the host's
             *     own rows the declared one, which the persona follows and a lookup
             *     only verifies (ADR 0013); for Webshare a fallback the observed
             *     country overrides.
             */
            country: string | null;
            /**
             * Format: date-time
             * @description When it joined the pool.
             */
            created_at: string;
            /** @description Whether `country`, `locale` and `timezone` are a declaration. */
            declared: boolean;
            /**
             * Format: date-time
             * @description Since when it fails without a break.
             */
            failing_since: string | null;
            /** @description Its address. */
            host: string;
            /**
             * Format: uuid
             * @description The proxy's id.
             */
            id: string;
            /**
             * @description The sites its persona never reads, because they know its address as
             *     a plain exit: this entry served them at level 0 before it was given a
             *     country, or another did that left by the same address. The first 100
             *     by name; `kage persona show` lists them all.
             */
            kept_from: string[];
            /**
             * Format: int64
             * @description How many such sites there are.
             */
            kept_from_count: number;
            last_health: components["schemas"]["FreeForm"] | null;
            /** @description The declared locale (BCP 47), when one is declared. */
            locale: string | null;
            /** @description Whether it is one of the pool's plain exits only (level 0). */
            plain_exit: boolean;
            /**
             * Format: int32
             * @description Its port.
             */
            port: number;
            /**
             * @description `webshare`, `static` (the operator's declared list), `list_url` (a
             *     list served at a URL) or `host` (the host's own connection under
             *     `egress.mode: direct`).
             */
            provider: string;
            /** @description Why a replacement was requested, when one was. */
            replacement_reason: string | null;
            /**
             * Format: date-time
             * @description When it left.
             */
            retired_at: string | null;
            /** @description `new`, `healthy`, `degraded`, `backoff`, `replacing` or `retired`. */
            state: string;
            /** @description The declared IANA time zone, when one is declared. */
            timezone: string | null;
        };
        /** @description The proxies. */
        ProxyList: {
            /** @description The proxies, oldest first. */
            proxies: components["schemas"]["ProxyAdminView"][];
        };
        /** @description Whose stored results to delete, and up to when. */
        PurgeRequest: {
            /**
             * Format: date-time
             * @description Delete what was fetched before this moment; left out: everything
             *     the key has fetched until now.
             */
            before?: string | null;
            /**
             * Format: uuid
             * @description The key whose results are deleted.
             */
            key_id: string;
        };
        /** @description What a purge deleted. */
        Purged: {
            /**
             * Format: int64
             * @description Bodies, documents, screenshots and PDFs whose rows were deleted.
             *     Their files go with the first sweep that finds them an hour old.
             */
            artifacts: number;
            /**
             * Format: int64
             * @description Finished jobs, with their items and their items' results.
             */
            jobs: number;
            /**
             * Format: int64
             * @description Fetches, with their results, those that were part of a job too.
             */
            requests: number;
        };
        /** @description How the pages of a crawl were reached, in numbers. */
        ReachedCounts: {
            /**
             * Format: int64
             * @description Links clicked after going back.
             */
            back_click: number;
            /**
             * Format: int64
             * @description Links clicked on the open page.
             */
            click: number;
            /**
             * Format: int64
             * @description Pages of the http path that named the page before them.
             */
            referer: number;
            /**
             * Format: int64
             * @description Addresses typed.
             */
            typed: number;
        };
        /**
         * @description How a page of a crawl was reached.
         * @enum {string}
         */
        ReachedField: "typed" | "click" | "back_click" | "referer";
        /** @description Body of a readiness response. */
        ReadyReport: {
            /** @description What was checked. */
            checks: components["schemas"]["Checks"];
            /**
             * @description The sidecars that answer and speak another contract than this Kage: a
             *     container left behind at an upgrade, or one that is ahead. Kage asks
             *     nothing of such a sidecar and fetches nothing with it: build and
             *     start the one of this release. Empty when there is none.
             */
            mismatched_sidecars: components["schemas"]["MismatchedSidecar"][];
            /** @description Whether Kage can fetch. */
            status: components["schemas"]["ReadyStatus"];
        };
        /**
         * @description Whether Kage can fetch.
         * @enum {string}
         */
        ReadyStatus: "ready" | "not_ready" | "stopping";
        /**
         * @description The path an attempt took.
         * @enum {string}
         */
        RenderTaken: "http" | "browser";
        /** @description What became of a request to replace a proxy. */
        ReplacementView: {
            /** @description What the outcome means here. */
            detail: string;
            /**
             * @description `requested`, `budget_exhausted`, `quota_exhausted`,
             *     `country_unavailable`, `unsupported`, `not_eligible` or `failed`.
             */
            outcome: string;
        };
        /**
         * @description What a request is on the http path.
         * @enum {string}
         */
        RequestKindField: "navigation" | "fetch" | "xhr";
        /**
         * @description Whether a fetch has finished.
         * @enum {string}
         */
        ResultState: "running" | "finished";
        /**
         * @description What an API key may do.
         * @enum {string}
         */
        ScopeField: "fetch" | "jobs" | "crawl" | "sessions" | "admin";
        /** @description How a screenshot is taken. */
        ScreenshotField: {
            /**
             * @description The image format; WebP unless said. A firefox persona's browser
             *     encodes PNG and JPEG only, so its WebP is a PNG: the artifact's
             *     `Content-Type` says what it is.
             */
            format?: components["schemas"]["ScreenshotFormatField"];
            /**
             * @description False, the default: the visible viewport, which no page can
             *     observe. True: the whole document, which fires `resize` in the page
             *     on chromium; the result names that side effect. Chrome draws at most
             *     16384 pixels a side (16383 as WebP), Firefox 32767: of a larger page
             *     the picture holds the first part, and `capture_notes` of the result
             *     says so.
             */
            full_page?: boolean;
            /**
             * Format: int32
             * @description Quality for `jpeg` and `webp`, 1 to 100.
             */
            quality?: number | null;
        };
        /**
         * @description An image format.
         * @enum {string}
         */
        ScreenshotFormatField: "png" | "jpeg" | "webp";
        /** @description Take a screenshot at this point of the flow. */
        ScreenshotStep: {
            options?: components["schemas"]["ScreenshotField"] | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /**
         * @description Why the scrolling of a page ended.
         * @enum {string}
         */
        ScrollEndField: "depth" | "patience" | "page";
        /** @description Scroll the page. */
        ScrollStep: {
            /**
             * Format: double
             * @description Where to end, as a share of the document's height: 0 is the top, 1 the end.
             *     The page is scrolled down or up to it; where the document stands still and
             *     the page scrolls in a box that fills its window, that box is.
             */
            depth: number;
            /** @description See `click`. */
            human?: boolean | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /** @description How the scrolling of a page ended (spec §10.4). */
        ScrollView: {
            /**
             * @description `depth` (as far as it meant to go), `patience` (its patience ended
             *     first) or `page` (the page does not go further).
             * @example depth
             */
            ended_by: string | null;
            /**
             * Format: int64
             * @description The patience the persona had with this page, in milliseconds: how
             *     long it would have gone on scrolling at most.
             */
            patience_ms: number | null;
            /**
             * Format: double
             * @description How far down the document it came, from 0 to 1.
             */
            reached: number | null;
        };
        /**
         * @description Choose an option of a select element. The step fails where the option is
         *     disabled or hidden, and where the select has another one afterwards.
         */
        SelectStep: {
            /** @description See `click`. */
            human?: boolean | null;
            /** @description The CSS selector of the select element. */
            selector: string;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
            /**
             * @description The value of the option. Of a list where several can be chosen it is
             *     the only one chosen afterwards.
             */
            value: string;
        };
        /** @description One path of a self-test. */
        SelftestPart: {
            /**
             * @description What was found: the echo's comparison on the http path, the
             *     sidecar's findings per page on the browser path. Null for a path
             *     that was skipped.
             */
            findings: components["schemas"]["AnyJson"];
            /**
             * Format: uuid
             * @description The stored run.
             */
            run: string | null;
            /**
             * Format: double
             * @description The score of a browser self-test, from 0 to 100. Null when no page
             *     could be read: nothing was tested.
             */
            score: number | null;
            /** @description Why the path was not tested, when it was skipped. */
            skipped: string | null;
            /**
             * @description `passed`, `failed`, `inconclusive` (the test site could not be
             *     read), or `skipped`.
             */
            verdict: string;
        };
        /** @description What a self-test is to cover. */
        SelftestRequest: {
            /**
             * @description Also use the echo and load the detection pages that others run
             *     (`selftest.http.third_party_url`,
             *     `selftest.browser.third_party_pages`). They see the address of the
             *     persona's proxy. Never done on a timer, only when asked for here.
             */
            third_party?: boolean;
        };
        /** @description What a self-test of a persona found. */
        SelftestView: {
            /** @description The browser path. */
            browser: components["schemas"]["SelftestPart"];
            /** @description The http path. */
            http: components["schemas"]["SelftestPart"];
            /** @description Whether every path that was tested passed, and at least one was. */
            passed: boolean;
            /**
             * @description The persona after the test: a failure cools it, a pass ends a
             *     cooling that waited for one.
             */
            persona: components["schemas"]["PersonaAdminView"];
        };
        /** @description What a new session is to be. */
        SessionRequest: {
            /**
             * @description A host the session is for: the persona is one its policy allows.
             * @example example.org
             */
            domain?: string | null;
            /**
             * @description The id: 1 to 64 characters of `[A-Za-z0-9_.-]`, unique for this
             *     key. Left out: the server makes one.
             * @example proj-a-42
             */
            id?: string | null;
            persona?: components["schemas"]["PersonaHints"] | null;
        };
        /** @description A session. */
        SessionView: {
            /**
             * Format: date-time
             * @description When the session was opened.
             */
            created_at: string;
            /**
             * Format: date-time
             * @description When it ends unless it is used before: ten idle minutes, which do not
             *     pass while a fetch is under way, and six
             *     hours after it was opened at the latest (`sessions.idle_ttl`,
             *     `sessions.max_lifetime`).
             */
            expires_at: string;
            /** @description The id; `session_id` of a fetch. */
            id: string;
            /**
             * Format: date-time
             * @description When it last served a request: the end of its last fetch, and while one
             *     is under way a time not long ago.
             */
            last_used_at: string;
            /** @description The persona every request of the session is made by. */
            persona: components["schemas"]["PersonaView"];
        };
        /** @description A site's scout, after the operator gave the site another one. */
        SiteScoutView: {
            /**
             * Format: uuid
             * @description The scout the site had, when it had one that lives. Once it has
             *     asked the site, it is one of its readers.
             */
            previous: string | null;
            /**
             * Format: uuid
             * @description The persona that asks the site for its sitemaps from now on.
             */
            scout: string;
            /** @description The site: the registrable domain of the host that was named. */
            site: string;
        };
        /** @description The volume asked of one site, with the numbers an advisory rests on. */
        SiteVolume: {
            /**
             * @description What of the request would change that; empty when nothing would
             *     (the site's policy locks the pacing, and a visitor more is not to
             *     be had).
             */
            changed_by: components["schemas"]["ChangedBy"][];
            /**
             * Format: int64
             * @description How many days of those visitors' reading `pages`, `read_today` and
             *     `waiting` are at their daily caps: at least 2. It is not how long
             *     they take: other keys' pages count against the same caps.
             * @example 3
             */
            days: number;
            ends_first: components["schemas"]["EndsFirst"] | null;
            /**
             * Format: int64
             * @description The pages this request asks of it: 1 for a fetch, the items of a
             *     batch, 1 for a flow that goes to it (a flow is one request of each
             *     of its sites to the daily cap, however many pages it opens there),
             *     the `max_pages` of a crawl.
             * @example 900
             */
            pages: number;
            /**
             * Format: int32
             * @description The most pages one of them reads there in a day at the pacing that
             *     decides `days`: its daily cap, or fewer where its gaps and breaks
             *     leave no room for that many.
             * @example 300
             */
            pages_per_visitor_per_day: number;
            /**
             * Format: int64
             * @description The requests of the same key there that counted against a daily cap
             *     today: since midnight UTC, or in a session since the local midnight
             *     of its persona, and only those its persona made. Counted in memory,
             *     as attempts are made; a server that starts again begins at nothing.
             * @example 0
             */
            read_today: number;
            /**
             * @description The site: a host, as the pacing and the daily cap count it.
             * @example example.org
             */
            site: string;
            /**
             * Format: int32
             * @description The visitors in force: how many personas read the site at a time.
             *     A job's `visitors`; 1 in a session and for a flow; for a fetch
             *     outside a session, the `domain_concurrency` of the pacing.
             * @example 1
             */
            visitors: number;
            /**
             * Format: int64
             * @description The pages of the same key there that wait to be read: the items of
             *     its jobs that have not ended (a flow once, a crawl the pages it may
             *     still ask for) and its fetches under way; in a session, only those
             *     of the session.
             * @example 0
             */
            waiting: number;
        };
        /** @description How reading one sitemap file went. */
        SitemapView: {
            /**
             * @description The site it belongs to.
             * @example example.org
             */
            site: string;
            /**
             * @description `waiting`, `read` (a list of pages, in XML or as text with one
             *     address a line: a text that names none is `read` with 0 `urls`),
             *     `index` (a list of sitemaps), `missing` (the site has none there),
             *     `sitemap_unreadable` (the scout's browser cannot show what it is: a
             *     gzipped file in Chrome; or it is no sitemap at all; or it is longer
             *     than `http.max_body_bytes`, 10 MB unless set, and was cut there: one
             *     that can be read all the same is `read`, with what came before the
             *     cut), `failed` (the request did not get through, was judged a block,
             *     as an empty file sent as `text/html` is, was redirected to an address
             *     `deny` matches, or was not made as the guard refuses the address),
             *     `no_scout` (no persona but the site's reader could have asked: it
             *     was not asked for), or `not_read`
             *     (the crawl ended first, or the site has more files than
             *     `crawl.max_sitemaps`: up to 1000 of those are listed). A file `deny`
             *     matches is not listed.
             * @example read
             */
            state: string;
            /**
             * @description The file.
             * @example https://example.org/sitemap.xml
             */
            url: string;
            /**
             * Format: int64
             * @description The addresses it named that the crawl took in.
             */
            urls: number;
        };
        /** @description What a step of a flow reports. */
        StepView: {
            /**
             * @description The step's action; `final` for the page the flow ended on.
             * @example click
             */
            action: string;
            /**
             * Format: int64
             * @description How long it took, in milliseconds, the persona's own time on the
             *     page included.
             */
            duration_ms: number | null;
            /** @description Why it failed. */
            error: string | null;
            /** @description Whether the step succeeded; null while it has not run. */
            ok: boolean | null;
            /**
             * @description The addresses of the tabs the flow's page opened that the browser
             *     reported while the step ran
             *     (a link with `target=_blank`, a window a click opened). One of more
             *     than 8192 characters goes without its fragment; where it is still
             *     longer, words that are no address stand in its place, with its origin
             *     where it is an `http` or `https` one that leaves room for it:
             *     `an address of more than 8192 characters at https://ads.example`.
             *     Such a tab is the flow's: no later step acts on it, nothing of it is
             *     captured, and it is closed when the flow ends. Empty when the step
             *     opened none.
             */
            opened_tabs: string[];
            /**
             * Format: int64
             * @description How much of that was the persona's dwell and thinking time.
             */
            paced_ms: number | null;
        };
        /**
         * @description A step that acts on one element: `click` or `hover`. The persona waits,
         *     for as long as the step has time, until the element shows and nothing lies
         *     over it; the step fails otherwise, and nothing was pressed.
         */
        TargetStep: {
            /**
             * @description False: done by the browser's driver instead of the persona's mouse
             *     and keyboard, which a page can tell apart. Refused
             *     (`driver_input_denied`) unless the policy of the site whose page it
             *     acts on, the site of the last `goto` before it, has
             *     `driver_input: true`.
             */
            human?: boolean | null;
            /** @description The CSS selector of the element. */
            selector: string;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /**
         * @description Time per phase of the last attempt, in milliseconds; null for a phase
         *     that did not happen on the path taken.
         */
        TimingView: {
            /**
             * Format: int64
             * @description TCP to the proxy and the tunnel (http path).
             */
            connect_ms: number | null;
            /**
             * Format: int64
             * @description To `DOMContentLoaded` (browser).
             */
            dom_content_loaded_ms: number | null;
            /**
             * Format: int64
             * @description To the load event (browser).
             */
            load_ms: number | null;
            /**
             * Format: int64
             * @description The TLS handshake (http path).
             */
            tls_ms: number | null;
            /**
             * Format: int64
             * @description The whole attempt: on a browser render this includes the time the
             *     persona spent on the page.
             */
            total_ms: number;
            /**
             * Format: int64
             * @description To the first byte of the response.
             */
            ttfb_ms: number | null;
        };
        /**
         * @description Why an extraction is not of the whole document.
         * @enum {string}
         */
        TruncatedField: "max_body_bytes" | "parse_time" | "extract_size";
        /**
         * @description Type text into an element. The step fails, with nothing typed, where
         *     that takes no text.
         */
        TypeStep: {
            /** @description See `click`. */
            human?: boolean | null;
            /** @description The CSS selector of the input. */
            selector: string;
            /**
             * @description The text. A date or a time is typed in the order of the persona's
             *     country, without the signs between: `24122026` in Germany, `12242026`
             *     in the United States; `0915`, or `0915a` on a clock of twelve hours.
             */
            text: string;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
        };
        /** @description What a browser waits for before the page is captured. */
        WaitField: {
            /**
             * Format: int64
             * @description Milliseconds to wait after everything else.
             */
            extra_ms?: number;
            /**
             * @description A CSS selector that must match an element afterwards. What no browser
             *     takes for one (`//h1`, `text=Login`) is refused.
             */
            selector?: string | null;
            /** @description The lifecycle point. */
            until?: components["schemas"]["WaitUntilField"];
        };
        /**
         * @description Wait for one condition: exactly one of the four is given. A step that
         *     only reads: there is no `human` to choose.
         */
        WaitForStep: {
            /**
             * Format: int64
             * @description For this long, in milliseconds. The step succeeds only when all of
             *     it was waited: a wait longer than the step's `timeout_ms`, or than
             *     what is left of the flow's `timeout_ms`, fails the step at once.
             */
            ms?: number | null;
            /**
             * @description Until no request of the page ran for half a second, counted from the
             *     start of the step: it never takes less. A request runs until it
             *     failed or its answer came to its end. One the site leaves unanswered
             *     (a long poll), or answers without an end (a stream), runs all the
             *     time, and the step fails when its time is up: wait for a `selector`
             *     there. Not counted are web sockets, event streams, video and sound,
             *     and beacons. In Chrome an answer with `Cache-Control: no-store` to a
             *     `fetch` counts for at most five seconds after it began, as Chrome does
             *     not say whether the page reads it: where such an answer takes longer,
             *     wait for a `selector` too.
             */
            network_idle?: boolean | null;
            /** @description Until this CSS selector matches. */
            selector?: string | null;
            /**
             * Format: int64
             * @description The step's own budget in milliseconds; 30000 unless said.
             */
            timeout_ms?: number | null;
            /**
             * @description Until the page's address matches this pattern: `**` is anything,
             *     `*` anything but a `/`, everything else is itself. An address longer
             *     than a `goto` may name matches none.
             */
            url?: string | null;
        };
        /**
         * @description The lifecycle point a browser waits for. `network_idle` is the load
         *     event and then no request of the page for half a second, counted as for
         *     the flow step `wait_for`: where the site leaves a request unanswered, the
         *     render ends with `timeout`, and a `selector` is the better wait.
         * @enum {string}
         */
        WaitUntilField: "commit" | "dom_content_loaded" | "load" | "network_idle";
        /** @description Where a job's events are posted (spec §16.6). */
        WebhookField: {
            /**
             * Format: int32
             * @description Post `job.progress` whenever this many more items are over. A batch
             *     or a flow posts none for its last item; the job's end event follows
             *     instead. Left out: only the end of the job is reported.
             */
            progress_every?: number | null;
            /**
             * @description The secret every delivery is signed with: 16 to 256 bytes. Kept
             *     encrypted and never returned. `X-Kage-Signature` is `sha256=` and
             *     the hexadecimal HMAC-SHA-256 of `<X-Kage-Timestamp>.<body>` under
             *     it.
             */
            secret: string;
            /**
             * @description The receiver: an `http` or `https` URL whose origin the operator
             *     listed in `webhooks.allowed_origins`
             *     (`webhook_origin_not_allowed` otherwise). Kage posts from its own
             *     address, follows no redirect, and shows of this URL only the host
             *     afterwards.
             * @example https://hooks.example.org/kage
             */
            url: string;
        };
        /** @description A job's webhook, as far as it is shown. */
        WebhookView: {
            /**
             * @description The newest events and how their delivery stands; empty in a
             *     webhook's own body and in a list of jobs.
             */
            deliveries: components["schemas"]["DeliveryView"][];
            /**
             * @description The receiver's host. The rest of its URL is not shown again: a
             *     path or a query often is a token.
             * @example hooks.example.org
             */
            host: string;
            /**
             * Format: int32
             * @description `job.progress` every so many items; null for none.
             */
            progress_every: number | null;
        };
        /** @description Which responses of the page's scripts are kept. */
        XhrField: {
            /** @description Media types to keep, for example `application/json`. */
            content_types?: string[];
            /**
             * Format: int64
             * @description The largest body kept per response, in bytes; a longer one is cut.
             */
            max_bytes?: number;
            /**
             * Format: int64
             * @description The most responses kept per page.
             */
            max_responses?: number | null;
        };
        /** @description One response a script of the page fetched. */
        XhrView: {
            /**
             * Format: int64
             * @description Matching responses that were not kept because the page had more
             *     than `xhr.max_responses`.
             */
            dropped: number;
            /**
             * @description The responses that matched the request's filter: each with `url`,
             *     `method`, `kind` (`xhr` or `fetch`), `status`, `content_type`,
             *     `bytes`, `truncated`, and its body as `body` (text, when it is at
             *     most 256 kB) or as `body_artifact` (an artifact's id). `bytes` is
             *     null where the body could not be had, as for one too large for the
             *     browser to hand over: for a Chrome persona above some 20 MB
             *     unpacked; for a Firefox persona above 16 MB unpacked, above 10 MiB
             *     as sent, or of a size the browser does not tell, where its cache
             *     does not hold it either.
             */
            responses: components["schemas"]["FreeForm"][];
        };
    };
    responses: {
        /** @description `invalid_request`: the body is not well-formed JSON, or a path parameter cannot be read (an escape that is no UTF-8). */
        BadRequest: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `scope_missing`: the key lacks a scope this operation needs; `scope` names it. */
        Forbidden: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `headers_too_large`: more headers than `server.max_headers`, or longer than `server.max_header_bytes`. A head with more than twice `server.max_headers`, or well beyond twice `server.max_header_bytes` plus `server.max_uri_bytes`, is cut off by the HTTP layer itself: an empty `431` without `X-Request-Id`. */
        HeadersTooLarge: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `internal`: something failed inside Kage, the store most likely; the log has the cause under the request id. */
        InternalError: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `payload_too_large`: the body is larger than `server.max_body_bytes`, or its `Content-Length` says so, on every operation. */
        PayloadTooLarge: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `request_timeout`: the body did not arrive within `server.body_read_timeout`, or the answer was not ready within `server.request_timeout`. */
        RequestTimeout: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `rate_limited`, `concurrency_limited` or `budget_exhausted`: a limit of the key or of the API; `Retry-After` and `retry_after_s` say how long to wait. */
        TooManyRequests: {
            headers: {
                /** @description Seconds to wait before asking again. */
                "Retry-After"?: number;
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `missing_key`, `invalid_key` or `key_disabled`: the request carries no valid API key. */
        Unauthorized: {
            headers: {
                /** @description `Bearer realm="kage"`. */
                "WWW-Authenticate"?: string;
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `unavailable`: the database could not be reached to check the API key; nothing was done, and the same request may be sent again later. */
        Unavailable: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `validation_failed`, or another code of a request that cannot be made as asked: `field` names the member (a member given twice and a NUL character in a string included); a query parameter that cannot be read is `validation_failed` with `in: query`. */
        UnprocessableEntity: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `unsupported_media_type`: a body is sent as `application/json`, and as no other type (a `+json` type included). */
        UnsupportedMediaType: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
        /** @description `uri_too_long`: the request target is longer than `server.max_uri_bytes`. */
        UriTooLong: {
            headers: {
                [name: string]: unknown;
            };
            content: {
                "application/problem+json": components["schemas"]["Problem"];
            };
        };
    };
    parameters: never;
    requestBodies: never;
    headers: never;
    pathItems: never;
}
export type $defs = Record<string, never>;
export interface operations {
    healthz: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The process is alive. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["Liveness"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            431: components["responses"]["HeadersTooLarge"];
        };
    };
    metrics: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The Prometheus text format. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "text/plain": string;
                };
            };
            /** @description No key, or not a valid one. */
            401: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description The key lacks the `admin` scope. */
            403: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    readyz: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description Kage can fetch. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["ReadyReport"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            431: components["responses"]["HeadersTooLarge"];
            /** @description Kage cannot fetch now; `checks` says why. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["ReadyReport"];
                };
            };
        };
    };
    list_audit: {
        parameters: {
            query?: {
                /** @description The `next_cursor` of the page before; left out for the newest. */
                cursor?: string;
                /** @description How many events, at most 200; 50 when left out. */
                limit?: number;
            };
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description A page of events. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["AuditPage"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            422: components["responses"]["UnprocessableEntity"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    list_keys: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The keys. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["KeyList"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    create_key: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody: {
            content: {
                "application/json": components["schemas"]["KeyRequest"];
            };
        };
        responses: {
            /** @description The key and its token. */
            201: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["KeyCreated"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            /** @description The name, the scopes or a limit is not acceptable. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    revoke_key: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The key's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The key, disabled. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["KeyView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `key_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    rotate_key: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The key's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The key and its new token. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["KeyCreated"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `key_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `conflict`: the key is disabled. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    list_personas: {
        parameters: {
            query?: {
                /** @description Only personas in this state: `active`, `cooling` or `retired`. */
                state?: string;
                /**
                 * @description Include retired personas; without `state`, only live ones are
                 *     listed.
                 */
                all?: boolean;
            };
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The personas. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PersonaList"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            422: components["responses"]["UnprocessableEntity"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    get_persona: {
        parameters: {
            query?: {
                /** @description Include the stored fingerprint document. */
                fingerprint?: boolean;
            };
            header?: never;
            path: {
                /** @description The persona's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The persona. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PersonaAdminView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `persona_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            422: components["responses"]["UnprocessableEntity"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    regenerate_persona: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The persona's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The new persona. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PersonaAdminView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `persona_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `conflict`: the persona is retired, or its proxy cannot carry traffic. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured, or the persona's sidecar does not answer. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    retire_persona: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The persona's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The persona, retired. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PersonaAdminView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `persona_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    selftest_persona: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The persona's id. */
                id: string;
            };
            cookie?: never;
        };
        /** @description Optional; `{}` tests against the operator's own echo and pages. */
        requestBody: {
            content: {
                "application/json": components["schemas"]["SelftestRequest"];
            };
        };
        responses: {
            /** @description What the self-tests found; `passed` says whether they passed. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["SelftestView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `persona_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `conflict`: the persona is retired, held by other work, or its proxy cannot carry traffic. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            422: components["responses"]["UnprocessableEntity"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured, or the persona's sidecar does not answer. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    reload_policies: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The policies are in force. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PoliciesView"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description `validation_failed`: a policy file is invalid; the last good policies stay in force. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    get_pool: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The pool. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PoolView"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured, or the database cannot answer now; send the same request again later then. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    list_proxies: {
        parameters: {
            query?: {
                /** @description Include retired proxies. */
                all?: boolean;
            };
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The proxies. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["ProxyList"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            422: components["responses"]["UnprocessableEntity"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    check_proxy: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The proxy's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The proxy after the probe. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["ProxyAdminView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `proxy_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description `conflict`: the proxy is being replaced or is retired, and is not probed (`not_probed`); or the pool is idle under `egress.mode: direct` (`pool_idle`). */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    replace_proxy: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The proxy's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description What became of the request. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["ReplacementView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `proxy_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `conflict`: no provider is configured. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    purge: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody: {
            content: {
                "application/json": components["schemas"]["PurgeRequest"];
            };
        };
        responses: {
            /** @description What was deleted. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["Purged"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `key_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            /** @description `before` lies in the future, or before 4714-11-25 BC, the earliest the store can compare. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
    replace_site_scout: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description A host of the site, or the site itself (`example.org`). */
                site: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The site's new scout. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["SiteScoutView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            /** @description `no_matching_persona`: nobody else may ask the site (every other persona that may read it is needed to read it, read it lately, or is not ready; one that holds a session opened for the site is taken only when the site has no scout that is ready); the site keeps the scout it has. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description `validation_failed`: what was named is no host. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    get_artifact: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The artifact's id, as a result names it (`art_...`). */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The artifact's bytes, in its own media type (`Content-Type`): an HTML document, a body as the site sent it, a WebP, PNG or JPEG image, a PDF. Read it as bytes, not as JSON. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "*/*": string;
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `artifact_not_found`: no such artifact of this key, or it expired. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    fetch: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody: {
            content: {
                "application/json": components["schemas"]["FetchRequest"];
            };
        };
        responses: {
            /** @description The fetch ended; `outcome` says how. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["FetchResult"];
                };
            };
            /** @description The fetch outlasted the wall time and runs on. */
            202: {
                headers: {
                    /** @description Where the result will be. */
                    Location?: string;
                    /** @description Seconds to wait before asking for it. */
                    "Retry-After"?: number;
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["FetchAccepted"];
                };
            };
            /** @description The body is not JSON. */
            400: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description No key, or not a valid one. */
            401: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description The key lacks the `fetch` scope, or `sessions` for `session_id`. */
            403: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description `session_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `session_persona_conflict`. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            /** @description The request cannot be made as asked; `code` says why. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description A limit of the key or of the API; `Retry-After` says when. `jobs_limited`: the key has as many fetches carried on as jobs open as it may have (`jobs.max_open_carried_per_key`), with `open_carried` and `max_open_carried`; counted when a fetch is accepted, so with fetches still within `scheduler.sync_wall_time` the key may hold up to `max_open_carried_per_key + max_concurrent - 1` (23 with the defaults). */
            429: {
                headers: {
                    /** @description Seconds to wait before asking again. */
                    "Retry-After"?: number;
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description Nothing was fetched, and the same request may be sent again later: no proxy pool, the server stops, or the database could not be reached before the site was asked (`unavailable`). Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    list_jobs: {
        parameters: {
            query?: {
                /** @description `next_cursor` of the page before; left out for the newest jobs. */
                cursor?: string;
                /** @description Jobs per page: 50 unless said, at most 200. */
                limit?: number;
            };
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description A page of jobs. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobsPage"];
                };
            };
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description The cursor or the limit is not one. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    create_job: {
        parameters: {
            query?: never;
            header?: {
                /** @description Names the job this request makes for a day: 1 to 255 visible ASCII characters. */
                "Idempotency-Key"?: string | null;
            };
            path?: never;
            cookie?: never;
        };
        requestBody: {
            content: {
                "application/json": components["schemas"]["JobRequest"];
            };
        };
        responses: {
            /** @description The job this Idempotency-Key made before. */
            200: {
                headers: {
                    /** @description Always `true`. */
                    "Idempotency-Replayed"?: string;
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobView"];
                };
            };
            /** @description The job was accepted. */
            201: {
                headers: {
                    /** @description Where the job is read. */
                    Location?: string;
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobView"];
                };
            };
            /** @description The body is not JSON. */
            400: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description No key, or not a valid one. */
            401: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description The key lacks the `jobs` scope, `crawl` for a crawl, or `sessions` for `session_id`. */
            403: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description `session_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            /** @description `idempotency_key_reused`, `session_persona_conflict`. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            /** @description The job cannot be accepted as asked; `code` says why, `item` (a batch's item, a crawl's seed) or `step` which part. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description A limit of the key or of the API; `jobs_limited`: the key has as many open jobs (`jobs.max_open_per_key`) or waiting items (`jobs.max_queued_items_per_key`) as it may have. */
            429: {
                headers: {
                    /** @description Seconds to wait before asking again. */
                    "Retry-After"?: number;
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description No job was accepted, and the same request may be sent again later: no proxy pool, the server stops, or the database could not be reached before the job was written: its `Idempotency-Key` or the key's open jobs looked up, a session's persona checked against the sites' scouts (`unavailable`). A database lost while the job itself is written is `500 internal`: it may have been stored, and the same `Idempotency-Key` sent again says so. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    get_job: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The job's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The job. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `job_not_found`: no such job of this key. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    cancel_job: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The job's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The job as it stands. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `job_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    list_job_items: {
        parameters: {
            query?: {
                /** @description `next_cursor` of the page before; left out for the first page. */
                cursor?: string;
                /** @description Items per page: 50 unless said, at most 200. */
                limit?: number;
                /** @description False leaves every item's `result` out: states and outcomes only. */
                results?: boolean;
            };
            header?: never;
            path: {
                /** @description The job's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description A page of items. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["JobItemsPage"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `job_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description The cursor or the limit is not one. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    preview_policy: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description A host name, for example `shop.example.org`. */
                domain: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The policy in force for the host. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["PolicyPreview"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description Not a host name. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    get_result: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The request's id, as in `X-Request-Id`. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The result; for a request whose job ended without it (cancelled, expired, interrupted, its worker lost), `provider_error` with the item's reason; for a fetch that was answered `500`, `provider_error` with `internal`. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["FetchResult"];
                };
            };
            /** @description The fetch is still under way. */
            202: {
                headers: {
                    /** @description Seconds to wait before asking again. */
                    "Retry-After"?: number;
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["FetchAccepted"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `result_not_found`: no such request of this key, or it expired. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    open_session: {
        parameters: {
            query?: never;
            header?: never;
            path?: never;
            cookie?: never;
        };
        requestBody: {
            content: {
                "application/json": components["schemas"]["SessionRequest"];
            };
        };
        responses: {
            /** @description The session was open already. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["SessionView"];
                };
            };
            /** @description A new session; its persona is new to this id. */
            201: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["SessionView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            408: components["responses"]["RequestTimeout"];
            /** @description `no_matching_persona`, or `session_persona_conflict` for an open session whose persona the request excludes. */
            409: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            415: components["responses"]["UnsupportedMediaType"];
            /** @description The id or a hint is not well formed. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            /** @description A limit of the key or of the API; `sessions_limited`: the key has as many open sessions as it may have (`sessions.max_open_per_key`); `open_sessions` and `max_open_sessions` say how many. */
            429: {
                headers: {
                    /** @description Seconds to wait before asking again. */
                    "Retry-After"?: number;
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: no proxy pool is configured, so there is no persona to pin a session to, or the database could not be reached to look up the site's scout; no session was opened. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    get_session: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The session's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The session. */
            200: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/json": components["schemas"]["SessionView"];
                };
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `session_not_found`: never opened, or ended. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description `invalid_session_id`: the id is not one a session can have. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            /** @description `unavailable`: the database cannot answer now; send the same request again later. Also when the database could not be reached to check the API key: nothing was done. */
            503: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
        };
    };
    end_session: {
        parameters: {
            query?: never;
            header?: never;
            path: {
                /** @description The session's id. */
                id: string;
            };
            cookie?: never;
        };
        requestBody?: never;
        responses: {
            /** @description The session ended. */
            204: {
                headers: {
                    [name: string]: unknown;
                };
                content?: never;
            };
            400: components["responses"]["BadRequest"];
            401: components["responses"]["Unauthorized"];
            403: components["responses"]["Forbidden"];
            /** @description `session_not_found`. */
            404: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            408: components["responses"]["RequestTimeout"];
            413: components["responses"]["PayloadTooLarge"];
            414: components["responses"]["UriTooLong"];
            /** @description `invalid_session_id`: the id is not one a session can have. */
            422: {
                headers: {
                    [name: string]: unknown;
                };
                content: {
                    "application/problem+json": components["schemas"]["Problem"];
                };
            };
            429: components["responses"]["TooManyRequests"];
            431: components["responses"]["HeadersTooLarge"];
            500: components["responses"]["InternalError"];
            503: components["responses"]["Unavailable"];
        };
    };
}
