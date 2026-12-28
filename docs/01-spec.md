# Kage technical specification

Version 1.0 draft, 2026-10-08. Companion documents: `00-decisions.md`
(settled decisions), `02-plan.md` (milestones), `versions.md` (pins),
`adr/` (architecture decision records), `../bot-detection-landscape.md`
(research; kept out of git, ask the owner for a copy).

This document is the contract for implementing agents. Where it says MUST,
tests enforce it. Where it says SHOULD, a PR may deviate with a stated reason.
Defaults in tables are configuration defaults, not hard-coded constants.

---

## 1. Purpose, goals, non-goals

**Purpose.** A self-hosted HTTP API that fetches web pages on behalf of the
owner's projects while presenting, to the target site, the same signals a
real human on a real household connection would present.

The caller says on every request how much of that it wants (§25, ADR 0012), by a **camouflage level** from 0 (a plain HTTP client, no
persona) to 3 (everything below), and the operator says whether the
traffic leaves through the proxy pool or the host's own connection
(`egress.mode`). The goals below describe level 3 under `egress: proxies`;
the lower levels are Kage being a well-behaved client, not a person, and
a site's policy may refuse them (`min_level`).

**Goals**

1. Indistinguishability at every software-controllable layer: egress IP class
   and geo, TCP/TLS/HTTP fingerprints, browser fingerprint, JavaScript
   environment, input behavior, navigation rhythm, returning-visitor state.
2. One API for all consumers: single fetch, batches, scripted flows, crawls,
   with selectable outputs.
3. Measurable stealth: the service continuously measures its own detection
   score and refuses to release on regression.
4. Operability: one `docker compose up`, clear metrics, safe defaults.
5. Industry-standard engineering: typed contracts, tests at every boundary,
   supply-chain hygiene, least privilege.

**Non-goals (v1)**

- External CAPTCHA solving services and manual solving.
- Logins with the owner's accounts, payments, or any write action on targets.
- Passing hardware-rooted attestation (Private Access Tokens, PACT).
- Multi-tenant SaaS features (billing, org management).
- Web Bot Auth / declared-bot mode (future module).
- HTTP/3.

---

## 2. Glossary

| Term | Meaning |
|---|---|
| Proxy | One static residential IP with credentials from Webshare. |
| Persona | A long-lived synthetic household user bound 1:1 to a proxy: engine, fingerprint, locale, timezone, geolocation, persistent browser profile, wreq profile. |
| Engine | A browser implementation in the sidecar: `chromium` (patchright + real Chrome) or `firefox` (Camoufox). |
| Session | A caller-visible handle that pins subsequent requests to one persona for a TTL. |
| Level | How much of a person a request is (§25): 0 a plain client, 1 a persona's http client, 2 a persona's browser that loads the page and leaves, 3 a person. Named by every request. |
| Render | The path an attempt takes: `http` (wreq, no JavaScript; levels 0 and 1) or `browser` (sidecar; levels 2 and 3). Decided by the level, never by a policy. |
| Domain policy | Per-domain configuration: the floor `min_level`, pacing, countries, engines, retries, locks. |
| Outcome | Classified result of an attempt: `ok`, `challenge_passed`, `challenge_failed`, `captcha`, `rate_limited`, `forbidden`, `soft_block`, `provider_error`, `timeout`, `ssrf_denied`. |
| Job | Asynchronous unit: `batch`, `flow`, or `crawl`. |
| Sidecar | The Node service that owns browsers. One container per engine, same codebase. |
| Self-test | A persona loading detection test pages and asserting its expected identity. |

---

## 3. Architecture

### 3.1 Components

```
consumers ──HTTPS/JSON──▶ kage (Rust, axum)
                           ├─ api        : auth, OpenAPI, validation, SSRF guard, rate limits
                           ├─ scheduler  : queue, pacing, persona selection, retries, circuit breakers
                           ├─ forwarder  : the one proxy every persona is given; adds the provider's credentials, counts bytes
                           ├─ policy     : domain policies, block signatures (hot reload)
                           ├─ http path  : wreq clients per persona (TLS/H2/header emulation), and the plain client of level 0
                           ├─ browser    : client for the sidecar contract
                           ├─ personas   : generation, lifecycle, state export/import
                           ├─ proxies    : Webshare provider, pool state machine, health, replacement
                           ├─ crawl      : frontier, sitemaps, dedupe
                           ├─ extract    : text/markdown/metadata/links/JSON-LD
                           └─ store      : sqlx/Postgres repositories, artifacts on disk
                                 │
            internal HTTP/JSON + shared secret, compose network only
                                 ▼
          browser-chromium (Node, patchright + Chrome, Xvfb)
          browser-firefox  (Node, camoufox-js + Camoufox, virtual display)
                                 │  per-context proxy: kage's forwarder, under the persona's own credential
                                 ▼
                 kage forwarder ──▶ Webshare static residential IPs ──▶ target sites
                        └──(egress.mode: direct, §25)──▶ the host's own connection ──▶ target sites

postgres (jobs, personas, proxies, results, keys, audit)
otel-collector, jaeger, prometheus, grafana (optional compose profiles)
```

### 3.2 Data flow for one fetch

1. API validates the request, authenticates the key, checks scopes and the
   key's rate limit, runs the SSRF guard on the URL.
2. Policy resolves the effective domain policy; the request's level
   decides its path once (§8.1) and must be at the site's floor
   (`min_level`, §25).
   A request that named a cache lifetime is answered from the response
   cache when the cache holds its page (§15): none of the steps below
   happen.
3. Scheduler picks a persona (none at level 0, which waits only for the
   site's own limits and leaves from its exit, §25): session-pinned if a
   session is given, otherwise
   a persona already visiting the domain whose slot is free, otherwise the
   best-scored eligible persona (§8.2), preferring one that is awake in its
   own day; it waits for the persona's pacing slot and spaces starts of
   different personas apart (§11).
4. Executor runs the attempt on the http path or the browser path, every
   byte through the in-process forwarder (§7.5).
5. Classifier labels the outcome from status, headers, cookies, body and
   browser signals.
6. On a block the persona cools for the domain, its visit ends and its
   context is closed, and another persona on another network retries on
   the same path after a seeded pause, up to the retry budget. Nothing
   moves a request to another level (§8.1). At level 0 a block is the
   answer at once; a failure that is not the site's is tried again from
   the same exit.
7. What the request asked to have extracted is read from the document
   the visit captured (§14). Result and artifacts are stored, and the
   cache is filled when the request named a lifetime; the response is
   returned or the job record is updated and webhooks fire.

### 3.3 Deployment topology

One Compose project. Services: `kage`, `browser-chromium`, `browser-firefox`,
`postgres`. Optional profile `observability`: `otel-collector`, `jaeger`,
`prometheus`, `grafana`. Volumes: `personas` (browser profile directories),
`artifacts` (kage's alone), `sidecar-files` (the files the sidecars write,
mounted at `artifacts/sidecar` in both sidecars and in kage, §10.2),
`pgdata`. Only `kage` publishes a port, and only the API's:
the forwarder (§7.5) listens on the compose network alone.

---

## 4. Repository layout

```
kage/
  Cargo.toml                 workspace
  rust-toolchain.toml
  justfile                   every dev and CI command has a just target
  CLAUDE.md                  house rules for agents
  crates/
    kage/                    binary: CLI (serve, migrate, fetch, selftest, persona, proxy, key)
    kage-core/               domain types, outcomes, policy model, pacing math, classifier
    kage-store/              sqlx repositories, migrations/, artifact store
    kage-proxy/              provider trait, Webshare client, pool, health, replacement
    kage-http/               wreq client factory, cookie jar persistence, fingerprint self-test (http)
    kage-browser/            sidecar contract types (generated from sidecar OpenAPI) and client
    kage-persona/            persona manager: generation, lifecycle, sessions, per-domain state, cookie handoff, warm-up, self-tests, profile archive, the owner of persona contexts
    kage-scheduler/          scheduler over the rules in kage-core (`schedule`): grants, the fetch pipeline, the attempt executor over both paths, verdicts, the forwarder, the bandwidth budget
    kage-crawl/              frontier, sitemap, dedupe (url normalization lives in kage-core)
    kage-extract/            html → text/markdown/metadata/links/jsonld
    kage-api/                axum router, handlers, OpenAPI, auth, webhooks
  sidecar/
    package.json, pnpm-workspace.yaml, .nvmrc
    packages/
      contract/              zod schemas, OpenAPI emitter, shared types
      engine-core/           persona application, behavior engine, flow executor, capture, geo
      engine-chromium/       patchright launcher (own playwright pin)
      engine-firefox/        camoufox-js launcher (own playwright-core pin)
      server/                fastify app; ENGINE env selects the engine package
  policies/
    domains.yaml             per-domain policies (hot reload)
    block-signatures.yaml    vendor detection rules (hot reload)
    pacing-profiles.yaml     named pacing distributions
  deploy/
    compose.yaml, compose.observability.yaml, compose.e2e.yaml (the world of the end-to-end fetch test)
    docker/kage.Dockerfile, docker/sidecar.Dockerfile
    grafana/, otel/
  docs/                      this spec, plan, ADRs, versions, runbooks
  tests/
    fixtures/                recorded block pages, sample sites
    e2e/                     compose-based end-to-end suite
    live/                    network tests gated by KAGE_LIVE=1
  .github/workflows/         ci.yaml, nightly-live.yaml, release.yaml
```

---

## 5. Domain model

All ids are UUIDv7. Timestamps are UTC.

### Proxy

| Field | Type | Notes |
|---|---|---|
| id | uuid | |
| provider | enum | `webshare`, `static` (the operator's declared list), `list_url` (lists served at a URL), `host` (the host's own connection, §25) |
| provider_ref | text | the provider's id: Webshare's proxy id, a declared entry's `id` (`host:port` unless given), `host-1` to `host-4` |
| host, port | text, int | |
| username, password | bytea (both ciphertext, see §19) | |
| scheme | enum | `http` (CONNECT). SOCKS5 unsupported in v1. |
| country, city, asn | text | from provider. For Webshare the observed geo record in `last_health` is authoritative for personas and the provider country is the fallback; for a provider that declares (`static`, and `host` under `egress.direct.country`) the country is a declaration the persona follows and a lookup only verifies (ADR 0013). `city` is informational |
| locale, timezone | text | declared with the country (BCP 47 with the country as region; IANA); null for a provider that does not declare and where nothing was declared |
| state | enum | `new`, `healthy`, `degraded`, `backoff`, `replacing`, `retired` |
| consecutive_failures, backoff_until, backoff_count, failing_since | int, ts, int, ts | `backoff_count` is k; `failing_since` starts the unbroken failure run |
| replacement_requested_at, replacement_reason, replacement_ticket | ts, enum (`unreachable`, `reputation`, `operator`), text | the replacement Kage requested; the monthly budget counts rows by request time |
| last_health | jsonb | failure kind, latency_ms, exit_ip, leak_detected, geo (observed record: country, city, asn, timezone), geo_mismatches, exit_shared_with (the older live proxy whose exit address this one's probe also saw), reputation_score, usage_type, reputation_checked_at, reputation_bad_lookups |
| created_at, retired_at | ts | `(provider, provider_ref)` is unique among non-retired rows only |

### Persona

| Field | Type | Notes |
|---|---|---|
| id | uuid | |
| proxy_id | uuid | 1:1: unique among the personas that are not retired, so that `regenerate` can replace one behind the same proxy |
| engine | enum | `chromium`, `firefox` |
| claimed_os | enum | `windows`, `macos`, `linux` |
| browser_major | int | from the engine's bundled browser at generation |
| seed | bytea | 32 bytes derived from the id; the fingerprint, the screen class, the position, the pacing factor, the warm-up plan and the sidecar's motor profile hang on it; never changes |
| fingerprint | jsonb | full generated fingerprint, re-applied on every session |
| user_agent, hardware_concurrency | text, int | what the generated browser sends and reports |
| wreq_profile | text nullable | wreq-util profile name; null disables the http path |
| country | text nullable | observed country of the address, the provider's while no lookup has succeeded |
| locale, languages | text, text[] | the country-carrying locale tag and the stock language list of that browser in that country (§6.1) |
| timezone | text | IANA, from the observed geo record |
| geolocation | jsonb nullable | lat/lon/accuracy near the lookup's coordinates |
| screen | jsonb | width, height, dpr, color depth |
| tables_version | text | version of the locale and screen tables the persona was drawn from |
| profile_dir | text | `<engine>/<id>` under the personas volume |
| state, cooling_reason | enum, enum nullable | `active`, `cooling`, `retired`; while cooling: `proxy_backoff`, `selftest_failed` or `geo_changed` |
| warmup_visits, warmed_at | int, ts nullable | warm-up progress; the scheduler uses a persona only once `warmed_at` is set (§6.1 step 5) |
| created_at, retired_at, retire_reason | ts, ts, text | |
| profile_archived_at, profile_archive, profile_deleted_at | ts, text, ts | the archive of the retired persona's profile directory (§6.3) |

### PersonaDomainState

| Field | Notes |
|---|---|
| persona_id, domain | PK |
| cooldown_until | set on block |
| requests_today, counter_day, last_request_at | pacing counters; `counter_day` is the calendar day in the persona's timezone that `requests_today` counts, so the cap resets at local midnight |
| last_outcome | |
| block_count_24h, block_window_started_at | blocks in the 24 hours that began with the first of them; feeds circuit breaker |

### Session

| Field | Notes |
|---|---|
| id | caller-supplied (≤ 64 chars, `[A-Za-z0-9_.-]`) or server-minted; unique per API key, primary key is `(api_key_id, id)` |
| api_key_id | owner |
| persona_id | pinned persona: the ready persona of the `egress.mode` in force (§25) with the fewest open sessions when the session is opened; it never moves |
| created_at, last_used_at, expires_at | idle TTL default 10 min, max lifetime default 6 h (`sessions.idle_ttl`, counted from the end of the session's last fetch and never while one is under way (F713); `sessions.max_lifetime`); ended at once when the persona is retired, and once `egress.mode` was changed and the persona is of the other mode (F648); an id whose session has ended names a new session. A key has at most `sessions.max_open_per_key` (100) open (§16.2) |
| domain | the host the session was opened for (`domain` of `POST /v1/sessions`, normalized), recorded when the session is new and never changed; `NULL` for one opened for no host. While the session is open its persona is chosen as the scout of the host's site only when the site cannot do without a scout and nobody else is left (§14; QA round four's F248, F264) |

### FetchRequest (API) — see §16.3

### Attempt

| Field | Notes |
|---|---|
| id, request_id, n | |
| persona_id, engine, render | |
| started_at, finished_at | |
| status, final_url | |
| outcome, block | classifier output |
| timing | dns, connect, tls, ttfb, dom_content_loaded, load, total |

### Result

Stored per request: outcome, status, headers, final_url, redirect chain,
body reference(s), extract jsonb, xhr jsonb, artifacts list, persona summary,
attempts, cached flag.

### Job, JobItem, CrawlFrontier, ApiKey, AuditEvent — see §18.

---

## 6. Personas and fingerprints

### 6.1 Generation

A persona is generated when a proxy is usable (`healthy` or `degraded`),
carries a persona, and has none: on the pool's events, and at every sweep
of the persona manager (`kage-persona`) for whatever no event announced.
Its id is new, its seed derives from the id, and every draw below is
seeded by it. A proxy carries no persona when it is a declared entry
without a country (a plain exit, §7.1, §25) or when its probe saw an older
proxy's exit address (`exit_shared_with`, §7.3); a persona it had is
retired (`undeclared`, `exit_shared`).

**One rule for every declared identity** (ADR 0013): a row whose provider
declares (`static`, the operator's list; `host`, the host's own connection
under `egress.direct.country`) and that names a country is placed by its
declaration, written on the row: the declared country; the declared
locale, else the country's primary language (the region of a lookup that
agrees on the country picks the language of a region that speaks another);
the declared zone, else the zone of a lookup that agrees on the country,
else the country's main zone; a position near the coordinates of a lookup
that agrees on the country, else none. A lookup that names another country
says nothing of the place: two in a row are `geo_mismatch` (§7.4), and the
identity stays. The stand-in of a proxy's self-test (`kage selftest browser
--proxy`) is placed by the same rule (`kage_persona::lifecycle::place_for`).

Under `egress.mode: direct` (§25) the proxies are the host's own rows
(provider `host`, one per `egress.direct.personas`): never probed,
leak-checked or replaced, placed by the host's own geo lookup
(`proxies.health.geo_url`, read directly, at start and once per
`geo_interval`) or by `egress.direct.country`, `locale` and `timezone`,
declared by the rule above. Their personas run the engines
`egress.direct.engines` names, else the mix, and are warmed up and
self-tested like any. Under `direct` the pool's personas wait unused, and
under `proxies` the host's rows are retired: never both. Who chooses a
persona goes by one rule, the scheduler as well as a new session, and
`/readyz` counts nobody else (F648). A host with one
persona has it ask for a site's sitemaps itself (it is its own scout).

1. **Geo.** Everything derives from the declaration of a declared row (the
   rule above), else from the observed geo record of the proxy (§7.4); the
   provider's country is the fallback only while no lookup has succeeded.
   Timezone is the lookup's, else the country's primary zone.
   The locale is the country's primary language with the country as its
   region (`de-AT`), and the language list is the one a stock installation
   of that browser ships with there, which differs by browser
   (`kage_core::persona::locale`, a table per country with overrides for
   regions that speak another language): Chrome in Austria
   `de-DE, de, en-US, en`, Firefox `de, en-US, en`. A country without an
   entry gets `en-US, en` and a health event. Geolocation is a seeded point
   0.5 to 4 km from the lookup's coordinates, or null without them.
2. **Engine and OS.** Seeded draw from `personas.mix`, weighted by what the
   pool is short of: among the entries the persona's own country has fewer
   of than its share, the one the whole pool is shortest of is likeliest,
   so that twenty proxies get 8, 9 and 3 give or take one (two at the
   most, in fewer than one pool in a hundred) and no country is all one
   browser. A chromium persona claims the system its Chrome runs on, Linux
   (ADR 0009); a mix that names chromium on another one is refused. A firefox
   persona claims Windows or macOS: M5 measured Camoufox under the same
   worker-inclusive coherence bar and both pass (§6.2), and the Camoufox 156
   milestone measured both again on the 156 build. The default mix is: chromium
   on linux 40%, firefox on windows 45%, firefox on macos 15%. Firefox on linux
   stays possible by configuration but is not in the default: its fonts are Tor
   Browser's bundle, not a Linux desktop's (`docs/runbooks/engine-firefox.md`).
   The mix is configuration, and `kage persona list` reports the actual pool
   distribution. A coherent Chrome-on-Windows persona would need a real Windows
   machine. Kage runs in containers and has none (risk R3).
3. **Fingerprint.** Kage draws a screen class from a seeded table per
   engine and system (`kage_core::persona::screen`, version in
   `tables_version`) and asks for it by exact bounds: the generators' own
   screen data is narrow, and twenty personas must not share one screen.
   The sidecar generates it from constraints (engine, OS,
   locale, screen class, browser major equal to the engine's bundled browser)
   using fingerprint-generator (chromium) or, for firefox, the generator
   `engines.firefox.generator` names (§10.3, ADR 0019), returns the full
   fingerprint JSON, and Kage persists it. That generator is `camoufox-js`
   unless set; `camoufox` makes Windows personas only, from a screen table of
   its own of three classes, and they say `camoufox-v1` in `tables_version`;
   macOS ones stay with `camoufox-js`, which the start log says once. The
   setting is read for new personas only, and one made again because its
   declared country or locale was corrected keeps its own generator unless
   that one does not make the system it claims now. The same JSON is
   sent back on every session open. The sidecar MUST apply it
   deterministically, and applies it as far as the engine's browser reads
   it: on firefox the keys the pinned build declares `removed` and the two
   privacy signals are left out, and the window is put where that build can
   show it (§10.3), so that a document generated for one build opens
   unchanged on the next.
4. **wreq profile.** Kage maps (engine, browser_major, claimed_os) to a
   wreq-util profile (`kage_http::profile::resolve`). An exact match is the
   profile of the same major, where that is wreq-util's newest of the
   browser family; older profiles are not offered. A major newer than it
   is served by a profile Kage builds itself (ADR 0017, D55), but only
   once that major is in the verified-majors table. Such a profile is a
   wreq-util profile of the same family (its base) with what the capture of the
   real browser against the fingerprint echo (§9) showed to differ changed
   through wreq's public options, and with `User-Agent` (and `sec-ch-ua`)
   written for the real major. A major is verified once the capture equals what
   the profile sends: the JA4; the cipher suites, groups, signature algorithms,
   key share groups and ALPN protocols in the order sent, and the extensions
   too for a browser that does not shuffle them; the HTTP/2 fingerprint; and
   the typed navigation's header names, order and values. In this release
   Firefox 156 is verified (`firefox_156`) and Chrome 155 is browser-only. A
   major that is neither leaves `wreq_profile` null and the persona
   browser-only
   (alert `http_profile_missing`). A persona stored without a profile gets
   its major's profile at the next start of a build that has one.
   `engines.chromium.browser_major` and `engines.firefox.browser_major`
   name each engine's bundled major; a major that
   resolves to no profile fails `kage config check`, the start of `kage
   serve` and a test.
5. **Profile directory.** Created empty. Cookies, storage and history accrue
   over the persona's life. A persona warms up by visiting a small set
   of popular neutral sites during its first hours (`personas.warmup`,
   configurable list, on by default and off in every test setup), so
   that its profile is not empty on first contact with a target: 6 to 10
   visits in its own browser through its own proxy with the behavior
   engine on, the first 3 to 20 minutes after generation and then
   log-normal gaps (median 25 min), only between 07:00 and 23:30 of its
   own time zone, one visit of the manager's per engine at a time. A
   visit counts toward the persona's state on that site; a blocked one is
   recorded, cools that site for that persona and is never repeated. One
   the sidecar refused as an invalid request was never made: it counts for
   nothing, the site's daily count included, and is tried again after
   `personas.warmup.gap.median` (F310). The
   persona is ready for real work (`warmed_at`) after
   `personas.warmup.min_visits` (3) visits or `personas.warmup.max_wait`
   (12 h), whichever is first; with warm-up off, at once. The shipped list
   names the Wikipedia of the persona's language, OpenStreetMap, and for
   AT, DE, FR, GB and IT the public broadcaster and, where a visit costs
   less than 10 MB, the weather service (DE, FR, GB); and not Wikipedia's
   `Special:Random`, which its `robots.txt` disallows (F83).

### 6.2 Coherence rules (tested by the self-test suite)

- UA string, Client Hints (`Sec-CH-UA*`), `navigator.userAgentData`,
  `navigator.platform`, `navigator.oscpu`, WebGL vendor and renderer, fonts,
  screen and timezone MUST all describe the same OS and browser version.
- `Accept-Language`, `navigator.languages`, `Intl` locale and timezone MUST
  agree with the proxy's country.
- TLS JA4, HTTP/2 fingerprint and header order on the http path MUST match
  the persona's claimed browser. The in-repo echo compares every mapped
  profile against its recorded fixture on every PR; Kage's own profile for a
  browser major that wreq-util does not ship is enabled only after a capture
  of the real browser against the same echo equals what the profile sends,
  as §6.1 step 4 lists (`VERIFIED_MAJORS` in `kage-http`). Until then that
  persona is browser-only.
- A chromium persona claims the operating system its Chrome runs on: Linux
  in the shipped image (ADR 0009). M4 measured the alternative on Chrome
  155: every way of claiming another system leaves dedicated and blob
  workers, and the `Sec-CH-UA-Platform` of their requests, saying Linux, so
  one page load shows both systems. The chromium engine therefore makes and
  opens personas with `claimed_os = linux` only and refuses any other with
  `invalid_request`. The identity is made by how the browser is
  launched (display, time zone, languages, CPU affinity, WebGL through
  Mesa), with no script in any page.
- The coherence bar of a chromium persona, tested on the fixture site and
  by the self-test probe: `User-Agent` and `Sec-CH-UA-Platform` on the
  navigation, an iframe navigation, a window `fetch()`, the worker script
  request and a worker `fetch()`; `navigator.userAgent`,
  `navigator.platform`, `userAgentData.platform` and the high-entropy
  values in the window, a same-origin, a `srcdoc` and an `about:blank`
  iframe, a dedicated worker and a blob worker; native getters; navigation
  header names and order equal to the recorded capture of the real browser;
  no `Pragma` or `Cache-Control` on a plain navigation; a second visit
  served from cache.
- A firefox persona claims Windows or macOS and is made inside the
  browser (Camoufox), from a configuration that is generated once from the
  persona's seed, persisted whole in the fingerprint document and applied
  on every open by the same rules, as far as the pinned build can show it
  (§10.3). M5 measured it on Camoufox 152.0.4-beta.30 under the same bar,
  extended by what only measuring shows: the font
  families a line of text measures differently in, and the WebGL strings
  and parameters, read in the window, every kind of iframe and an
  `OffscreenCanvas` of a dedicated and of a blob worker. Every value is
  the claimed system's and equal in every scope; `oscpu` and `buildID`
  exist in windows only, as in every Firefox. The probe judges fonts
  (`fonts.own`, `fonts.foreign`, `coherence.fonts`), WebGL (`webgl.os`,
  `coherence.webgl`) and the screen for both engines since. The Camoufox
  156 milestone measured the bar on `v156.0.1-beta.39` with Windows and
  macOS personas and added three things that build made visible, judged
  hard for both engines: `Intl` speaks the language of
  `navigator.language` (`coherence.intl_language`), what a script reads of
  `globalPrivacyControl` and `doNotTrack` is what the navigation sent
  (`headers.navigation.gpc`, `headers.navigation.dnt`), and a page finds
  no trace of the driver (`automation.driver_worker`: a
  `new Worker("chrome://juggler/…")` throws as in stock Firefox;
  `automation.extra_globals`: no `set…` function beyond the browser's
  own).
- What surrounds the browser is part of the claim: a desktop that gives a
  window the whole screen when its program asks, and its place back
  afterwards (both engines, announced on the display); a work area smaller
  than the screen (chromium: a desktop's top bar announced on the display
  and the window placed below it; firefox: what Firefox's baseline
  fingerprinting protection reports of any screen since the 156 build,
  the screen less a taskbar of the claimed system, 48 px on Windows and
  76 px on macOS, of which 25 px are the menu bar at the top, below which
  the display keeps every window), media devices and an `AudioContext` with
  channels (a sound server in both images). The probe reports their absence
  as warnings (`environment.*`), never as failures.
- Never rotate any identity attribute inside a persona's lifetime. Browser
  major may advance only when the engine image is upgraded, and then as a
  real browser's update does: at the persona's next open, or before its
  first request at level 1 when that comes sooner (ADR 0024). At an open
  the engine refuses its document (`browser_major_mismatch`); before level 1
  Kage compares its major with `engines.<engine>.browser_major` and starts
  no browser. The sidecar moves the document to the engine's major
  (`POST /v1/personas/upgrade`: the browser version and the `User-Agent`,
  nothing of the device, the same answer for the same document), and the
  manager stores it with its `browser_major`,
  `user_agent` and `wreq_profile` together, records
  `persona_browser_upgraded` and goes on as the moved persona, whose next
  self-test tests it. Level 1 is never sent by a persona of another major
  than the configured one: where the sidecar cannot move it, the attempt
  fails and nothing reaches the site. Its sessions, its cookies, its http jar
  and its per-domain state continue. A major never goes back: a sidecar of
  an older major refuses the moved document, and a Firefox profile does
  not start under an older major, so before its first start under the new
  one the firefox engine copies it to `.upgrade/<persona id>` on the
  personas volume, which Kage deletes after `personas.upgrade_backup_days`
  (7). The way back within that window is
  `docs/runbooks/upgrading-an-engine.md`; `--allow-downgrade` is never
  used. A fix may change what stored personas show, once, and only by the
  owner's decision: the place of the Firefox window (F298, 2026-12-23; on
  macOS below the menu bar, 2026-12-28), the touch points of a Windows one
  (F62, 2026-12-24) and the height of a Firefox window that would cover the
  whole screen (2026-12-27) are such (§10.3). The
  stored document stays as it is.

### 6.3 Lifecycle

| Event | Effect |
|---|---|
| Proxy enters `backoff` or `replacing` | Persona `cooling` (`proxy_backoff`); no new sessions; existing sessions finish. Active again when the proxy is usable. |
| Proxy `retired` (replaced, by Kage or by the provider itself) | Persona `retired`: its sessions end and its http cookies and remembered assets are deleted at once; `personas.archive_after` (10 min) later its profile directory is moved to `.archive/<persona id>` on the personas volume with a `persona.json` (ids, engine, system, the proxy's address without credentials, reason, times), and the archive is deleted after `personas.retention_days` (default 7). The row, the fingerprint, the per-domain state and the self-test runs stay. New persona generated for the replacement proxy; it inherits nothing. |
| Geo record of the address changes | Same country: time zone and position follow, event `persona_geo_updated` at info. Another country (or a region of another language): locale and languages follow too, the event is a warning and the persona is `cooling` (`geo_changed`) until a self-test passes. Seed, fingerprint, screen and profile never change. For a declared row only a lookup that agrees on the declared country moves the zone and the position; one that does not changes nothing (§6.1). |
| Declaration corrected: another country, or a locale in another language | Persona `retired` (`declaration_changed`), archived as any; a new persona is generated from the corrected declaration and warms up. Its cookies and history were made under the wrong identity (ADR 0013, M15 consult 3c). The same for a host row whose `egress.direct.*` changed between two starts, and for a 1.x static entry whose persona the lookup had placed elsewhere, at the first 2.0 start. |
| Declaration corrected: another zone or city, same country and language | The persona follows at once (`persona_geo_updated`, info), no cooling. |
| Declared entry loses its country; or its proxy's probe sees an older proxy's exit address | Persona `retired` (`undeclared`, `exit_shared`); the proxy carries none while it lasts. A 1.x static entry without a country loses its persona at the first 2.0 start. |
| Engine image bundles a newer browser major | At the persona's next open, or before its first level 1 request, its document is moved to that major and stored, event `persona_browser_upgraded` at info (§6.2). Seed, device, place, profile, sessions and cookies stay. A firefox profile is first copied to `.upgrade/<persona id>`; the copy is deleted after `personas.upgrade_backup_days` (7). |
| Block on domain D | `PersonaDomainState.cooldown_until = now + cooldown(D, block_type)`; defaults: `rate_limited` 2 h, `forbidden`/`captcha`/`challenge_failed` 24 h, `soft_block` 6 h. A rule may carry a cooldown class instead: `none`, `short` (policy key `short`, default 30 min, never longer than the outcome's own cooldown) or `long` (the outcome's cooldown). M7 scales the duration by the classification confidence. |
| Daily cap reached on D | Persona ineligible for D until local midnight in the persona's timezone. |
| Self-test failure | Persona `cooling` (`selftest_failed`) until a self-test passes: the next scheduled one (retried after a twelfth of the interval) or an operator's `kage persona selftest`. A run that could not read its test site is inconclusive and changes nothing. |
| Persona begins to cool until a self-test passes (`selftest_failed`, `geo_changed`) | Its browser is closed at once when nobody uses it, else by the first sweep after the page under way is over (F682). |
| Operator | `kage persona retire` retires a persona; `kage persona regenerate` replaces it with a new one behind the same proxy, and retires it only once the new one was generated (F563). A page that is under way ends first, and the new persona starts after it (§10.6). |

### 6.4 State export and import (http ↔ browser)

After a browser attempt, the sidecar can export cookies and the relevant
storage for an origin. Kage stores them on the persona and loads cookies
into that persona's wreq jar. The http path MAY reuse them only when
`wreq_profile` is non-null and the persona's engine major equals the profile
major.

Kage asks for the https form of the page's origin whatever its scheme, so
that the question is what the browser holds for the host: a page asked for
over http may have led to https and got a `Secure` cookie there (F326). The
scheme decides only what is sent, and the browser and the jar each apply that
rule themselves. What a site sees is one browser with one jar: level 1 sends
over https a `Secure` cookie the browser got behind an http page. The host is
the requested one: after a redirect to another host (`shop.example` to
`www.shop.example`) a cookie of that host alone does not move until a page of
it is asked for; one with a `Domain` both hosts share does.

An export replaces what the jar holds for that host: a cookie the browser
no longer has goes from the jar. In the other direction the browser is given
only what a response of the http path itself stored, deleted or let expire
since, before the next browser attempt for that host; where that is
nothing, the sidecar is asked nothing. A site sees which cookies a browser
sends, so an old one never comes back: with each change the jar keeps what
the browser held before it (table `http_cookie_changes`), and a change goes
in only while the browser, asked for its cookies first, still holds that. A
browser that holds anything else moved on by itself (a request of an open
page, a page whose export failed or that was a wall, another host of the
site under one domain cookie), or it is not clear which side is newer; its
own cookie then stands, and replaces the jar's. A cookie the browser no
longer has counts as moved on, also where it would have run out by now. An
import that failed is made up for before the next attempt, by the same rule,
whether or not a page was read in between. Where the answer was lost the
import may have arrived: what was sent then counts as what the browser held,
and a cookie it never held before and lacks is not sent again, since it may
have had and lost it. One the browser refuses is over. One whose path is
longer than an import takes (2,048 characters; without a `Path` it is the
page's) stays with the http path, since the sidecar would refuse every other
cookie with it. A session cookie the browser lost as it was closed is not
brought back either. Where the browser held no such cookie, and an open page
got one and lost it again since the cookies were last read, the browser looks
as it did before: a cookie of level 1 then still goes in.

An export leaves out what the contract cannot carry and logs how many
cookies that were, never which: one whose path is longer than an import
takes, one Firefox lists without a path, and one that holds half a character
pair, which a script can write and Chrome keeps (F373). Firefox gives a
cookie the directory of a page only up to 1,024 characters; one set beyond
that it lists without a path and sends to no address. Such a cookie stays
with the browser, and level 1 goes without it. For the one with half a
character pair a site could notice that (owner, 2026-12-24). Kage takes that
one for a cookie the browser does not have, so the sidecar refuses to import
one of the same name, domain, path and host-only flag, and the browser's
stands. Where the site sets it anew at level 1, level 1 has it until the next
export and then goes without it again. Of a cookie the browser lists twice
(below), one of them with half a pair, neither is handed over.

A cookie's name may be written in any script, and moves both ways as the
UTF-8 the browser keeps and sends. In Firefox a name that is no UTF-8 (one a
site's header wrote in Latin-1) is left out as well, and counted: Firefox
sends its bytes as they are, which no text of Kage's can (F399).

A cookie is one name, domain, path and host-only flag, and a deletion ends
that one alone. Partitions are the limit: the pinned Firefox's driver lists
the cookies of the browser's partitions (`Partitioned` ones, and those a
frame got in another site) without marking them, and writes and deletes
outside the partitions only. What level 1 does to a `Partitioned` cookie is
therefore not handed over, and holds in its jar until the next page in the
browser, whose cookies replace it. The jar has one place for a `Partitioned`
cookie and the one of the same name without the attribute, and there the last
one counts, a deletion too; both browsers keep and send the two (F454). Of a cookie the browser lists twice the
jar keeps the value it has where that is one of the two, and none otherwise;
one that only a frame in another site got is listed once and taken for the
site's own. Nor can Kage tell a cookie the site set again with the same
value and expiry from one it left alone: a change of level 1 then still goes
in.

The order cookies are sent in moves with them (F447). An export has it, and
the jar takes it over. Chrome lists its cookies in that order; Firefox does
not, so the engine learns the order from the `Cookie` headers of the browser's
own requests to the host, of which it keeps names only. A cookie none of them
carried since the browser started is where the browser lists it, and one its
last answer ended and set again is where the last request had it, until the
next one. Before a page of Firefox the jar's order stands. Toward the browser the
cookies go in the jar's order. One that was gone at level 1 and is set again
(`moved` of `http_cookie_changes`) is ended and set in Firefox in one step,
between which no request goes out, so that it is a new one there too. Chrome
has no such step: there such a cookie keeps its place where its value is the
one the browser holds, and level 1 takes that place over (a limit that
stays). Firefox's requests do not tell a host's own cookie from its domain's of
the same name and path: those two may change places. The cookies of one host go
in before a page of that host. Where level 1 read a page that set a cookie of
its own and one for the whole domain, and the browser then opens another host
of that domain first, the domain's goes in with that page and the host's own
only before a page of the host: of one path length, the domain's then stands
before it in the browser, and in the jar once that page was read (F551, a
limit).

A site's header can also write bytes that are no UTF-8, a word in Latin-1 say.
Chrome keeps and sends them as they are; Firefox does so in a name, and in a
value makes U+FFFD of them. Kage's jar and the contract hold text, and so do
the values of both drivers, so the http path goes without a cookie it could
not send as the browser does, and the log counts it: for a Chrome persona and
at level 0 one with such bytes in its name or value, for a Firefox persona one
with them in its name (its value has U+FFFD at level 1 too). An older cookie
that a response replaced with such a one is gone at level 1, and the browser
is given that as a deletion: a site is better sent no cookie than a wrong one
(F409). Chrome lists such a cookie without those bytes. The size it gives
still counts them, so an export leaves the cookie out like one with half a
pair (F410). It does not count the path. A cookie whose `Path` holds such
bytes is sent to no page, for an address has them escaped, but Chrome lists
it with a shorter path, of pages it is not sent to. So the engine asks Chrome
which cookies it would send to the paths it listed, and an export leaves out
one that is not among them (F428).

Each persona has its own http jar (table `http_cookies`, keyed by proxy and
persona, §9), and beside it what it remembers of the assets it fetched
(`http_assets`, §9), which dies with it as the jar does. The jar dies with the
persona and with the proxy (what the database could not delete then goes with
the next sweep of the personas): a replacement
never inherits cookies, because a new address presenting the old cookies
links the two. Both directions of the handoff
(`PersonaManager::browser_to_http`, `http_to_browser`) are refused when the
persona has no profile or its stored profile is not the one its engine
major resolves to; only the cookies of the page's host move, those of a
parent domain with a `Domain` attribute included.

The operator lists and clears the jars with `kage cookies list|clear`
(F8): every jar or one proxy's, a domain and its subdomains, or both. A
value is printed only with `--show-values`, which writes the audit event
`cookies.show_values`; a clear writes `cookies.clear`. Neither event holds
a value (§19). A clear refuses while a server holds the database's lock,
and holds that lock while it runs: a running server keeps each jar it used
in memory and writes the whole jar back at its next save, so a clear next
to it would not hold; a `kage fetch`, which takes no lock, keeps its jar
the same way, and the operator does not clear while one runs. A browser's
cookies are in the persona's profile and are not these commands'
(`docs/runbooks/personas.md`).

---

## 7. Proxy pool

### 7.1 Provider trait

```rust
#[async_trait]
pub trait ProxyProvider: Send + Sync + Debug {
    fn kind(&self) -> ProxyProviderKind;               // the `provider` column
    fn capabilities(&self) -> Capabilities;            // what it offers besides listing, its echo
    async fn list(&self) -> Result<Vec<ProviderProxy>>;
    // Optional: the default bodies answer ProviderError::Unsupported { provider, operation }.
    async fn replace(&self, proxy: &Proxy, want: ReplaceSpec) -> Result<ReplaceTicket>;  // address + country
    async fn replace_status(&self, ticket: &ReplaceTicket) -> Result<ReplaceState>;
    async fn replaced(&self, since: DateTime<Utc>) -> Result<Vec<ReplacedProxy>>;     // the replaced-proxy log
    async fn account(&self) -> Result<AccountInfo>;   // subscription + plan + config flags + stock
    async fn stats(&self, since: DateTime<Utc>) -> Result<Vec<ProxyActivity>>;
}

pub struct Capabilities {
    pub replacement: bool, pub replaced_log: bool, pub account: bool, pub stats: bool,
    pub echo: Option<&'static str>,                    // the provider's own echo (§7.4)
}
```

The trait is the plugin surface (ADR 0013, M15). Listing is the one thing
every provider does; the operations it does not offer answer
`Unsupported` (operation `replacement`, `replaced_log`, `account` or
`stats`) and the pool asks nothing of it: a proxy due for replacement
stays in backoff probed at the cap (event `replacement_unsupported`, info,
once per episode), no account means the budget window is the UTC month,
no stats means the bandwidth budget is judged on Kage's own count, no
replaced log means a missing proxy is retired after
`proxies.missing_syncs` only. `kage proxy list`, `kage proxy health`, `GET
/v1/admin/pool` and `kage config check` say what the provider does not
offer. A provider is one module under `crates/kage-proxy/src/provider/`,
its configuration section, its pins, and a pass of the conformance suite
(`crates/kage-proxy/tests/provider_conformance.rs`: listing, credentials
in no log line, `Debug` or error, the pool's edges through a real pool on
Postgres, the replaced log where offered, a 429 waited out, typed errors)
against a mock of its API; the suite also runs a provider written to
break each rule once and fails it on every rule. `CONTRIBUTING.md` walks
a contributor through it.

Implementations: `WebshareProvider` (everything, its own echo),
`StaticListProvider`, the operator's **declared list** (lists only), and
`ListUrlProvider`, a list a vendor serves at a URL (lists only, below). The
declared list is a secret (`KAGE__PROXIES__STATIC_LIST`, env or `_FILE`, never the
config file) because it holds passwords. Its line form is
`host:port:username:password[:country[:locale]]`, and `host:port` or
`host:port:::country[:locale]` for a proxy that knows the host by its
address and takes no login (F73). A line that begins with `#` is a
comment; a `#` behind a space in an entry is refused, since it may be a
comment or part of a password (F509). Its YAML form is a
`proxies:` list of entries with `host`, `port`, `username`, `password` (or
`url: http://user:pass@host:port`, percent-decoded, `http` only; user name
and password both or neither: half a login is refused), `id`
(default `host:port`; entries that share a host and port, a gateway's
sessions, need one each), `country` (ISO 3166-1 alpha-2), `locale` (BCP
47, its region the country), `timezone` (IANA), `city` and `asn`
(informational). A country the browser tables do not know without a
locale whose language they know, a locale without a country or in another
region, a zone that is no IANA zone, a scheme other than `http`, and two
entries with the same proxy and login are refused, naming the entry and
never its content. A proxy without a login is sent no
`Proxy-Authorization` by the forwarder, a probe or a self-test, never an
empty one; what a browser is given is the forwarder's credential, as for
any proxy (§7.5), so nothing a site sees differs. A list from a `_FILE` is
read again at every sync; one without an entry, a file cut to nothing too,
is a declared list of no proxy, on whose word nothing is retired (§7.3), and
`kage serve` warns of it at start (F508); a
version that does not parse is `ProviderError::InvalidList`, a file that is
gone or may not be read is `ProviderError::UnreadableList`; the pool keeps
what it has, and `static_list_invalid`, which says which of the two it was,
is raised once. The entries are
**declared identities** (§6.1): an entry without a country carries no
persona and is a **plain exit** (level 0, §25), with a warning at start and
in `kage config check`; a changed country, locale or zone is announced
(`PoolEvent::DeclarationChanged`) and corrected as §6.3 says.
**A list served at a URL** (`list_url`, F70) is for a vendor with a
download link and no API. `KAGE__LIST_URL__SOURCES` (env or `_FILE`, read
at start) is a YAML document `sources:`, a list of `name` (letters,
digits, `-`, `_`; what a log or an error calls the source), `url`,
`country`, `locale`, `timezone` and `city`: one source is one URL and
what the operator declares about every proxy behind it, by the declared
list's rules. A source without a country gives plain exits. The URL is a
**secret**, since it usually holds the token that opens the list: no log
line, error, `Debug`, API answer or command shows it, and a failure names
the source and the kind of failure only. At every sync each source is asked
for with one `GET`, by a plain client that names itself, from the host's own
address (ADR 0023): **https only**, no user name or password in the URL, no
redirect followed (a token never goes to another address), at most
`list_url.max_bytes` (1 MiB) read, no compression asked for,
`list_url.timeout` (30 s), and at most `list_url.requests_per_minute` (6,
at least 2) requests a source. A 429 that asks for 30 s or less, in seconds
or as a date, is waited out, for no less than the source's own rate allows
(F639), and a longer one ends the sync. A connection that
failed and a `5xx` are tried twice more, any other answer is not. An
answer whose end only the closed connection tells (no length, or a transfer
coding that is not `chunked`) must end with a whole
line: a cut one would hold half a password. The answer
is the declared list's line form, `host:port:username:password` or
`host:port`, without a country of its own; an answer in any other form, or
without a proxy, is `ProviderError`, never part of a list. **One source that
fails fails the sync**: the pool keeps what it has, since a proxy missing
for that reason was not taken off any list. A list that names one host
and port twice, as a gateway's does, needs an `id` for each and cannot be
read this way; nor may two sources name the same one. The entries are
declared identities as the declared list's are;
the list itself is the vendor's word and not the operator's, so one that
lost more than half its entries stays suspect (§7.3).
`proxies.provider` is `auto | webshare | static | list_url | none`; `auto`
picks Webshare when its key is set, else the declared list, else the lists
at a URL, else none. Without a
provider `kage serve` still starts, warns, and keeps health-checking stored
proxies (a leak must not go unseen because a key went missing) but never
syncs or replaces. With every proxy retired it still ends their personas and
deletes the profiles when their time has come (§6.3), and runs nothing of the
pool once that is done (F510).

A changed provider (F343): the former one's live proxies stay in use and
nothing syncs, replaces or retires them by itself; a replacement it was
asked for is given up once another provider is configured. A proxy the new
list names at the same host and port with the same login goes over to the
new provider with its row, and so with its persona (event
`proxy_provider_changed`), and what the list says of it is taken over like
any listed proxy's. The entry's retired rows go along, so that what a site
knows of its address stays known (§25, F74). A password that alone differs is no other proxy where
only one row and one entry have that user name there; a gateway may tell its
exits apart by it. Nothing goes over where a plain exit would become a
persona's proxy or the reverse, where two rows would fit, or where the new
provider has a row of its own for the proxy already.

### 7.2 Webshare specifics

Verified against <https://apidocs.webshare.io> on 2026-10-08 (M2). The API
root is `https://proxy.webshare.io/api/`; endpoints live under `v2/` or
`v3/`, and the root is configuration (`webshare.base_url`). Every request
carries `Authorization: Token …`.

| Purpose | Method and path | Notes |
|---|---|---|
| Proxy list | `GET v2/proxy/list/` | `mode=direct` is required (`backbone` is for rotating plans, whose proxies have no address); paging with `page` and `page_size`. The country filter is `country_code__in` (comma-separated); Kage does not use it, it reads the whole list. |
| Request a replacement | `POST v3/proxy/replace/` | Body `{"to_replace": {"type": "ip_address", "ip_addresses": [ip]}, "replace_with": [{"type": "country", "country_code": cc, "count": 1}], "dry_run": false}`. Errors as HTTP 400 with a code: `not_enough_replacements_in_subscription`, `active_replacement` (one at a time), `invalid`. |
| Replacement status | `GET v3/proxy/replace/{id}/` | `state` is `validating`, `validated`, `processing`, `completed` or `failed`. |
| Replaced proxies | `GET v2/proxy/list/replaced/` | Old and new address, time, and `reason`: `proxy_replaced` for an API request, `auto_invalidated`, `auto_out_of_rotation`, `auto_low_country_confidence`, `auto_site_check`, `auto_deleted` or `list_updated` when Webshare did it. |
| Subscription | `GET v2/subscription/` | Names the active plan; term end, paused, throttled. |
| Plan | `GET v2/subscription/plan/{id}/` | Proxy count and countries, `proxy_replacements_total/used/available`. |
| Proxy config | `GET v3/proxy/config?plan_id=` | The four `auto_replace_*` settings. |
| List stats | `GET v3/proxy/list/stats?plan_id=` | `available_countries`: what a replacement can draw from. |
| Hourly traffic | `GET v2/stats/?timestamp__gte=&timestamp__lte=` | Not paged; at most 90 days back. |

`plan_id` is an optional query parameter on the `v2` endpoints and required
on the `v3` config and stats endpoints; Kage uses `webshare.plan_id` when
set, else the plan the subscription names.

Observed against the live API on 2026-10-09 (M2 live check, 20 of 20
proxies passed): each listed proxy also carries `asn_name`, `asn_number`
(number) and `high_country_confidence`, which Kage reads where useful; the
plan carries `high_quality_ips_only` (the High IP Reputation add-on) and a
30-day subscription term with start and end; no response carries a
rate-limit header, so limits are learned only from a 429; the proxy config
response includes `proxy_list_download_token`, a secret Kage never reads or
logs; one credential pair serves every proxy on the plan. Webshare counts
manual replacements per subscription term, not per calendar month: when the
plan reports a term, Kage's budget window follows that term
(`Pool::budget_window`: the term that contains now, rolled forward by whole
terms when the reported start is stale), and the UTC month otherwise.

- Rate limits: general 240/min, proxy list endpoints 60/min; after a 429
  Webshare asks to wait 60 s. The client keeps its own token buckets below
  both (`webshare.requests_per_minute` 120, `webshare.list_requests_per_minute`
  30), honors `Retry-After`, and never sends a request that changes
  something twice after a failure that may have applied it.
- The Webshare client MUST be built on wreq (no second TLS stack). It is
  plain wreq without browser emulation and sends `User-Agent: kage/<version>`:
  Webshare is a vendor, not a target.
- Webshare replaces proxies by itself unless the four `auto_replace_*`
  settings are off. Kage reports them and alerts when one is on that
  `webshare.accepted_auto_replace` does not name; it never
  changes account settings. The owner switches the others off in the
  dashboard, so that an address (and its persona) only changes when Kage
  decided it. The default accepts `auto_replace_invalid_proxies` (D31):
  while it is on Kage records `provider_auto_replace_accepted` at info, and
  a swap Webshare made for that reason is recorded as
  `provider_replaced_proxy` at info instead of a warning. Whoever replaced a
  proxy, the path is the same: the old proxy is retired, its persona with
  it, and the new address gets a new persona (§6.3).
- Sync: the pool reconciles with the list every `proxies.sync_interval`
  (default 10 min): new IPs → `new`. A missing IP is `retired` at once only
  when the replaced-proxy list confirms it, otherwise after
  `proxies.missing_syncs` (default 3) syncs in a row without it, and never on
  the word of a list that is empty or shorter than half the pool (§7.3).

### 7.3 Pool state machine

```
new ──health ok──▶ healthy ──failure──▶ degraded ──N failures──▶ backoff ──expiry──▶ degraded
                     ▲                                              │
                     └──────────── health ok ───────────────────────┘
backoff ──M cycles AND replace_after of unbroken failure, or bad reputation──▶ replacing ──provider done──▶ retired
new | healthy ──leak, or N failures before a first success──▶ backoff
new | healthy | degraded ──bad reputation, or operator──▶ replacing
replacing ──provider failed or refused──▶ backoff
new | healthy | degraded | backoff ──gone from the provider's list──▶ retired
```

The complete list is `ALLOWED_TRANSITIONS` in `kage-proxy/src/machine.rs`
(17 edges); property tests prove no event sequence leaves it. Defaults:
N = 3 failures (a failure counts only when the primary echo and the
confirmation echo both fail), backoff = 1 min × 2^k capped at 1 h and
jittered into `[0.5 d, d]`, M = 3 consecutive backoff cycles AND
`proxies.replace_after` (default 6 h) of unbroken failure. A proxy leaving
backoff is probed at once; success resets everything, failure returns it
with k + 1. One cycle per backoff, whatever an operator probes: an
operator's probe of a proxy still in backoff (`kage proxy health`,
`POST /v1/admin/proxies/{id}/health`) ends the backoff when it passes, and
when it fails is recorded and leaves the backoff's end and k as they were
(F129). Before, every such probe that failed was one more cycle: a few
looks in a row added minutes to the outage and spent M toward replacement.

An entry that keeps its `id` (a declared entry's, a provider's own) and is
listed at another host or port is another proxy from that sync on: the old one
is retired at once (`address_changed`), its persona with it, and the new one
begins as `new`, with a persona of its own. `proxies.missing_syncs` is not
waited for, as it is for an entry that is missing, which may be the list's
mistake: here the list says where the `id` is now, and no persona moves to
another address.

Shared exit (decision D6, M15): a probe that reads an exit address an
older live proxy's last probe also saw marks the later proxy
(`exit_shared_with`): it is kept `degraded`, carries no persona and no
level 0 (`kage_proxy_state` counts it as `backoff`, F195), and
`proxy_exit_shared` names both until a probe sees an address
of its own again. A leak, or a probe that read nothing, changes nothing
of it; the host's own rows are never compared. Only a latest probe that
read an address counts (F177): an older proxy whose latest probe failed (it
is down, in backoff) leaves by no address now, and the address its record
keeps from its last good probe is not compared; before, a proxy that came
back on an address a dead proxy once had (a restarted container, a
reassigned address) was marked by that stale address and its persona
retired for good. The older proxy may answer and have moved on all the same,
as when addresses change over a restart: before its address counts, the health
checker probes it again and applies what it reads, unless that was read since
the later one's probe began (F651).

Leak (exit IP equals host IP): `backoff` from any state, critical alert,
never counts toward replacement, and sets the pool-wide `egress_unsafe`
flag. While the flag is set the scheduler (M7) MUST refuse every dispatch;
it clears when a probe through the same proxy shows a distinct exit IP, or
when an operator runs `kage proxy egress --clear`.

Pool-wide outage guard: while more than half of a live pool of 4 or more
fails its latest probe, failures are recorded but advance no counter, and
`pool_outage_suspected` fires. The freeze keeps a failing proxy `healthy`
or `degraded` by state, but it carries nothing: while the guard holds, a
proxy whose latest probe failed is held as one in `backoff`, until a probe
of it passes (F169). Its persona is not ready, so a job waits the outage
out (`paused`, `no_persona`) and a synchronous fetch is answered
`no_persona` with `retry_at` (§8.2, F107), instead of spending its
attempts on dead proxies; and `kage_proxy_state` counts it as `backoff`,
so `KagePoolUnavailable` fires for a pool that died whole (F151). The
proxies whose latest probe passed carry as before; when the guard lifts,
the counters of those still failing move again. A site's plain exit at
level 0 (its own exit of the pool's, or its scout's proxy, §25) is held
the same way (F193): a plain client's request waits as the plain route's
own wait has it (`plain_exit_unavailable` with `retry_at`, a job
`paused`), never sent from another address, and the forwarder relays
nothing through a held exit. `pool_capacity_low` fires
when a quarter or more of such a pool is in `backoff` or `replacing`, as
`kage_proxy_state` counts them: a proxy whose backoff ran out is lost until a
probe passes, so one shortage is said once (F653).

Replacement: budget `proxies.replacements_per_month` (default 5) counts
requests in the current budget window (the provider's subscription term
when the account reports one, else the UTC month; §7.2), automatic and
operator alike, enforced
atomically in Postgres; Kage never requests when the plan's own quota shows
0 available; the longest-failing proxy goes first; one replacement at a time
(the provider allows one); same country as the proxy replaced, else no
request and an alert. After a replacement that was refused or failed the pool
asks for that proxy's again only after a pause, `backoff_base` at first and
doubled at each failure up to `backoff_cap`, and `replacement_failed` fires
once until the proxy needs none any more (F657): before, both came with every
pass, ten seconds apart. An operator's own request never waits. When the budget is exhausted the proxy stays in
`backoff`, keeps probing at the cap, recovers by itself if the IP returns,
and `replacement_budget_exhausted` fires once. Bad reputation with no
budget leaves the proxy usable as `degraded` with an alert.

Retirement from the provider list: at once only when the replaced-proxy log
confirms it; otherwise after `proxies.missing_syncs` (default 3) syncs in a
row without it; never when the list is empty, nor when a list that came
over the network is shorter than half the pool (`provider_list_suspect`).
The declared list is the operator's own word, read from the host's own
file: however short it got, it is believed (F72), and only an empty one is
not. One that cannot be read or parsed fails the sync (§7.1). A sync that
misses entries logs how many are gone and how many it retired, and says so
in its result (`kage proxy list --sync`).

By the operator's word (F343, F344): `kage proxy retire` shows the live
proxies that no list in force names, those of a former provider and those
the configured one's list does not hold, with the persona that would end and
the number of sites whose plain exit each is and of those whose scout its
persona is (their level 0 leaves through it where they have no plain exit of
their own, §25), and changes nothing.
`--confirm <n>` retires them, and is refused when they are not `n`; ids
narrow it. While the configured provider's list cannot be read nothing can be
retired. Left out unless named by id: everything when the list is empty, and
a former provider's proxy whose address the list names too. A listed proxy
and a host row are refused. Each run that retires is an audit event (`proxy.retire`).

### 7.4 Health checks

| Check | Default interval | Method |
|---|---|---|
| Reachability, latency, exit IP | 5 min × U(0.75, 1.25) per proxy from its seed; first probes spread over 2 min after boot; at most 3 in flight; real traffic through a proxy postpones its next probe (`Pool::report_traffic_ok`) | Through-proxy GET of `proxies.health.echo_url`: unset, the provider's own echo (`capabilities().echo`; Webshare's `https://ipv4.webshare.io/`, so no third party sees the pool), else the public echo `https://checkip.amazonaws.com/`, whose operator then sees every proxy address on the probe's schedule (ADR 0013); the operator's own echo (`kage echo serve`, O5) is the private choice. The answer is an address as text, or JSON with it under `ip`, `ip_address`, `ipAddress`, `query`, `origin` or `peer` (Kage's echo), with or without its port. A `407` is the proxy refusing its login (`proxy_auth`) when the proxy answered it: to the `CONNECT` of an `https` echo, or to a plain `http` echo's request; a `407` read inside an `https` tunnel is the echo's own answer and counts as an echo that did not answer (F210). A failed probe is retried once against the confirmation echo (`https://checkip.amazonaws.com/`) before it counts; when that is the echo in force, the retry is a second read on a fresh tunnel. Client from the `ProbeClientFactory` seam: the client of the persona behind the proxy when it has an http path (its profile, `User-Agent`, brand list and languages, on a fresh connection without its cookies), else one wreq-util profile (`proxies.health.profile`, default `chrome_149` on Windows). |
| Leak | with reachability | Exit IP (from echo) ≠ host public IP; host IP learned at boot by a direct GET of `proxies.health.host_ip_url`, refreshed hourly (`proxies.health.host_ip_refresh`; under `egress.mode: direct`, where nothing is leak-checked, it is read at start and once per `geo_interval` instead, F717): unset, the provider's own echo under `egress.mode: proxies`, else `https://api.ipify.org/`, an echo of another operator than the public probe echo's, so nobody outside sees both the host and the pool (always so under `direct`). Leak → `backoff` + `egress_unsafe` (§7.3). |
| Geo (country, city, ASN, timezone) | first check of a `new` proxy, on exit IP change, and every 24 h jittered | `proxies.health.geo_url` (`https://ipinfo.io/json`) through the proxy (not Cloudflare-fronted); `null` switches it off, and nothing is verified then. The observed record is persisted; a change is a health event. For Webshare the record is authoritative; for a declared row it only verifies the declaration (§6.1). Mismatch with the provider's or the declared country on two consecutive lookups → `degraded` and `proxy_geo_mismatch`, proxy stays usable; for a declared row the alert says what a site with a geo database sees, and the persona keeps its declared identity. Lookup failures are not health failures (retry after an hour). |
| Fingerprint self-test (http) | per PR in CI over loopback for every mapped profile; on demand (`kage selftest http --proxy --profile`) and two proxies per nightly live run against `selftest.http.third_party_url`; every 24 h × U(0.75, 1.25) per persona from its seed (`selftest.http.interval`; first run 2 to 30 min after generation; `kage selftest http --persona`, `kage persona selftest`), only against the operator's own echo (`selftest.http.echo_url`) and never against a third party on a timer; without an echo of the operator's nothing is scheduled | JA4, HTTP/2 Akamai string, header order, HTTP version and `User-Agent` equal the fixture recorded for the profile. The fingerprint is a function of the pins and the header code, not of the proxy, so the live runs only confirm that a real tunnel changes nothing. |
| Fingerprint self-test (browser) | per PR on the fixture site's coherence probe; on demand (`kage selftest browser`) and two proxies per nightly live run against the third-party pages; every 24 h × U(0.75, 1.25) per persona from its seed (`selftest.browser.interval`), in the persona's own context, only against the operator's own pages (`selftest.browser.pages`: the probe and, when configured, the fingerprint echo), never a third party on a timer; without such pages nothing is scheduled. Every run is a row in `selftest_runs` | The sidecar loads the page list given in the request. Default: our own probe and echo. Third parties (`bot.sannysoft.com`, CreepJS) only on demand and in the live suite; BrowserScan and Pixelscan never in a default. Findings `{page, check, status, observed, expected, hard}`; hard failures (any automation flag, an identity mismatch against the persona, a transport mismatch on the echo) fail the run; score `100 × (1 − (fails + ½ warns) / known)` by weight (each check 1 unless its page names another, `creepjs.like_headless` a quarter of that) with `min_score` 90; an unreachable page yields `unknown`, changes no score and sets `complete: false`, so a test-site outage never cools a persona down. A report in which no check was judged says `passed: false` with `complete: false` (contract 1.12.0, F77): neither a pass nor a failure. CreepJS's "like headless" share is a warning above the engine's own threshold (`selftest.browser.like_headless_warn`: 40 % for chromium, 10 % for firefox, each just above what the engine is recorded at, F23), which Kage names on the `creepjs` page of the request. A page whose navigation fails (a timeout, a proxy or a network error) is loaded once more after a fixed pause of 5 s before it counts as unreachable, and its page report says how many loads it took (`attempts`, contract 1.6.0, F95); a page that arrived is judged as it is and never loaded again, whatever its checks say. Page text and a screenshot are stored as artifacts. |
| IP reputation | 24 h, one proxy at a time spread over the day, asked from the host directly | Provider trait with AbuseIPDB first; disabled without a key. Bad = `abuseConfidenceScore` ≥ `reputation.bad_score` (default 75) on two consecutive lookups → `replacing` when the budget allows, else `degraded` + alert. `usageType` recorded; Data Center or Hosting on a residential IP raises `reputation_usage_type_suspicious`, never an automatic replacement. A 429 pauses lookups for as long as it says, or 24 h. |
| Account sync | 10 min, for a provider that offers its account | Subscription, plan, counts, replacement quota, the four `auto_replace_*` flags (alert while any is on, never changed by Kage), available countries. |

A run of `kage selftest browser` that read none of its pages tested
nothing: it says so (`verdict: inconclusive`, `passed: false` in its JSON
document, a line in its table) and exits non-zero, whatever the score of
no check at all is (F105). One that could not read all of them is
`inconclusive` too, as a persona's is, unless what it read failed hard
(F676). Every road of the self-tests does the same
(F185): `kage selftest browser --persona`, `kage selftest http --persona`
and `kage persona selftest` exit with the status `passed` in their JSON
document says, which is true only when every part they ran passed; a part
that could not read what it tests (the browser test read none of its
pages, or not all of them; the echo did not answer) is `inconclusive`, the
document's `verdict` says so and the table ends with a line that says
what was not tested; a command that ran no part says nothing was tested.
A part that was not run says why and names only options its command has.
For a persona's scheduled run the same report is
inconclusive and changes nothing, as above. Such a run has no score
anywhere (F77): the contract's `score` is a hundred for want of a check, so
`selftest_runs.score`, the admin API's and the commands' documents hold
null, the self-test's table says `no score`, `kage_selftest_score` has no sample for
the persona until a run judges something, and the sidecar counts the run as
`incomplete`.

All health traffic obeys pacing and never targets real target sites.
`kage proxy health` ends with how many proxies answered and how many did
not (`N checked: L live, D dead`), so a declared list without a provider
API shows its live and dead proxies from the echo. It probes as the persona
behind each proxy, as the server does (§7.4), and says how many it could
not, for want of an http path (F488). Under `egress.mode: direct` it,
`kage proxy list --sync` and the admin probe refuse: the pool is idle (F68).
`kage config check` prints the endpoints in force
(`proxies.health_endpoints`).

An attempt that failed at a proxy (`proxy_failed`, §8.3) is reported to
the pool (`Pool::report_traffic_failed`; at level 0 the exit of the hop that
failed, not the first hop's, F644), and the proxy's next probe comes
at the health checker's next turn; the probe decides the proxy's state as
any probe does. The scheduler's own setting aside of the persona for 5
minutes (§8.2) is not lifted by a healthy probe, only by an answered attempt
of the persona or by the end of the 5 minutes: a proxy that answers the
echo may still fail the persona's traffic, and the time is short. A
proxy that refused the target of an attempt (`proxy_refused`, §8.3) did
not fail: it is neither reported nor probed, and its persona is not set
aside (F189).

### 7.5 The forwarder and the bandwidth budget

**Forwarder (follow-up F10).** `kage serve` runs one HTTP proxy of its own
(`forwarder.bind`, default `0.0.0.0:8899`; `forwarder.advertise`, default
`http://kage:8899`, is what the sidecars are told). Every persona's browser
context and http client is given the forwarder as its proxy, under a
credential that only names the persona: its id as the user name and a
token derived from the master key (HMAC-SHA-256, 128 bits) as the password,
the same after a restart, so that a sidecar's context outlives a restart
and the new process takes it up again (with a new browser when the
forwarder's name has another address by then, §10.6). A persona's browser
and its http client have tokens of their own (two HMAC labels); the browser's is the
one it always had, part of what its context was opened with, so a context
opened before an upgrade is still taken up after it. A forwarder relays a
persona's browser only once its own process owns the persona's context:
it opened it, or it took it up and the sidecar said it runs nothing (it
answered a probe, or no longer knows the context), or the attempt that
took it up waited until the sidecar said so (§10.1). A probe (`state/export`
of an origin no page is on, without storage) takes at most 5 s
(`PROBE_TIMEOUT`), and within an attempt's wait no longer than what is
left of it. A sidecar that does not say (it fails, or does not answer in
time) leaves the context unowned, logged at `warn` once a wait with why:
the attempt asks again until its bound (its timeout and the browser's
grace of 20 s, after the first probe's 5 s) and gives up `context_busy`,
for ownership lasts the process's life, or until the browser of a persona
that is gone was closed or given up (F674). A warm-up visit or a self-test that
finds the context running, or cannot learn what it runs, waits, as for a
persona making an attempt (`held`). A browser that a killed process left
reading a page holds a credential as good, and its navigation would leave
through the new process's forwarder (QA round four's lock-05, F241, and
the review of #114: the new process takes that context up at once, busy,
and waits for it). It is refused like a route (a bare `403`, no answer to
a plain request), logged at `info` once a minute per persona and at
`debug` otherwise, and noted nowhere an attempt reads. What remains: a
taken-up context that runs no operation is owned at once, and the page a
killed process left in it is relayed from then on, its own traffic too
(polling, beacons, lazy loads, a service worker) until the new
navigation replaces the document. A context the sidecar no longer knows
counts as running nothing, but the sidecar forgets a context before its
close ends (an operation that outlived its bound, a failed one; a close
may stall, F103): a browser that a killed process left closing so is
relayed under the persona's credential until it is gone, as is one the
sidecar is closing when the persona's context is opened anew. A context the sidecar opens anew is
owned only once the open returns, so a browser's own start-up requests
(Camoufox may ask some as it launches) are refused before that; the
stand-in of `kage selftest browser --proxy` is owned before its context
opens, so what it measures of an idle browser's traffic includes them.
Handing the persona's http client its credential admits no browser; the
http client is relayed always, its token living only in this process. The
forwarder then

- looks up that persona's own proxy and connects to it and nowhere else,
  adding the provider's credentials, so those never enter a browser or a
  sidecar container. A persona that is unknown, cooling or retired, or
  whose proxy is not usable, is refused (`PoolRoutes`, cached for 5 s). One
  that cools until a self-test passes (`selftest_failed`, `geo_changed`) is
  relayed: the test goes out as the persona, through this forwarder, and a
  page under way ends. It starts no page: an attempt, a flow and a warm-up
  visit ask right before whether it is `active` (F682). A persona that an
  operator retired or replaced (`operator`, `regenerated`) is relayed still,
  so that its page under way ends, unless its proxy has since been found to
  leave by another one's address. Nothing new starts for it, a self-test
  neither: its state is read right before. Its browser is
  relayed until it was closed or given up (§10.6). An attempt that got no
  answer from the site while the forwarder refused its persona as cooling
  or retired, for one of its own targets, is `provider_error` with the
  reason `persona_gone`, retried, with nothing against the site or the
  proxy (F674). One for whose target the forwarder got no route because the
  database did not answer is `store_unavailable`, as where the attempt's own
  look at its proxy fails (§10.1), with nothing against the proxy either; a
  client of level 0 or 1 that had followed a redirect by then stopped at the
  address it got no route to (§25, *Where a redirect leads*);
- relays `CONNECT host:port` and absolute-form `http://` requests only,
  and refuses every target the SSRF guard refuses by name or by range
  (loopback, private, link-local, metadata, single-label and local names,
  port 0 and the ports the browsers refuse, credentials in the URL). What
  goes to the proxy is the target the forwarder read and checked, never
  the client's own text: the authority `host:port` of a tunnel and the URL
  of a plain request in their parsed forms, a host's one trailing dot
  dropped as the name's own (the security review's G5, F181); the header
  lines go on as the client wrote them. A public address by number is relayed:
  whether a request may *name* one is decided where requests are accepted
  (`security.allow_ip_targets`). The operator's own self-test hosts
  (`selftest.browser.pages`, `selftest.http.echo_url`) pass by name and
  port;
- says that a tunnel is open in words of its own, the same for every proxy
  (`HTTP/1.1 200 Connection established`): the Firefox sidecar has to know
  how many bytes they are (§10.2, F645). A proxy's refusal of a tunnel goes
  to the client as it came;
- ends a plain `http://` client's connection as the other side ended its
  own: one that broke off (a reset) after it began to answer is a reset for
  the client too, once it had 250 ms to read what came, since the end of the
  connection may be all that says where a body ends, and a clean one says
  that it is whole (F641);
- counts every byte in both directions per persona and per domain being
  fetched (the attempt in flight for that persona; `(idle)` outside one):
  what went to the proxy once written, what came from it once read,
  whether or not the client still took it; a request body is counted as
  it is written, so one cut off counts as far as it went. A forwarder that
  stops takes no new connection, stops reading its clients, opens nothing
  new (no connection to a proxy or a target, no request or early tunnel
  data written; a connection whose route came after the stop is refused)
  and reads what its proxies still send (the answer to a `CONNECT` on its
  way) for at most 2 s (`DRAIN_WITHIN`), so that its count is the
  provider's (F251). A server whose store is fenced (§16) does not wait:
  it writes no count, and the bound its browsers have to close in is not
  spent on one;
- relays no new connection while a leak is on record (`egress_unsafe`) or
  the bandwidth budget is used up, and the open browsers are closed when
  such a stop begins.

A refusal looks like a network that does not answer: a refused tunnel gets
a bare `403`, a refused plain request is closed without an answer, so no
page ever reads a response Kage wrote. A missing or wrong credential gets
`407`, as from any proxy; a wrong one whose user name names a persona or a
plain client's exit (an old token, say) is noted by that caller and the
target's host and port, and logged at `info` with the persona, so that a
page of it that failed meanwhile is told from the site's failure (§8.3,
F211). The connection to a proxy takes at most 5 s
(`PROXY_CONNECT_TIMEOUT`, within `forwarder.connect_timeout`, which bounds
the proxy's answer to a `CONNECT`); a proxy that could not be reached, its
name looked up within 5 s, is refused at once for 15 s (F159, F197). A
proxy that takes the connection and never answers a `CONNECT` is known to
the forwarder alone, so `http.connect_timeout` (default 25 s) must be longer
than `forwarder.connect_timeout` (default 20 s): a client of level 0 or 1 that
gave up first would count the proxy's silence as the site's `timeout`, and the
pool would not be told, so that the proxy is probed only when it is due. A
configuration that has it otherwise is refused at start and by `kage config
check` (F517). Health probes do not pass the forwarder: they present the
provider's credentials themselves. A CLI command that opens a context in its
own process (`kage fetch`, `kage persona selftest`, `kage selftest http|browser
--persona`) binds a forwarder of its own on a free port. So does the stand-in
self-test of a proxy's browser (`kage selftest browser --proxy`, F105): its
forwarder has one route, the stand-in, named by the proxy's id, to that proxy,
and the sidecar reaches its pages through it on the shipped network layout, as
a persona's browser does; the http self-test of a proxy (`kage selftest http
--proxy`) sends its client from the command's own process. The provider's
credentials never leave the kage process.

**Bandwidth budget (decision D5).** The counts are written to
`bandwidth_usage` by the hour (`bandwidth.flush_interval`, default 30 s).
The budget is `bandwidth.monthly_cap_gb` (default 250) per billing term:
the provider's subscription term once the account was read, else the UTC
calendar month. It is judged on the larger of Kage's own count and the
provider's (`stats`, asked at most every ten minutes), because the provider
also bills what does not pass the forwarder. At `bandwidth.warn_at`
(default 0.8) `bandwidth_budget_warning` is raised once per term with the
day the cap would be reached at the rate so far. At the cap
`bandwidth_budget_exhausted` is raised once per term and, with
`bandwidth.hard_stop` (default on), nothing is fetched until the term ends
or the cap is raised: the scheduler answers every request with
`provider_error` and reason `bandwidth_exhausted`, the forwarder relays
nothing new, the open browsers are closed, and the manager's warm-up
visits and scheduled self-tests wait. An operator's own
`kage persona selftest` is not held by it.

---

## 8. Fetch pipeline

### 8.1 Level and path

The request's `level` (§25) decides the path once:

```
level 0 → the plain client, no persona, from the exit egress.plain names
level 1 → the persona's http client (requires wreq_profile; level_unavailable
          where no engine the request and the policy allow has an http
          profile for its configured major: Firefox has one since D55;
          the persona's User-Agent must name that major)
level 2 → the persona's browser, a still visit (no input, the policy's dwell)
level 3 → the persona's browser, the behaviour engine
```

Escalation never happens: a block at level 0 or 1 is reported, never
retried in a browser. The level is the caller's ceiling as much as the
policy's `min_level` is its floor. A stored request keeps its level, and
with it the path. Kage's own traffic (scouts, warm-up, self-tests) has no
request level: sitemaps are asked for at level 3 in the scout's browser, or
by the plain client for a request at level 0.

### 8.2 Persona selection score

Eligible = `active` and warmed (`Persona::is_ready()`), proxy `healthy` or
`degraded`, not cooling for domain, daily cap not reached, engine ∈
policy.engines, country ∈ policy.countries (if set), for http:
`wreq_profile` non-null. Not cooling for the domain includes the sites a
fetch of the domain was redirected to: a wall met there is booked to that
site (§10.5, F187), and for a day after a fetch of the domain last ended
on such a site (at most eight sites per domain, kept by the planner, not
across a restart) a persona that cools there is held from the domain as
well, so that the domain's next page does not send it into the same wall
(F219): until its cooldown there ends, and at most a day after the last
such fetch; never from the fetch of the domain's sitemaps by its scout
(§14), which reads none of its pages. Its cap, gap and seats there are
not looked at. A persona already visiting the domain keeps its
work while its visit lasts (§11); the score chooses a new visitor only
when work waits and fewer than `domain_concurrency` personas are visiting.
A synchronous request goes past that only for a visitor's break: when
every visitor that could take it is on a break that does not end within
`scheduler.visitor_wait`. A visitor in its gap or on a page is waited
for, however many synchronous requests wait for it (F106). A synchronous
fetch is refused `no_persona` at once when every persona that may take it
is kept from its sites, cooling there (or on a site its fetches were
redirected to, F219) or at its daily cap, until after its own wall time
ends (§8.4, F285; behind a fetch that waits for a full site, once its turn
to be looked at comes): `retry_at` is the moment the first of them
may read (in the morning, where the site's hours are enforced), and no
page is asked of the site. One that is free before that, or that only its
hours, its pace or a full site hold, is waited for, and so is one that is not
ready and may be back in time: its proxy is known to be, or nobody knows. A
fetch that has made an attempt waits for its retry; a job's page and a fetch
carried on as a job wait. Work that nobody could take because no persona that
may take it is ready now (every proxy in backoff or held by a suspected outage
of the pool, §7.3, F169; a persona cooling or not warmed up) is refused
`no_persona` with `retry_at`, and a job waits it out (F107): the moment the
first backoff of such a persona's proxy ends, else a minute on when nobody
knows (a warm-up, a proxy held by a suspected outage). A backoff can last an
hour, and a job was looked at every minute of it (F156). A persona that is
still to be made counts here as one that is not ready: a live proxy that
carries one has none yet (a first start, a sidecar that is away, a persona just
retired), and `personas.mix` and the proxy's country let it be one that may
take the work (F659). Where neither could, the refusal has no `retry_at`, and a
job's page fails. A persona that is not ready counts beside those that are
ready, too: where none of them may start for longer than the work waits (a
cooling, a cap, the night), and that one is known to be back sooner, the work
waits for it or is told that moment (F537). The persona manager
stores a persona whose proxy is in backoff as `cooling` with `proxy_backoff`,
and that persona counts as one that waits for the end of its proxy's backoff,
as a ready persona on such a proxy does (QA round three, flows-02: a cooling
persona had no such moment, and every look was "a minute on" still); work no
persona could ever take is refused without one. A persona whose attempt failed
at its proxy leaves its visit and, for 5 minutes or until an attempt of it is
answered, is set aside for another persona that could start before those 5
minutes end; one cooling after a block, at its daily cap or asleep is no such
other, and the persona is taken, but one that sleeps itself is set aside for
another sleeper (F619). Work that waits for another looks again when
the 5 minutes end (F108). A healthy probe of the proxy does not end them
(§7.4). Score = country preference match (+3) + no visit to this domain in the
last hour (+2) + low load (+1) + previous `ok` on this domain (+1); an awake
persona is always taken before a sleeping one (`active_hours: prefer`); after a
block, never the blocked persona's /24 while another is eligible and minus 2
for its ASN. Ties seeded. After a block the rule and the score run over every
eligible persona that could take the retry once its pause of §8.3 is over, not
only over the one whose pause ended first: each persona's pause is its own, at
its own pace, and the first one ready used to be taken whatever its address
(F168). A tie among the best is drawn from the retry's own seed, and the
planner waits for the pause of the one drawn (at least 2 s, median 6 s, p95 20
s, scaled by that persona's pace) and no longer: a persona in the middle of an
attempt, cooling, at its cap or asleep is not waited for, and when only the
blocked persona's /24 is left its neighbour takes the retry. A visitor of the
domain in the blocked /24 does not take the retry while another can.

### 8.3 Retry policy

`max_retries` default 2 (3 attempts). Retryable outcomes: `rate_limited`,
`challenge_failed`, `captcha`, `forbidden`, `soft_block`, `provider_error`,
`timeout`. Each retry after a refusal or a browser block uses a different
persona, after a seeded pause (shifted log-normal, at least 2 s, median
6 s, p95 20 s, scaled by the persona's factor). At level 0 a block (403,
429, a captcha, a challenge, a soft block) is reported at once and never
retried from another address; a network failure, a timeout or a 5xx is
tried again from the same exit after the same pause at the middle pace.
**A `POST` is sent once** (F628): where its request gives no `max_retries` it
has none, at level 0 and at level 1, whatever the site's policy says; a number
given, also in a batch's `defaults`, is obeyed as it is. What a `POST` does at
its site is done again by the next, and nobody can tell from a timeout whether
the first arrived. Before any of it is sent Kage writes down that it is about
to be (`requests.acted_at`, in one statement that also makes sure that no other
worker of its job has), and one it cannot write that of is not sent. One whose
end nobody wrote (a killed server, a lost database) counts as an attempt when
its job is taken up again (several in a row as one), and is not sent again
without a retry left. Where a
`GET` would have been tried again, the result keeps the outcome that stopped it
and has the reason `post_not_repeated`; the attempt keeps its own reason. Kage's
HTTP client does not send it again by itself either, not even after the site
turned it away unread (`REFUSED_STREAM`, `GOAWAY`; §9). A `307` and a `308`
are the site's word and repeat it (§9).
Cooldown = `Cooldowns::resolve(outcome, class)` × confidence, at least
5 min, ±10 % seeded per persona. Non-retryable: `ssrf_denied`,
4xx other than 403/429 (returned as `ok` with the
status). Not retried either, though a `provider_error`, is an attempt whose
page or flow the sidecar answered with more than Kage reads of an answer
(`answer_too_large`, §10, "How much of a page is read"; F304). Three 5xx or timeouts in a row from one domain pause it for 30 s,
doubling to 10 min (`scheduler.server_errors`), with no cooldown and no
breaker count. A synchronous fetch waits for the pause's end; where its wall
time ends first it is answered `202` and waits on as a job's page does (§8.4).
A job's page is put off until the pause's end, with the reason
`server_errors`, where that is later than it may wait in the scheduler
(§16.6). A page that is itself a 5xx is
its own site's, even when it then sent its tab on to an address that
never answered (F236); a flow's own `goto` that finds no answer is the
site's it went to, whatever page came before. An attempt that
failed before the site had a say counts nothing toward that row and ends
none: a proxy that could not be reached, did not answer, refused the
provider's credential (`407` with the `Proxy-Authenticate` a proxy that
asks sends, RFC 9110 §15.5.8) or may not be used is `provider_error` with
the reason `proxy_failed`, retried on another persona. A `407` of a plain
`http://` page without that header is the site's own answer, `ok` with
its status like any other 4xx (F143; levels 0 and 1, where Kage reads the
answer itself). A browser's plain
`http://` request that the forwarder had to close for want of the
persona's proxy fails in the browser as if the site did not answer
(`navigation_failed`, a timeout); the forwarder notes each connection whose
proxy failed by caller and by target host and port, and an attempt that got
no answer while that happened to its own page (its address, a redirect it
followed, where it ended) is the proxy's (F108). An attempt whose own time
is up before the forwarder gives the proxy up (a `timeout_ms` shorter than
`forwarder.connect_timeout`, or a plain `http://` page, whose silence the
forwarder never ends) is the proxy's too where the proxy had not taken the
connection. Where it had, and had said nothing, nobody can tell a silent proxy
from one that waits for a silent site: the attempt stays the site's `timeout`
and its persona is not set aside, and the proxy is probed all the same
(F569). A third party's
host on the page and a client that went away are never the proxy's. The pool is told, and
the proxy is probed at the health checker's next turn. A `5xx` to a
tunnel (`502`, `503`, `504`: a target the exit could not reach, a proxy
overloaded now) is the target's failed connection and never the proxy's:
the forwarder notes it by caller and by target host and port and logs it
at `info`, and an attempt its client reports as a failed tunnel or proxy
(Chrome's `ERR_TUNNEL_CONNECTION_FAILED`, the http client's failed
`CONNECT`) is `connection_failed` (`navigation_failed` for a browser's
page), the site's, with a server error's courtesy; the pool is not told.
So is a target the forwarder itself could not reach where there is no
proxy (under `egress.mode: direct`, or a plain client from the host's
own connection): no address of its name answered, or the name has none
where that is no refusal of the guard's (without
`security.resolve_on_host`). The client still gets the bare `403` (a
plain request no answer), and the forwarder notes and logs it as a
proxy's `5xx` (F246); the host's connection is no proxy and is never
reported to the pool.
Any other answer to a tunnel than a success, a `4xx` or a `5xx` (a
`3xx`, a `1xx`) is the proxy's own failure.
A proxy that answers a tunnel with a `4xx` other than `407` refuses the
target by its provider's policy (a blocklist), alike for every proxy of
that provider, and works; the forwarder notes the refusal by caller and by
target host and port, as it notes a failure, and logs it at `info` with
the proxy's id and the target's host. An attempt that got no answer from
the site while its own page's tunnel was refused so ended at the proxy's
refusal, whatever the browser named it (`proxy_failed`, a failed
navigation, a timeout): `provider_error` with the reason `proxy_refused`,
not retried, with nothing booked against the site (no cooldown, no
breaker count, no server-error pause) and nothing against the proxy (no
setting aside, no report to the pool) (F189). An attempt's own page is
every address its client asked for: on the http path a redirect hop it
failed on is one, and a level 0 hop to another site counts under the exit
it left by (§25), so a hop whose tunnel the proxy refused ends
`proxy_refused` at every level, as the same target asked for directly
does (QA round three, level0-01: it was `connection_failed`, retried and
booked as the site's server error). An attempt that got no
answer from the site while Kage's own forwarder refused a credential
naming its caller (§7.5) for its own page ended at the forwarder:
`provider_error` with the reason `forwarder_refused`, retried, nothing
against the site and nothing against the proxy, which was never asked;
before F211 such a page, with a tunnel of the persona to its target still
open, counted as the site's. Inside a tunnel
the site's answer is the site's and the proxy's `4xx` to the `CONNECT`
is the proxy's. A plain `http://` request has no such line: the proxy
relays the site's answer, and its own refusal of the target comes back the
same way, an error status with an empty body that the forwarder passes on
as it came; Kage cannot tell whose it was. Nor can it where the proxy took
such a request and the connection ended without an answer: the http path
calls that the site's (`connection_failed`, tried again, the pool not told),
and the next connection to a proxy that is down is `proxy_failed`. Where a
browser replaced such an empty error answer with its own page (§10.2), the attempt is
`provider_error` with the reason `navigation_failed`, keeps the status the
browser saw (in both engines since F204), and is nobody's block: no
cooldown, no breaker count, and like any failed navigation it counts
toward the server-error pause; an empty error answer is judged as an
answer only where it was read (the http path, a level 0 client). That
holds where the answer came over plain `http:` (the page's `final_url`,
the document whose status is kept). Over `https` only the site answers
inside the tunnel, so the status the browser saw stays the site's verdict:
a WAF's empty `403` is `forbidden`, as before F189, in both engines, and
any other empty `4xx` (a `404`, a `451`) is the site's `ok` with its
status, as at level 0 and as the same answer with a body: not retried,
nothing booked, no count toward the server-error pause; a flow's `goto`
that stopped there fails its step as the script's (`flow_step_failed`),
not retried (QA round three, browser-02: it was `navigation_failed`,
`connection_failed` in a flow, retried on another persona and counted
toward the pause). An empty `5xx` stays a failed navigation, and so does a
page of any status but `403` and `429` whose connection ended before all of
it came (§10.2): that is no empty answer (F621).
Circuit breaker
per domain: if `block_count_1h` over all personas ≥
`policy.breaker_threshold` (default 5), the domain is `paused` for
`policy.breaker_pause` (default 30 min); requests return `provider_error`
with `reason: domain_paused` immediately. The breaker is half-open: when
the pause ends one trial request goes through on one persona; success
closes it, a block reopens it with the pause doubled (at most 6 h) and a
success resets the length; a trial whose browser did not open, whose
client was not made or whose tunnel to an `https` page certainly went no
further than its proxy (§10.1 says when) goes back, and the next request is
the trial (F422, F439, F450, F459). A trial given back after its time
(`breaker_trial_timeout`) leaves the one another request has begun since
(F440). Whoever is refused beside a trial, in the very moment it is chosen
too, is told when its time is over (`retry_at`, F561). Servers that share a
database share the breaker: a request chosen as the trial that finds
another server's request to be it when it takes the trial does not leave,
and is refused `domain_paused` like any other (F451). The trial and the
page of the persona's day are booked in one transaction, and a request that
could not be booked does not leave (F460). A limit: a flow takes the
trials of its sites one after the other, in the order of their names, and
gives back those it has when the next one is another request's. A request
for one of them in that moment is refused `domain_paused` like any other,
or waits as a job's, with a `retry_at` up to `breaker_trial_timeout`
(10 min) away, though the trial is free again at once (F461). Blocks of
real work and
warm-up count; server errors, a passed challenge, an attempt at level 0
and self-tests never do;
the server-error pause counts every level. A request at level 0 waits for
the pause and nothing more (F126): it is refused `domain_paused` with the
pause's end as `retry_at` while the pause runs, and goes on once it has
run out, never being the trial and never waiting for one; before, a site
read only at level 0 stayed refused, with no `retry_at`, until some
request at level 2 or 3 came to be the trial.

### 8.4 Timeouts

Per attempt: `timeout_ms` default 60 000 for browser, 30 000 for http; hard
cap 300 000. On the browser path it is the time to **reach** the page (the
navigation, its waits, the challenge wait) and bounds nothing after it: how
long the persona stays is the patience drawn for the page and its dwell
(§10.4, F44), and the attempt is waited for as long as those three and a
margin of 30 s add up to, a bound of its own for every page. Before M10 the
scrolling shared `timeout_ms`, and every page longer than that was left at
the same instant: 56.0 s after it was asked for, six times of six, in both
browsers. Sync `/v1/fetch` total wall time default 180 s, after which the
request, unless it was refused before because nobody may read for it
within that time (`no_persona`, §8.2, F285), is carried on as a job and
`202` returned with the job id: a batch
of one item under the request's own id (`origin: sync_overflow`), held by
the server that accepted the fetch while it runs. From then on the fetch
waits where a job waits (a paused site, a persona that sleeps, the
bandwidth term) instead of ending with an error: its work in the
scheduler's queue is a job's (its priority and the five minutes a job's
page waits there for its persona), so that when nobody may read it within
that time its job is `paused` with the reason and the moment (F130), and a
server that stops
gives the job back: after a restart the job worker takes the request up
again under the same id, with the attempts that were made in its record
and counted against its retries. The job of a session's fetch is in that
session (`session_id`): the session's persona makes it and no other, and once
the session has ended it fails with `session_not_found` when it is taken up
again (F514). A fetch at level 0 that holds the caller's `Cookie` or
`Authorization` does not wait so: Kage keeps no credential, so where a job's
page would be put off it ends at once with the reason it would have waited for
and, where that is known, the moment (`retry_at`), and its caller sends it
again (F536). The result is at `GET /v1/results/{id}`
either way (F35). The job's cancel reaches the fetch at once: what waits
for a persona is taken out of the scheduler's queue and the request ends
`provider_error` with the reason `cancelled`; an attempt under way is
finished (F109). A caller that hangs up within the wall time does the
same to its fetch: what waits for a persona or its site leaves the queue,
and the request ends `provider_error` with the reason `cancelled`, or, where
it had made an attempt, with what that one ended with; the
page that is being fetched is finished and kept (F128). Nothing is asked of
a site for a fetch nobody waits for. Once the wall time is out the fetch
is the job's: a caller that hangs up while its job is being written
changes nothing of it, so that a fetch is always either the caller's or
one job's, begun once and ended once (QA round three's flows-03).

---

## 9. HTTP path (wreq)

- **Clients.** `kage-http` builds one `wreq::Client` per (proxy, profile,
  claimed OS) from a wreq-util profile, with that proxy (`Proxy::all` with
  credentials) as its only route, HTTP/2 preferred and HTTP/3 disabled.
  wreq's redirect handling, cookie store and default-header merge are off:
  kage-http does all three itself. A client is asked for with a
  profile name, an OS and a `ProxyEndpoint`; the persona manager asks with
  the persona (`kage_persona::identity::http_spec`) and
  passes its exact `User-Agent` and `sec-ch-ua` through the identity
  override, which API callers cannot reach. A Firefox profile that claims
  Linux is refused without that override, because wreq-util's own value
  names a distribution.
- **Headers.** wreq-util supplies TLS, the HTTP/2 settings and the base
  values (`User-Agent`, client hints, `Accept`, `Accept-Encoding`);
  kage-http owns the complete ordered header list. One table per browser
  family (Chrome, Firefox) and request kind (document, style, script, image)
  fixes the names and their order. On HTTP/2 they go out in lower case, on
  HTTP/1.1 in the browser's spelling with `Connection: keep-alive`. A plain
  `http://` origin is treated as the browser treats it: no client hints, no
  fetch metadata, `Accept-Encoding: gzip, deflate`. `Accept-Language` is
  written in the family's own format from the client's language list
  (the persona's; `en-US, en` for a client without one).
- **A `POST` of a page or of its script** has its length and its type where
  Chrome 155 and Firefox 156 were captured putting them, over HTTP/2 and
  HTTP/1.1 (F663, F667; `tests/fixtures/fingerprints/browser/`): of a form with a
  field, of one without, and of a `fetch()` and an `XMLHttpRequest` without a
  body. One without a body says `Content-Length: 0`, in a script's request of
  Firefox near its end. A navigation with `POST` is a form's: without a body it
  is that of a form without fields, so that it names the page's `Origin` and
  has the `Content-Type` `application/x-www-form-urlencoded` unless the caller
  gives another. Level 0 says `Content-Length: 0` as well and adds no more.
- **Caller headers** are checked against a denylist, and a denied header is
  a typed error that names it, never a silent drop. Denied: `User-Agent`,
  `Accept-Language`, `Accept-Encoding`, `Cookie`, `Authorization` (a
  credential of the caller's own is sent at level 0 only, D50), `Origin`,
  every `Sec-*` (so `Sec-CH-*` and `Sec-Fetch-*`), every `Proxy-*` and
  `Access-Control-Request-*`, `Upgrade-Insecure-Requests`, `Priority`,
  `Host`, `Cookie2`, `Set-Cookie`, `Accept-Charset`, `Date`, and the
  connection and framing headers (§16.4 names them). An allowed header takes
  the slot the browser family gives it; a name the tables do not know goes
  just before `cookie`. At most 64 here; the API takes 32 (§16.4). When a
  redirect leads to another origin, only headers known to carry no credential go on (`Accept`,
  `Cache-Control`, `Content-Language`, `Content-Type`, `DNT`, `Pragma`,
  `Range`, `X-Requested-With`; the `Referer` by its own policy); every
  other name could be one and is dropped for the rest of the chain, also
  where it leads back. Level 0 has a rule of its own (§16.4).
- **Fetch metadata.** A typed navigation sends `Dest: document`, `Mode:
  navigate`, `Site: none`, `User: ?1`. A request with a `Referer` sends
  `Site: same-origin`, `same-site` or `cross-site`, schemeful and decided by
  the Public Suffix List; over a redirect chain the furthest hop decides.
  The `Referer` that goes out follows `strict-origin-when-cross-origin`. A
  request is a navigation (GET, HEAD or POST), one of the subresource
  kinds below, or a script's request.
- **A script's request** (`request_kind: fetch | xhr` of the API, F6): a
  `fetch()` or an `XMLHttpRequest` goes out as Chrome 155 and Firefox 152
  and 156 were captured sending one (`tests/fixtures/fingerprints/browser/`): its
  own header order, `Dest: empty`, `Mode: cors`, the `Accept` of a script
  (`*/*`), Chrome's `Priority: u=1, i`, Firefox's `u=4` for a fetch and
  none for an XHR, no `Upgrade-Insecure-Requests` and no `Sec-Fetch-User`.
  It names the page that makes it as its `Referer`, which the caller must
  give: Kage never invents the page. `Origin` goes out when the method is
  not GET or HEAD or the target is another origin, and is `null` after a
  redirect chain that crossed origins twice. Cookies go to the page's own
  origin only (credentials `same-origin`, the default of `fetch()`); a
  chain that left that origin carries none from there on, not even back
  home, and its `Referer` then names no more than the origin.
  No subresources are emulated after a script's request.
- **The headers a script sets** go where the pinned Camoufox was captured
  putting them (F32; `tests/fixtures/http-preflight/`, recorded by
  `scripts/capture-browser-preflight.sh`): in the order they were given,
  at a place that differs between a `fetch()`, an XHR and a request a
  redirect caused, for `GET`, `HEAD` and `POST` alike. The browser's own
  changes come with them:
  `Accept-Encoding: identity` beside a `Range`; `Pragma` and
  `Cache-Control: no-cache` beside a conditional header of a `fetch()`;
  and an XHR's `Content-Type` that names another charset is rewritten to
  UTF-8. A `POST` that a 301, 302 or 303 turns into a `GET` leaves the
  headers of its body behind; any other request keeps what it had. The
  capture has each header with a place of its own by itself for every
  method, also after a 302, 303 and 307 within one origin, a part of them
  after a 301, a 308 and to another origin, and some pairs; other
  combinations go out by the same order. Refused is what the capture does not settle: `DNT`,
  the `X-HTTP-Method` family, and an XHR's foreign charset beside another
  parameter or without a body. An API request carries its headers as a map
  without an order, so they go out sorted by name. Chrome orders the headers
  a script sets by a hash of their names, and no capture says where an
  unknown one goes: of Chrome only `Referer`, `Accept` and `Content-Type`
  are taken.
- **The preflight** (F32). Where Firefox asks another origin first, so does
  the http path: an `OPTIONS` without cookies, on the connection the
  request then uses, with the captured headers in their order. A browser
  asks when a header is not on the Fetch standard's safelist or its value
  is not; the methods Kage sends never need asking. The answer has to be a
  2xx that names the page's origin or `*` and every such header or `*`;
  otherwise the attempt ends `provider_error`, reason `cors_refused`, not
  retried, and the request is not sent. The same ends a chain whose
  redirect, from another origin, does not let the page's origin read it.
  What the classifier sees in such an answer goes first: a rate limit, a
  vendor's challenge or block in its headers and a server error are what
  they would be on the request itself. A 403 that names no vendor is the
  refusal: many servers answer so to an origin they do not serve.
  Only the final answer is given to the caller whatever it permits. An
  answer is remembered per page origin and address for its
  `Access-Control-Max-Age` (5 seconds without one, a day at most), for 100
  addresses, in memory and as long as the client lives, as Firefox does.
  The one difference from the browser is D50's: a header that could be a
  credential does not follow a redirect to another origin, and the
  preflight there does not name it. A preflight is refused
  (`preflight_required`) for Chrome, whose preflight was not captured. It
  is no hop, and its time and connection count in the fetch's. A refusal is
  not remembered, and its body is not read; that of an answer that permits is
  read, so that the request goes out on the same connection.
- **Mixed content** (F32). A script on an `https` page gets nothing of
  plain `http` in Firefox, with a preflight or without one, on its own
  host or another, and nothing is upgraded: the request is refused before
  anything is sent (`mixed_content`), and a redirect that leads there ends
  the attempt `cors_refused` before the hop is asked for. A navigation is
  not a script's request: its downgrade is followed (below).
- **One connection.** A request that follows a preflight or a redirect of
  its own origin waits for the HTTP/1.1 connection the one before it left,
  up to a second or half of `http.connect_timeout`, instead of opening
  another at once. The body of that answer, which nobody wants, is read as
  long at most, at level 0 too: a browser goes on once it has the headers,
  and a body that never ends must not take the request's time (F567).
- **Redirects** are followed by kage-http, at most `http.max_redirects`
  (default 10), every hop through the redirect chain of the SSRF guard
  (§19), which names the hop it refuses and records an `https` to `http`
  downgrade: the hop is followed, as a browser follows it, and kage's log
  says so at `info` ("a redirect of the http path downgraded https to
  http", with the hop's number and the hosts on either side, never the
  addresses; the persona's client and the plain client of level 0 alike;
  QA round three's level0-05). One more ends the attempt `provider_error`, reason
  `too_many_redirects`, not retried, at every level: a browser's chain
  that the check after the navigation finds too long ends the same way,
  nothing of it kept (F181). A flow's page is counted as a fetch's is, from
  the first address that redirected, and an address no redirect led to (a
  script moved the page) is judged but not counted (F570). A redirect to the
  page's own address counts as any other, and a chain the browser itself
  follows no further, at about twenty, is too long whatever the limit is. An
  answer the browser shows as the page (a `300`, a `305`, in Chrome a
  redirect with an empty `Location`) is no redirect.
  A `Location` that is no UTF-8 (an old site's
  Latin-1) is asked for by its own bytes (`%FC`), as both browsers do. 301,
  302 and 303 turn a `POST` into a `GET`
  without its body and the headers that describe one (`Content-Type`,
  `Content-Encoding`, `Content-Language`, `Content-Location`); any other
  request, and every one at 307 and 308, goes on as it was, at level 0 as
  at level 1 (F358). Host names are resolved
  by the proxy; under `security.resolve_on_host` (§19) Kage also resolves
  every hop on the host before it is asked for, with the persona's client
  and the plain client of level 0 alike, and refuses a hop with any address
  in a denied range or with none, a name the host cannot look up counting
  as one with none. Without the setting no resolver is injected
  (`HopResolver`) and nothing is looked up from the host. At level 0 a
  hop to another site is asked for from that site's own plain exit, never
  from the first site's (§25, F166). Before any hop is asked for, the
  request's own rules are asked too (`kage_http::HopRules`): a crawl's
  `deny` patterns (§13), and at level 1 whether the persona is the scout
  of the hop's site (§14). A hop they refuse is not asked for (F53).
  Only a 301, 302, 303, 307 or 308 with a `Location` is followed: any other
  answer (a 300, a 304 nobody asked for), and one of these without a
  `Location` or with an empty one, is the page. The `Location` is read
  without the blanks around it and against the address that sent it, and of
  two the first counts. `final_url` has no fragment here; a browser's has. A
  redirect whose own body breaks off is followed all the same.
- **A kept connection** the site closed or sent away (`GOAWAY`) since: the
  next request goes out on a new one, and the caller sees nothing of it. So
  does one the site turned away unread (`REFUSED_STREAM`, `GOAWAY`) once it was
  under way, but for a `POST`: that ends its attempt (§8.3, F628).
- **Cookies.** One jar per persona (§6.4; per proxy for a client without a persona), with
  the rules browsers apply (RFC 6265bis): `SameSite` with `Lax` as the
  default, `Secure`, the prefixes `__Secure-`, `__Host-`, `__Http-` and
  `__Host-Http-` (F448: the last two ask for `Secure` and `HttpOnly`, and the
  last also for what `__Host-` does), no cookie for a public suffix, no replacing a `Secure` cookie from an insecure origin, 400
  days at most, 180 cookies per site and 3000 in all. The jar is stored in
  Postgres (`http_cookies`, one row per cookie), loaded when the proxy's
  first client is built and saved after every fetch that changed it. Each
  may take 10 s (F359), the default of `database.connect_timeout`, which
  itself bounds only the wait for a connection; a statement already sent
  goes on in Postgres until it ends or reaches the store's limit (§18). A load that takes longer fails the attempt as a database that
  cannot be reached does (`store_unavailable`, §10.1). Jars load one after
  another, and the time the store left one unanswered, a cancelled one
  included, is taken off the 10 s of who waited meanwhile (F365). A save that takes longer is given up, and
  what changed goes with the next one. A
  retired or unknown proxy has no jar. A cookie whose domain, path and
  name have more than 2600 bytes together is kept in memory only: no index
  entry holds them, so a restart forgets it and what level 1 changed of it
  (F319). Session cookies are stored too and
  dropped when the jar was idle for `http.session_cookie_idle` (default
  12 h).

  Where the two browsers read a `Set-Cookie` header differently, a persona's
  jar reads it as its own browser does (measured in Chrome 155 and Firefox
  156). A text without `=` is a value without a name in Chrome, which sends
  `x` back, and a name without a value in Firefox, which sends `x=`; which
  cookie it replaces or ends follows from that. Firefox takes no cookie
  without a name (`=x`). Chrome takes one, but not where the value holds a
  `=` or begins with the prefix `__Secure-`, `__Host-` or `__Http-` (F429).
  Only spaces and tabs around a name or a value, an attribute's too (F454),
  are no part of it. A tab
  inside one stays in Firefox, which sends it back and refuses one in a path;
  Chrome refuses the whole header, for a tab inside an attribute as well, and
  an older cookie of that name stays (F430). A client without a persona takes
  a text without `=` as a value and keeps a tab in a name or a value.
  Firefox reads more dates in `Expires` than RFC 6265 names, which Chrome
  and a client without a persona keep to: one without a time or without its
  seconds, one of numbers alone (`01/31/2026`), and a time zone counts. Of
  two such attributes it takes the last, whether that is a date or not. So a
  cookie ended with such a date is gone in a Firefox persona's jar and stays
  in another. A year before 1601 is long ago for all of them (F550).

  Cookies go out with the longest path first, then in the order they came in.
  One that was gone, deleted or run out, and is set again is a new one. One
  that is set again while it is there keeps its place, in Chrome only where
  its value is the same (F447).
- **Capture.** Status, final URL, HTTP version, response headers, the
  decoded body up to `http.max_body_bytes` (default 10 MB; a request may
  ask for less, never for more, and the limit is the same at every level:
  a browser's document is judged by what the operator's limit lets in, at
  most the sidecar contract's 100 MB, and cut to the request's after the
  verdict, F88, §12, QA round three extract-07; a flag says when it was
  cut: `truncated` of the result and of its attempt, at every level,
  where a browser's document cut at the limit counts as its body, F122;
  a cut that falls inside a character ends the text at the last whole
  one, at every level, never at a replacement character, QA round three's
  extract-08),
  its content codings undone as a browser undoes them, at levels 0 and 1
  alike (F643): their names in any case, `x-gzip` as `gzip`, several of
  them, in one `Content-Encoding` or more, from the last back to the first,
  `deflate` with zlib's header or without, and of `gzip` the first member
  only; `Content-Encoding` and `Content-Length` are then not among the
  headers, but for the answer to a `HEAD`, which has no body to undo. The
  limit counts the bytes undone. A body with a coding Kage does
  not know (or with more than five) stays as it came, with its headers. A
  body that ends before the length its answer gave failed, on HTTP/2 too,
  where a stream may be reset without an error (F642). A known limit: an
  answer of HTTP/2 that gave no length and is reset so is taken for whole;
  every hop, and timing per phase: `connect_ms` (TCP to the
  proxy plus the CONNECT tunnel), `tls_ms`, `ttfb_ms`, `total_ms`. `dns_ms`
  is always null because the proxy resolves, and a request on a reused
  connection has neither `connect_ms` nor `tls_ms`. An attempt that failed
  without an answer has no phases, at any level, and its `total_ms` is the
  time it took until it failed (F552). The health probe (§7.4)
  uses the same client and records both per proxy.
- **A body as text** (`kage_http::charset`, F100, F160, F172, F212). The http
  path reads a body in the encoding a browser takes for it, so that levels
  0 and 1 read what levels 2 and 3 read: a byte order mark first, which
  wins over any declaration; then the `charset` of `Content-Type`, read as
  an Encoding Standard label (`latin1` and `us-ascii` are windows-1252,
  `sjis` is Shift_JIS), of several lines the last that names a media type
  and in it the first `charset`, which declares nothing when no encoding
  has that name (F567); then, for HTML or a body that does not say what it
  is, the `<meta charset>` or `<meta http-equiv="content-type">` that
  Chrome's scan for it finds: the markup is read token by token as the HTML
  tokenizer reads it, so a `<meta>` inside a comment, a script (its escaped
  states included), a style, a title, a text area or another tag's
  attribute is none, the first one that names an encoding the Encoding
  Standard knows counts (a UTF-16 label there means UTF-8), and the scan
  goes on past the first 1024 bytes while the document's head lasts (it
  ends at a start tag, or an end tag, of an element a head does not hold),
  as a browser honours a late `<meta>` there; for XML, the `encoding` of
  its declaration, and for HTML whose `<meta>` declares nothing too, as both
  browsers honour one there (F567); then what a browser's detector guesses for the bytes:
  Firefox's own detector (chardetng), told the site's top-level domain and
  never allowed to answer UTF-8, as neither browser takes an undeclared
  page from the web for UTF-8. An undeclared page in Shift_JIS, GBK,
  EUC-KR, windows-1251 or another legacy encoding is read in it, and an
  undeclared UTF-8 page reads as the mojibake both browsers show (QA round
  two's http-05). XML that declares nothing is UTF-8; JSON is UTF-8. A
  header that says otherwise than the bytes is believed, as a browser
  believes it; bytes that are not valid in the chosen encoding are
  replaced. The classifier, the extraction, the links and text a crawl
  reads and `raw_body` all read that text; the bytes are stored as they
  came (`artifacts.raw_body`). A link's path is always UTF-8,
  percent-encoded, and its query is written in the document's encoding (a
  UTF-16 document's in UTF-8, a character the encoding lacks as
  `%26%23…%3B`), as the URL standard has it and both browsers ask for it
  (F161; `kage_core::urlnorm::join_in`). A tree a browser serialized (the
  DOM of levels 2 and 3) carries no encoding of its own: its links are the
  browser's, or read as UTF-8. A sitemap is read in the encoding of its
  byte order mark, its `Content-Type` or its XML declaration, else UTF-8
  (§13). A cut `<meta>` declares nothing, as in a browser. A body with no
  `Content-Type` is text when it begins as markup does, has a byte order
  mark or is UTF-8 (MIME sniffing); `raw_body` is null for other bytes,
  and for a body a Firefox persona's browser does not hand over because it
  is too large once unpacked (§16.5).
  Where the two browsers differ, level 0 follows one of them: a `<meta>`
  inside `<noscript>` counts in Chrome's scan (it runs with scripting off)
  and not in Firefox's, and level 0 reads as Chrome; Chrome's tokenizer
  decodes a character reference in a `<meta>` attribute
  (`charset=&quot;shift_jis&quot;` in a `content` is a quoted label) and
  the standard's prescan, which Firefox follows, does not: level 0 decodes
  them as Chrome does (F212); Chrome's own detector
  (CED) is not Firefox's, and where the two would name different encodings
  for an undeclared page level 0 reads it as Firefox does (both measured on
  Chrome 155 and Camoufox 156 in QA round two's world).
- **Trust.** The persona's clients, the plain client of level 0 and the
  health probe's clients (§7.4) trust the public certificate authorities
  wreq ships (Mozilla's) and, when the operator names a PEM file in
  `http.ca_file` (none by default, F191), the authorities in it too, so
  that an echo of the operator's own under that authority answers the
  probe (QA round three's level0-06); the proxy provider's API client adds
  the same file to its roots. It is for a private authority the operator's own sites
  live under (an intranet, a test world), never for a public authority's
  root someone else holds the key of: a root added there is trusted for
  every name (`docs/runbooks/levels-and-egress.md`). A certificate the
  client refuses (expired, the wrong name, an authority it does not trust)
  and a handshake the site breaks off are the site's answer: the proxy
  opened the tunnel, so the attempt is `connection_failed` with a server
  error's courtesy, never `proxy_failed` (F170; wreq reports a refused
  handshake as a connection error, and kage-http tells the two apart by the
  TLS library's own error).
- **Subresource emulation** (`http.fetch_subresources`, default off): after
  a `200` HTML document fetched with GET, up to `http.subresources.max`
  (default 12) stylesheets, scripts and preloads (`modulepreload` too) of the
  document's own site, never another site's, in document order, at most 6 in
  flight, starting 5 to 40 ms after the body arrived, then the stylesheets
  for another medium than the screen, then the favicon 100 to 600 ms after
  the last of them. The pauses come from a recorded seed. Each request
  carries its kind's `Sec-Fetch-Dest` and header table, and what its markup
  says of it: a module and an element with `crossorigin` ask with CORS (mode
  `cors`; to another origin the page's `Origin` and, but for
  `use-credentials`, no cookies either way; a redirect the page's origin may
  not read is not followed), and `Priority` follows the element, its
  `fetchpriority`, and whether the page waits for it. A `media` with a
  condition is taken to hold. The headers and their order, and the weight of
  each request over HTTP/2 (F493), are those captured from the pinned Camoufox
  (`tests/fixtures/http-assets/`, F489). An asset the client already
  holds fresh is not fetched again and a stale one is revalidated ("What a
  persona remembers of its assets" below). Bodies
  are read to the end and dropped (2 MB each, 8 MB per page), and the
  result waits for them, for 20 s at most; a failing
  asset never fails the fetch. The markup
  is read as decoded in the document's own encoding, and an asset's query
  is written in that encoding (F161). Each asset and each of its redirects
  passes the SSRF guard's URL check, and under `security.resolve_on_host`
  its name is resolved on the host and refused before it is asked for, as
  the page's own hops are (F148).
- **What a persona remembers of its assets** (F26). Of each asset the
  subresource emulation fetched, the client keeps the validators and the
  freshness, never the body. A persona's are stored in `http_assets`,
  read before the first page whose assets are wanted and saved after a
  fetch that changed them, so a restart is no cleared cache. For either a
  fetch waits 2 s at most and goes on without: what was not read is read
  before the next such page, and what was not saved goes with a later save.
  (The cookies are not spared so: a persona's client is not made without
  its jar, which has 10 s, above.) They are the persona's own, as its
  cookies are: no other persona is given them, and they go when it retires.
  At most 4096 assets and 2 MiB of text per persona, the oldest first; an
  address with a login in it, an address over 2048 bytes and a validator
  over 1024 stay in memory. Level 0 keeps nothing here, and no request for
  an asset carries a caller's header (D50). An address is never logged.
  When an asset is asked for again is Firefox's rule, captured from the
  pinned Camoufox (`tests/fixtures/http-cache/`): the lifetime is
  `max-age`, else `Expires` less `Date`, else a tenth of the time from
  `Last-Modified` to `Date`, a week at most; what has passed of it by
  `Date` and `Age` counts; `immutable` changes nothing; a `304` renews
  what it names, never the `ETag`, and one with another `Last-Modified`
  drops the entry, as any answer but a `200`, a `304` and a `410` does. A
  `410` takes the asset's place: it is not asked for again as long as the
  `410` says of itself, without end when it says nothing (its
  `Last-Modified` counts for nothing here), and then it is asked for
  plainly, whatever validators the `410` had. That holds for assets alone,
  never for the page the caller asked for. A response with `Vary` is used
  unasked only while every header it names is as its request carried it,
  the persona's cookies for the address included; else, and for `*`, `TE`
  and `Priority` always, it is asked for by its `ETag` alone. Stored of
  those headers is a digest keyed by the master key and the persona, never a
  value: under another master key such an entry is asked for again. Known
  not to be done as Firefox does it: a check under
  `stale-while-revalidate` is sent as any other, without the
  `Cache-Control: max-age=0` and the priority Firefox gives it; an asset's
  redirect is never remembered; a script answered with an error is asked
  for once, where Firefox asks a second time, and so is a stylesheet that
  is no longer fresh. A Chrome persona's rules are to be
  captured before it has an http path.
- **Fingerprint self-test.** kage-http contains its own echo (`kage echo
  serve`; compose profile `echo`, off by default, its healthcheck `kage echo
  healthcheck`). It terminates TLS and
  reports the JA4 of the ClientHello, the Akamai HTTP/2 string and the
  request headers in wire order: the HEADERS frame on HTTP/2, the raw lines
  on HTTP/1.1. The expected values per profile and OS are files in
  `tests/fixtures/fingerprints/`. `just ci` compares every mapped profile
  with them over loopback, so a pin bump that moves a fingerprint fails on
  that change. `kage selftest http --proxy <id> --profile <name>` makes the
  same comparison through a real proxy, against `selftest.http.echo_url`
  when set and else, on demand only, against the third-party echo
  `selftest.http.third_party_url`. Kage never contacts a third-party echo on
  a timer; the scheduled check of §7.4 uses the operator's
  own echo. See `docs/runbooks/fingerprint-echo.md`.
- The http path never executes JavaScript and never pretends to; a page that
  requires it will surface as a block or as `ok` with thin content, which
  the extractor flags (`extract.thin_content = true`) so policy can learn.

---

## 10. Browser sidecar

### 10.1 Service shape

Fastify server, `ENGINE=chromium|firefox`, listens on the compose network
only, requires `X-Kage-Sidecar-Token` (shared secret, at least 24
characters, compared in constant time) on every route, health and metrics
included: the container healthcheck sends it too. Up to
`SIDECAR_MAX_CONTEXTS` concurrent persona contexts per container (default
3; scale by running more containers). Each persona context uses its own
persistent profile directory (`launchPersistentContext` or engine
equivalent) and its own authenticated proxy. On chromium a persistent
profile is a browser process of its own, so a container runs one Chrome per
open context, each on its own X display.

Opening is idempotent per persona: the same request again answers with the
open context (`reused: true`; `false` under the same id where this open
replaced its browser, §10.6), a different request for a persona whose
context is open answers `context_conflict`, one context more than the cap
answers `context_limit`, and a second operation on a context that is busy
answers `context_busy`, as does an open while the browser the persona had
before still closes (§10.6). For Kage that refusal, and `context_conflict` from
a context another server opened (a kill and a restart, a hand-over), means
"the persona is still busy", never a failure of the request (QA round
three, flows-01, lock-01): an operation refused as busy waits for the
context to run nothing (Kage asks with `state/export` of an origin no page
can be on, without storage, once a second) for as long as the operation
itself may take, and is asked again (the cookies of the persona's http
path that go into the browser before the page included; an open is not
asked again, its attempt ends); an attempt
that still ends refused
either way asked the site nothing, spends no retry, is no page of the persona's day on the
site and gives a breaker's trial back, up to three such attempts per
request, after which they count as failures. So does an attempt whose
persona's proxy (either path, F366, by the attempt itself or by the
forwarder, §7.5) or cookie jar (the http path) could
not be read because the database could not be reached
(`store_unavailable`, which asked the site nothing; review of #98). Where a
redirect or a flow had led it on before the database went away, it did ask:
it is a page of the day. A job's
page is not failed by the browsers a server before left open, its persona's
(`context_conflict`) or those that take every place of the sidecar
(`context_limit`): when three of its attempts met one, or no other persona is
left to ask, it waits (`no_persona`) a minute for each attempt that met one so
far, ten at most, and is taken up again; a sidecar closes a browser nobody uses
after `SIDECAR_CONTEXT_IDLE_MS` (two minutes unless set, six in the shipped
compose file; F523). After `context_busy` and
`store_unavailable` the persona takes the next attempt, which waits
again; after `context_conflict`, which a second open answers the same at
once, the next attempt goes to another persona. A context still busy at the fourth
such attempt runs something that may not end soon (the sidecar refuses
to close a busy context): its persona is held from other work as after a
flow's cancel (§16.6), until the context runs nothing or the attempt's
time and the browser's grace (20 s) have passed. An attempt that fails
before its browser is open for any other reason (the browser or its
display does not start, the sidecar is full or cannot be reached, the
persona's proxy cannot be used) is a failure as any other: it spends a
retry, which another persona makes, and in a session the session's own.
The site was asked nothing all the same, so the attempt is no page of the
persona's day on the site, a breaker's trial goes back, and a visit it was
to begin is none, except in a session, whose persona keeps its seat
unless its proxy cannot be used: that ends its visits (F108). What
stays is that it failed, for the choice of the next visitor (§8.2). A flow
whose browser did not open ran no step, and may be run (F422). An attempt
at level 1 that fails before its client is made is booked the same way
(F439): the persona's proxy cannot be used, it has lost its http path, or
its cookies cannot be read for another reason than a store that cannot be
reached. So is one, at any of the levels 1 to 3, that is `proxy_failed`
as the tunnel to its own `https` page went no further than its proxy: the
proxy answered it with `407` (F450), could not be connected to, or may no
longer be used (F459). The forwarder sees each of them itself, so the site
was certainly asked nothing by that tunnel. At level 1 it must be the
client's only request, with no other tunnel of the persona to that target
open meanwhile. A browser opens connections of its own accord: no other of
the persona's may be open when the attempt ends, on its way to the proxy
included, nor any have closed while it ran, to whatever host; only those the
proxy was asked nothing on, and tunnels it answered with `407`, may have. A
flow gives back the turn on each of its sites by the same rule, which its
first page alone can meet. Any other `proxy_failed` counts as before: a
proxy that does not answer does not say what it did, and the `407` of a
plain `http://` page may be the site's own; for such a page no
`proxy_failed` gives anything back. Requests and responses are validated
against the contract in both directions; errors are `{code, message}` with
the stable codes of the contract.

### 10.2 Contract (v1)

OpenAPI is emitted from zod schemas in `sidecar/packages/contract` and
checked into `sidecar/packages/contract/openapi.json`; `kage-browser`
generates Rust types from it at build time and a contract test fails if the
file and the Rust types drift.

Kage and its sidecars are released together and speak the same contract:
the version is compared as a whole, and no other one is taken, older or
newer. The client reads it (`contract_version` of `/v1/health`, before
anything else in that answer) and asks it again before each call that
begins something: a persona generated or upgraded, a context opened. A
sidecar that names another version is refused with a sentence that says
both, and nothing is asked of it but its metrics (§20), so that no visit is
tried and nothing leaves. One that fails its health check because a context
hangs (F103)
names no version, and is asked only where the last one it named was
Kage's. An attempt that met one ends `provider_error` with the reason
`other_contract`, and a persona of the other engine may take the next.

The server also asks each sidecar at its start and then once per
`personas.sweep_interval`, and says in the log when the version is not its
own: at the first such answer, when it comes back with another one, and
when it is Kage's again. `/readyz` lists such a sidecar in
`mismatched_sidecars` and does not count it as one that answers.

| Method and path | Purpose |
|---|---|
| `GET /v1/health` | engine, browser version, contexts in use, uptime |
| `GET /v1/metrics` | Prometheus |
| `POST /v1/personas/generate` | input: constraints; output: fingerprint JSON and summary |
| `POST /v1/personas/upgrade` | input: a stored fingerprint; output: the same persona moved to the engine's browser major (deterministic), its summary, and whether it changed (1.4.0) |
| `POST /v1/contexts` | open a persona context: persona id, fingerprint, proxy, locale, timezone, geolocation, screen, profile dir; returns context id |
| `DELETE /v1/contexts/{id}` | close, flush profile; `context_busy` while an operation runs on it, unless `end=true`: it then ends with its browser, for a server that stops (§16.6) |
| `POST /v1/contexts/{id}/navigate` | url, wait, behavior, capture → page result |
| `POST /v1/contexts/{id}/flow` | actions[] → NDJSON stream of step results, final page result; one line more, with a permit, when the flow is about to act for the first time (§10.5) |
| `POST /v1/contexts/{id}/flow/permit` | lets the flow that waits with this permit act, while the context is busy with it; says whether it was let, the same each time |
| `POST /v1/contexts/{id}/state/export` | cookies and storage for an origin |
| `POST /v1/contexts/{id}/state/import` | cookies for an origin |
| `POST /v1/contexts/{id}/selftest` | run the detection page set, return findings and score |

Page result: status and headers of the main navigation, final URL and
redirect chain (every hop with its `Location`), DOM HTML after settle, raw
main body, captured XHR/fetch responses (filtered by content-type and size),
console entries, timing, challenge signals (vendor scripts seen,
interstitial detected and whether it auto-resolved within
`challenge_wait_ms`), screenshots and PDFs as artifact references (sidecar
writes them below `sidecar/<id>/` of the artifacts directory, on a volume of
the sidecars' own that kage mounts there and that is all a sidecar sees of
the directory (`sidecar-files` in compose; the security review's V1), and
returns their paths, sizes and SHA-256). Kage takes such a file only as it
is described: below `sidecar/`, with a real path that stays there, a plain
file (no link at its last step, no pipe, device or directory), at most
128 MiB, of the size and the SHA-256 the sidecar named; anything else is
a warning in the log and no artifact. A file it does not take (of a page
that was refused, of an attempt that was made again, of a call that was
given up) is removed by the artifact retention job (§18) once it is an hour
old, and so is a directory there that has been empty for as long. A
sidecar that was taken over
cannot make Kage read a file of its own host into a result, since it does
not know the content of Kage's environment or secrets (security review
S1). Half a character pair, which a script can write into any text of a
page, is U+FFFD in what the sidecar answers of it: Kage reads no JSON that
holds one (F370). Only a cookie is never changed so: an export leaves it out
(§6.4). A navigation that fails is a page result too, with a typed `error`
(`timeout`, `navigation_failed`, `proxy_failed`, `aborted`) and whatever
was captured of its own page until then: where none came (an answer with
no page, a file, none in time, or too little of one for the browser to
show it), nothing is reported of the page a tab used again still shows
(an earlier load of the address that answered is taken for this one). A
page whose connection ends before all of it came (short of its
`Content-Length`, or chunks without the last one) is `navigation_failed`
in either engine, typed, clicked or a flow's, soon after the connection
ended: its status, head and address are the result's and no part of the
page is, as level 1 returns no part of such a body, and a step of a flow
that arrived there or waits there fails (F516: Firefox shows what came as
if it were whole and gave it as `ok`, and Chrome never ends the load and
gave `timeout` once the request's time was over). One case is left in
Firefox, which looks for the last chunk of a `2xx` only: an answer in chunks
of any other status that ends without it is the page as far as it came
(F621). And of a `2xx` with a length of which not one byte came Firefox drops
the head as well: such a load is `navigation_failed` too, and never the
proxy's failure, but with `status: null` and no headers, where Chrome's names
both (F646). Of an error answer with a length of which not one byte came Chrome
says what it says of an empty one, and it is taken for one there (below; F658).
An answer that says
neither how long it is nor comes in chunks ends with its connection: what
came is the page. Two answers are not told apart from whole ones: over HTTP/2
Chrome gives a page short of its length as `ok`, and in either engine so is a
page cut inside its `Content-Encoding` whose length is right (levels 0 and 1:
`connection_failed`). A connection that ended inside the head is
`navigation_failed` too. Firefox shows an empty page there, and so does
Chrome over plain `http`: how many bytes came is held against the head the
browser read, and the page fails where as many are missing as a break leaves
out. Where a head written in another way explains the number as well (lines
that end with a bare line feed, no space after the colon), and where more
came than Firefox shows (it joins repeated lines and leaves some out, one that
broke off in its name among them), nobody can tell: the load did not fail, and
the page is judged as any empty one is (§8.3; F612). A
navigation the browser broke off because the site's answer holds no page
is no failure (F116, F120): a `204` or `205`
(the tab stays on what it showed, and nothing of that is returned) is
`ok` with its status, as at level 0, typed (a flow's `goto` included) or
clicked, and its `final_url` is the answer's address, not the page the tab
still shows: a click so answered, a redirect before it included, ends its
wait at once and was come to by the link (crawl-02); a flow's `goto` so
answered is a step that went where it was sent, and the flow goes on (QA
round four, b85-01: the step failed `aborted` in both engines). A `304`
to a typed address the browser kept no page for (a server that answers
`304` to a request that asked for no revalidation), a redirect before it
included and a flow's `goto` too, is `ok` with its status as well:
Chrome breaks the load off as at a `204` and its engine reports the
wire's `304` and its fields, which its debugger heard, at the 304's
address, and Camoufox shows it, so both are `ok` with the site's `304`,
and no address of it went unanswered (QA round three, class-02: Chrome's
was `provider_error`, `aborted`, with no status; QA round four, b85-01:
behind a redirect Chrome's was `provider_error`, `aborted`, status `302`
at `about:blank`, and a flow's `goto` failed). A file the browser saved
and showed nothing of (a typed address answered with
`Content-Disposition: attachment`, or a click with no entry report and no
status) is `ok` with the reason `download`, at the address that answered
with it, and no page. Its body is the file, in both engines (F225, the
owner's decision): `download` names it and `raw_body` holds it, whether
the document or the raw body was asked for, and it is kept as the
`raw_body` artifact. The bytes are read from the browser's own download, in
the directory the driver has it save files into, under the id the driver
drew: the site is asked once, by the browser, as when a person saves the
file. A file longer than `max_body_bytes` is cut there and marked
`truncated`: the sidecar is told the request's limit for it by itself
(`max_file_bytes`) where it is asked for more of a document, to judge it
(§12, F88). One that has not come whole when the request's time is over
fails the load as `timeout`, and one that breaks off as
`navigation_failed`, as levels 0 and 1 fail with a body they did not get in
time (`timeout`) or to its end (`connection_failed`): no part of it is
returned. Either engine says so soon after the
file broke off, not at the end of the request's time (F389). Firefox's own
message is what tells, known by the whole window being greyed out (what a
page brings up, such as the choice of an app for a `mailto:` link, greys out
the page alone). So there it stays `timeout` while another file is under
way, and in a tab where an earlier file left that message. A file that began
in a tab which is gone is no other one (F581). When the browser
gives a file up, and what becomes of the others a page has it save, is in
§10.5. A request
that asked for neither the document nor the raw body (`capture.file:
false`) gets the file's name and waits for none of it. The file's name is the site's words: it is shown without
control characters and never used as a path. A file Chrome holds back for
the person to allow (it may over plain `http`) never begins: `missing`
says `download_held`. A flow returns no file: its `goto` to one fails the step,
as a load that is broken off, and what a click in it saves is removed as
it ends. Where such a file breaks off, Firefox shows a message in front of
the page: the persona closes it as it does the window to choose a file in,
as the step that asked for the file ends or before the next that acts or
prints, after a look drawn as its look at an empty tab is (§10.5), with
Escape. The flow goes on then. The page hears its `focus` and that key let
go, and no key go down (F390). One closing goes on at a time, whichever of the two
it is of. A visit has the message closed in the same way, where it has a file window
closed (§10.5), before the mouse comes over the page it came to (F724) and
before each turn of the wheel down it (F477); an entry has it closed before its click, not before it scrolls to the link. Where the message
stays, or the visit's time ends, the visit goes on behind it (F476).
The classifier judges the answer's head, never the
file's bytes. Neither is tried again by another
persona, and the persona keeps visiting.

**What a result lacks (F266).** A page that was reached may still lack a
part the request asked for. `missing` names each with a stable reason:
`no_document` (a file or no content came, or a flow's tab has no page yet, so
there is no document to read, picture or print, F633), `unreadable` (a picture the browser could not draw at
all among them), `not_kept` (the browser no longer held the
body, it is too large to be read, or the part could not be stored, F673,
below), `print_unavailable` (a flow's final
PDF the browser could not print, or a page's whose print waited for an
image that did not come, F345, that kept the keys of the print, or that went
as it was printed, F445), `timeout` (the request's time was over before the
body was read) and `download_held` (a file, above).
A navigation that failed lists none: its error says why. An empty `4xx`
over `https` that the browser replaced with its own page (below) is the
site's answer, so all that was asked for is `no_document` there (F615).
`extract` is named where it is null because the document could not be read:
with the reason the sidecar gives for `dom_html`, or as `unreadable` where
the reading failed inside Kage. An `extract` that is null because the answer
has no HTML document (§14) is not missing. A crawl's page names it for the
same reasons whether or not the crawl asked for `extract`: its links and its
text are read from that document (§13). A picture that was cut and a PDF
made without an option are there, so `missing` names neither;
`capture_notes` does (below).
Where the artifacts volume is full or cannot be written, the page stays what
it was and the log says why (F673). `missing` names each part that could not
be stored as `not_kept`, for a fetch, a job's page and a flow's capture, and
`xhr` where it was the body of a script's answer. The answer to a fetch that
still has the text of the document or the body does not list it; the result
read later does. Such a page is not kept in the response cache (§15).

A browser shows a page of its own in place of an error answer with an
empty body (an empty `403`, as a provider's proxy refuses a plain
`http://` target it will not carry, or as a site may answer). Chrome
fails the load at once (`ERR_HTTP_RESPONSE_CODE_FAILURE`) and its
`chrome-error://` page names nothing of the answer, which only its
debugger heard (`Network.responseReceivedExtraInfo`, and
`Network.responseReceived` where it announced a document); Firefox has
seen the answer, shows `about:neterror?e=httpErrorPage` under the address and never
fires `load`. The engine ends the navigation as soon as the tab's document
is the browser's page (it looks at `document.documentURI` once an error
answer to the document arrived) instead of at `timeout_ms`, and the page
result is `navigation_failed` with nothing of the browser's page and no
headers kept; its `status` is the one the browser saw: where Firefox's
error page names that very document, and where Chrome's debugger heard
the error answer of the main frame's latest document request at the
address the tab was sent to (F204),
else `null`. That holds however the answer says that it is empty: by
`Content-Length: 0` (Firefox calls such a request failed, and the page did not
break off all the same: F658), in chunks with only the last one, or by neither.
A flow's `goto` fails its step there the same way. So does
a load whose page sent the tab on before its `load` (a script, a form
that submits itself) to an address where nothing answered, as Kage's
forwarder closes a plain request it refuses: Firefox shows its own page
there and fires no `load` either, and the engine looks at the document
once the tab was sent on from a page that answered, so the navigation
ends there in a fraction of a second, `navigation_failed` where the tab
was sent (F200). Over plain `http://` whose answer it was
is unknown, so it is nobody's block; over `https` the status the browser saw
is the site's verdict (§8.3, F189): a block for a `403` or `429`, `ok` with
its status for any other `4xx` (QA round three, browser-02).

Nor does a browser save a file that came with an error, or show it: a `4xx`
with `Content-Disposition: attachment`, or of a type the browser does not show
(`application/octet-stream`). Each browser has a name of its own for that
failure, and the engine one for both: `navigation_failed` with the status and
"the browser saves no file that came with an error", in a flow as well. That
is the site's answer, over plain `http://` too, as one with a page in it is:
`ok` with its status, a block for a `403` or `429` (§8.3), with `no_document`
for what was asked of it. One that names no file has to say its length: where
it does not, or says that it is empty, it may be a proxy's, and is judged as
any other empty error answer (F704).

A page that opens an app's link (`tel:`, `zoommtg:`) before its own `load`
does not fire one after it, driven or not (F290). Chrome stops reading the
page, drops the scripts it still waits for and calls it `complete` at once,
though images it asked for still come; Firefox loads all of it and leaves the
page `interactive`. The engine takes such a page for loaded once it has been
so for 3 s: in Chrome after the browser announced the link, in Firefox, whose
driver tells nothing of it, while nothing the page asked for is on its way.
Its `load_ms` is `null`, and in Chrome an image that takes longer may be
missing. Where the page goes on to a web page within these 3 s, as one does
where no app opened, that page is waited for and is the result; one that goes
on later is itself the result. A page that is only slow is waited for as
before: what it waits for is on its way. Still ended at `timeout_ms` are a
Firefox page that keeps asking for something, so that no 3 s pass without a
request open, and one there that a service worker serves (its driver tells of
what the worker holds back only once that has answered). A page that went to
the app by an address that redirects there counts as loaded in the same way
(F690).

Captures must not change what the page experiences. Bodies come from
network events, never from request interception; the DOM is read in an
isolated world. A capture a page can notice is opt-in per request, off by
default, and named in `side_effects`: a full-page screenshot (`resize`)
and a PDF (`beforeprint`, `afterprint`). A page is drawn as it is: nothing
is written into it to hide a text cursor, and one that blinks may be in a
screenshot (F354).

A picture the browser cannot draw is no failure of the page (F333), and one
that Chrome itself refuses is no other (F634). Of a
page larger than the browser draws, a full-page screenshot holds the first
part, from the top left corner. Firefox draws at most 32,767 pixels a side
and 472,907,776 in all; the first part has at most 32,767 a side and
48,000,000 in all. Chrome draws at most 16,384 pixels a side, and past them
something else than the page, without a word (F578): Kage asks it for no more
than that, 16,383 for a WebP, and 48,000,000 in all. A picture or a PDF
that comes as an empty file is one not taken.
Firefox's driver draws no picture while a font of the page is on its way, and
one that never answers would hold it for ever: 15 s after the picture was
asked for it is one not taken, and the page stays `ok` (F702). A page that
answers nothing by then is one that hangs, as before.
`capture_notes` of the page result names the capture, what came of
it (`cut`, `not_taken` where there is no file, which `missing` lists too,
`options_ignored` where the browser cannot follow an option) and why;
`error` stays null. (A navigation that failed and still has a picture to
speak of says so here alone.) A flow step's capture carries its own notes, and
names its own `side_effects` (F583); an `extract` step that asks for `console`
has the page's log up to there (F610).

Reading a page grants it nothing. Both drivers mark an evaluation as a
user gesture (patchright sends `userGesture: true`; the Juggler of the
Camoufox 152 build called `setHandlingUserInput` and
`notifyUserGestureActivation`), and M5 measured the result: a page nobody
touched read `navigator.userActivation` as active from its first read on,
and Chrome let an `AudioContext` run. Since M5.1:

- On chromium every read the engine makes of a page (title, text, DOM,
  selector waits, storage, the element boxes and page metrics of the
  behavior engine) is evaluated over the engine's own debugger session
  with `Runtime.evaluate`, in an isolated world of its own and without the
  gesture flag. The world is marked by a script registered for every new
  document, and every expression checks the mark and the top frame first,
  because an execution context id is reused by the next renderer process.
  The driver keeps the launch, navigation, network events, and the input
  of `human: false` steps. Its `goBack` is asked to wait for the commit
  only, and neither its wait for a load state after a restore from the
  cache nor its `waitForURL` is used: both hang there (F21). `back` and
  `wait_for url` look at the address and at `document.readyState`
  themselves.
- On firefox the pinned 156 build has upstream's fix natively (Camoufox
  pull request 779): an evaluation lifts the popup blocker through
  `driverPopupsAllowed` and grants no activation. M5.1 had backported it
  into the 152 build (ADR 0010, superseded by ADR 0011).
- The coherence probe compares `navigator.userActivation` with the trusted
  input events it received: `automation.user_activation` is a hard failure
  when the page is or has been active without an event that grants
  activation, unless it was reached from a page of its own origin (Chrome
  carries activation over a same-origin link click).
  `probe.complete` is a hard failure when the probe page left out a value
  the page of this version sends, `null` where the browser has none: a copy
  of the page nobody updated, whose checks did not run.
  `automation.audio_autoplay` warns for sound that may start by itself
  under the same conditions: an `AudioContext` that runs, or a browser
  that answers `allowed` to `navigator.getAutoplayPolicy()`. The engine parity suite asserts all of it on an
  untouched page at `load`, 300 ms and 4 s later, with the captures taken.

On chromium the console capture
is the browser's log domain (network and security messages); `console.*`
calls and uncaught errors are not captured, because reading them needs
`Runtime.enable`, and the result says which source was used
(`console_capture`).

The post-hoc SSRF check of the redirect chain (§19) runs in
`kage-browser` on the reported chain, with `kage-core`'s functions; a
denied hop is reported as `ssrf_denied` and the captures are dropped.

`state/export` and `state/import` speak the fields of an `http_cookies`
row (§6.4), so a cookie moves between the http path and a browser without
translation. An imported cookie whose expiry is past deletes the browser's,
as a response that sets one does; `expired` says that the browser still
holds it. `selftest` takes its page list from the request and defaults
to the sidecar's own pages (the coherence probe and the fingerprint echo);
third-party detection pages are loaded only when a request names them
(§7.4).

`navigate` takes an optional `behavior` object (§10.4): a seed, an entry
strategy, a scroll depth, where the dwell time comes from, and whether an
idle hand wanders. Without it a navigation sends no input at all. The
page result then carries `behavior`: the seed that was used (the
request's, or one the sidecar drew), the id of the persona's motor
profile, what the entry did, and counts of what was sent. `flow` answers
with NDJSON: one `step` line per finished step as it finishes, then one
`final` line with the page as the flow left it. What refuses a flow
before its first step is an ordinary error answer; a flow that breaks
after lines were sent ends without its final line.

The contract is at 2.1.1; what each version added is in the
changelog. Beside what §10.4 and §10.5 say of a visit and a flow:

- **What kind of visit** (`behavior.mode`, §25): `human`, the default, or
  `still`, a visit that sends no input at all, arrives typed and dwells the
  fixed `dwell_ms`. A request for a still one that names anything only a hand
  does is refused.
- **What a page result says of its documents:** `documents`,
  `documents_truncated` and `documents_unanswered`, the places of those no
  answer came for (§14), and `unanswered_url`, where a page sent the tab and
  nothing answered.
- **The tab a navigation runs in** (`tab`): an opaque name only Kage gives,
  to a crawl's pages. A navigation that names the tab the context's open tab
  was last used under goes on in it; one that names another, or none, and
  every flow and self-test, starts in a fresh tab (§10.5).
- **What is kept of a page's body** (`max_body_bytes` of a navigation and of
  a flow): the operator's, or the job's where a step captures a page or the
  body is kept as it was sent (§12).
- **A file the browser saved:** `download` and `missing` of a page result;
  `capture.file` of a navigation, whether a file is waited for, and its
  `max_file_bytes`, the most taken of one.
- **A screenshot or PDF that is not as asked:** `capture_notes`, above.
- **What draws the device of a Firefox persona** (`generator` of a generate
  request, §10.3).
- **An export and an import** name every host a web address can have: an IPv6
  address, in its brackets there and as a cookie's `domain`, and a name with
  an underscore, which the proxy's address may have too
  (`forwarder.advertise`; an IPv6 address there is refused, since the pinned
  Firefox finds no proxy at one) (F368). Their cookies have an order (§6.4).
- **A self-test's page report** says how many times its page was loaded
  (`attempts`: 2 when the first navigation failed and the page was loaded
  once more after a pause, F95). A report that judged nothing says `passed:
  false` (F77, §7.4). `like_headless_warn` of a `creepjs` page is the share
  above which its "like headless" is a warning. The shipped configuration
  loads CreepJS on demand only (`third_party_pages`).

Every change of the contract moves its version, and no change has to stay
readable for an older sidecar or server: the two work together only with the
same version. `just contract-check` fails when the committed document is not
what the schemas emit, and when a release has another document of the same
version (F558): the first change after a release moves the version, and a
change of a description counts, since it says what a field means.

### 10.3 Engines

**chromium.** patchright driving real Chrome stable, installed in the image
at a pinned version and started by its path (what `channel: "chrome"`
resolves to) through a wrapper that sets the persona's CPU affinity.
Headful, one Xvfb display per context sized from the persona's screen, no
viewport override, Chrome's sandbox on. A display is the context's once
the X server whose lock holds its number is the context's own and answers
a client; a number another process's server took first is passed over
(F80: two pools on one host that picked the same number shared a display). The persona is made by launch
parameters: the display, `TZ`, `--lang` and `LANG` (with a UTF-8 locale of
that name, without which Chrome writes no name of a file but in ASCII;
F546), and two preferences
merged into the profile before launch (`intl.accept_languages`, and
`webrtc.ip_handling_policy = disable_non_proxied_udp` so that no UDP
leaves outside the proxy); WebGL comes from Mesa llvmpipe through ANGLE, or
from a GPU of the host when one is mapped in (`SIDECAR_GL`). Proxy with
credentials via context options and the bypass rule `<-loopback>`, so that
loopback targets leave through the proxy as well (§19). No HTTP/3.

The fingerprint is generated with fingerprint-generator from a 64-hex seed
(its randomness replaced by a seeded generator for the duration of the
call, so the same seed gives the same document) and persisted as a small
versioned document: generator and seed, claimed OS, the screen and CPU
count drawn, and the list of values that belong to the host and not to the
persona. The browser version is always read from the installed Chrome, never
from the generator. Nothing is injected into a page.

Rules from patchright's guidance, kept by tests: no custom UA through
Playwright options, no `addInitScript` and no request interception from
application code, no `Runtime.enable`-dependent APIs.

Chrome is started with the switches Kage names and no other default of
the driver's (ADR 0014): of patchright's defaults only those the driver,
the hand or the container needs, or that no page can see and Kage gains
by, are kept (`--no-first-run`, `--no-default-browser-check`, the three
that keep dialogs off the page, `--disable-breakpad`,
`--disable-dev-shm-usage`, `--password-store=basic`, the two of the
captures, `--disable-background-networking` and
`--disable-blink-features=AutomationControlled`); Kage adds `--test-type`
(no startup bar over the page, measured to change nothing a page reads) and
`--hide-crash-restore-bubble` (no "Restore pages?" over it, F580),
and keeps `MediaRouter`, `DialMediaRouteProvider` and `OptimizationHints`
off. After a browser that did not end by itself, Chrome therefore drops the
session cookies nobody used for seven days a minute after the next start, as
after any other end. Everything else is Chrome's default: third-party storage is
partitioned, an `http` address of a public host is tried over https first
and falls back by itself (Chrome's internal `307` from the https address is
then the one hop of the chain), PaintHolding, Translate and the timer
throttling of a hidden tab are on; only its offers to translate a page
and to save a password, and the bubble of a finished download, are off, by
the settings a person has in the profile (F585, F635). A unit test checks the driver's own
default list against the two lists, and an integration test the browser
process's command line. The known tells that remain (the built-in AI APIs
`unavailable`, no variations seed and no `X-Client-Data` for Google, WebGL
from llvmpipe past Chrome's blocklist) are in
`docs/runbooks/engine-chromium.md`.

**firefox.** Camoufox at a pinned build (`v156.0.1-beta.39`, Firefox
156.0.1, fetched by URL and checksum, never by a launcher's own download;
the engine refuses any other build and any other `omni.ja`, ADR 0011), driven through its own playwright-core, one browser per
context on its own Xvfb display, started through a wrapper that sets the
persona's CPU affinity. The fingerprint is generated from a 64-hex seed
with the parts of camoufox-js (the real-device generator under the seeded
swap, the mapping to the browser's configuration, the font list and a
graphics card of the claimed system drawn from the launcher's table, one
that fits the drawn processor, F303) and
persisted as the complete browser configuration; opening is a pure launch
plan from that document. The plan sends the build only what it reads: the
keys its `properties.json` declares `removed` are left out, and
`navigator.doNotTrack` and `navigator.globalPrivacyControl` are never
applied (the generator draws them, and a stock Firefox sends neither
signal unless its user turns it on). The window is sized as the pinned
build can show it (`shownWindow`, engine-firefox; F298, F302; owner
decision, 2026-12-23), and one that would cover the whole screen ends above
the claimed system's taskbar, as a maximised one does (owner decision,
2026-12-27). It begins at the left edge of the screen, and the window of a
macOS persona below the menu bar, 25 px from the top (owner decision,
2026-12-28): the persona's display moves a window there that comes up
higher, except while it has the whole screen. The build is sent no place, so
every window, one that a page opened included, says where it is itself. The
driver moves a window that opens behind the menu bar below it too, so that
the page that opened it without a place reads it in the very next line as it
stays (ADR 0021, owner decision, 2026-12-28); the plan's preference
`kage.menu_bar` tells it the height, and is left out where there is no menu
bar. A Windows persona whose device was drawn with a touch screen has the ten
points of one, of which Firefox 156 shows a page 5 (`shownTouch`; F62, owner
decision, 2026-12-24). All of this holds for every persona from its next
start; its document keeps what was recorded. The
plan's preferences reach the build at startup through `CAMOU_PREFS` and
through the driver: the persona's Firefox UI locale
(`intl.locale.requested`, from a table per country checked against the
build's locales, so that `Intl` and the browser's own messages speak the
persona's language), WebGPU where Firefox 156 has it (Windows, and macOS
claims whose graphics card is Apple's), and the memory cache and
compression dictionaries as in stock. The launcher's `launchOptions` is not
called: it is not reproducible, points fontconfig at a directory the pinned
build does not have, and depends on ua-parser-js (ADR 0008). Language, time
zone and position come from the open request (`geoip` is never used),
`humanize` stays off (the shared behavior engine drives input), no addon
is loaded, and autoplay is Firefox's own default (the 156 build ships it;
the engine sets it as well, so that a build that allows autoplay, as the
152 build did and a page reads with `navigator.getAutoplayPolicy()`, is
still answered as Firefox answers). The persona's fontconfig
file is the build's own for the claimed system with an absolute font
directory and, for Windows and macOS claims, hinting off. The proxy with
credentials goes through the driver's option; loopback is sent through it
(`network.proxy.allow_hijacking_localhost`), and WebRTC gathers nothing
that would leave around it (`media.peerconnection.ice.proxy_only_if_behind_proxy`).
The same captures as chromium, with three differences that the contract
names or the runbook explains: the console holds the page's own calls, a
full-page screenshot has no side effect and may be larger (§10.2), and a PDF
is printed with the keyboard shortcut into a file. Its page is the paper a new Firefox prints
on with "Save to PDF" (F340): US Letter where the persona claims Windows or
macOS, whatever its country, and on Linux US Letter or A4 by the country of
its locale. It is upright, with backgrounds, and carries Firefox's own
header and footer; `capture_notes` says so where `format` (A4 by default),
`landscape` or `print_background` asked for something else.

**A second generator (F63, ADR 0019).** A generate request may name
`generator: camoufox` (Firefox claiming Windows only). The
device is then drawn from the model of Camoufox's own launcher (npm
`camoufox`, three of its modules, never its entry point), with a font list and
speech voices of the persona's own. Up to twenty devices are drawn from the
persona's seed; the first that passes every check is taken as it was recorded,
and the document says which draw it was. Written new are only the values ADR
0019 lists, which Firefox 156 answers otherwise than the recorded Firefox; no
other value is repaired. When all are refused, or for a screen the generator
has no devices for, the answer is `invalid_request` with the checks and how
often each refused, and never a device of the other generator. The model is in
the image, checked file by file against its pinned checksums when it is
loaded: at start with `SIDECAR_FIREFOX_GENERATOR=camoufox`, which the engine
does not survive without it, else at the first request that names the
generator. Nothing is downloaded while the sidecar runs.

**Fallback (risk R1).** If camoufox-js proves unstable, `engine-firefox` is
replaced by a Python package implementing the same contract with the
upstream `camoufox` launcher. The contract does not change.

### 10.4 Behavior engine (engine-core)

Input is sent through the mouse and keyboard of the context's own X
display (the XTEST extension), by one implementation for both engines, and
never through a driver: a driver's synthetic input is distinguishable (an
empty `pointerType` on Firefox, wheel jumps without the browser's own
delta and smooth scrolling, capitals without `Shift`, key holds equal to
the key interval). The display's keyboard layout is the persona's
(`setxkbmap` by locale), so `KeyboardEvent.code` relates to `key` as on
that country's keyboard. The locale's language and country decide it
together, then the country, then the language's main country: `fr-CA`
types on Canadian French (`ca(fr)`, QWERTY), `fr-CH`, `it-CH` and `fr-LU`
on the Swiss French layout (`ch(fr)`, `lb-LU` too), `de-CH` on Swiss
German, Spanish in Latin America and the US on `latam`, `pt-BR` on ABNT2,
Romanian on `ro`, the rest as the country's keyboards are sold (`de-AT`
on `at`, `en-CA` on `us`); `us` for anything unknown. A script in the
tag is skipped (`sr-Latn-RS` is Serbia's). The mapping follows Windows'
default keyboards (Microsoft's "Default Input Profiles (Input Locales)
in Windows", ADR 0015). Where Windows gives a locale another keyboard
than a Linux desktop does, a persona that claims Windows or macOS types
on Windows': Romanian on the standard layout (`ro(std)`, its letters on
keys, no AltGr); macOS follows Windows, unsourced. Up to F243
only the country or else the language decided (QA round four typing-03:
a Quebec persona typed on France's AZERTY). The layout is not stored with
the persona (ADR 0015): it follows the persona's locale and claimed
system at every context, as the locale follows its place (§6.3), and a
persona whose layout a fix changed types on the new one from its next
context on (owner decision, 2026-12-19).

Camoufox runs with the focus its own (`focusmanager.testmode` off, which
the build and Playwright turn on): with it on, Firefox never gave its
input method the focus and composed no dead key (the review of #115).
That alone is not enough: the display says that it has a desktop, so
Firefox leaves the focus of its windows to one, and a window that has it
only some time after it was shown composes no dead key either (measured).
The engine therefore watches the display from before the browser starts and
gives every window the keyboard focus as it is shown, the browser's first
one too, as a window manager does. The context knows the window of its
open tab: at the launch it is the one shown, and Juggler opens each fresh
tab as a window of its own, which is the one shown since it was asked for
(of the window before's size, where a page opened another meanwhile).
That window, not the largest, is raised and given the focus again after
every fresh tab, whenever a tab or window a page opened closes, and as
the persona goes back to its page (F184, F280), as a window manager does
for the window a person goes back to: a window that is just going, or a
second one a page opened, never takes it then, and a window a page opened
at its own size stays open behind the page (F271, F281). Where the open
tab's window went, the largest shown takes its place, and it is logged.
A window that opens has the display's focus as it is shown, and the open
tab's window has it again where one goes and no window has the focus: the
display is watched until the context closes, or until the browser failed to
start. Menus, lists, permission prompts and windows that ask for no focus
take none, as under a window manager. A dialog of the browser's own does,
and a flow's page that lost the focus to one (a colour to choose) is put in
front again, once no tab was reported for 1.5 s. While a modal one (a file to choose) is open,
the page's window has no focus, as in a stock Firefox, and no window has
the keys. The persona closes that one by hand and chooses no file: after a
look at it, as long as at an empty tab (§10.5), it is given the keys for an
Escape, and the page hears `cancel` and then `focus`, as of a person
(F292). A step that acts does so as it ends, or the next one before it
begins; one whose time that does not fit in fails, and so does one behind a
window that is there still after three times. A visit has it closed in the
same way: as its hand begins on the page that came, before a later click, key
or turn of the wheel, and before the page is captured; it goes on where the
window stays (F443). In Chrome the hand closes it the same way before the next
thing it does, on a visit too, and then looks again where it was going; a
visit's reading ends where it stays. Behind Chrome's print preview, which a
page opens with `window.print()`, the page draws nothing and may answer no
read. So the hand closes that one as it opens, also while a step only waits or
reads, after the same look and with the same key: the page hears `afterprint`
and that key let go, and nothing is printed. A read under way then has its ten
seconds anew. At most three are closed so within a step (F579). A fetch with
no hand closes none, and the next request has a tab of its own. A window the
page opened may print too, and holds the page up as long as it can reach it
(`window.opener`): the persona goes to that window, closes the preview there and
comes back. The preview of a tab that cannot reach the page is left open. Whose
a preview is Chrome says by its title, that of the tab; where two tabs have that
title, none of it is closed. A step whose page does not get the focus
back from another window fails, and a PDF's keys go out only once the page has
it (F282). From when
the display makes a window, before it is shown, a flow's hand presses no
key and no button until the open tab's window has the focus again and its
page says so (2 s for a window that is never shown; none for menus and
lists): Firefox gives keys to a window it is still building. A tab the
browser tells of counts as one, though it closes itself at once (F382). A
text then goes on from the first key the page was not given. How many it
was given is read from the browser's own count of the page's events, and
which from the field: with a key missing, the ones before it have to be
there. Where that cannot be told, or would make a wrong text, the step
fails. A display that cannot be watched is logged.
The open tab's window is raised just above the highest window a window
manager would focus, so that the browser's own menus and lists (a
`select`'s) stay above it.
None shown, a window that goes before it has the focus, or a display that
does not answer is logged and never fails a launch or a request: each of
these is bounded in time, the connection to the display included (0.5 s
for a focus, 2 s at the launch, 4 s for the watch to begin; a fresh tab's
window is waited for up to 1 s, after up to 0.5 s to list the windows
there before). With the focus real, the driver's `fill` and
`bringToFront` act on the X focus, no longer on Juggler's emulated one.
Since ADR 0021 Juggler no longer keeps every page focused and shown
whatever is true, and gives the page the focus as it puts its tab in front
(F282), so the page must have the focus a person's has:
the window the browser starts with has it in its address bar, and a page
loaded there never had it; the context's first page is therefore a tab
the driver opens, as every later one is, which has it in the page, and
the start's blank tab is closed. A page reads `document.hasFocus()` true
and `visible` from its first script, as one a person opened by its
address (parity).

Chrome's first page is such a tab, too (F64). Its driver has every page
read `document.hasFocus()` true, whatever has the keys, and the tab the
browser starts with keeps them in its address bar: a page loaded there
heard no key before a click. In both engines a flow's first `press`
reaches its page with no click before it (parity).

Firefox's bar that offers to open the tabs of the session before is never
shown (`browser.startup.couldRestoreSession.count` -1, as Firefox's own
remote agent sets it). Firefox shows it once, on the second start of a
profile with a session to restore, above the page, which was 50 pixels
lower on that start than on any other (F279). The page area is now a
stock Firefox's at the window's size on every start: the window less 85
pixels of tab strip and toolbar (measured over five starts of two
personas; the parity suite holds it over three).

A persona has a motor profile, drawn once from its seed
(`motor-profile-v1`, sixteen traits inside human bounds), so twenty
personas have twenty hands; a request has its own stream, from the
persona's seed and the request's seed, which the result records (the
sidecar's reply carries the profile's id too, `behavior.profile_id`). A replay from them holds on
the same sidecar version only: a change of the hand may move the draws
of a stream and keep the profile and its id (the review of #115 did, with
`motor-profile-v1`).

- Mouse: Bezier curves with overshoot and correction, variable velocity,
  micro-jitter, occasional idle wander; click after a short hover. A visit
  whose hand may wander moves it over each document it dwells on once, unless
  it moved there before, as a visit that scrolls does ahead of the wheel
  (F724). Either comes after a time drawn as a persona's thinking time is, and
  a dwell ends later only by what of that movement does not fit into it. On its
  way to something beside, above or below what it rests on, no further off
  than that is large, the pointer stays level with the one or the other, by a
  smaller bend of the same movement: a menu that opened under it stays open
  (F699). To a row further down, or up, in a menu that opened beside what it
  rests on, it goes along that first and then along the menu, in two
  movements: the menu is one that touches the element it is nested in, or that
  what opened it names (`aria-controls`). Everywhere else where a straight
  line leaves both, the movement is as ever.
- Scroll: wheel events in chunks with reading pauses proportional to visible
  text density, of the text a person sees: what a box cuts off, as the lines
  a list would have to be scrolled to, counts no more than what is outside
  the window (F630); sometimes scroll back up; reach `behavior.scroll_depth`, or
  stop when `behavior.patience_ms` is used up, whichever comes first. The
  result says how far down the document the page was and which of the two
  ended it (`depth`, `patience`, or `page` for a page that does not go
  further). The hand acts on a page once it draws (two animation frames,
  waited for at most 2 s, read where the page cannot see it): a browser
  hands a page its pointer moves and its wheel with its frames and loses
  the wheel turned while it draws none, which a new document on a slow
  machine does for half a second and more. A flick that moves nothing is
  turned once more after the page has drawn before the page counts as
  one that does not go further; where something else under the pointer
  takes the wheel (a list, a frame, a map), the pointer first goes to a
  place near by where the wheel scrolls the page. Where the document
  stands still and the page scrolls in a box that fills at least a third
  of its window, the wheel is turned over that box, and depth and result
  are the box's (F530). A visit only scrolls down: a page that opened
  further down, at a place its address names, is read on from there.
  Chrome holds a new page back until it has
  painted something, for about half a second at most, and drops the moves,
  presses and keys that come meanwhile; before those a step waits for the
  first paint, or for 0.65 s after the page loaded where it paints nothing,
  at most 2 s (F421). A `press` waits longer, in both browsers: a page
  whose stylesheet is on its way is blank and hears no key, so none is
  pressed before the page shows something, and a step whose time ends first
  fails with `the page showed nothing within … ms` (F555). After the wheel the hand goes to an
  element only once the page rests (asked after each time it draws, until
  two looks find it in the same place, at most about 3 s): a page glides
  to where a flick sent it, on a slow machine for longer than the hand's
  pause, and a link found while it glides is no longer under the pointer
  when the pointer gets there (F66). Kage draws the patience anew for every
  page from the attempt's seed (`browser.patience`: a shifted log-normal,
  floor 6 s, median 38 s, p95 110 s, redrawn above 4 min, scaled by the
  persona's pace) and sends it with every navigation it makes: a fetch,
  an item of a batch, a page of a crawl, a warm-up visit. With it, `timeout_ms` bounds reaching the page
  only and the dwell follows in full. Nobody's request sets it (F44): a
  consumer that needs the bottom of a tall page uses a flow's `scroll`
  step.
- Consent dialog (F89, D56, [ADR 0018](adr/0018-consent-dialogs-answered-by-hand.md)):
  where a navigation names `behavior.consent` (Kage does for a human
  visit at level 3 and a warm-up visit, where the policy directory
  recognises any dialog and the policy of any site does not say `consent:
  leave`),
  the persona looks for a consent dialog after the page loaded and any
  challenge was waited out, before its first scroll, and answers it by
  hand. What it answers is the setting of the site that shows the dialog
  (the host of the tab's document), whatever site the request asked for, a
  client redirect included (F313; owner, 2026-12-24: "The box belongs to
  the site that shows it, so its own setting applies."). Only the sidecar
  sees where a visit ends, so the request names the answer that holds
  elsewhere (`answer`) and every site with one of its own (`sites`, at most
  1000; the nearest domain counts); on a site that says `leave` nothing is
  looked for, and nothing is pressed in a document of another host than the
  one the persona looked at. The answer is a click of the persona's own
  hand: a thinking pause, the pointer's travel to the control and a press,
  through the same input and pacing as every click, from a stream of its
  own (`consent:<seed>`) so that the request's stream is not moved by it
  (the pointer's next path starts where the click left it). Never a
  script click, never a change to the document: the page
  is read from the isolated world only. The recognisers come with the
  request (`policies/consent-dialogs.yaml`, §17): per platform a marker,
  the dialog, an open shadow root's host, the refusing and the accepting
  controls and the settings layer; then a fallback by the words of the dialog's container and
  buttons (a button counts only if it submits no form and leads nowhere;
  a `dialog` element counts as a container only where its text says
  "cookie"; words that two buttons of one dialog say are neither's; a
  settings button alone is no dialog). A refusal of the fallback that is
  one word ("Decline") does not say what it refuses: it is pressed only
  where the text of its dialog says "cookie" and something in the dialog
  accepts, in the words of the file; else it is not pressed, the settings
  of its dialog stay closed, and a dialog with no other refusal is left
  (`no_control`, `layer` 1, unless another dialog is answered) (F332).
  The persona may go on to another dialog in view: it presses a refusal
  there, or opens the settings there unless the first dialog with an
  acceptance in view, or the first with a settings button beside one, has
  a refusal.
  A dialog and its controls are
  clicked only in the viewport, where the hand reaches them without a
  scroll: a notice further down the page is answered once the persona has
  scrolled to it, one that shows before its controls is looked at again
  between flicks, and the persona looks once more after its last turn of
  the wheel.
  A dialog a marker announces is looked for every 200 ms for a bound drawn
  between half and all of `look_ms` (0 shipped: no wait); one that shows
  only on scrolling is answered between two flicks. The look and the
  answer come out of the patience (its deadline starts before them);
  both bounds of a navigation add the look and 30 s for the answer. The
  control is the one for `answer` (`reject`, the default, or
  `accept`). Where the answer is `reject` and the first layer has no
  refusal, the persona opens the settings layer by hand and clicks its
  plain refusal (for the fallback, only words that refuse everything: a
  bare "Reject" there is often one purpose's), else its save where every
  choice the layer draws that is not disabled reads off (read again once
  the pointer rests on it); a refusal further down the first layer is
  waited for, not gone round by the settings;
  it never turns a choice, and with neither (or a layer that does not
  open within about two seconds) it leaves the dialog (`no_control`,
  `layer` 2; owner, 2026-12-21). No step of the answer starts after
  15 s of it; the report says what was done up to a page that goes on to
  another document mid-answer, and a look that cannot read the page after
  the click counts neither as gone nor as shown. A dialog with no control for the answer
  and no settings to open is left (`no_control`, `layer` 1); a hand that
  cannot come to rest on the control (something covers it) presses
  nothing (`not_on_control`); a dialog still shown after the press is
  reported `still_shown` and not pressed again. The result's
  `behavior.consent` says the outcome (`not_seen`, `answered` and those
  three), the platform (`text` for the fallback), the answer asked and
  pressed (a save with every choice off is `reject`) and the `layer` it
  ended on (1, 2, null when nothing showed). Where the click opens a tab,
  the persona looks at it and goes back to its page as in a flow (§10.5,
  F338): the same time, from the same stream of the request's seed. The
  tab is closed as the persona is back, and before the page is captured at
  the latest; where the page does not come back it is closed as well, and
  the visit goes on. Where the page goes on to another document on the
  answer, or while the persona reads on after it, that document is waited
  for (3 s at most, as `wait` says), and the hand comes to it as to any
  page: it draws, and the mouse moves over it before the wheel turns
  (F339). Where the answer starts a download the page stays, and the hand
  goes on from where it is (F375). The look and the wait are part of the answer's 30 s. The site keeps the answer in the persona's profile, so the
  next visit sees no dialog. Not seen: dialogs in frames and in closed
  shadow roots.
- Dwell: `behavior.dwell_ms` drawn from a log-normal (median 6 s, cap 45 s)
  unless the caller fixes it. The median (4.5 to 8.1 s) and the spread
  (sigma 0.45 to 0.85) are the persona's own for life: traits of its motor
  profile, drawn from its seed. Kage draws the dwell of every page it
  fetches from the attempt's seed and sends it as a fixed one
  (`kage_core::persona::dwell`, which repeats the engine's derivation of
  the two traits), because the site's `min_dwell` bounds it: a draw below
  the floor or above the cap is drawn again, never moved to it, so that no
  pile of pages is left after exactly the floor. Where one and a half times
  the floor is more than 4.5 s, the shortest median a persona may have,
  every persona's median moves up by the difference, so that each keeps
  one of its own, and the cap is at least three times the floor; a floor
  of up to 3 s moves nothing (F59: the engine's own draw knows no floor,
  and 19 of the first field round's 439 dwells were under the policy's
  2 s). A flow's dwells are the engine's draws above the same
  floor (§10.5). A warm-up visit (§6.1) still dwells as the engine draws,
  with no site's floor.
- Typing: per-key delay 60–220 ms (log-normal around the persona's
  median, drawn again while it falls outside its bounds, at most eight
  times, then the median: none piles up on a bound; F270, up to which it
  was clamped and a share of a fast or a slow hand's intervals were
  exactly 60 or 220 ms), occasional typo plus backspace when
  `behavior.typos` is on. A key is up before it goes down again: where the
  next character is on the key still held, on any of its levels (a doubled
  letter, a capital after its small letter, `%` after `5`, `@` after `q`
  with AltGr on the German layout), its press waits until 15 to 45 ms
  after the release, as a finger lifts the key first; a key pressed while
  it is down sends nothing on a real keyboard, and the display drops
  such a press (F202; QA round three, browser-06). The key is the
  one the persona's layout puts the character on, as the display's
  keyboard says. Only those presses move; the holds and every other
  interval are drawn as before. A typo's wrong key is one next to the key
  meant on the persona's own keyboard, on the same level (a capital's is
  a capital): the table of neighbours is the keys' (by key code), not the
  German letters' it was for every layout up to F244 (QA round four
  typing-04: on AZERTY a slip `y` for `s`); a German persona's typos are
  the ones they were, draw for draw, and a letter on a key the table does
  not have (`m` on AZERTY, `ö` in Germany) is typed without typos. A field
  that refuses the wrong key (digits only, or full) shows nothing of it, and
  then nothing is taken back: the hand looks whether the field changed before
  its `Backspace` (F532; up to it a right letter went). A key that is still
  down comes up in its time while a busy page is asked for that (F664). A line
  break is one `Enter`, `\r\n` too (typing-02: two). A capital lent a key
  (below) is lent its small letter's key, which carries both, and typed
  with `Shift`, as a hand types it (F244), also where the small letter has
  a key of its own (`Ç` on AZERTY: `ç` keeps its key, `Ç` is typed with
  Shift on a key lent both). `Shift` and `AltGr` are keys too: one that
  came up goes down again for a later character no sooner than 15 ms
  after its release (then 15 to 45 ms after it, and the character's key
  as long after the modifier as it would have been; F270: `A`, `b`, `C`
  pressed `Shift` again 5 to 15 ms after it came up), and the hand keeps
  that wait at the display where a release went out late. An accent the layout has only as a dead key
  (`^` and `` ` `` on the German layout, `~` on Portugal's) is that dead key
  and the space bar, as a typist there types it. A key pressed right
  after another of the hand's keys, with nothing between (a `select`'s
  arrows and its `Enter`, a key after a typed text), keeps a key interval
  from it, drawn as above; the same key tapped again comes 140 to 300 ms
  after the last press (log-normal around the persona's median key
  interval plus 70 ms, σ 0.15: one finger taps 3 to 7 times a second) and
  15 to 45 ms after the release; they followed one another with no gap up
  to F244. A key is the same with or without the modifiers either is
  pressed with (`Tab`, then `Shift+Tab`; `a`, then `A`), and any key two
  presses share, a modifier too (`Shift` of `A` and of `B`), goes down 15
  to 45 ms after it last came up, also from a text's last keys to a key
  after it (F270: they were two keys, and `Shift` went down again as it
  came up). A key after the mouse (a click, the wheel) comes 250 to 700 ms
  after it (log-normal around 330 to 560 ms by the persona's Fitts
  intercept, σ 0.25): the hand goes from the mouse to the keyboard; the
  first arrow of a `select` followed its click within milliseconds up to
  the review of #115. Both are drawn again while they fall outside their
  bounds (at most eight times, then the median), so that none piles up on
  a bound. These are drawn for every such key, after a key the gap and
  the release's wait, after the mouse the way to the keyboard (a text's
  after its plan, so the plan of a text is the one it was), so a flow's
  later draws moved with them; the profile (`motor-profile-v1`) is
  unchanged. Since F270 a key interval is drawn again while it falls
  outside its bounds (at most eight times, then the median, as above), and
  a modifier that would go down too soon
  after its release draws its wait: the plan of a text, and the draws of a
  flow after it, moved for a hand whose draws reach a bound or whose text
  has such a modifier; the profile and its id are unchanged.
- A letter the persona's layout has no key for but makes with a dead key
  (`é`, `è`, `ç`, `û` on the German layout) is typed as a person types it,
  the dead key and then the letter, two keystrokes with an interval between
  them, in both engines (QA round three, browser-07; Camoufox since the
  review of #115, before which it lent such a letter a key). Chrome sends
  what Chrome on a Linux desktop sends: both keys are `Process` (`keyCode`
  229); the dead key opens a composition that shows the accent
  (`compositionupdate` `´`, inserted as composition text), and the
  letter's key ends it with the letter (`compositionupdate` and
  `compositionend` `é`). Firefox sends what Firefox on Linux with GTK's
  input method sends: `Dead` for the dead key (`keyCode` 0), which opens a
  composition that shows the accent as Chrome's does; then the letter's
  key named as the plain letter (`e` on `KeyE`, `keyCode` 69,
  `isComposing` true, no `keypress`), which empties the composition and
  ends it (`compositionupdate` and `compositionend` with empty data), and the
  letter inserted as text (`insertText` `é`). That is measured (F228):
  stock Firefox 156.0.1 and the pinned Camoufox build, each started with
  nothing driving it and typed into with `xdotool` on the German, French
  and Canadian French layouts, gave these events alike, event for event,
  on Ubuntu 24.04's GTK (3.24.41) and on GTK 3.24.49 of the
  image's Debian 13; Kage's Firefox gives a page the same. The parity
  suite asserts every key press, composition and input event of each
  composition on the German layout in both engines (key releases are not
  in it), against these measured events for Firefox and against the
  events above for Chrome, which were not measured on a Chrome nothing
  drives; the fixture's input recorder hears composition events since
  F228. The accent a composition shows is GTK's simple input method's,
  the one the image's browsers use (no `GTK_IM_MODULE` is set; a desktop
  that sets one, such as IBus, can give other events). A persona
  that claims Windows or macOS would send `é` as the second key's `key`
  there (not measured here); that difference is left. A character no dead
  key makes (`ñ` on the German layout, `Ç` and `œ` on AZERTY, Cyrillic,
  emoji) is typed on a spare key lent to it before the text's first
  key: the keyboard's change and the time applications take to read it
  come before the plan starts, never out of a hold or a gap, and each
  such character has a key of its own, a capital its small letter's (F244,
  above). Only spare keys that a page hears
  with no `KeyboardEvent.code` are lent (others are `F13` to `F24`,
  `Lang5`, `IntlRo`, `IntlYen` to a page), so a page sees such a character
  with its own `key` and an empty `code`: no keyboard of the persona's
  country sends that, and it is the tell left. Lending a text's spare keys before it, and
  giving them back after it, announces a new keyboard to the display's
  clients (XKB's `NewKeyboardNotify`, asked for by a key code range the
  keyboard keeps): Chrome reads the display's key map at its first key
  and at such an announcement only, and until the input announced one
  (#105) a key lent after its first key on the display (a `select`'s
  arrows before, any text before) was named `"\u0000"` (QA round four
  typing-01). A text with more such characters than spare keys (twelve
  on the German layout) has the keys lent for it lent again while it is
  typed (F229). A key goes to the character needed soonest that has
  none, from a character that is not among the next ones needed (as
  many as the text has keys), once that key is up and has been up at
  least 60 ms, so that applications read its release with the symbol
  it had. A key another typing holds is never lent again. Lending a
  key again announces a new keyboard, and the character it went to is
  pressed no sooner than 60 ms after that: with the twelve keys a key is
  lent again about eleven such characters ahead of its press, and the
  press waits for nothing. A text with few keys of its own (another
  typing holds the spare keys) lends them again too close to their
  presses: such a press waits up to about 60 ms for its key, out of its
  hold. A text moves on only by the presses of the characters it needs
  next, so another typing's keys or a lone key move it on past none of
  its own. A character that finds no key of its own at its press is lent
  the one key at the press, as up to F229, which takes up to 60 ms out
  of its hold too. Lending that key
  announces a new keyboard too since #105; giving it back at the release
  does not, and it is lent again only once it has no symbol (the review
  of #115, as F252 for the text's keys). A display that refuses to lend
  a key again fails the press of the character it was for, rather than
  typing the key's old one. The plan of a text treats each lent
  character as a key of its own, whichever key it gets: how many spare
  keys are free depends on another typing's on their way back, and the
  plan's draws do not (the review of #115). Measured on the parity
  suite's text of twenty-five such letters (F229): up to F229, since
  #105, Chrome named the letters past the spare keys (no `"\u0000"`),
  but they were held 0 to 1 ms and came 0 to 13 ms after the key before
  them in both engines (before #105 Chrome named them `"\u0000"`, held
  1 to 51 ms, Camoufox 4 to 44 ms); since F229 every letter was held 67
  ms or more and came 61 to 180 ms after the key before it.
- Entry: a page is reached in one of two ways. Its address is typed: no
  `Referer`, `Sec-Fetch-Site: none`. Or, with an `entry`, the link to it
  is clicked on a page the persona has been reading (`entry.from_url`):
  on the page that is open, or after the persona went back to it with the
  keyboard, at most `max_backs` entries of its tab (the browser's own way
  back: no request when the browser kept the page); the report says how
  many (`backs`). Nothing is loaded to start from. A `Referer` is never
  forged: it is what the browser sends for the click. A tab that does not
  hold the page, or a page without the link, and the address is typed
  (`fell_back`); the report then says how many entries it had gone back
  only where it stood on the page and the page held no such link: not
  where its hand did not come to rest on the link and it did not click, for
  the page may have answered the hand with entries of its own. A page that
  shows an error or a wall is left alone, and nothing is typed after it
  (`blocked`). This is how a crawl reaches its next page (§13, F28); every
  other visit is typed.
  A link is clicked as a reader does (F48): only one a reader can see (as
  `capture.links` says it) that leads on in this tab (no `download`
  attribute, no other window), aimed at the largest of its boxes (a link
  over two lines is clicked on one of them), and not clicked when the
  pointer comes to rest on something that lies over it. The times of the
  result count from the click. A click the browser answers by saving a file is
  no page: the sidecar ends the click the moment the browser begins to save it
  (the driver's `download` event; in Chromium also the main frame's answer with
  `Content-Disposition: attachment`, which Chrome holds for the
  person over plain `http` without a download event), reports `aborted`
  with no entry report, nothing is typed after it, and the result is `ok`
  with the reason `download` (F120) and has the file (§10.2, F225): the one
  the link leads to, or the first the page saved in its place (a frame's,
  one a script made), at the address its bytes came from, which Kage checks
  as it does any (a file a script made has the link's). A click Chrome
  breaks off at a `304` it kept no page for has arrived, as at a `204`: its
  `304` is the result's, straight or behind a redirect (F260). A typed load that turns into a
  download ends the same way: one whose own address, behind its redirects,
  is answered with the file. Another download says nothing of the page that
  came, typed or clicked: one of a frame's, and one the page sends the tab
  to itself, before its load ended or after. The tab stays on that page, and
  the result is that page's: its status, document, data and captures. Sent
  away before its `load`, a page has none in either browser, which stop its
  loading: it has loaded once it says it is complete. Where the tab was sent
  to the file, `unanswered_url` names the file's address, though it was
  answered: nothing of it was shown. Not where the visit or a step of the
  flow failed: that is the page's failure and no business of the file's
  site (the reviews of #119).
  When the browser gives a file up (F225): the rule is of the owner's
  decision to return a file cut at `max_body_bytes`.
  - The file that answers the request is given up at `max_body_bytes`, when
    the request's time is over and when its caller leaves.
  - Any other goes on, as it does for a person who does not look, up to
    limits no request changes: 10 MB each (the default of
    `max_body_bytes`), and per context eight at once and 40 MB together
    (four of the longest), the oldest given up first. A caller who asks for
    the first 1000 bytes of a page does not make the browser drop another
    file after 1000. These are a frame's, one the page sends the tab to, one
    a flow saves, one of a request that asked for no body, and one of a tab
    the driver reports nothing of, which is found in the directory within
    about a second; nothing tells when that one is whole, so it goes once it
    has stood still for a minute.
  - Which file answered is told by the driver's id of it. A request is never
    answered with a file that began before it.
  - Giving a file up is the browser's own cancel; in Chrome a site sees the
    same of a click on Cancel in its list of downloads. Measured on Chrome
    155 and Camoufox 156 over TLS: over HTTP/1.1 the site
    sees its connection closed, over HTTP/2 `RST_STREAM` with `CANCEL` (8) on
    a connection that stays; the persona's next request to the site carries
    its cookies and is answered as ever, on a new connection (HTTP/1.1) or
    the same one (HTTP/2), and the same file asked for again is asked for
    whole, with no `Range`.
  - A file is removed as soon as it was read or given up, at the end of its
    request at the latest, and another as it ends. Each browser saves into a
    directory of its own, `/tmp/kage-downloads-<pid>-<8 hex digits>`, which
    goes with the browser, however that ended; what a killed sidecar left is
    removed when the next one starts. A browser that goes on with a file it
    was told to give up is replaced before its next request. Whether a file is saved, and what a
    page can see of it, is the browser's business as before.

  A page that answers the click itself (`history.pushState`, a
  client-routed site) asks for no document: the wait for one ends about
  1.5 s after the click, and the address is typed. On such a site every page
  costs a click and a typed load; this is known and not solved. Not seen
  as hidden: a link clipped by an ancestor's `overflow`; not found at all:
  links inside shadow roots.
- Links: with `capture.links` the result lists the links of the document
  to `http` and `https` addresses in document order, read in the isolated
  world like the document, each with `visible` (rendered, with a box, on
  the canvas of the document: not `display: none`, not `visibility:
  hidden`, not fully transparent, nor inside anything that is, nor moved
  off the page) and `furniture` (inside `nav`, `header`, `footer` or
  `aside`, or an element with the ARIA role of one). A link that is not
  visible is one nobody can click.
- All randomness seeded per persona and request for reproducibility in tests.
- The sidecar does nothing unless asked: a navigation without `behavior`
  is a bare page load. Kage's domain policy for a browser render MUST ask
  for human behavior (a human dwell, a scroll depth around 0.6 to 0.9,
  wander on); the scheduler and the API apply it (M7, M8).

### 10.5 Flow actions (v1 DSL)

`goto`, `click`, `type`, `press`, `scroll`, `wait_for` (selector | url |
network_idle | ms), `select`, `hover`, `back`, `extract` (capture point),
`screenshot`, `pdf`, `assert` (selector exists | text contains). Every
action has an optional `timeout_ms`. The actions a person does with the
mouse and the keys (`click`, `hover`, `type`, `press`, `scroll`, `select`,
`back`) have an optional `human: true|false` (default true); `goto` (an
address typed or a page loaded by the browser, nothing a client can
choose) and the five that only read (`wait_for`, `assert`, `extract`,
`screenshot`, `pdf`) have none, and refuse it (jobs-09).
`press` takes the keys a page hears. The API and the contract refuse those
the browser takes for itself, for the hand and for the driver: `F1`,
`F3`, `F6`, `F7`, `F10`, `F11`, `F12` and `ContextMenu`, whatever is
held with them, `Alt` with nothing after it (it opens the browser's
menu), and `Tab` with `Control` (it goes through its tabs). The hand
presses one key; a combination (`Control+A`) is the driver's, where
`ControlOrMeta` is Command for a Firefox persona with a Mac and Ctrl for
every other.
Each step reports success, duration and a capture when requested.

A human `click`, `hover`, `type` and `select` go to their element as a person
sees it (F526, F527). The hand goes to a part of it that shows in the window
and in every box around it that scrolls or cuts it off; it turns the wheel
over such a box, not the page, where that brings the element into it, and
brings the element out from under a bar that stays in the window. Where a list
on the way took the wheel, it moves off it, as for a `scroll` (F530), in such a
box as well. Where the list leaves no room beside it there, the hand
turns it to its end first, unless that is more than six windows away. Before the
button goes down it looks once more whether a press at the pointer is for the
element, and follows an element that moved meanwhile. A press is for the
element where the browser gives it to the element or to something inside it,
and where it does the same for a person who presses what they see: on another
part of the button, link or label the element is in, on a link or a field
nobody sees that lies over it to take its presses, or on the words drawn in an
empty field. A `hover` presses nothing: it is enough that the pointer is on
the element and that what lies there is drawn over it by its own card, as a
tint, or buttons that come with the pointer (F669). A card is the box around
both, no more than three times as large as the element and smaller than the
window. Where a box cuts off the middle of an element and no wheel brings it
into the box, the element shows by what is seen of it there: 24 pixels of its
height, or half of a lower one (F671). An element that is in the page but does
not show, or that something else lies over, is waited for until the step's
time is over, as one that is not there yet is. So is a control that is
`disabled`, but for a `hover` (F545); a link in the label of such a field is
none (F670). So is a link or a button that no press reaches, by a
`pointer-events: none` of its own or of what it is in, where what lies behind
it is no link and no control either and shows no hand (`cursor: pointer`): a
`hover` points at it all the same. The flow counts as having acted (D63, below) once the element has
a place on the page and takes a press, before the hand goes there. When the
time is over the step fails, nothing was pressed, and its error says why: `#go
is in the page but not shown`, `#go is covered by <div#banner>`, `#go lies out
of sight to the left` (or right), `#go did not stay where it was`, `#go is
disabled`, `#go takes no press: a press there goes to what lies behind it
(pointer-events: none)`. An element that slides away while the button is down,
as a link in a running line, was not clicked: the browser gives the click to
what is around it. Where the button went down on the element and came up
beside where that was by then, the hand goes to it again for as long as the
step has time for another try, and says `#go did not stay where it was` after
that (F700). The page is asked for this before the button goes down and
answers as it comes up, so a page that is slow to answer, or on its way to
another, neither hides a press that missed nor holds up one that hit (F736). A
page that went on by itself after a press that missed is not pressed again. One
that has asked for another page is given up to five seconds to say whether it
stays, as the answer may be no page, and so, at a `click` step, is one that is
only busy (F739). What a page
does with the press itself, as putting the element away or laying something
over it, is no reason to press again. Before, a step could say `ok` though its
element had not been pressed, and an element without a box failed the step
within a third of a second.

Chrome puts questions and windows of its own over a page that nothing tells
of, and that take the pointer there: whether a site may send messages or know
the place (F636), the window for a passkey (F637). So once the hand of a flow
came to its element in Chrome, for a `click`, a `hover`, a `type` or a
`select`, the look before the button goes down also asks whether the page
knows the pointer to be there. Where it does not for a second, the hand rests
for a short look and goes to the element once more, and where the page still
does not feel it, presses `Escape`, as a person does who wants none of it. The
site reads that nobody chose: `default` for messages, an error for the place
and the passkey. After the third time Chrome itself answers for the site with
`denied`. The hand presses it twice at most, and no second time where the page
heard it, as it does under "Save card?", which has not got the keys, or where
a frame in the page has them; then the step fails with `a window or a question
of the browser's own lies over #go`. No key is pressed where another element
of the page lies over the one of the step, or where another tab has the keys.
A second click on the same element does not notice it, as the page goes on
believing in the pointer that was there. A lone `press`, a `scroll`, a step
with `human: false` and a visit do not look for it, and the question whether
to open an app stays unanswered (F413).

A `type` looks where the keys go once it clicked (F529): to the element, to
something inside it, to the editor it is a line of (F672), or to the field the
page brought for the click. Where that takes no text (a field that is only to
be read, a button, nothing at all) the page has two seconds to change that,
then the step fails with `#go takes no text` and has typed nothing. Where the
element is only the frame of a field, the hand clicks the field in it. What
the field holds is replaced, with `human: false` as well: once it has the keys
the hand presses Ctrl+A (Cmd+A for a Firefox persona with a Mac) and types, or
presses `Backspace` for an empty `text`. An empty field gets the text alone.
Where the page does not let the old text be selected the step fails and has
typed nothing. In an editor (`contenteditable`) the keys take what the page
selects. Of a date's or a time's field the hand clicks the first part, as the
day or the hour, and types from there; the step fails where the field does not
hold the date or the time afterwards (F544). The text is in the order of the
persona's language, as a person of that country types it, with `a` or `p`
after a time where the clock has twelve hours. In Chrome a click on a colour
opens a window over the page that takes every key and press: the hand shuts it
with `Escape`, which the page does not hear, before the next step that acts on
an element; a `press` is for that window.

A `wait_for` of `ms` succeeds only when it waited all of it: a wait longer
than the step's time (its `timeout_ms`, or what is left of the flow's
budget) fails the step at once and says so (jobs-11). A `wait_for` of
`network_idle` waits until no request of the page ran for 500 ms, counted
from the start of the step (F542): the session counts the requests itself
(`engine-core/src/running-requests.ts`), as the drivers' own word for an
idle network is said once per document and stands from then on. A request
runs until it failed or its answer came to its end; one the site never
answers, or answers without an end (a stream), keeps the step waiting until
its time is up, and it fails. Not counted are WebSockets, event streams,
video and sound, beacons, what a frame that is gone had asked for, and what a
page the tab has left had asked for, also where the tab then shows a page that
Chrome had kept, which comes with no answer (F681). An
answer with `Cache-Control: no-store` to a `fetch` counts in Chrome for 5 s
at most from its beginning, or not at all where it says that it is short:
Chrome reads such a one only as the page's script does, and tells no end of
one the script never reads (F543, measured on Chrome 155; Firefox tells it).
`wait.until: network_idle` of a visit is the
page's `load` and then the same count, within the request's time. A human
`scroll` goes on as long as its step has time, less two seconds for the
flick that is under way: a page too long for the step is scrolled as far as
that and the step succeeds (a longer `timeout_ms` scrolls further). It ends
after 400 flicks too, whatever time is left, and succeeds as well. It goes up
as well as down, at the same pace, and scrolls the box of a page that scrolls
in one, as the driver's does (F530). The driver's is over once the page has
moved and rests, or has stood still for half a second in which it drew: a
browser moves a page with the frames it draws, and one that draws none for a
while has the wheel still to come. A page that draws nothing fails the step as
its time ends (F743). A human
`type` longer than its step's time fails the step, and stops at its next
key (never between a dead key and its letter): no key goes down after
that, every key down comes up, and only the keys lent for its own text
are given back. The step reports its failure once that is done, so a
step whose time ran out reports up to about 1.25 s past its budget (a
quarter of a second's grace, then up to a second for the work to stop).
Then, at the latest, the step's input through the persona's display ends,
whatever human step it is and whatever it is still doing: every step runs
with an input grant of its own, and every request with one around its
steps, which the sidecar revokes when the step ends (once its grace is
over) and when the request returns. Every act of the persona's mouse and
keyboard (a pointer move, a button, a wheel notch, a key, a keyboard lent
for a text, Firefox's print shortcut for a `pdf` included) checks the
grant of the work that asks for it, carried with that work however late it
runs; a revoked one's act, and an act asked for outside any request,
throws before it acts. What the step still held down is let up at the
revocation, a press that reached the display only after it is let up at
once, and nothing of the step reaches the display afterwards, in the
flow's page or in the page of the persona's next request, another key's
least of all (§16.5). A human `select` also stops before its next key
once its budget is over, its `Enter` included. A step with `human: false`
acts through the driver, not the display: after the wait for its element
it is given only what is left of the step's time, so its action ends with
the step's budget and never acts after the flow returned (before the
review of #96 it was given the whole budget again, up to twice the step's
time on the flow's own page). A driver that runs out of that time fails
the step as its budget does, `<action> did not finish within <timeout>
ms`, the step's own budget: the driver's words name only what was left of
it (`Timeout 37ms exceeded`; F255).
Work that had not stopped within the grace (a hand still reaching its
element) is written to the sidecar's log, and the flow goes on; the work
does nothing more. Up to 2.0.4 a `type` typed on after the flow had
returned, into the page of whatever the context did next, and over a
retry's own keys; until QA round four's input-01 a `select` went on
pressing its arrows for as many options as it had to cross, into the next
request's tab, another key's, and its `Enter` submitted that page's form,
in both engines. A `press` of a character the layout
makes with a dead key, or has no key for, is typed as `type` types it
(§10.4). A `Tab` past the page's last field, or `Shift+Tab` before its
first, takes the focus out of the page, as in any browser. After every
`Tab`, also one inside a text and one of the driver's, the page is asked
whether it still has the keys. Where it has not, nothing more is typed,
and the step fails: `` `Tab` left the page ``. In Chrome the hand goes back
once, with the same key the other way: the page hears the `Tab`, a `blur`
and then its focus coming back, as of a person who went one field too far.
The pinned Firefox gives the page no keys for that, with nobody driving it
either: it fires `focus`, `document.hasFocus()` stays `false`, and no key
comes. There the hand does not go back, and the page hears the `blur` alone.
The tab ends with the flow, as every flow's does. A human
step is done by the behavior engine through the display: a `select` is
opened with a click and chosen with the arrow keys and `Enter`, counted over
the options the open list stops at. For an option more than 20 places away the
hand types how it begins, as far as no other option begins so, or how one
beside it does, or goes to an end of the list, and on with the arrow keys
(F698): the page does not tell where an open list stands, and the two browsers
do not agree on it where several options begin alike. In a list that is open on the page
(`multiple`, or a `size` above one) the option itself is clicked, which
leaves it the only one chosen. An option that is disabled, by itself or with
its group, or hidden fails the step before anything is pressed, and so does a
select that has another option after it (`#country did not take the option
with the value "at": it has "be"`), unless the page heard the choice and set
the select back itself, or was left (F528). `back` is
`Alt` and the left arrow. A step with `human: false` is done by the
driver and is visible to a page as such. The first step that fails ends
the flow; a flow's `behavior` gives the seed and whether typing makes
typos. A `goto` the site answers with no page (a `204`, a `205`, a `304`
the browser kept no page for, a redirect before it included) succeeds,
and a capture after it, until the tab shows another document or address
(by a step, watched or not, or by a script), is that answer as it stood
when the step ended: its `url` the `goto`'s address without its
fragment, its `final_url` the address that answered (§10.2; QA round
four, b85-01). The steps after it act on what the tab shows: the page
before (or `about:blank`) after a `204` or `205`, and on Chrome after
such a `304`, while Camoufox shows the 304's empty page under a history
entry of its own. Such a capture carries nothing of the page the tab
shows, whose address no check of it sees: no XHR, no console line, no
challenge signal, no document (reviews of #106). A navigation that page
starts is a document of its own. One where nothing answered is named as
from that page (sched-01). That the tab shows something else is noticed
only when a step's watch or the next capture looks: by a response, or by
an address other than the one the tab showed when the `goto` ended.
Another document the browser brings back at that very address with no
response (out of its back/forward cache, by a script's way back) is not
noticed, and the capture is still that answer.

**Whose a capture's content is.** XHR and fetch answers belong to the page
the tab was on when they were asked for, whenever they come, and log lines
to the page it was on when they were written; what the page before asks
for or logs while the tab waits for its next document is nobody's. A page
a flow comes back to has its own again, with what it asks for and logs as
the browser brings it back, before the sidecar has seen which page it is.
Two known gaps. What comes between a page's answer and the browser's commit
of it is counted as that page's, and a capture taken there with no failed
load may name the one's answer and the other's document. That window is
Camoufox's: its driver names an answer before the document is shown, so
the next site decides how long it lasts, while Chrome's names none before
enough of the body came to show it. And a plain navigation whose page moves
itself on (a challenge that resolves itself, a meta refresh, a script) is
the last page's and still carries what the ones before it fetched and
logged, unless the last came through a redirect: then it has its own only.

**Pacing (contract 1.2.0).** With `behavior.pace` a flow paces itself the
way a person does. After every step that arrived on a page (a `goto`, or a
`click`, `press` or `back` after which a new document or another address
was seen) the persona dwells there with a wandering pointer: around the
median `pace.dwell_ms` when it is given (log-normal, the 95th percentile
at twice the median), the persona's own human dwell otherwise, and never
below `pace.min_dwell_ms` (a shorter draw is drawn again, so nothing piles
up at the floor). Before every step that acts on a page the persona is
already on it takes a thinking time of its own (log-normal, a median of
0.4 to 0.9 s that is the persona's, 80 ms to 5 s). The five steps that only
read (`wait_for`, `assert`, `extract`, `screenshot`, `pdf`) are never
delayed and send no input. Every time comes from the flow's seed, so a
flow replays; a pause never outlasts the flow's budget less a reserve for
the captures, and counts in its step's `duration_ms` and `paced_ms`, not
against the step's `timeout_ms`. Measured on Chrome 155 and Camoufox 152:
without pacing the first click came 0.95 to 1.19 s after the load and
every click was followed by a constant 1.2 s; with it the first click
comes about 6 s after the load and no two gaps are alike. Without `pace` a
flow runs its steps one right after the other; that is for the sidecar's
own tests. **Kage always sends `pace`** for a flow of the API, with the
policy's `min_dwell` as the floor and the request's `behavior.dwell_ms`
(never below that floor, ignored where the policy locks behavior) as the
median.

**Going back (F21, F38).** `back` waits for the address, the response or
the document to change, whoever went back: the driver, after its commit,
or the persona's keys, which are Alt and the left arrow, or Cmd+[ for a
Firefox persona with a Mac whose layout has the `[` without another key (F576;
with a layout that has not, such as the German one, it is the first pair
there too). The page itself says which document it shows, so a
way back to an entry with the address of the page that was left is seen as
one. So is one that only closes a layer of the page, such as a drawer or a
large picture the page gave an entry of the history and no address of its
own; a page that gives itself such an entry again at once was not left, and
the step fails. With no history the step fails after a second ("there is no page to
go back to") instead of reporting success; keys that made the browser ask
for the page before are waited for as long as the step has. `wait_for url`
matches the address with a matcher of its own (`**` anything, `*`
anything but a `/`; the fragment only when the pattern names one), in
one pass over the address, and then waits for the document to be
complete. An address longer than the contract takes (`MAX_URL_LENGTH`),
its fragment included, matches no pattern. A capture after `back`
reports the document that came back, with the status and headers it was
first loaded with when the flow saw it arrive.

**The tab of a request (F96).** Every request in a persona's context, a
navigation at level 2 or 3 as much as a flow or a self-test, starts in a
fresh tab of the persona's window: no page before the one it loads, no
history, an empty session storage. Cookies and local storage are the
profile's and stay (D6). So a flow's `back` at its start has nowhere to go,
on both engines and on every request alike (a way back never lands on the
blank page a tab begins with, nor on the browser's error page: the step
fails at once where the browser can say so beforehand), and a step that
reads the tab before the flow's own first navigation reads a blank one;
nothing a request left in the tab reaches another request, another key's
least of all (§16.5), and nor does the persona's input: no move, button,
wheel notch or key of a request reaches the display once it returned (its
input grant is revoked, see the steps above; QA round four, input-01).
Nor does other work of a request that is over, such as a step its flow
gave up on that is still running after the flow returned, or while the
flow's final capture runs (the first step that fails ends the flow):
from the moment the request is over (the next request is given the tab)
or the step's grant is revoked, it keeps the tab and the document state
of its own request, a tab that is closed by then, asks the page nothing
(its reads fail at once), asks the driver for no click, key, way back,
picture, print or kept body of the tab (what it reads of the whole
context, such as its cookies, is no tab's), notes nothing in the state of the request after
it, and puts no new document state in place of its own request's while
that still runs; what the browser reports of the tab fills that state
as always (F252; the review of #116). The tab a request leaves goes on
until the fresh one is there, but for a load that failed or whose time is
over, which is stopped (F261, §10.6), and what it reports until then stays
in its own request's document state (the second review of #116). On
Firefox a page's own `window.print()` is silent by the profile and lands
in a file, too, now and then long after its page went. So the pinned
browser gives a print of its own shortcut, which only Kage presses, a file
of another name, one for each tab (F445, ADR 0021): whatever a page, a
frame or another tab prints, before the keys or after them, is never read. That
file has its name only once it is complete. Two things are left to see to
(F262). One print runs at a time, so that the file is that of the last keys.
And the document that was open just before them must be open still as its file
is there (the engine leaves a mark in the driver's own world of it): else
another one came, and there is no PDF. Nothing is asked of a page before, of
another tab or of a frame, and no tab or process is ended for a PDF. A page
that keeps the keys from the browser (`preventDefault` on `Ctrl+P`, or a
Mac's `Cmd+P`, after a click into it) has none, whatever it prints itself; it
is kept without it, and `capture_notes` says why.

A window or a tab that comes as the keys go out takes them from the page
(F572). Where one came before the `p`, that is not pressed; what came is
counted from before the last look that saw the page have the keys (F665).
Where one took the `p`, the browser's own count of the keys it gave the page
says so, and 1.5 s later the page was not printed and no file is being
written. Either way the page is put in front, and the keys are pressed once
more, never a third time. Where nobody can tell what the page was given (its
focus is in a frame, or it lets no other listener hear of its keys), they are
not. After a `p` that went out twice the PDF is given and the browser prints
nothing more: the first may still have printed.

A print that ended without its file (its step ended, its keys failed after
they went out, or an image of it did not come) hands nothing over, presses
nothing more, and holds the next one back until its file is there, never
by the time alone. A print asked for meanwhile waits for it, no longer than its own
time, which ends before the session's limit for a PDF, and then fails
(the print before it is still running). One that has no file 120 s
after its keys is lost: the browser prints nothing more. From when a
print's keys went out until its file is there, the browser is one to
replace once its operation ended: a page that keeps the keys from
the browser has no such file at all, and costs the persona one
replacement for each operation that asked for a PDF in vain (F252; the
reviews of #116). A PDF the browser could not print in time fails the
step or navigation that asked for it; of a flow's final page it is left
out, and the rest of the page is kept, its `side_effects` with the
print's events where the keys went out and its `capture_notes` with why.
So it is for a navigation of its own where the page's print is known to
have begun and its file did not come in 10 s or more, what the print waited
before its keys included (F345, F463): Firefox makes
the file of a print that loads images of its own once they came, so the
print waits for it within its time (some 16 s of 18; in a flow no longer
than 4 s past the flow's budget, in a navigation than 20 s past its own
time, F356), and another browser would hardly do
better. That browser is one to replace, too, unless the file came
meanwhile. A page that kept the keys, or went as it was printed, is kept in
the same way without its PDF: another browser would do no better.

The fresh tab has one exception, Kage's own (F96): a
crawl's pages name their job as their tab (`tab`) and
share it, so that the next page is reached by a click on the page before
(§13); a navigation of another name, or of none, replaces the tab first.
A fresh tab is a new tab of the same window: the page it loads reads the
same window as before, and a site sees timing only. The page that is
left sees its tab close, as when a person opens a new tab (in Chrome its
window loses focus first), not a navigation away; in Firefox a page left
this way sends no farewell beacon.

**A tab a flow's page opens (F184).** The flow's page stays
the flow's page: a step acts on it or fails, never on a tab the page
opened. A tab the page opens (a link with `target=_blank`, a window a
click opened; a window opened with nobody's click before it is refused by
the browser, T3) is the flow's and nobody else's. The browser shows such a
tab in front of the page, where the persona's hand and keys would reach it;
the sidecar puts the flow's page in front of it again, as a person who
goes back to it does, once the persona has looked at the tab for a moment
(F533, below), before every step that acts, and between a `type` or
`select`'s click and its keys. A
page can show a tab again that it opened before under a name, and Chrome
tells of that neither the sidecar nor the page: while a flow's page has a
tab open, the page is put in front before every step that acts and before
every press of the button, whether or not something came in front of it, and
a `type` or a `press` whose keys the page did not all hear fails (F531). A
tab that is in front still after that, as one can be in Firefox whose site
answers late, is gone back from again, a moment later each time, for as long
as the step has time (F533). A
step after which the flow's page does not have the focus again (the tab
stays in front) fails with `a tab the page opened (<address>) stays in
front of the flow's page`, and the flow ends there: no input of the
persona's is sent to a page the flow did not ask for. A page that loses the
focus while no tab is reported yet is given 1.5 s for the report, since a
driver reports a tab once its first document has come. The step during
which the browser reported the tab names it in its result (`opened_tabs`,
the address the tab was loading, in the sidecar's step event and the
public job item's `step`), also where the tab has closed itself by then
(F553). One longer than 8192 characters without its
fragment is told of in words that are no address and end on its origin
(F293, F414):
`an address of more than 8192 characters at https://ads.example`. The words
go without an origin where the address is neither `http` nor `https`, or its
origin leaves no room for them. Nothing of the tab is captured, its requests are
no part of the flow's capture, and the page the flow ended on is the
flow's own. Every such tab is closed when the flow ends, before the flow is
reported done, whether it succeeded or not. A tab a page opens while no
flow runs belongs to no request and is closed at once, but for one that
opens once a visit's persona saw a consent dialog (§10.4), and every request
closes any tab of another before it begins: nothing a page opened outlives
the request it opened in or reaches another request, another key's least
of all (§16.5).

That holds for a tab whose site has not answered too (F280): the driver
reports a tab only with its first document, which a site may hold back for
as long as it likes, while the browser process tells of it as it opens
(Chrome; in Firefox the browser tells the driver, which lists the tab before
it reports it). One that opens while no flow runs is closed at once, during
a request or after it, with the same exception. A flow keeps it as its own, reports it once its site
answers, and closes it as it ends. Nothing is attached to a page for this,
and a site sees a tab close, as when a person closes it. Where such a tab
does not close, or the engine cannot tell the browser's tabs, the browser is
one to replace, and on Firefox no PDF is printed in it any more.

A persona goes back from a tab as a person does who looked at it for a
moment, whether it is empty still (F280) or shows its page (F533; the
owner's decision both times, for both browsers): the flow's page is put in
front again 0.7 to 2 s after the tab opened. The time is log-normal, its
median 1.8 times the persona's own thinking time (0.76 to 1.62 s), drawn
anew while it is out of those bounds, from a stream of its own of the flow's
seed, so that the same seed gives the same time and the hand's other draws
stay what they were; what the hand draws because it was away (its rest
before the next press, its way back to the keyboard) comes from that stream
too. Tabs that open during the look are part of it, and one that is answered
meanwhile does not end it. No step that acts begins
before the page is in front again, and the hand waits too where the tab
opens in the middle of its step: no key stays down meanwhile, and the next
press comes after the time a hand takes to the keyboard. A step that only
reads does not wait. The look counts against the time of the step it falls
in and of the flow, in `duration_ms` and not in `paced_ms`: after a step
that acted it is waited for in what is left of that step's time, and
otherwise before the next one, which fails when its time is over first. A
step fails as well where the browser does not put the page in front (`a tab
the page opened, whose site has not answered, stays in front of the flow's
page`, or with the addresses of those that answered, as above), and where the page has opened the next such tab each of the three
times the persona came back to it. What a site can see of it is what a
person shows who looks at a tab and goes back by the keyboard: its
page has the focus back after that time, and the pointer, which did not
move, is over the page again (measured on Chrome 155 and Camoufox 156, for
tabs opened by a link and by `window.open`, with and without `noopener`).
In Chrome `document.hasFocus()` stays `true` and the page `visible` all
along, and the page hears no `blur`: it is not told of the focus, since the
driver has it believe that it never lost it; it is told of the pointer. Behind a tab opened without its opener
(`noopener`, as a link's is) it hears the pointer leave about 5 ms after the
press (`mouseout`, `relatedTarget` null, at a point 87 px too low), and come
back at the same point as the page is put in front (`mouseover`,
`mousemove`); behind one opened otherwise it hears one `mousemove` at that
point as it is put in front. Firefox's page hears the pointer leave about 10
ms after the press however the tab was opened (`pointerleave`, `mouseout`,
`mouseleave`). Since ADR 0021 it hears what a person's Firefox tells it
(F282): at the press the pressed element, the document and the window hear
a `blur` and `document.hasFocus()` turns `false`, some 300 ms later a
`visibilitychange` to `hidden`, and as the page is put in front a
`visibilitychange` to `visible`, then a `focus` at the document, the window
and the pressed element, and the pointer come back at the same point
(`pointerenter`, `mouseenter`, `mouseover`), which Firefox sometimes leaves
out until the pointer next moves, as a stock Firefox 156 does too (8 of 10
looks told it, measured with the keyboard and no driver; F287). The
reference is a stock Firefox 156.0.1 (Mozilla's build) that nothing drives,
on the same display, with the fixture's page and a person's hand through
the X server's test input (`xdotool`), with and without a window manager:
another tab in front and back (Ctrl+T, Ctrl+PageUp), a tab the page opened
whose site has not answered, and one answered after 300 ms; Camoufox heard
exactly that once the two statements were out, driven and not. Up to
ADR 0021 Juggler kept the page focused and shown: one `focus`, at the
document, as it was put in front, no `blur` and no `visibilitychange`. A tab
answered at once gives the same (F184, F533). Firefox puts the page in front
only once it has hidden it for the tab, some 300 ms after the press, or 700 ms
after it was asked to: a page put in front before that could be left shown and
without the focus (F533).

A tab behind the page can take the focus from it in Firefox, once its site
answered and its page has a field that asks for it. The page's tab is in front
all the while, so that going back to it gives nothing. The persona goes to
another window for 0.5 to 1.4 s then, drawn from the stream of the looks at
tabs, and comes back: the page has the focus again, and a text goes on from
where it was, no letter lost or typed twice. No key is down meanwhile. This is
done only once the page was shown without the focus for 0.7 s, and only where
its window alone has the display's keys, with no other window, dialog or
message of the browser's there (F668). Where the page does not get the focus,
the step fails as above.

A window of its own size (`window.open` with a `width` or a `height`) is
put behind the page in the same way (F281). Such a window opens at the
screen's corner, above the page. In Chrome the page is put in front again
as for a tab, and the flow's typed text reaches it, its site answered or
not, but for a letter whose own `keydown` opened the window (below).
Firefox with no window manager selected the page's tab but left the
window above it, where it took the persona's click and typed text while
every step said `ok`; the Firefox context now raises the page's window and
gives it the focus as the persona goes back (§10.4), and the text reaches
the page there too, with or without `noopener`, its site answered or not.
Since ADR 0021 Firefox's page hears of such a window what a stock Firefox
156 tells it on a person's desktop, under a window manager (F282): at the
press a `blur` at the pressed element, the document and the window, and as
the persona is back, or the window closed itself, a `focus` at the
document, the window and the element, each once, and no
`visibilitychange`. The window's page may take the focus once more just
after the persona went back; while the flow's page has no focus the
session therefore puts it in front again, some every 200 ms, three times a
go at most and each bounded by 1 s, none after 5 s, and the step fails where
the page still has none (`a tab the page opened (…) stays in front of the
flow's page`). A go whose flow is over puts nothing in front. Chrome's
page hears nothing of the window, as of a tab. A window that closes the
moment it loads is told of in the same way, as the window has the display's
focus as soon as it is shown (§10.4, ADR 0021). The persona goes back from
a window that just opened once that window's page has the focus, for 500 ms
at most: one back before that would lose the focus once more.

**A text goes on where the page did not hear the lost key** (F282, F357,
F372; the owner's decision, for both browsers). A key sent just before the
browser tells of a tab or a window can be lost. In Chrome that is about one
text in ten in whose middle something opens, always the last key sent or the
last two; the step said `ok`. Once the page is back in front, Kage asks which
of the keys it was given: in Firefox as §10.4 says, in Chrome from the numbers
the browser keeps of each document's `keydown` and `keypress` events, read as
the rest of the page is (§10.2). If the last keys are missing and the page
heard no `keydown` of them, the hand types on from the first of them. No
letter is pressed again whose `keydown` the page heard. The step fails, with
`something came in front of the page as the text was typed` and the reason,
where typing on would make a wrong text or nobody can tell. In Chrome, expect
a `type` step to fail when the page opens a window in answer to a typed
letter, or when anything opens while Kage types into a frame of another site.
In full, it fails there for:

- a letter whose `keydown` the page heard and which may not have gone in. This
  is so nearly every time a key's own `keydown` opens a window that keeps its
  opener. It also ends a text in which the page itself refused a letter within
  250 ms before something opened, or took the only key it was given so far:
  the two look alike;
- a field in a frame of another site, whenever something opened during the
  text: Kage cannot ask there;
- an accent typed with two keys within those 250 ms, where the field does not
  show its letter;
- a key that is missing in a field that does not show the keys before it in
  their order with the caret behind them: one that takes its keys itself,
  writes them in capitals, passes the focus on, is read only, lies in a closed
  shadow root, or does not say where the caret is (an address's, a number's).

`Enter` counts as given once the page heard its `keydown`. Where that `keydown`
opens a window that keeps its opener, what the browser itself does on `Enter`,
such as sending the form, is mostly lost, and the step says `ok`: Kage cannot
tell it from a page that did all it wanted on the key. A text during which
nothing opened never fails for any of this. The end of a text, and a single
key, wait for the page's answer: some milliseconds in most fields, and 0.25 s
after the last key at most, unless something opened. It is that long where the
page took the key for itself, in a frame of another site, and where `Enter` led
to a page that is slow to answer.

**A flow's page that opens an app's link (F413).** Chrome asks over the page
whether to open the app (`tel:`, `zoommtg:`), and as long as it asks, no
click, no pointer, no key and no wheel reaches the tab, a frame in it, or a
page a `goto` brings there. The question is no window of the display's, and
nothing the driver hears tells of it. So once the page of a flow, or a frame
in it (F474), opened such a link, as Chrome announces it, a step that uses
the mouse or the keyboard, the driver's too, asks the page before and after
what it was given: Chrome's own count of its events, what the pointer is
over, how far it is scrolled. It is asked as every read of the page is, where
no site can tell. A step of which the page got nothing for a second fails
with `the page got none of this step's input: the browser may be asking in
front of it whether to open an app; …`, and the flow ends there; one that
failed because the wheel or the way back did nothing says so as well. The
step that opens the link has done its work and is `ok`, and so are a `type`
and a `select` with `human: false`, which need no input. Where the page
cannot tell, the step is judged as without this: another document came, or a
frame came, went or moved; the pointer is over another site's frame, or the
keys go to one, to a `select` or to a field with a list or a calendar; a
scroll had hardly any way to go, or the page, or what the pointer was last
known to be over, may take the wheel for itself. Not noticed is a question
that comes while a step is under way. Kage does not answer the question. It
goes with the tab, and every flow has a tab of its own. Firefox opens nothing
for such a link. For a `mailto:` it shows a chooser of its own, and there the
step of the click fails by itself, also where the site redirects the link
there and with `human: false` (F573). A page a script sent there stays, and a wait
for an element finds it; the chooser is in front of it all the same, and in a
flow the step after it fails for that.

**A flow in Kage** is one browser attempt of one persona under one grant
of the scheduler (`POST /v1/jobs` with `type: flow`, §16.6). It starts
with a `goto`; every `goto` passes the SSRF guard when the job is
accepted, and every page a step captured and the page the flow ended on
pass the redirect-chain check of §19 afterwards: one refused hop and
nothing of the flow is kept. Every `goto` meets the policy of its own site
as a fetch of that address would (F101): its floor at acceptance
(`level_below_policy`, with the step), and in the scheduler its breaker (an
open one refuses the flow, a half-open one takes it as its one trial), its
pause after server errors, its `domain_concurrency` and `domain_rpm`, its hours
and the persona's cooldown, daily cap and gap there. `domain_concurrency`
counts visits there as §11 does, not only pages in flight (F188): while as many
other personas visit the site as it allows, a persona that is not one of them
waits for a visit to end, as a page of the site would, and a visitor of the
site may take the flow at once; a synchronous flow goes past the seats only for
a visitor's break that does not end within `scheduler.visitor_wait`. The flow's
persona is one every site's engines and countries allow and the scout of none
of them, and the flow counts as a page of the persona on every site it goes to.
A `human: false` step is refused (`driver_input_denied`) unless the policy of
the site whose page it acts on, the site of the last `goto` before it, has
`driver_input: true`. A wall met inside a flow is judged as a wall and booked
to the site that showed it: the persona cools down there, that site's breaker
counts it, its window is closed, and another persona runs the script again from
its first step inside the retry budget (never in a session, below); the flow's
first site is booked the page it served. So is what a flow's end says of a
site's health: a `goto` to a later site that timed out or found no server
answering is that site's, and its own pause after server errors holds the next flow that goes there (F162). So is
a click, a key, a `back` or a script that sent the tab to another site that
never answered while the tab still showed the page before it: the sidecar names
that address (`unanswered_url` of the page result; never an app's link such as
`mailto:`, which asks no site for anything), and the
timeout is booked to its site, not to the shown page's (QA round three,
flows-04). Whatever steps come after it: in Chrome, which reads nothing of a
tab that waits for its next document, a read fails as a timeout of that address
once the document has not come within the read limit of being asked (§10.6),
and a step fails so when it read the page then. A step that failed otherwise (a
wait for an address or an element of the page that never came, a step out of
its budget) fails so too, `timeout: …` with its own words after it, when the
navigation was under way as the step began and its document's time (the read
limit from when it was asked; the flow's end bounds the reads, not that time)
was over when the step failed; a step that failed sooner, or while a navigation
begun during it was under way, keeps its own words. The final page names the
address a step was failed for with `timeout`, by a read it made or by the rule
above, even when its request failed after the step (the browser's error page),
and even when the page sent the tab elsewhere since, whatever came of that, a
navigation there still under way included (F265): the timeout is the named
address's, and the page the tab went to last is the result's own address. A
`wait_for` an element or an address fails at once where the tab shows the
browser's own error page, `navigation_failed: …` naming the address the browser
could not load, in place of waiting out its time (F273). So does every step
that acts on the page or says what it holds (`click`, `hover`, `type`, `press`,
`scroll`, `select`, `assert`), where that page is there as the step begins or
comes while it waits for its element, and a `scroll` or an `assert` also where
it came under it; no such step is held for a page that is still on its way
(F737). A `wait_for` a time or `network_idle` ends as it would on any page, and
an `extract`, a `screenshot` or a `pdf` there is `ok` and reports the failed
page: its address, its status and `navigation_failed`, and nothing of what the
browser shows. A navigation that
failed is no such page yet: Firefox keeps the page a link was followed from
where that link redirects to an app, `file:`, `about:` or a blocked port, and
the flow goes on with it, as Chrome's does with an app's (F300). Nothing is
named of where an answer points that the browser does not follow (a `300` or
`305` with a `Location`, in Chrome and Firefox): the browser shows that answer.
An address the SSRF guard refuses (§19) is booked no timeout: the attempt is
`ssrf_denied`. The consequence for Kage: the first is booked as the address's
timeout, which Kage retries as it retries a timeout, the second as the flow's
own failure (`flow_step_failed`), not retried, and no site is booked a timeout
for it, though its final page names the address once that page's time is over.
A flow whose remaining steps succeed ends with that timeout as the final page's
error. Firefox, whose reads the page before answers meanwhile, holds a flow's
reads for its result until that address answers, as Chrome's reads wait, and
ends the same way (F235; §10.6); what acts on the page is not held (QA round
four, flow-01; the review of #112). Behind a redirect, after a `goto` or a
click, that address is the redirect's last hop, the one that never answered:
neither the shown page's site nor a site that only redirected is booked the
timeout (QA round four, sched-01). The hop names it only for the page it was
sent on from, while the tab still shows that page (a navigation started while
another redirect was still under way left the page the tab shows, not that
hop's own address): a way back taken before the redirect came, or before
anything answered at all, drops it (and goes back: the load it broke off is no
failure of the step's; and whenever the browser tells of that load's redirects,
as the tab goes back or after it, they are neither the way back's answer nor
the page's, though `documents` names them, F351 to F353; where the tab had
nothing to go back to and that load's page came instead, the step fails and
says so, and the page keeps the answer it came with; where that page could not
be loaded and is there before the keys go down, nothing goes back from it, and
the step fails with `navigation_failed` and its address, F734), a page the way back
brought back names nothing it was once sent on to (that departure was answered)
unless its own script sent the tab on since, and a redirect that arrived names
nothing, nor one whose target answered with no page (a `304` Chrome kept no
page for, which leaves the tab on the page before; review of #106). Only a web
address is named (a redirect to `file:`, `data:` or `javascript:` names no
site, and the page's own address decides), and never the page the hop left,
where its redirect led back to it (reviews of #95 and #101). Only a navigation
that found no answer (a timeout, no server answering) is booked there: a shown
page that answered with a server error itself is its own site's, wherever it
sent the tab after. A fetch redirected to another site's wall is booked the
same way, to the site that showed it (F187). A later site's trial the flow took
ends with the attempt whatever site the flow ended on: a flow that came to what
it asked for closes that site's breaker, since the site answered every page it
was asked for; one that ended otherwise gives the trial back, so that the next
request is the trial at once rather than after the trial's timeout. A step that
failed on a page that is no wall is the script's failure (`flow_step_failed`)
and is not tried again, unless the page did not arrive at all: a timeout
(`timeout`), or a site that did not answer, which is `navigation_failed` as
for a fetch in a browser.

**A flow in a session is not tried again** (D42), whatever ended it and
whatever `max_retries` says: no other persona may run it, and whether it is
sent again is for the caller to say, whose session it is. Where the texts
here say that a flow is tried again, a flow in a session ends with that
attempt, its outcome and its reason (`timeout`, `browser_ended`,
`flow_not_permitted`; `interrupted` after a stop of the server that cut it).
The reason is not `flow_acted` then, also where it had acted, since the mark
is not what forbids another attempt. An attempt that spends no retry, because
the persona's context was busy, is followed by another here too, and a flow
whose server was killed, which leaves no attempt behind, is run from its first
step unless it had acted (`flow_acted`).

A flow whose tab is gone before it is done ends `provider_error` with the
reason of that, and nothing is booked to the site, whether a step was cut
short or every step had succeeded and only the last page could not be read
(F336). `tab_closed`: the tab closed and its browser had not ended with it,
as in Firefox a page may close the tab whose first page it is. It is not
tried again: the page would do the same. (Firefox quits with its last tab, a
moment later; a sidecar held up just then takes it for the next case.)
`browser_ended`: the browser ended and the tab with it; it is tried again
unless the flow had acted or is one of a session. The step that was cut short
says in its error what went (`tab_closed: …`, `browser_ended: …`), not the time
it had; one that only waits is cut short as the tab goes, not once its time is
over, so that a sidecar told to stop can answer the flow (§20, F624). The end
of a `type` and of a `press` asks for that too: their keys go to the display,
which takes them whether or not a browser hears them (F541). A step that was
done as its tab went (a click that closes it) stays `ok`, and nothing is put in
front any more; the step after it says what went (F632). A text typed by hand
counts as cut short then: nobody knows how much of it was heard.

**A flow that has acted is never run again by itself** (D63, ADR 0026),
whatever ended it. `click`, `type`, `press` and `select` act, by the
persona's hand or by the driver; opening a page, going back, scrolling,
hovering, waiting, capturing and asserting do what a visit does and do not.
Once the element of the first acting step was found, and after every wait for
the page, the sidecar sends a line with a permit in the flow's answer and
sends no input. Kage writes `requests.acted_at` in one statement that checks
the lease of the job, and calls `permit_flow` with the permit, which counts
for this run of this flow alone; the flow asks no more after that. The
answer to one permit is the same each time, also once the flow is over. The
sidecar waits 10 s, or what the step has left where that is less. Then the
step fails with `flow_not_permitted` and the flow has not acted: nothing is
booked to the site, and it may be run again (outside a session). A permit that
comes later changes nothing (`taken: false`), and Kage takes back the mark this
run set, under the same lease. After any other answer, `permit_unknown` and
`context_not_found` among them, or none, the mark stays: a sidecar may have
forgotten what it let act. An answer that is lost is asked for again, twice at
most, and the mark is taken back also where its own write may have been lost.
A mark whose flow was not let act and that could not be taken back, the database
being away, is taken back by the request's next attempt, before it writes its
own; the process remembers which marks those are, and touches no other. A
request that is taken up again, after a restart say, counts as one whose flow
acted.
With `human: false` the driver still waits, after the permit, for the element
to show and to be enabled: a flow that ends in that wait has acted, though it
sent nothing.
A flow in a session asks as any other.

A flow with the mark ends with the attempt that stopped it. Where it would
have been tried again but for the mark, the result keeps that attempt's
outcome (`captcha`, `timeout`, `provider_error`) and has the reason
`flow_acted`; the attempt keeps its own reason. One that ends for good
anyway (`flow_step_failed`, `tab_closed`) says so as before. What Kage does
not run again Chrome itself may still send again: a form at a site that closes
the connection without an answer (F611).

What a flow captures, in the middle and at its end, is a page that has
loaded. Where a step, or the page by itself, sent the tab on, the capture
waits for the page that is on its way, through its redirects, for as long as
a read does (10 s from when it was asked), and then up to 4 s for its `load`,
also where it answered only after the step was over (F730, F732). The 4 s are
for all pages that follow one another before the capture, and a page is
waited for once: neither where the step itself did so in vain, nor by a later
capture. Nor is one on which a `wait_for` found its element or its address:
it is ready by the caller's own word. The wait leaves the last 4 s of the
flow's time and of the step's to the capture itself. A page whose `load` did
not come is captured as it is, with a `load_ms` of `null`. A click or a key
is itself done sooner: it is held for the page it led to, and its `load`, only
where that page answered within 1.2 s, a redirect to it being no answer, and
never past its own time (a page that was busy as it was clicked is waited for
first, up to five seconds, and what it took past the first of them is part of
the 1.2 s, F741): what is still out then is no failure of the step, which
did its work (F733). Where nothing is on
its way and the page has loaded, nothing is waited for. An `assert` is no
capture: it looks at the page as it is, so after a `select` it needs a
`wait_for` before it. Until 2026-12-27 it was the other way round: no capture
waited for a `load`, and one could be of a page whose scripts had not run.

A navigation the last step began (a form it submitted, a link it clicked,
a `select` whose page goes on by itself) is waited for no longer than that.
What is still under way then is not in the result, beyond its address
in `unanswered_url`: the final page may be the page before it. It goes on
in the persona's tab, and its answer's cookies are kept, for as long as
the read limit (10 s from when it was asked; §10.6), or until the
persona's next request or the context's close, whichever comes first;
then it is broken off, and at once where the caller went away. A caller that
needs what it leads to, or must know that it arrived, ends the script with
a `wait_for` of something on the next page (F261).

### 10.6 Resource rules

`shm_size` ≥ 1 GB for Chromium, memory and process limits per container
(`pids_limit` 4096 for chromium: three browsers are a few hundred threads
each), hard context cap. Kage owns the closing of a persona's context
(`kage_persona::Contexts`, follow-up F27): it is taken as an exclusive
lease by whatever works with it (an attempt, a warm-up visit, a
self-test), stays open when the lease is given back so that the persona's
next page finds its session, and is closed after a block, when it was not
used for `scheduler.context_idle` (default 5 min), when another persona
needs the engine's slot and none is free (the least recently used context
that is not held, one whose persona is not in the middle of a visit before
one whose persona is), and at a stop (leak, bandwidth cap) and at shutdown.
A retired persona's is closed at once, or when the page it reads is over, which
is not cut; none is opened for that persona again. Its successor behind the
proxy sends nothing, over http or in a browser, until it is closed and every
level-1 request of the persona is over (F674), whichever process retired the
persona; with no successor at work, the server's next sweep
closes it (`personas.sweep_interval`). An attempt waits for that
`browser.timeout` at most and gives up `context_busy`, which counts against
nothing. A sidecar that calls the browser busy is asked once a second to close
it, for `sidecar.timeout` at most; then, or when it cannot be reached, the
browser is left to its idle limit, nothing it sends is relayed any more
(F674), and the successor goes on (F649). The page that is not cut may open
new connections too (§7.5).
A browser that starts has its place from the moment the sidecar is asked
for it (F525), and one whose attempt was cut off meanwhile is Kage's like
any other once it is open (F524).
The sidecar's own `SIDECAR_CONTEXT_IDLE_MS` (compose default 6 min) is the
backstop for a context Kage lost track of; a context it closed is reopened
on demand (profile persists). An attempt that closes its context waits 20 s for
that at most, longer than the sidecar takes to say whether the browser ended.
Then its answer is given and the closing goes on; the persona gets no browser
before it is over. The manager's warm-up visits and scheduled
self-tests ask the scheduler for the persona and a browser session before
they take a lease (`BrowserGate`): they come after synchronous requests
and jobs, and leave the last free session to a request that waits for one.
An operator's self-test counts as a synchronous request. All of them close
a context only when they opened it. A browser process is recycled after
`SIDECAR_MAX_PAGES_PER_BROWSER` (default 500) navigations, and so is one
its engine can no longer trust: Firefox, while a print's file is not
certain, or once its pages printed more than 256 MB that nobody asked
for (§10.5), and Chrome, once a tab did not close (F261, below) or the
browser ended of itself (F146, below). So is one whose proxy's name has none
of the addresses left that it had as the browser was started (F560): a
server that was killed and comes back at another address would find its
pages end `proxy_failed` for as long as the browser asks at the old one. The
sidecar looks the name up at every open, for 2 s at most, and replaces
nothing where it finds nothing. The browser is replaced as its context is
opened next, from the same request, on the same profile and under the same id, before
anything is handed to it: the cookies of the persona's http path (§6.4)
go into the browser that loads the page. The open answers `reused:
false`, for the session the browser had is over and only what its
profile keeps is there, and the metrics count it.
A context that runs an operation as it is opened is handed over as it is:
its browser is never replaced under the operation, but as soon as that
ended, and the context answers `context_busy` until the new one is there,
which Kage waits out as any busy context (§10.1). So no cookie goes into
the browser that is thrown away, and no replacement takes of the time a
page has. An operation that loads pages or sets a context's state
(a navigation, a flow, a self-test, an import of cookies) and comes to
such a browser without opening its context is refused `context_busy` while
it is replaced; reading a context's state replaces nothing. No browser is
started on a persona's profile while the one before it has not ended: a
close is waited for 15 s by every open that meets it, after which the
open is refused `context_busy`: nothing was opened and nothing failed, and
it costs Kage's request no attempt (§10.1, F266; it was `internal`, and an
attempt). A close Kage asked for fails `internal` after that time (the
context is gone, its profile may not be flushed); one that does not end within a minute more makes the engine
count as one that does not answer (below; the third and fourth reviews of
#116). A context whose browser died is reported, and its browser is replaced
as it is opened next (above).

**A page cannot stop a sidecar (F103).** Every read of a page (its title,
text, document, links, a measurement of the behavior engine, a
screenshot, a PDF) is bounded: a renderer that crashed cuts the reads under way
at once, and a read that takes longer than 10 s (`READ_LIMIT_MS`; 20 s for
a screenshot or a PDF, which paint the whole page) marks the
page as one that does not answer. Every later read of it fails at once, the
request ends with a typed error (`navigation_failed` for a crash,
`timeout` otherwise), nothing of the page is kept, and the next request
takes a fresh tab whatever it names. A flow's reads end 7 s past the flow's own
time at the latest, before the server's bound would take the whole answer
with every step's result (F625): the tab is given up for it, the final page
keeps what was read of it, and `missing` names the rest with the reason
`timeout`. In Chrome, which answers no read of
a tab between two documents until the next one comes, a read while the
tab waits for a new document of its main frame (asked for, and neither
it nor a redirect's next hop of it answered, failed, finished or turned
into a download; a redirect's status that Chrome does not follow, one
other than 301, 302, 303, 307 and 308 or with an empty `Location`, is an
answer, its page the document; the hops of one redirect chain are one wait, a hop the
driver reports finished before its next hop is asked included, and a
change of address by the page's own script, before the navigation is
asked or after, ends nothing) is no stuck
renderer's either: it waits until the read limit counted from when that
navigation was asked, whatever the read (a screenshot's too), and no
longer than the request that runs has time, across every navigation its
page begins: a flow's end, a navigation's own time or its patience's,
and a self-test page's own time and settle, the last two with the
capture's reserve (4 s) past them (F273); a read already under way when
the navigation is asked is bounded so from then on. That document did not
come in time: every read then fails at once, as a `timeout` of the
address the tab was sent to, without asking the browser anything, until
that navigation ends; the page is not given up for it within the
request, a read after that navigation is bounded anew, and the next
request takes a fresh tab, as it does whenever a navigation of the tab is
under way, in time or not. A redirect's hops are described from what
the driver reported of them, not asked again. A step of a flow that met it fails
`timeout: …` (§10.5), and a capture reports it as its error with the
address as `unanswered_url`; a capture that began so reports it so even
when the document comes while it runs. The look at the focus around a
flow's steps does not ask such a tab, and the way back skips its first
look at the page before (it looks again once it went back). Firefox's
reads are answered by the page before meanwhile, and a read of it that
outlasts the limit is a stuck renderer's as ever (QA round four,
flow-01; the review of #112). A flow's reads for its result (an `assert`,
a `wait_for` an element, the look at whether the page at an address has
loaded, an `extract`, a `screenshot`, a `pdf` and the final page) are not
asked of Firefox's page before while its address goes unanswered: they
wait until it answers, as Chrome's do, and fail as Chrome's do where its
time is over (F235). A `wait_for` an element is the one that waits as long
as its step has, in both browsers: a page that comes after the read limit is
waited for, and one that does not come in the step's time is the timeout of
its address where the read limit is over by then (F687). Firefox may show the
page before a while after the answer came, until enough of its body did; a
read then is of that page, where Chrome's is of the new document (F278).
A `wait_for` that meets the browser's own error page fails at once (F273);
a wait for the element a step acts on is not looked at so. After a navigation failed, these reads
wait (on Chrome all but an `assert`) until the tab shows that page, or
that page is due no more: 0.3 s after a failure Firefox is known to keep
its page for, 2 s after any other. The page before answers meanwhile,
though it may be about to go (14 to 106 ms, measured on Camoufox 156), and
is the flow's page once it is seen to stay (F300). What acts on the page (a click, a key,
a hover, typing, a `select`, a scroll, and the hand's own looks at where
it acts) is asked of the page the tab shows at once, as ever, so that
what the site sees does not change; Chrome's hand waits for the document
as its reads do. A step after such a read acts later on Firefox than it
did before: as late as on Chrome. A navigation's capture
(`/navigate`) on Firefox is still of the page the tab shows when that
page sent the tab on by itself (a follow-up). Camoufox tells an answer's
`http_version` only once that answer has ended, and no capture waits for it
alone: it is `null` for a page that goes on loading, or a file whose bytes
nobody asked for (F620: each capture of such a page took the read limit).
What the driver tells only once the whole body of an answer is there (a
`raw_body`) is waited for until the request's own time is over, a
quarter of a second more, and never past the read limit: a body that
stalls then gives `null`, marks no page as one that does not answer, and
costs the request no more (F276). Kage judges no soft block on a page of
which nothing was read, though its response said 200: the failure is what
the attempt came to, and another persona is not kept from the site for it. The server bounds a navigation by its
own times (reaching the page, its patience, its dwell, as Kage's bound
counts them) with a slack of 25 s, and a flow by its budget with a slack
of 10 s; Kage's own wait outlasts each by at least 5 s (its client waits a
navigation 30 s past those times, its executor a flow 20 s past its
budget, and a test on each side reads the other's number), so the typed
answer comes first and a retry never finds the context busy. Past the
bound the request is answered `internal`, and
the context is closed, which ends the browser the operation hangs on. An
operation that has not ended a minute after that makes the health check
fail, and after `SIDECAR_STALL_MS` (default 30 s; 0 never) more the
server ends itself. A watchdog thread ends the process too when its event
loop stops answering for `SIDECAR_STALL_MS`, counted in looks of its own
(a pause of the whole process or machine counts as two looks at most, so
a host that froze under load is not taken for a stuck loop). Docker
restarts a container whose process ended (`restart: unless-stopped`), not
one that is only unhealthy; Kage opens the contexts it needs again from
their profiles, and the page that stopped the engine fails alone.

**A page whose renderer crashes ends its own request only (F146).** Its
request fails, and no other persona notices. Most such requests end
`navigation_failed`. A crash as the load starts can end `aborted`. A crash
as the request's tab opens ends `internal`, and the context is opened
again. A flow's wait for an element ends with it, and its step says that the
renderer crashed (F336). The
persona's next request takes a fresh tab of the same browser, and cookies
imported before it still go in. Where Chrome ended with the page, the
request ends then, and the context is worn (`the browser ended`): the next
request takes a fresh browser.

patchright 1.63.0 alone does not hold that, and the engine wraps two of its
private methods while it runs (ADR 0016). `Frame._context` asks for the
world a frame's scripts run in again and again while the renderer names
none, and a crashed renderer refuses each time on the spot, so the driver
kept the sidecar's main thread for good. For a crashed frame it now fails
as the frame's session does. An answer that Chrome sends late, for a
command that the crash already failed, is let go (`CRSession._onMessage`).
The engine's own debugger session of a tab fails what it waits for as the
tab's renderer crashes, because Chrome answers none of it then; the
commands Chrome's browser process answers itself (setting a cookie) still
go through. It and the engine's session of the browser fail what they wait
for as the tab closes or the browser ends: nothing answers them then. The
package is as it was published, and nothing the browser is sent changes. A driver
that has not what this needs fails the context's open
(`browser_launch_failed`).

**A Chrome that ends as it starts fails the open soon after (F285).** The
driver may wait on for a first page that will never be ready, until the
launch's 60 s are over. While the engine makes a browser ready it watches
the browser's process, which it finds by its profile directory through
Node's own `child_process` diagnostics channel: once it ended, the driver
has a second to say why, and then the open fails (`browser_launch_failed`,
with the exit status or signal). One that runs and has not opened its first
tab 20 s after it started fails the open the same way, and is ended where it
does not close within 5 s. The engine does not start it again itself;
the scheduler tries again as after any browser that did not start.

**What a request leaves loading (F261).** A request can be over while its
tab is not. Chrome shows its own page for a load that failed and asks for
the address again by itself, 1, 5, 30 and 60 s apart and then every few
minutes, for as long as that page is open; and a tab whose document did
not come in time goes on waiting, in either engine, and asks again when
the site closes the connection. Such requests belong to no attempt: they
pass the site's pacing and its pauses and go on after a job was cancelled.
So the engine stops such a load as the browser's Stop button does
(`Page.stopLoading` in Chrome, `window.stop()` from the driver's world in
Firefox, which asks for nothing again once it shows its own page):

- with the navigation, flow or self-test that leaves it, where the load
  failed, also where it is Chrome's own next try of one that did, where it
  is the request's own typed load (the page a navigation starts from
  included) and ran out of the request's time, where its document's time is
  over (the read limit, 10 s, from when it was asked), and where the
  caller of the flow, the navigation or the self-test hung up before its
  answer (F277);
- when its time is over, where it was younger than that and the tab still
  waits for it: a form the last step submitted or a page's own redirect is
  let arrive, and its cookies are kept, since a person who clicked would
  see it arrive too;
- as it fails, where no request has the tab then. A navigation the page
  left there begins by itself later is held to the same two rules.

Firefox asks a site that closes the connection without an answer again
by itself, within one request (8 times in the 10 s a young load has, at
a site that does so after 0.7 s). Those tries are left as a real Firefox
makes them: the driver reports none of them, and only a stop of the load
at once or fewer tries of the browser's own would end them, which a site
could see (the owner's decision of 2026-12-21, F277).

A visit whose caller hung up is not cut short: what the persona was to do on
the page is done to its end, and the context answers `context_busy` until
then. That is so where Kage itself was cut off from it; a server that stops
in the ordinary way closes the browser then (§16.6).

The tab waits for a page until it shows it, until the whole of it is
there, or until the load fails or brings none. An answer alone ends no
wait: Firefox's driver names it before the browser has enough to show, and
the tab shows the page before until then.

A stop with the request comes after everything of the result was read and
before the context is free again, so that the result is what it was; one
that comes later is taken back by the next request and by the context's
close, and the next request waits for one under way, so that no stop meets
another request's load. No request waits for what it leaves loading.
Within a request nothing changes, and a flow's later steps still find a
page Chrome's own reload brought. The page the tab was
sent on from sees what a person's Stop shows it: in Chrome its own
requests that were still under way fail (an `XMLHttpRequest`'s `abort`, a
`fetch` that rejects, an image's `error`), while Firefox ended those as
the navigation began and shows it nothing; its timers and later requests
go on, and its history is as it was. A page that came is never stopped,
though it was still loading when the time ran out: the browser does not
ask for it again, and what it goes on loading, or loads again (an image
whose connection the site closed), is the page's own. The stop has
1 s, in which Chrome must also show its page for a load that failed, since
a stop before it ends none of its reloads (a page the tab showed before the
load was asked for is an earlier failure's, and is not it); one that fails or
takes longer is a warning in the sidecar's log, never a failure of the
request, and the next request takes a fresh tab whatever it names.
A tab that is closed while its load fails may stay open in Chrome: it is
told again, five times at most, a second apart. One that stays all the same
is no tab of any later request, and the browser is replaced before the
next one.

**A page that moves under the hand (F192).** A page may send the tab on by
itself (a meta refresh, a script) while the persona's hand reads where it
is to scroll or wander, and the read fails because its document went away
(either driver's "execution context was destroyed", or "target page ...
closed", on a page that asked for a new document or changed its address
meanwhile). That ends the behavior of the navigation there, never the
request: the tab is given up to 3 s to have its new document answered and
loaded as the request's `wait.until` asks, the page is looked at again
(as after every dwell, below), and the capture says where the tab went as for any page that moved (a
refused name is `ssrf_denied`, an address nothing answers
`navigation_failed`). The behavior report counts what the hand did
before. Any other failure of such a read fails as it did; a flow's step
that meets one fails as before, with the driver's message.

**The page a result names (F201).** The page is looked at once it has
loaded, for the challenge wait (§12), and again after the persona's
behavior and dwell, where the capture is taken: the result's `title` (and
the challenge's script and frame hosts) are those of the page the tab
shows then, as its `final_url`, `status` and `dom_html` are. Before
2.0.3 the title came from the first look, so a page that moved itself on
during the dwell (a meta refresh after a second) kept its old title beside
the new page's address and document; whether a challenge was shown and
resolved is still the challenge wait's.

**How much of a page is read.** Every read cuts its text in the page: the
title at 8192 characters, the visible text at 200,000, the document where
it passes `max_body_bytes`, the links at 8,000,000 together. A document of
more than 8,000,000 characters is read in parts, all of one moment. A log
entry of the browser's is kept up to 8192 characters, and the newest
entries up to 8,000,000 together. Of the responses `capture.xhr` asks for,
each body is kept up to `max_bytes` and all of one page up to 64,000,000
bytes, as are those of all the pages a flow left; the later ones are cut
and flagged. A page that has `max_responses` of them has the bodies of
later ones read only where they may turn out to be another page's of the
tab.

**How much of an answer Kage reads (F304).** At most 128 MiB (134,217,728
bytes) of what a sidecar answers to one call, so that no answer fills
Kage's memory. A page's answer is its document, the body of its main
response where `raw` is captured, the responses of `capture.xhr`, its links
and its log, written as JSON; a flow's is that of every step that captured
a page and of the page it ended on. Files (a screenshot, a PDF) are not in
it. An attempt whose answer is longer ends `provider_error` with the reason
`answer_too_large`: nothing of the answer is kept, and it is not tried
again (§8.3). The site has served the page already and would serve as much
to the next persona, and a flow may have clicked and sent what may not be
sent twice. A page near the limit might have stayed below it on another
visit, since each visit scrolls and stays as it is drawn to; it is not
visited again for that. The persona's day counts the page, its browser is
closed, and nothing else is booked: no cooldown, no breaker, no pause.
When a flow passes the limit while it runs, the sidecar finishes the step
under way and begins no other. No step of it is reported, so every item of
its job ends with the reason.

---

## 11. Pacing and scheduling

Pacing profiles live in `policies/pacing-profiles.yaml`:

```yaml
human:
  gap_ms:        { dist: lognormal, median: 4500, p95: 15000, min: 1500 }
  rest_ms:       { dist: lognormal, median: 2200, p95: 7000, min: 700 }
  burst_pages:   { min: 4, max: 14 }
  burst_break_ms: { dist: lognormal, median: 60000, p95: 240000 }
  daily_cap_per_persona_per_domain: 300
  domain_concurrency: 3
  domain_rpm: 20
fast:
  gap_ms:        { dist: uniform, min: 300, max: 1200 }
  burst_pages:   { min: 50, max: 50 }
  burst_break_ms: { dist: uniform, min: 0, max: 0 }
  daily_cap_per_persona_per_domain: 5000
  domain_concurrency: 10
  domain_rpm: 300
```

A `lognormal` with `min` is a shifted log-normal: `min` plus a log-normal
fitted so the configured median and p95 hold exactly, density zero at `min`
and rising smoothly (no spike, no cliff). `max` is enforced by bounded
resampling, never clamping; samples are whole milliseconds. The sampler takes
its parameters as a value plus a seed, and median and p95 are scaled
per persona by a fixed factor from the persona seed, log-uniform in
0.8 to 1.25 (`kage_core::persona::pacing_factor`,
`PacingProfile::for_persona`; M7 applies it), so that
twenty personas never share one identical gap distribution. A wait that ends
a burst is `gap_ms` plus `burst_break_ms`, so the gap floor holds everywhere.
No drawn wait is longer than ten years, the longest a duration may be (§17).

Resolution order: request `pacing` → domain policy `pacing` → global default
`human`. A domain policy may set `pacing_locked: true`, which makes the
request value ignored (the response reports `pacing.applied`).
`domain_concurrency` and `domain_rpm` hold on the scheduler's own clock:
never more than `domain_rpm` starts within a minute as Kage dispatches
them. A site can see a request or two more within a sliding minute,
because between the start and the request a persona types the address
and loads the page in a time of its own (measured by the load test at 20 a
minute, on a machine with other work: never more than 20 starts within
60 s at Kage, up to 22 arrivals at the site, each 0.04 to 2.7 s after its
start). The start is the moment of the grant; an attempt's `started_at` is
written some milliseconds later, after two calls to the store, and is no
measure of the cap (F84). A limit: a turn that is given back, as it was
refused when it was booked, dropped before its attempt began (§14, F283) or
asked the site nothing (§10.1), keeps its start in the planner's memory. It
counts toward `domain_rpm` for its minute, and the persona's next page there
waits the gap drawn after it, though nothing was asked (F462). Global caps:
`scheduler.max_browser_sessions` (default 6), `scheduler.max_http_inflight`
(default 20). The scheduler is a priority queue (sync requests and an
operator's self-test, then jobs, then the manager's own warm-up and
self-test work, FIFO within) with per-domain and per-persona gates; it
never busy-waits.

**Visits.** A persona that fetched a page from a domain keeps that
domain's work for `visit_bursts` bursts (default 2 to 5), then leaves for
`visit_break_ms` (log-normal, median 25 min, p95 90 min, in place of the
last burst break). Other personas join only while fewer than
`domain_concurrency` are visiting, so a site sees a few households
reading, not twenty addresses taking turns; a flow that goes on to the
site counts as one more visitor there and waits for a seat as a page of
the site does (§10.5, F188). A sync request never waits for
a visitor's break: when every visitor is on a break that does not end
within `scheduler.visitor_wait`, another persona starts a visit, past
`domain_concurrency`; a visitor in its gap or on a page is waited for,
however many requests wait (F106). A session-pinned request waits for its
persona. On the
browser path the gap counts from the start of the previous page and is a
floor under the behaviour engine's own time on the page; a page is dwelt on
once. A persona's browser stays open for its whole visit, breaks included,
and `scheduler.context_idle` (5 min) after its last page; Kage closes it
(the sidecar's idle limit, a minute behind, is the backstop).

**The rest between two pages (F43).** The gap counts from the start of a
page, so a page that was read for longer than the gap would be followed by
the next one the instant the persona is done: measured at 1 to 3 ms after
the result came back, in both browsers. A profile with `rest_ms` puts a
seeded pause between the end of a page and the request for the next one
of the same sitting (`human`: floor 700 ms, median 2.2 s, p95 7 s, scaled
by the persona's pace; `fast` has none): the next page is not asked for
before the later of the gap from the start and the rest from the end. It
is the planner's (`kage_core::schedule`), drawn from a stream of its own,
so the gaps of a persona are the same with and without it.

**A persona's day.** Each persona has its own waking hours from its seed
(up 06:30 to 08:30, to bed 22:30 to 00:30 local time, drifting up to 20
min day to day). `active_hours: prefer` (the default) takes an awake
persona first, never wakes a sleeper for a job, and lets a sync request
wake one for a single page; `enforce` fetches nothing at night; `ignore`
ignores the hour.

**Nobody's volume is limited.** The daily cap is how much one persona
reads of one host on its own day, a default of the profile and not a
limit on the caller: a custom pacing replaces it. Past it, outside a
session, another persona reads on where one is free; a session's persona
waits for its own next day. A caller who asks a site for more than its
visitors read there in a day at their caps is told, and served all the
same (§16.7).

**Never in lockstep.** Every sampler is seeded from the persona, the domain
and the visit number and scaled by the persona's factor; nothing dispatches
on a shared timer; starts that a persona's own slot did not time are kept
apart from the previous such start of another persona by a seeded pause
(at least 150 ms, median 700 ms, p95 2.5 s).

---

## 12. Block detection and classification

Signatures are data (`policies/block-signatures.yaml`) with tests against
recorded fixtures in `tests/fixtures/blocks/`. Each rule has `vendor`,
`type`, and matchers on status, headers, cookies, body regex, URL, and
browser signals (script hosts, iframe hosts, interstitial text). Initial
rule set MUST cover: Cloudflare (managed challenge, Turnstile, `cf-mitigated`,
`cf_clearance`/`__cf_bm`, 403/503 "Just a moment"), Akamai (`_abck`,
`bm_sz`, "Access Denied" reference pages), DataDome (`datadome` cookie,
captcha-delivery.com), HUMAN/PerimeterX (`_px*`, "Press & Hold"), Kasada
(`x-kpsdk-*`, ips.js/p.js), Imperva/Incapsula (`incap_ses`, `visid_incap`),
AWS WAF (`aws-waf-token`, challenge.js), F5/Shape (heuristic), reCAPTCHA and
hCaptcha iframes, generic 403/429/5xx, and soft blocks (200 with
empty/boilerplate body, login wall, consent wall without content).

Classifier output:

```json
{ "outcome": "challenge_failed", "vendor": "cloudflare", "type": "managed_challenge",
  "confidence": 0.95, "rule": "cloudflare-just-a-moment",
  "retryable": true, "cooldown": "long",
  "vendors": ["cloudflare"],
  "evidence": ["status:503", "body:/Just a moment/", "cookie:__cf_bm"] }
```

Every verdict, including `ok`, carries `evidence` (the markers that fired)
and `vendors` (vendor hints seen on the page). `retryable` and `cooldown`
are scheduler hints: defaults follow the outcome, a rule may override
them. Nothing escalates (§8.1). Confidence bands are meaningful: a vendor
marker yields 0.9 or higher, a bare 403 or 429 without a marker about 0.6
with cooldown `short`. Vendor cookies and scripts on an otherwise good page
never make a block by themselves.

The signature file's `settings.max_body_bytes` (16 MiB as shipped) bounds
how much of a body the regex matchers scan, and nothing else. The matchers
that count (visible text, body bytes, shown frames) count the whole body
the attempt has. A body that was cut at the request's or the operator's
`max_body_bytes` (§9) holds only a part of the text, so that a count
settles what the part alone settles (more text than a rule's maximum);
where the missing part could change the answer the matcher is neither true
nor false, negated too, and a rule that needs it abstains (F88: a page cut
inside its head was judged blank, a page with a captcha's badge a captcha
wall). A pattern is found in the part that is there or it is not found.
The price is a wall that only its little text tells from a page with the
same marker, cut by a caller who asked for less than the wall's own few
kilobytes: a captcha widget, a login or consent wall, a page that only
asks for JavaScript, a blank page, some vendors' refusals. Its status alone
tells then. With a 403 or 429 it is a `generic` block with the short
cooldown, no longer the vendor's; with a 5xx it is the `generic` server
error, without one; with any other status it is `ok` with `truncated:
true`. A rule that a blocking status, a header or an interstitial bounds
judges a cut body as it judges a whole one.

At levels 2 and 3 a request's own `max_body_bytes` takes no part in the
verdict: the sidecar is asked for the document up to the operator's
`http.max_body_bytes`, the matchers judge that, and only then is it cut to
the request's limit, byte for byte where the sidecar would have cut it.
What is extracted, stored, cached and returned is that cut, and
`truncated` speaks of the request's limit. A file the browser saves is no
part of this: nothing judges its bytes, and the browser gives it up at the
request's limit (§10.2). The sidecar is still asked for
no more than the request's limit, and the first part is judged, where the
request captures the body as it was sent (`raw`) and where a step of a
flow captures a page. Levels 0 and 1 judge what they download, which the
request's limit bounds.

On the browser path, a detected interstitial is given up to
`browser.challenge_wait_ms` (default 15 s) to self-resolve with behavior
running; if the page proceeds, outcome is `challenge_passed`.

---

## 13. Crawler

Job type `crawl`: `seeds[]`, `allow[]`/`deny[]` (regex on the normalized
URL), `max_depth`, `max_pages`, `same_site_only`, `use_sitemaps`, `sitemaps[]`,
`defaults` (what every page is fetched with: any field of a fetch request
but `url`, `session_id`, `method`, `body` and `request_kind`, so `include`,
`pacing`, `level` (required) and `behavior` are a crawl's as they are a
fetch's; at level 0 every page is typed, its links are read from the
markup, `visitors` is refused, and sitemaps are asked for
by the plain client from the site's plain exit; `headers` go to the
origins of the seeds, a `Referer` among them in place of the page that holds
the link (level 1), and a page of any other origin gets only those that
cross origins on a redirect. A crawl follows the rule of its own level: the
ten names of §16.4, without `Referer`, at level 0, and the nine of §9, with
it, at level 1; F306, F307),
`visitors`, `session_id`, `webhook`. It needs the `crawl` scope besides
`jobs`. (`personas` of the first draft is `visitors`: a count, as in a
batch. No request names a persona.)

**The reader.** A crawl reads a site the way a reader goes through it,
not breadth-first. Its first page is typed. From then on the next page is
(1) a link in the text of the page that is open, in document order; (2)
when it has none left, a link in the text of a page at most
`crawl.back_limit` (3) entries back in the tab, the nearest first, which
the persona goes back to and clicks there: a reader who has finished an
article goes back to the listing for the next one, but not over an
address that may not be read (below); (3) a link of the open
page's menu (what the site repeats on every page: navigation, header,
footer, side bar); (4) a link of a menu within those entries back; and (5)
only when the tab holds nothing more an address is typed: the oldest that
waits, of the least depth. On the http path, which has no tab, the page that holds the
link is the request's `Referer`, as the click would make it, and a typed
address names none. A link is followed under the address its own page
gives: a page is one entry however it is spelled, and the crawl keeps how
each page spells the links it holds, so the browser finds the link it is
told to click and the site is asked for what its own page says. Measured
with the frontier itself on tables of links, inside three links of the
home page (`cargo run -p kage-crawl --example reader_order`):
breadth-first types 96 % of the addresses of a shop and 79 % of a blog's,
each a navigation without a `Referer` and with `Sec-Fetch-Site: none`;
this order types 8 % of the shop, one address of the blog's 344, and one
of the first hundred pages of either. Taking a menu link of the open page
before going back (the first version of the order) typed 9 % and 7 %
there, and 11 of the 18 pages of a listing of ten articles with a menu on
every page, where this order types one: the menu leads away from the
listing before it is exhausted. A link no reader can see
(§10.4: not rendered, transparent, off the page; on the http path what
the markup itself hides) is never followed and is counted as `hidden`:
the trap for crawlers. In a browser every page is scrolled and dwelt on
like any other, for as long as the persona's patience with it lasts, and
the persona rests before the next one (§11).

An entry the persona goes back over is loaded anew where the browser kept
nothing of it (Firefox keeps none here, Chrome not every page), at the
address it showed last, which its page's script may have written there
(`history.pushState`). So before a page is sent whose link stands some
entries back, the crawl looks at the address of every entry on the way
there: where `deny` names one, what it knows of the tab is dropped and the next
address is typed, as where the tab holds nothing more (F53). That look is taken
before the page's first attempt. Once a browser made one, every later one in a
browser (a retry, a page that waited and is sent again) has its address typed:
the attempt before it may have left the page with the link, and going back to
it would ask for the address its script wrote.

The persona goes back at most as many entries as the crawl's record of the
tab says the page stands behind, so that a tab with entries the crawl does
not know of (a page's script made some) is not searched further: the address
is typed. And the record holds only what is certain; where it is not, it is
empty. A page tried in a browser before the attempt that read it is all there
is in the record afterwards, for the tab still holds what the earlier attempt
opened. So is one that sent the tab on by itself, by a script, a `meta`
refresh or a form (`documents` that no redirect joins, §14), or whose
documents cannot all be named: it may have left an entry behind the page it
ended on. Where it ended on an answer with no content, which is no page of
the tab, the record is empty. A page that was tried and put off, or was under
way when another worker took the crawl up, leaves
the record empty. Where the persona stood on the page, found no such link and
typed the address, the entries it went back over are dropped and no others
(`backs` of the entry's report), also where a file answered. Where it did not
find the page as far back as the record has it, clicked a link that led
nowhere, or did not click because its hand did not come to rest on the link,
the tab holds or may hold entries the record lacks, and nothing of the record
is kept. Of a click that a file answered the browser does not say how far back
it was: where the page of the link was not the open one, that page alone is
kept. The price is that the links left on a listing are typed after such a page.

**One visitor per site.** A site is a registrable domain (the public
suffix list that `kage-http` pins). One persona reads it, and every page
goes through the scheduler like any other fetch: the same pacing, visits,
breaks, waking hours, breaker and cooldowns, and another persona takes
over only when that one cannot go on. `visitors` asks for more, up to the
`domain_concurrency` of the pacing in force, refused beyond; each has a
tab of its own. A job-level `session_id` pins every page to the session's
persona, and `visitors` above 1 beside it is refused (F709). A `max_pages`
that is more than the visitors read of a site in a day is accepted with an
advisory (§16.7). A page that a redirect took off the crawl's sites is kept
and not read on from: its `links.found` is 0. With `same_site_only: false` a
link to any site is followed inside the same limits, each site with a visitor of its own; every address
passes the SSRF guard before it is asked for, and one it refuses is
counted (`ssrf_denied`) and never requested.

**Scope.** `max_depth` (default `crawl.default_max_depth`, 3, at most 32)
is the least number of links from a seed by the shortest way the crawl
finds: a page found deep and later linked from nearer is lifted, with what
it links to, and read if that brings it inside. `max_pages` (default 100,
at most `jobs.max_items`) counts pages asked of the sites, a page that
failed included. `allow` and `deny` (at most 32 patterns of at most 512
bytes each) match the normalized URL; a seed is read whatever `allow`
says, and `deny` wins everywhere: a seed it matches is refused with the
job, and a page is not read by way of a redirect to an address it matches
either (F53). At levels 0 and 1 such a hop is not asked for; a browser
follows by itself, so its page is judged after the fact, on every address
it went through, and dropped. The page's item fails `provider_error`,
reason `redirect_denied`, not retried, with the address as its result's
`final_url`; nothing of the page is kept, and none of its links becomes a
page of the crawl. `allow`, `same_site_only` and the skipped extensions
are for links and are not asked about a redirect. An address that ends
like a file (`crawl.skipped_extensions`) is not a page. The crawl keeps at most `crawl.max_frontier` (50 000) addresses;
what it finds beyond is counted (`dropped`) and forgotten.

**URL normalization** (`kage_core::urlnorm`, pure, property-tested):
scheme and host lower-cased, the host in its normal form (below), default
ports removed, the fragment removed,
tracking parameters removed by a configurable list (36 by default), the
query sorted, the trailing slash kept as written. `www.` is not folded and
`http` and `https` are two keys: they are two addresses to a site.

**The normal form of a host** (`urlnorm::normal_host`, F104). The dot of
the DNS root that may end a fully qualified name is no part of it:
`example.org.` is `example.org` to everything keyed by a host or a site
(the policy, the breaker, the cooldowns, the pace, the daily cap, the
visits, the scout, the plain exit, the cache, a crawl's
frontier). The API's parsers and the pipeline put a request's URL in that
form as it arrives, so it is stored and asked for without the dot; the
sites of a flow's `goto` steps and the site its last page showed are read
in that form too (§10.5), so `pay.example.` is the later site
`pay.example`, and `shop.example.` in a flow of `shop.example` none. A
crawl asks for a link that has it without it. A name with an empty label
(two or more dots at its end, one at its start, two in a row) names no
host: the SSRF guard refuses it on every road (§19).

**Duplicates.** A crawl holds one entry per normalized URL and never asks
for one twice; the end of a redirect counts, so a page that another
address redirected to is not asked for again under its own (`already_read`).
An address of any length a request may have (8 KiB) has its entry: the
store tells two apart by the SHA-256 of the normalized URL, since an index
of Postgres holds no text that long (F520: one link of some 3000
characters stopped the crawl).
What a page says is its text without what the site repeats on every page
(`nav`, `header`, `footer`, `aside` and their ARIA roles), white space
collapsed: its SHA-256 is the content hash, and a 64-bit SimHash over
three-word shingles is its fingerprint (none under 24 words). A page with
the hash of a page read before is a duplicate (`duplicate_of`); its own
links are not followed from there, they are the original's. A page whose
fingerprint differs from an earlier one's in at most
`crawl.near_duplicate_bits` (6) of 64 bits is flagged
(`near_duplicate_of`, with the bits) and read on from. Both are fetched
and stored like any page. On the fixture site the near pair is 5 bits
apart and the closest unrelated pair 22 (median 31); a page with 1 % of
its words changed is within 6 bits 95 times of 100.

**Sitemaps.** Off unless `use_sitemaps`, or `sitemaps` names some: a reader
does not ask for `/sitemap.xml`, and a site that watches for the request sees
it. When on, the sitemaps of the seeds' sites are read before the first page of
each site by the site's **scout** (§14): the one persona that asks a site for
what no reader asks for, is not the site's reader and never becomes it, a
Firefox persona when one is free (Chrome saves a gzipped sitemap as a file and
shows nothing of it: `sitemap_unreadable`; a file a browser saved and showed
nothing of is no empty page, and turns nobody away). Nothing but `/sitemap.xml`
is guessed. A crawl may name files itself (`sitemaps`), which are read first:
each on the site of a seed, at most `crawl.max_sitemaps` of one site, and
refused as a seed is (the guard of §19, `deny`; a problem names its place as
`item`). `deny` holds for every sitemap: neither `/sitemap.xml` nor a file an
index names is asked for or listed where a pattern matches it, and a redirect
to such an address ends the file's fetch `redirect_denied` as it does a page's
(`failed`; a browser has followed it by then, and the file is dropped). A
sitemap's name is checked like a page's, just before it is asked for (F490):
`failed` where the guard refuses it. Each file is a typed navigation through
the scheduler in the scout's browser: those named, `/sitemap.xml`, and what an
index names of the same site, at most `crawl.max_sitemaps` (10) files per site
(up to 1000 further ones are listed as `not_read`; a file is known by its
address without the fragment, F661; one whose address is longer
than a request may name is not listed) and `crawl.max_sitemap_urls` (50 000)
addresses per file, in the scout's own window (the sidecar returns the file as
the server sent it, `capture.raw`). At level 0 the plain client asks for each
file from the site's plain exit (§25), and the file is read from the body it
got, as a browser's is (F99: it was not read, and every sitemap at level 0 was
`sitemap_unreadable`). At every level a file is read up to
`http.max_body_bytes` (10 MB): a longer one is cut there and is
`sitemap_unreadable`, or, where the cut leaves it readable (between two
tags, or in a text), `read` with the addresses before it, and nothing says that it was
cut. What they name are places to start from at depth 0,
inside the scope and `max_pages`; `lastmod` is kept and shown and orders
nothing. Where no persona but the reader could ask (`no_scout`) nobody asks,
and a scout the site turned away is not waited for through its cooldown: the
crawl reads on without the file.

A crawl takes links and text from a page that is an HTML document only:
its `Content-Type` says HTML, or it says nothing and the body begins as
HTML does, as a browser's MIME sniffing takes it (crawl-01). A JSON, XML
or plain-text body gives no links, typed or not, at any level (F118: at
level 0 the escaped quotes of a JSON body were read as an attribute's and
an address was made up). A link the browser answers by
saving a file is a page that was read and holds no links (its result is
`ok`, reason `download`), counted as reached by none of the ways: its
reader stays the site's reader, and its tab still shows the page the link
stands on, from which the next page is clicked (F120). A link answered
with no content (`204`, `205`) is a page reached by its click, `ok` with
its status, landed where it was asked, that holds no links: its tab, too, still shows the page the
link stands on (crawl-02).

An address no request can be made for (longer than the 8192 bytes a
request may name) is no page: `skipped.invalid_url`, never an item that
fails (F139). At levels 2 and 3 the sidecar leaves such a link out of the
page's, so that it is not counted.

**The job.** A crawl has no items when it is accepted; an item is added
for every page it asks for, in the order it asks, and paginated like a
batch's. An item's `crawl` says the page's depth, how the crawl came to
know it (`seed`, `sitemap`, `link`) and on which page, how it was reached
(`typed`, `click`, `back_click` with how many entries back, or `referer`
on the http path), where a redirect ended, its content hash, what it
repeats, how many links it held and how many were new, and for a browser
page how its scrolling ended. A page the site answers with an error
status is a fetch that was made, stored like any other, and no page of
the crawl: nothing is taken from what an error page says, and the crawl
counts it as `failed`. So is a page whose document could not be read, in the
browser or inside Kage: its item is `succeeded`, since an item says how its
fetch ended and `failed` what the crawl could not read; `missing` of its result names
`extract` with the reason (§10.2), and its `links` and `content_hash` are
null, not those of an empty page. Where the browser brought its links all the
same, the page counts as read and the crawl goes on along them.
The job's `crawl` counts what it discovered,
fetched, failed, skipped by reason, found repeated, how its pages were
reached, its sitemaps, and why it
stopped reading (`completed`,
`max_pages`, `cancelled`, `expired`, `failed`). Cancel, pause, deadline and
idempotency are a batch's (§16.6); a cancel finishes the page that is
being read and asks for no other.

**Storage.** The frontier is `crawl_frontier`, one row per address, kept
in memory by the one worker that holds the job's lease and written
through before it acts. A page is claimed for its item with `SELECT …
FOR UPDATE SKIP LOCKED` before the item is added, so no page is asked for
twice even when a job changed hands, and a crawl that changes hands goes
on where it stands. What the crawl takes from a page (where it ended, its
links with whether a reader can see each, its text) is stored with the
page's result (`results.reading`) and forgotten once the crawl has
recorded the page: a crawl that changed hands between the two takes the
page's links from there and reads on from it (F49). There is no second worker: the job worker of §16.6
works crawls.

---

## 14. Extraction and the scout

**Extraction.** `include: ["extract"]` returns what the page says, read
from the document the visit captured (the DOM in a browser, the body on
the http path when it is HTML) at the end of the attempt that got the
page, never by a second request. `extract` is null for a fetch that did
not get its page and for a response that is no HTML document: one whose
`Content-Type` names another type, or one that names none and whose body
is no text by the sniffing that keeps `raw_body` null (§9; F180). A `204`
without a `Content-Type` has an object with nothing read in it at levels 0
and 1, and null in a browser (F611). One
tree is parsed per page: a crawl reads its links and its text from the tree
extraction works on (`kage_crawl::html::Document`). How deep a page nests
is the site's choice, and a page is hostile input: the parse and every
walk over the tree (the links and the text a crawl reads, the main
content, the rendering as text and as markdown) are loops with a stack of
their own, never a call per level of nesting, so a page nested five
thousand or fifty thousand elements deep is read whole on a worker's
2 MiB stack and the result says what the page says (F97). No depth is
capped and no result is cut for depth. The work is bounded by the page
too: html5ever's tree builder looks through the open elements for some of
the elements it meets, so its time grows with the square of the nesting
(5000 elements 31 ms, 20 000 half a second, 200 000 over a minute), and
the parser is fed the page in slices of 4 KiB with the clock read between
two: a parse that has taken ten seconds stops there, and the document is
what was parsed until then, which `extract.truncated: "parse_time"` says
(F147; a page nested fifty thousand deep is parsed in a few seconds). A
parse stops as well, and says the same, once its tree holds more nodes, or
more attributes, than the page has bytes (a hundred thousand in a shorter
page). The
markdown grows with the page as well: quotes, lists, tables and definition
terms nested past sixteen are written as the blocks they hold, in the
sixteenth, and inline marks past sixteen as their text, so that no line
carries more than sixteen prefixes and no block is copied once per level
(F173).

The object: `title` (the document's `<title>`), `description`,
`canonical` (absolute), `lang`, `published_at` and `modified_at` (from
JSON-LD, then `article:*` metadata, then other metadata, then the first
`<time>` of the document that has a `datetime` and says it is that date
(F695): `itemprop` `datePublished` or `dateModified`, the class `published`
or `entry-date`, `updated` or `modified`, or `pubdate` for `published_at`;
one without such a mark is not read; in UTC when the page named a zone, as
written when not),
`meta`, `opengraph` and `twitter` (a name to the list of its values, in
document order), `jsonld` (every block that parses, a top-level array as
its members, at most 64; `jsonld_skipped` counts the rest), `links`
(`url` absolute, `text`, `rel`, `same_site`; what a reader can see, at
most 5000, with `links_truncated`), `headings` (`level`, `text`, `id`:
those of the main content, and before them, when it holds no `h1`, the
page's first one that a reader sees, which is in neither `text` nor
`markdown`; one in a `nav`, an `aside`, a `footer`, a `dialog` or an element
with such a role or the role `banner`, `search`, `alert` or `menu` is left
out, one in the page's own `<header>`, often the site's name, gives way to
any other before or in the content, and one after the content is taken only
when there is no other, F694),
`text` and `markdown` (the main content), `word_count`, `thin_content`,
`truncated` (null for a whole document; `max_body_bytes` when the body
was cut at the limit, §9, `parse_time` when the parse stopped before its end:
what is said of the page is said of its first part, F122; `extract_size`
when what is extracted reached the most an extraction holds). The request's
`extract: { markdown, links }`, both true unless said, leaves either out.
What a reader can see is the browser's word at levels 2 and 3: the
browser is asked for the links of its document with whether each is shown
(`capture.links`, the crawl's own, §13), and a link it reports hidden (a
style sheet's `display: none`, the oldest trap) is left out as a crawl
leaves it out, as often as the browser saw its address hidden; at levels 0
and 1 only what the markup itself hides is known (F123, D48). The
browser's address and the extraction's are compared in one spelling: a
character that delimits nothing (`^`, `|`, braces, a backtick, quotes,
angle brackets, a space) counts the same as itself or percent-encoded, as
Firefox and Chrome encode `^` in a path and Chrome `|`, where Kage's parser
keeps them (QA round three, extract-06: such a hidden link was kept).

The main content is Readability's scoring (the algorithm of Firefox's
reader view) ported onto that tree in `kage-extract`, with three rules of
Kage's own: what the markup names as furniture (`nav`, `aside`, `footer`,
the ARIA roles of the same, dialogs: the role `dialog` and the
`<dialog>` element, open or closed, a closed one also being what the
markup hides; QA round three's extract-05; and the other roles that the
reader view leaves out, `alert`, `alertdialog`, `menu` and `menubar`, with
`search`, F547) is never content, and a page without
a candidate has no content, unless it has a `<main>`: where the rules
find less than a few sentences (500 characters) and the page's first
`<main>` a reader sees holds more, the `<main>` is the content whatever it
holds, a table, a list or short paragraphs, without what the markup hides
and the furniture in it, and not cleaned (the owner's decision on F141,
2026-11-05, an amendment of D48 for `<main>`: a page of prices or of a
poem has no paragraph to give points, and its markup says where its
content is; `<article>` and `role="main"` are not taken whole);
bylines are metadata, not content; where the
chosen element is one of three or more alike (the posts of a thread) the
others are content too, and a figure between two parts of the content
belongs to it. A `<sup>` that holds only digits and signs is written with
the superscripts of Unicode (10⁶, mc², a footnote's bare number too), any
other and every `<sub>` as its text; of a formula in MathML an exponent is
written like a `<sup>` and a fraction as `1/2`, in brackets a part of more
than one token, an exponent or an index that holds a fraction, and a fraction
that has one; a fraction
without its line (`linethickness="0"`, a binomial coefficient) has no slash,
and `<sup>1</sup>/<sub>2</sub>` stays `1/2` (F696). The superscripts, this
slash and these brackets are the only characters of the text that the page
does not hold: the quotation marks a browser draws around a `<q>` are not
added. The markdown is written by the same walk as the text:
headings, nested lists with the numbers a browser shows (`start`, an item's
own `value`, `reversed`; a `type` of letters stays numbers, and a number
markdown has none for, below zero or of ten digits, is a `-`; F693), fenced
code with its language, GFM tables with a
header row as wide as the widest one (a shorter row stays short) and an
empty cell for every place a `colspan` or a `rowspan` covers before a row's
last value, so that each value stands under its column (F692; at most 262,144
in a page, past which rows are written without them and `truncated` says
`extract_size`), absolute links. A cell or an item that is left out of the
content though the page shows it (a byline, one for sharing) keeps its column
or its number. The markdown says what the page says: every character that
would be read as markdown where it is text is escaped (`~` and an `&` that
would read as an entity among them), a parenthesis or a
backslash in a link's or an image's address is escaped, and a `|` in code
in a table's cell is escaped, as GFM wants it there (F142); so is a mark
that would start a block at the start of every line a hard break starts,
or alone (`#`, `-`, `+`, a line of `=`), a `!` right before a link,
and the closing `#`s a heading's text ends with (QA round three's
extract-02). A code span holds no code span, mark or link: nested
`<code>` and what is inline in it are one span with their text, so that
the markdown grows with the page and not with the square of its depth
(QA round three's extract-01). `thin_content` is true when the main content
has fewer words than `extract.thin_words` (80). A word is what stands
between two white spaces; in a script written without them (Chinese,
Japanese, Thai, Lao, Khmer, Burmese) every letter counts as one, without the
signs above and below it (F691). A thin document gave its
reader next to nothing, which on the http path usually means scripts or
a wall. The result does not guess which.

Measured word for word against text marked by hand: on the ten fixture
pages of ten kinds (`tests/fixtures/extract/`, written, not recorded;
each has a golden file that `just goldens` regenerates and `just test`
compares) the mean F1 is 97.0, against 76.2 for the furniture rule of §13
alone; on three further pages written afterwards and never tuned on
(`tests/fixtures/extract-heldout/`) it is 97.7.

**The scout.** A reader never asks for a site's `/robots.txt`, so the
request marks the address that makes it. Kage therefore asks no site for
it, at any level, and has no setting that would (ADR 0027, D64): what a
site's rules allow is for the operator to know and to keep to, with a
crawl's `allow` and `deny`, the floors and paces of the domain policy and
the choice of what to fetch at all. Two kinds of request that no reader
makes are left, and each marks the address too: a crawl that reads
sitemaps asks for them (§13), and the plain client of
level 0 says that it is Kage and leaves by one address (§25). Were that a
reader's address, the site would see it do both.

- **Who asks.** The site's *scout*: one persona per site (registrable
  domain), which asks for its sitemaps and lends level 0 its proxy where
  the pool has no plain exit of its own, and never reads a page of the
  site; the pipeline keeps it out of every other fetch of the site, a
  session's too: a session whose persona it is, or has become since,
  fetches nothing of the site (`409 session_persona_conflict`, constraint
  `site.scout`; QA round four's pool0-04), and a session opened for the
  site is not pinned to it. A persona whose address the site knows as a
  plain exit is kept out in the same way, and is never the scout (§25,
  F74). A site has a scout only once one is needed, and it is remembered
  (`site_scouts`), so that one address is marked and no other. A host that
  leaves from its own connection with one persona (`egress.mode: direct`,
  `egress.direct.personas: 1`) has nobody else: that persona is its own
  scout, and none of what follows holds it back.
- **Sessions.** The persona of a session opened for a host of the site does
  not become its scout while the session is open, as long as anybody else
  can ask: the session records its host (`sessions.domain`), and the scout
  is chosen, by a fetch or on the operator's word, as if that persona had
  read the site, with no session opened between the look at the scout and
  the session stored (F248). A session opened for no host, or one whose
  persona was the scout already, is kept from the site by the `409` alone.
  The sessions of one key never close a site for every key while a persona
  that has not read it is left to be its scout (F264): where a scout cannot
  be done without and only personas in sessions for the site are left, one
  of them is the scout. That is so at level 0 when the plain client leaves
  by the scout's proxy, and on the operator's word when the site's scout is
  not ready or it has none; a crawl reads on without the sitemaps instead.
  Of the personas in sessions for the site it is one the fewest keys hold,
  where the key with the most open sessions for the site (each of them, at
  a tie) is not counted; the order below and the draw decide among equals.
  So that key gives a persona it has to itself where it has one, and where
  it puts its sessions does not move the draw. Other keys can still raise
  the odds against one persona: keys that open sessions on every persona
  but that one leave it the one the fewest keys hold, and any rule of
  fewest keys can be moved so by keys that add sessions (review of #122).
  The harm is one `409`: that session meets it from then on, and its caller
  opens another.
- **At the turn.** A fetch that waited for its turn is no reader yet, so
  the site's scout is looked at again when the turn is granted, before
  anything is sent (the turn is then given back whole: the persona's page
  of the day, when it last asked, the breakers' trials, and the seat on
  every site of a flow, though not its place in the pacing, §11; F283; so
  is a turn whose caller left before its attempt began): a session's
  request is then refused as one whose persona was the scout from the
  start (a job's item ends with the error `session_persona_conflict`), and
  any other goes to another persona with no attempt spent.
- **The choice** is, in this order: the persona that asked before; a ready
  persona the site's policy keeps from reading anyway (another country or
  engine), which costs the site no reader; a ready persona that has not
  read a page of the site for `egress.scout_quarantine` (30 days), as
  long as the readers the fetch needs stay, first one whose engine keeps
  another persona that may read the site (ready or not), so that a site's
  only Firefox stays its reader while a Chrome can ask (F51); nobody.
  Never a persona that read the site within the quarantine: after it, one
  address that both read the site and asked it is the price of a site
  that would otherwise have no scout for good once every persona has read
  it. Among equals a Firefox goes first, and then the site's name draws.
  While a scout is not ready (its proxy down, the persona cooling), the
  site's sitemaps are not read; level 0, where it leaves by the scout's
  proxy, waits only while that proxy is down;
  `POST /v1/admin/sites/{site}/scout` gives the site another one, chosen
  by the same rule for one reader and never the one it had (`409
  no_matching_persona`, and the site keeps its scout, when nobody else
  may ask).

**Where a redirect leads.** An address a redirect leads to is held against
the `deny` patterns of the request's crawl (§13), and no persona is to read
a page of a site whose scout it is (F53). When that can be known depends on
who follows the redirect:

- *Levels 0 and 1*: Kage's clients ask before each hop. A hop `deny` names
  is not asked for: the attempt and the request end `provider_error`,
  `redirect_denied`. The persona of a level 1 attempt is never led to a
  page of a site whose scout it is: its client stops at the redirect
  (`provider_error`, `redirect_scout`) and another persona makes the
  attempt, which spends no retry; a session's request ends
  `session_persona_conflict`, as one that names the scout does, after its
  own address was asked (a `POST` sent), and a `POST`, or a request no
  other persona may make, ends `redirect_scout`. Where the store cannot say
  whose scout the persona is, the client stops too (`store_unavailable`)
  and the attempt is made again, a `POST` never.
- *Levels 2 and 3*: a browser follows by itself, and its requests are
  not intercepted. What the sidecar reports of the way is judged once
  the page is there: every document the tab went through (`documents`
  of the page result), which is the address
  asked for, every hop of a redirect, every page a script, a `meta`
  refresh, a form or the persona's answer to a consent dialog (§10.4)
  sent the tab to while it was open, each in turn, and last the document
  the page was read from, also where the browser had it without asking
  (prerendered, or kept in its cache); and every HTTP
  redirect of the page's main navigation, which Chrome does not all
  hand the driver (F167). An address a script only wrote into the
  address bar (`history.pushState`, `replaceState`) asked the site for
  nothing and is not judged: the page was read from the last document.
  Nor is a link to an app (`tel:`, `whatsapp:`), which asks no site. Where a
  page's script goes to an address of a site that redirects to an app, that
  address was asked for and is judged; the tab keeps the page, which is the
  result with its own status, and the redirect is none of the page's (F689).
  A script can do so within its document's origin only, so an address
  shown of another origin is judged whether or not a document names
  it. With an entry, what the browser asked for on the way back to the
  page that holds the link is on the way (§13).
  Where a sidecar names no documents, or not all of them, the address
  the page showed is judged as one asked for, beside the redirects and
  the documents it does name: the cautious choice. It names not all
  where there were more than 64 (the last one always has its place), one
  had an address longer than 8192 characters, the page did not say which
  document it is, the tab moved on while the page was read (the document
  that was read is listed all the same, before where it went), or Kage
  cannot read one as an address, which the SSRF guard refuses besides
  (§19). A page that moved on more often than 64 times while it was read
  is refused that way: nobody can say which document was read. So is one
  that waits for an address longer than 8192 characters, or sent its tab
  to a file at such an address, though the page itself was read: a known
  limit. The address shown is judged as one asked for, too, where a job's
  page is taken up again: the attempt stores the address shown and not
  that a script wrote it, and the last document as a hop where a script
  wrote over another one than the address asked for.
  *An address the tab was sent to and that never answered*, of which
  nothing was read, is held against `deny` too, since the tab did ask for
  it. It is no page the persona read there: none is booked, its site keeps
  its scout (who makes none of the request's later attempts), and it is
  not stored with the attempt as a hop. Such are the documents the sidecar
  heard no answer to (`documents_unanswered`: one still under way when the
  page was read, one the page broke off by going on to another, and a
  `304` Chrome had kept no page for where the tab went on after it, though
  its site was heard: nothing was read there either), the address in
  `unanswered_url`, and the address of a page the browser could not load
  and that has no status; each behind a redirect too, and none where the
  same address answered another time.
  Chrome's own try of an `http` address over https (§10.3) is held
  against `deny` as well. It is told by the internal 307 from the https
  address back to the same `http` one, where no redirect sent the tab to
  the https address. An https origin that itself answers Chrome's try with
  a 307 to the same `http` address looks the same and is taken as one. The
  try is not stored with the attempt: a job taken up again judges the rest
  of the way, and its next attempt the try.
  A page reached over an address `deny` names is dropped: nothing that was
  read is kept or handed on. A browser cannot be stopped before a redirect
  to a site whose scout its persona is: the persona has read that site
  then, and is its scout no more from that moment. The same holds for a
  flow, whichever step sent its tab there, and for a tab its page opened,
  answered or not (the sidecar does not say), also one whose address was
  too long to name, by its origin (F414); a site a step names is the
  flow's own, and its scout runs no such flow. A server that goes away
  before this is written down leaves it to the claim that takes the
  request up again or ends it, from what is stored of the attempt, and the
  page is counted once (F317). What is stored of a flow is the way of the
  page it ended on: a page of an earlier step is not known any more then.
  Neither is that of a fetch nobody takes up again (its caller waited for
  it), nor where the steps of a flow led that was cut by a cancel or ended
  with nothing kept (`ssrf_denied`, `too_many_redirects`). The scout keeps
  its role in all of these. When the site needs a scout again, another is
  chosen, among the personas that have not read it for
  `egress.scout_quarantine`; where the site's level 0 traffic leaves by its
  scout's proxy (§25), it leaves by the new scout's from then on.
- *The scouts of every site on the way* make none of the request's
  later attempts, at any level and whatever the attempt is made again
  for. A job taken up again judges every address its last attempt went
  through, as stored with the attempt, before it asks anything.
- *What the result says*: `final_url` of a refused request is the address
  that was refused. A refused request has its attempts, which say what the
  site answered.
- **Not covered**: what a page itself asks for (its scripts, images and
  frames), as for a person's browser, and a flow, whose steps are its
  caller's.

---

## 15. Caching

Opt-in per request (`cache_ttl_s`) or per site (the policy's
`cache.ttl`). A request whose key holds a result that is young enough is
answered with it: no persona, no visit, no pacing, nothing asked of the
site and no page of the key's daily budget, and so also while the site is
paused or the pool sleeps. It counts against the key's requests per
minute like any call.

- **The key** is everything that changes what a result holds, and
  nothing that only changes when or how politely it is fetched: the
  normalized URL (as a crawl normalizes it, §13), the method, the body,
  the request kind, the caller's headers, the level, the
  include set (a result with more parts is
  not cut down for a request for fewer), `wait`, `behavior`, the
  `screenshot`, `pdf`, `xhr` and `extract` options, `max_body_bytes`, the
  persona hints as asked (never the country of whoever happened to
  fetch), and the API key, unless the site's policy says `cache.shared`.
  Not in it: `cache_ttl_s`, `timeout_ms`, `max_retries`, `pacing`.
- **Age.** An entry lives as long as the request that wrote it asked for,
  and is served to a later request only while it is also no older than
  that request's own lifetime: nobody gets a page older than they asked
  for. `cache_ttl_s: 0` is never. More than the site's `cache.max_ttl`
  (the configuration's, 24 h and never beyond the retention of results,
  unless the policy sets a shorter one) is refused with
  `cache_ttl_too_long`, not cut.
- **What is kept**: a result with the outcome `ok` or `challenge_passed`
  and a `2xx` status whose extraction, when there was one, is not thin.
  Never a block, a failure, a refused redirect or an error status, and
  never half a page: a body cut at `max_body_bytes` (`truncated`, §9) or
  a document whose parse stopped before its end (§14) is not kept (F122), nor
  is a result that lacks what was asked for (`missing`, §10.2) for another
  reason than `no_document`, since it may come the next time (F266).
- **Who reads and who fills.** A fetch and an item of a batch read and
  fill. A page of a crawl fills and never reads: a page that is not
  visited is not open in the tab, and what it links to cannot be clicked
  from it. Measured on the fixture sites in the reader's order: with half
  of a site cached, a fifth to a half of the pages still asked for would
  arrive from nowhere (no `Referer`, `Sec-Fetch-Site: none`), where the
  reader's order has 0.3 to 8 %. A flow has no part in the cache; a
  request in a session neither reads nor fills it (what a session sees
  depends on its cookies).
- **A hit** is a request and a result of the key that asked, with
  `cached: true`, `cached_at` (when the page was fetched), no attempts,
  the stored extraction, artifact rows of its own that
  point at the stored bodies, and the persona handle only for the key
  that had the page fetched. What the persona did on the page, the
  browser's log and what a capture fired in it are the stored visit's;
  the pacing is the hit's own, which waited for nobody (F36). Purge and
  retention of one key take nothing from another. A hit whose stored body
  is gone (its row, or its file from the artifacts volume: a disk restored
  without it, an operator's cleanup) is a miss and a visit, which fills
  the entry again, never `cached: true` without the body it was asked for
  (F124).
- **Storage.** `response_cache`; an entry goes with the result it serves,
  found by an index (F381), and is swept when it expires.
- **Two at once (F52).** Of two requests with one key under way at the
  same moment in one process, the second waits for the first and is
  answered from the cache with what the first one stored, the moment it
  stored it: one visit, and one page of the daily budget (the second's is
  counted while it waits and given back, F660). When the first stored nothing (a block, a
  failure, thin content) the second makes its own visit. It waits as
  long as the request waits for anything: a job's fetch stops with its
  job, a synchronous one that outlasts the wall time is carried on as a
  job and still waits. A crawl's page holds its key for others and
  waits for nobody. Two processes each fetch.
- **Not built**: the same crawl asked for again inside the lifetime
  visits every page again; serving it would be all or nothing (the
  earlier job's pages as a whole), which needs an identity of crawls and
  items that point at another job's results.

---

## 16. Public API

### 16.1 Conventions

- Base path `/v1`. JSON only: a body is `application/json` (a parameter
  such as `charset` aside; a `+json` type is another type) or the request
  is `415 unsupported_media_type`. A body that is no well-formed JSON is
  `400 invalid_request`. A field the API does not know is an error
  (`422 validation_failed`), never ignored; so are a member given twice
  and a NUL character in a string or a name, which can be neither kept
  nor sent, and a value of the wrong type, a null where a value is needed
  and a name outside an enumeration included. Every such refusal names
  the member as `field` (`actions[2].selector`, `items[1].timeout_ms`,
  `defaults.level`), with `step` for a flow's step and `item` for a
  batch's item (F112, F115, F134). Every endpoint reads a body by these
  rules, `POST /v1/admin/personas/{id}/selftest` included (F113). What
  the document gives as an object is read from a JSON object only: an
  array is `422 validation_failed` whether it is the body (a fetch, a
  session, a key), a member (`wait`), a flow's step or an object inside
  one (a screenshot's or a PDF's `options`, an extract's `xhr` and
  `extract`), never read by the order of the type's fields (QA round
  three api-01).
- Errors follow RFC 9457 problem details (`application/problem+json`) with
  a stable `code`, the request's id as `request_id`, and what a client
  needs to act as further members (`field`, `header`, `retry_after_s`,
  `constraint` and others; the runbook `api.md` names them all, F604). A problem never carries an address, a persona's id or a
  sidecar's words. The codes are the `ErrorCode` enumeration of the OpenAPI
  document, and every operation of the document names every status it
  answers: its own, and those of the layers around it (`401`, `403`,
  `429`, `500` where a key is taken; `400`, `408`, `415`, `422` where a
  body is; `422` where a query parameter is, one that cannot be read
  being `validation_failed` with `in: query`; `413`, `414`, `431`
  everywhere; F114). An operation that needs the proxy pool names the
  `503 unavailable` it answers without one, and a session's id that is
  not one a session can have is `422 invalid_session_id` at its
  `GET` and `DELETE` (QA round three api-02, api-09). A path parameter that
  cannot be read (an escape that is no UTF-8, `%ff`) is `400
  invalid_request`. The one exception is what the HTTP layer answers
  before the API sees a request: a head that is no HTTP (`400`) and a head
  beyond what that layer reads (`431`, the bound is in §19) get an empty
  answer without `X-Request-Id`, and the connection is closed (F134).
- A fetch that was made answers `200` whatever the site did: a block is
  the result's `outcome`, not an HTTP error. Only a request that cannot be
  made as asked, or that the API cannot serve, is a problem. A fetch that
  arrives once the server is told to stop is `503 unavailable`, as a job
  is, and nothing of it is kept or counted against the key's budget; one
  that was already waiting for a persona is answered `provider_error`
  with `shutting_down` (QA round three api-06). A fetch whose work failed
  inside Kage (a panic) is `500 internal`, never told as a stop (api-08).
  A fetch whose sites' scouts, the personas they know as plain exits
  (F683), cached result, session, the key's
  carried fetches or the pages the key spent today could not be looked
  up, and a job whose `Idempotency-Key`, the key's open jobs or session's
  persona could not be looked up or checked against the sites' scouts,
  because the database could not be reached, is `503 unavailable`:
  nothing was asked of the site, no job and no result was stored, and
  the same request may be sent again later (QA round four F258); a fetch
  answered so is no page of the key's day. So is
  every request whose API key could not be looked up when it came, and a
  new session whose site's scout could not be looked up or chosen: nothing
  was done, and no session was opened (F267). A database lost while a job
  itself is written is still `500 internal`: it may have been stored, and
  its `Idempotency-Key` sent again says so. The opening of a session whose
  own row could not be looked up or written, and the end of one, are
  `500 internal` too: either may have been done, and the same request sent
  again says so. An opening under the caller's own `id` is answered `200` for
  a session that is open and `201` for a new one, and an end is
  `404` (`session_not_found`) for one that has ended. A session opened without
  an `id`, which nobody was told of then, ends by itself once it was idle for
  `sessions.idle_ttl`. A database lost once the site may have been asked
  (an attempt, the result written) is `500 internal`: sending the
  request again would ask the site again (QA round four lock-01, review
  of #98). A cancel of a job, and every `GET` under `/v1`, may be sent again
  whatever became of it: when the database cannot answer it now it is
  `503 unavailable` (F406, F420), or `408 request_timeout` when it has not
  answered by `server.request_timeout`. An admin's call whose event cannot be
  written to the audit trail is `503` as well when it is a `GET` or the key's
  limits refused it; any other that leaves no event is `500 internal`: what
  it does may be done.
- Every response has `X-Request-Id` (a UUIDv7 the server makes; one a
  client sends is not taken over); `Idempotency-Key` is honored on
  `POST /v1/jobs` for 24 h (`jobs.idempotency_ttl`; §16.6).
- OpenAPI 3.1 at `/openapi.json` (no key: it is the same for every
  deployment), generated from the Rust types and committed as
  `crates/kage-api/openapi.json`; `kage openapi` prints it. Swagger UI at
  `/docs` (admin scope; `server.docs: false` removes it).
- The document marks every member of an answer as required that is always
  sent, `null` when there is nothing (F76). Optional are the few that are
  left out: `advisories`, a `behavior`'s `consent` where no dialog was
  looked for, a `seed` a key may not see, a persona's
  `fingerprint` that was not asked for, a problem's `request_id`. A member
  of a request is optional unless the request is refused without it.
- Liveness `/healthz` (no dependency), readiness `/readyz` (the database
  answers, at least one persona is ready behind a usable proxy, at least
  one sidecar answers that speaks Kage's contract; `mismatched_sidecars`
  names each that speaks another, with both versions (§10.2);
  `503` with the three checks otherwise, within three seconds: a check
  without an answer by then has failed (F616); and `503` from the
  moment the server is told to stop: the listener stays open and answers,
  `status: "stopping"`, while the pages that are being read are waited
  for (`jobs.wind_down`) and the requests in flight end (at most
  `server.shutdown_grace` from the signal); then it closes, and what is
  still open gets `server.shutdown_grace` once more (F121)), both without
  a key. Metrics
  `/metrics` needs the admin scope on the API; `server.metrics_bind` opens
  a second listener that serves `/metrics` and `/healthz` without a key,
  for a Prometheus on the same private network.
- The API listens on `127.0.0.1:8080` unless `server.bind` says otherwise,
  speaks plain HTTP/1.1 (a reverse proxy in front speaks TLS and HTTP/2 to
  its clients), and sends no CORS header unless
  `server.cors_allowed_origins` names origins (§19).

### 16.2 Authentication and authorization

`Authorization: Bearer kage_<keyid>_<secret>`. The key id is the key's
UUID without hyphens; the secret is 32 random bytes, base64url. Stored as
SHA-256 of the secret with the key id as lookup, compared in constant
time; shown once at creation and again only by a rotation. A token that
does not parse, a key that does not exist and a wrong secret are one
answer (`401 invalid_key`); only the holder of the secret learns that a
key was disabled (`401 key_disabled`).

Scopes: `fetch`, `jobs`, `crawl`, `sessions`, `admin`. They are
independent: `admin` implies no other, and `session_id` in a fetch needs
`sessions` beside `fetch`. A missing scope is `403 scope_missing` and names
it.

Per-key limits: requests per minute (a token bucket; default 60),
requests in flight (default 4; a fetch that outlasts the wall time gives
its slot back with its `202`, and so does one whose client hangs up, which
leaves the queue with it, §8.4, F128), and an optional daily page budget (every
fetch a key starts is a page, whatever came of it, and a flow is one, however
many of its steps capture (F518); counted per UTC day
from the stored requests, so a restart forgets nothing). The API as a
whole has `server.requests_per_minute` (600), counted before a key is
looked at, so guessing keys is limited too. All are `429` with
`Retry-After` and a code that says which (`rate_limited`,
`concurrency_limited`, `budget_exhausted`). A key may also have
`jobs.max_open_per_key` (20) jobs open (queued, running or paused) and
`jobs.max_queued_items_per_key` (at least `jobs.max_items`; unset, twice
`jobs.max_items` and at least 20 000) items of them waiting at once, the
new job's included; past either, `POST
/v1/jobs` is `429 jobs_limited` with the counts and the bounds, a
`Retry-After` of a minute, and nothing stored (the security review's L2).
A crawl counts its `max_pages` from its acceptance, less the pages it has
begun. The check and the insert are one step per key, so two jobs a key
asks for at once cannot both pass it, one key's insert holds up no other
key, and the same `Idempotency-Key` sent twice at once is one job and a
replay. The bounds are looked at once more before that, as soon as the
request is read: a key that is at one of them is refused before its job
is checked or any name in it looked up, so a job that is wrong as well is
answered `jobs_limited` (F230).

A key may have `sessions.max_open_per_key` (100, at least 1) sessions
open at once; `POST /v1/sessions` for one more is `429
sessions_limited` with `open_sessions` and `max_open_sessions` and a
`Retry-After` of a minute (F264). The count and the insert are one
transaction that holds the key's row, so sessions asked for at once
cannot pass it together. A session that is open is never refused for it,
and one that ended, or whose time is over, is not counted whether the
sweep removed it or not.

A fetch carried on as a job (§8.4, `origin: sync_overflow`) is not one of
those jobs, nor its item one of those waiting items: a key may have
`jobs.max_open_carried_per_key` (20, at least 1) of them open (queued,
running or paused). The count is taken when a fetch is accepted, so that
no fetch is refused in the middle of its wait; a fetch still inside
`scheduler.sync_wall_time` is no job yet, so a key may come to have up to
`max_open_carried_per_key + max_concurrent - 1` open (23 with the
defaults), never more. A key that has as many has its next `POST
/v1/fetch` refused `429 jobs_limited` with `open_carried` and
`max_open_carried` and a `Retry-After` of a minute, before anything of it
is fetched, stored or spent; its way out is to wait for one to end or to
end one, `POST /v1/jobs/{id}/cancel` (a carried job paused by a breaker
may stay open up to `jobs.max_age`). A fetch the response cache answers
is never carried and not checked (the owner's decision on QA round
four's api-05).

`kage job list [--key <id>] [--limit <n>] [--cursor <cursor>] [--json]`
lists the jobs of every key, or of one, newest first, from the store: what
each is, whose, its state, its counters and what it waits for, and no
address of a page or a webhook. It only reads and may run next to a server
(F40). `kage job end-flows [--dry-run] [--json]` is for a restored backup,
which does not know what its open flows did after it was taken: it ends
every open flow with a step that acts (§10.5) with the reason
`backup_restored`, tells its webhook and prints which they were. A flow whose
result is stored, one that only reads, and every other job stay as they are.
It holds the database's server lock (§16.6), so it refuses while a server
runs, and writes the audit event `jobs.end_flows` (ADR 0026). Where the
store fails on the way, it fails after it has named the flows it ended, in
what it prints and in the event, whose outcome is `failure` then; the next
run ends the rest, the flow it was cut at among them (F592).

Keys are made, listed, disabled and rotated through the admin endpoints or
`kage key create|list|revoke|rotate`, which works on the store and needs no
running server: the first admin key of a deployment is made there. Every
admin call through the API, whatever came of it (a refusal for a missing
scope included, at `/metrics` and `/docs` too: `admin.metrics.read`,
`admin.docs.read`, F135), and every change at the command line is written
to `audit_events` with the key, the action (`admin.persona.retire`,
`key.create`), its target and its outcome; never a token or a hash. A
command whose event cannot be written shows what it did and ends
non-zero, saying so (F135). An admin call that the key's own limits
refuse (`429 rate_limited`, `concurrency_limited`) is on the trail too,
`denied` with its status, its code and the `limit`, at `/metrics` and
`/docs` as well (QA round three api-04). An admin call goes on to its end
when its caller hangs up or is answered `408 request_timeout`, and its
event says how it ended (F574); a request refused before its
key is known (no key, a wrong one, the API's own limit) has no key to
be written under. So is every cancel of a job and every read
of another key's job (`job.cancel`, `job.show`, `job.items`, with the
job's key as `owner_key`; F117).

### 16.3 Endpoints

| Method and path | Scope | Purpose |
|---|---|---|
| `POST /v1/fetch` | fetch | Synchronous fetch. One that outlasts `scheduler.sync_wall_time` (180 s) is carried on as a job (§8.4) and is answered `202` with the request's id, the job's id (`job_id`), `Location` and `Retry-After`; its result is stored when it ends |
| `POST /v1/jobs` | jobs / crawl | Create a `batch` or a `flow` job (`crawl` with M10): `201` with the job, `200` with `Idempotency-Replayed: true` for the job an `Idempotency-Key` made before, `409 idempotency_key_reused` for another request under that key. A job is accepted whole or refused whole (§16.6) |
| `GET /v1/jobs?cursor=&limit=` | jobs | The key's own jobs, newest first, 50 a page unless said and at most 200, each as `GET /v1/jobs/{id}` shows it but for its webhook's deliveries (`webhook.deliveries` is empty). Fetches carried on as jobs are among them (`origin: sync_overflow`). Never another key's job, whatever the key's scopes: `kage job list` shows the operator every key's. The pages follow the moment a job was asked for: one accepted meanwhile moves no other from its page, and a cursor outlives the job it names (F40) |
| `GET /v1/jobs/{id}` | jobs | State, counters, why and until when it is paused, its deadline, and the delivery log of its webhook. A key reads the jobs it made; another key's is `404 job_not_found`, but for a key with the `admin` scope beside `jobs`: an operator reads and cancels any key's job, and every read or cancel of another key's job is on the audit trail with both keys' ids (`owner_key`; F117) |
| `GET /v1/jobs/{id}/items?cursor=&limit=&results=` | jobs | The items in the job's order, 50 a page unless said and at most 200, each with its stored result as `GET /v1/results/{id}` shows it without the document and the body (which are artifacts), an item that ended without its page with what ended it (F155); `results=false` leaves the results out. Read as `GET /v1/jobs/{id}` is |
| `POST /v1/jobs/{id}/cancel` | jobs | Cooperative cancel: what waits is cancelled at once (a job queued behind `jobs.max_running`, a paused one, a fetch carried on as a job), a page that is being fetched is finished, so at most one more item per visitor ends. A job that has ended is answered as it ended, and one that is cancelled already as it stands, without a write to it (F406). Every cancel is on the audit trail (`job.cancel`), the owner's own included (F117) |
| `GET /v1/results/{id}` | fetch | The result of a fetch by the request's id (the `id` of the result, `X-Request-Id` of the fetch): `200` once it ended, `202` while it runs. A request whose job ended without it (cancelled, expired, interrupted) has ended: `200`, `provider_error` with the item's reason (F109); so has a fetch that was answered `500`: `provider_error` with `internal`, written once the database takes it (F606). A key reads what it fetched; another key's is `404` |
| `GET /v1/artifacts/{id}` | fetch | What was kept of a page (document, raw body, screenshot, PDF, the body of a captured XHR response), streamed; served with `nosniff` and a sandboxing CSP, gzip passed through to a client that takes it (RFC 9110: the weight of `gzip` when the client names it, else of `*`; a weight of 0 in any spelling refuses, F142), each representation with a strong `ETag` of its own (the content's hash, `-gzip` after it for the compressed one; QA round three's extract-03) |
| `POST /v1/sessions` | sessions | Open a session pinned to a persona matching the hints and a `domain`'s policy: `201` new, `200` when the id is open already, `409 no_matching_persona`, `429 sessions_limited` past `sessions.max_open_per_key` (§16.2) |
| `GET /v1/sessions/{id}` / `DELETE` | sessions | Inspect (not a use: the idle time does not start again) or end |
| `GET /v1/policies/domains/{domain}` | fetch | Effective policy preview: the policy as it resolves (its `cache` as it holds under the configuration's `cache.max_ttl`), the pacing profile, the floor `min_level`, a pause in force. What is no host name (a wildcard, an empty label, a label over 63 characters) is `422 validation_failed` (F136) |
| `GET /v1/admin/personas[?state=&all=]`, `GET …/{id}[?fingerprint=true]`, `POST …/{id}/retire`, `POST …/{id}/regenerate`, `POST …/{id}/selftest` | admin | One persona by its id has `cooldowns`: the hosts it stays away from now after a refusal, each with its `cooling_until` (§6.3; F94). The self-test runs in the server: the http path when the persona has one and an echo is configured, the browser path in the persona's own context through the scheduler's gate and the forwarder, so it never meets `context_conflict` with real work (F29) |
| `GET /v1/admin/proxies[?all=]`, `POST …/{id}/replace`, `POST …/{id}/health` | admin | Never a proxy's user name or password |
| `GET /v1/admin/pool` | admin | Pool and bandwidth summary |
| `POST /v1/admin/policies/reload` | admin | Force reload; an invalid file changes nothing and is `422` |
| `POST /v1/admin/sites/{site}/scout` | admin | Give a site another scout (§14); `409 no_matching_persona` when nobody else may ask. What is no host name, by the preview's rule (a wildcard, an empty label, a label over 63 characters), is `422 validation_failed` with `field: site` (QA round three api-03) |
| `GET/POST /v1/admin/keys`, `DELETE …/{id}`, `POST …/{id}/rotate` | admin | Key management; a token is in the answer of a creation and of a rotation only, with `Cache-Control: no-store` |
| `GET /v1/admin/audit?cursor=&limit=` | admin | Newest first, at most 200 a page |
| `POST /v1/admin/purge` | admin | `{ key_id, before? }`: deletes what a key fetched before a moment (now unless said): its finished jobs with everything of theirs, and every result that is no job's, its attempts and its artifacts, before their retention ends. What is still somebody's work stays: a job that has not ended, with every result it has by then (cancel it first, and purge once it has ended; F605), and a request that has not ended. Answers with how many requests (those of jobs too), jobs and artifacts went; the files go with the first sweep that finds them an hour old (§18); on the audit log as `admin.data.purge` (F33) |
| `GET /metrics` | admin | §20 |

Sessions (§5): a session is opened by `POST /v1/sessions` and by nothing
else. A fetch that names one that is not open is `404 session_not_found`,
so a caller always knows when the persona behind an id is a new one. A
session never moves: a fetch whose persona hints, or whose domain's
policy, exclude the session's persona, or that reaches a site whose
scout the session's persona is (`site.scout`, §14) or that
knows its address as a plain exit (`egress.plain_exit`, §25), is
`409 session_persona_conflict` naming the constraint, and nothing is
fetched; a job is refused so when it is accepted, and its item when it
is run. A session opened with a `domain` keeps its persona from becoming
the scout of the domain's site while it is open (F248), so that it
meets `site.scout` only when it was opened for no host, for one whose
scout its persona was already, or when the site cannot do without a
scout (level 0 leaves by the scout's proxy) and
nobody but a session's persona is left. The sessions of every key count.
A site that needs a scout takes it from a session before it has none: a
persona the fewest keys hold, the key with the most sessions for
the site not counted (§14, F264). Where that key puts its sessions does
not move the draw; other keys can still raise the odds against one
persona by opening sessions on the others, and the harm is the `409`
below for that persona's session, whose caller opens another. A persona that
becomes the scout while a fetch of its session waits for its turn is the
same `409`, and nothing is fetched. One that is retired meanwhile ends the
session, and the fetch that waits is `404 session_not_found`, as those after
it are; its result is `provider_error` with that reason. A fetch that had
made an attempt by then keeps what that attempt came to (F711).
A key has at most `sessions.max_open_per_key` sessions open (§16.2).

### 16.4 FetchRequest

```json
{
  "url": "https://example.org/listing?page=2",
  "method": "GET",
  "headers": {},
  "body": null,
  "level": 3,
  "request_kind": "navigation",
  "include": ["dom", "raw", "headers", "extract", "xhr", "screenshot"],
  "session_id": "proj-a-42",
  "persona": { "countries": ["DE", "AT"], "engines": ["chromium"] },
  "pacing": { "profile": "human" },
  "wait": { "until": "network_idle", "selector": null, "extra_ms": 0 },
  "behavior": { "scroll_depth": 0.8, "dwell_ms": null },
  "screenshot": { "full_page": true, "format": "webp", "quality": 80 },
  "pdf": null,
  "timeout_ms": 60000,
  "max_retries": 2,
  "cache_ttl_s": 600,
  "extract": { "markdown": true, "links": true },
  "xhr": { "content_types": ["application/json"], "max_bytes": 2000000 },
  "max_body_bytes": 10000000
}
```

`level` is required (§25; `level_required`), 0 to 3, and decides what
else the request may name:

| field | 0 | 1 | 2 | 3 |
|---|---|---|---|---|
| `method`, `body`, `headers` | yes (level 0's list) | yes | `level_needs_http` | `level_needs_http` |
| `request_kind` `fetch`, `xhr` | `level_kind_conflict` | yes | `level_kind_conflict` | `level_kind_conflict` |
| `session_id` | `session_needs_persona` | yes | yes | yes |
| `persona` | refused | yes | yes | yes |
| `behavior` | refused | refused | refused | yes |
| `wait` | refused | refused | yes | yes |
| `pacing` | refused | yes | yes | yes |
| `include` `dom`, `xhr`, `screenshot`, `pdf`, `console` | `level_include_conflict` | `level_include_conflict` | yes | yes |
| `cache_ttl_s`, `extract` | yes | yes | yes | yes |
| `timeout_ms` at least | 1 000 | 1 000 | 15 000 | 15 000 |

`wait.selector` and the `selector` of a flow's step are CSS. What no browser
takes for that (an XPath, `text=Login`) is refused, `validation_failed`. Kage
refuses only what is sure, as a browser may know more of CSS than its parser:
the browser says the rest before anything is asked of a site, and the attempt
ends with the reason `invalid_selector`, booked to no site and not tried again
(F701). One the browser takes finds its element in a step with `human: false`
too: where the driver cannot read it, such as `*|a` or `div[title`, the browser
looks for it.

"refused" is `validation_failed` naming the field. So is a `screenshot`,
`pdf`, `xhr` or `extract` setting whose part `include` does not ask for, at
every level: levels 0 and 1 take only that of `extract`. A level below the
site's `min_level` is `level_below_policy`, never raised; level 1 is
`level_unavailable` where no engine that the request's `persona.engines`
and the site's policy allow has a verified http profile for its
configured major (in this release Firefox has one and Chrome none; the
problem's `level_one_engines` names the engines that have one). A
level-1 request accepted that only personas without an http path may
serve after all (pinned to a Chrome persona, as `kage fetch --persona`
pins it, or every persona of the engines and countries it allows is a
Chrome one) ends with the reason `level_unavailable`, not `no_persona`,
and is not asked again (ADR 0017); in a session whose persona is a
Chrome one it is `session_persona_conflict`, as for any constraint the
session's persona fails. A request that still names `render` is refused as
an unknown field. At level 0 the headers are the caller's request as
given, `User-Agent` (`kage/<version>` unless named), `Cookie` and
`Authorization` included; only the transport's (`Host`, `Connection`,
`Keep-Alive`, `Content-Length`, `Transfer-Encoding`, `TE`, `Trailer`,
`Upgrade`, `Expect`, `Via`), `Proxy-*`, the
forwarding family and `Accept-Encoding` are refused. On a hop that has the
caller's `Cookie` none of the cookies the redirects set is sent. The
caller's headers
go to the request's origin. A redirect to another origin (another scheme,
host or port) takes along these ten (F307): `Accept`, `Accept-Language`,
`Cache-Control`, `Content-Language`, `Content-Type`, `DNT`, `Pragma`,
`Range`, `User-Agent` and `X-Requested-With`. Every other one stays behind:
`Cookie`, `Authorization`, `X-Api-Key`, a `Referer`, any name Kage does not
know, and of a body that a 307 or 308 repeats there its `Content-Encoding`
and `Content-Location`. A request that named no `User-Agent` has Kage's own
on every hop.
Level 1 differs in three things (§9): `User-Agent` and `Accept-Language`
are the persona's there and never a caller's; the `Referer` goes on, cut
down as a browser does it, where level 0 would send it whole; and what was
dropped stays dropped, where at level 0 a hop back at the request's origin
has all of the caller's headers again. A caller's `Cookie` and
`Authorization` are never logged, and the stored request keeps their names
with `[redacted]` values; a job, which keeps its items until they run,
refuses them (`header_denied`), in a batch's `defaults` too where every
item has headers of its own.

At level 1 a `Referer`, caller headers, a method other than `GET`, a body
or a `request_kind` other than `navigation` are sent as a persona's
browser would; arriving from a page in a browser is `behavior` (a click
on a link, F28), never a header. `behavior.dwell_ms` is a median Kage draws around per
attempt, never below the policy's `min_dwell`; `timeout_ms` is at least
15 000 on a browser render (`timeout_too_short`). The forwarding headers
are on the denylist (F34): `X-Forwarded-For`, `Forwarded`, `X-Real-IP`,
`True-Client-IP`, `X-Client-IP`, `CF-Connecting-IP`, and the rest of the
family (every `X-Forwarded-*`, `X-Originating-IP`, `X-Cluster-Client-IP`,
`Fastly-Client-IP`). A browser never sends them, and a request that does
says that a proxy is in the way.

Validation: `url` http(s) only, ≤ 8 KB, SSRF guard (§19); `headers` ≤ 32
entries, denylist enforced (`header_denied`, naming the header), each name
as it is sent (`header_invalid` for one with a space around it); `include`
⊆ {`dom`,`raw`,`headers`,`extract`,`xhr`,`screenshot`,`pdf`,`console`},
by default `dom` and `headers` at level 2 and 3, `raw` and `headers` at
0 and 1. There is no `locale`: a persona's languages are its own.

What only the http path can send is refused in a browser instead of
being dropped: a `method` other than `GET` (`GET`, `HEAD`, `POST` exist),
a `body` and caller `headers` need level 0 or 1 (`level_needs_http`); a
browser visit is a plain navigation, its address typed. Only a crawl
arrives from a page in a browser, by a click on its link (§13).

`request_kind` (`navigation`, `fetch`, `xhr`; default `navigation`, never
guessed from the URL) says what kind of request the http path sends
(§9). A `fetch` or `xhr` needs level 1 (`level_kind_conflict`)
and a `Referer` header that names the page making it
(`request_kind_needs_referer`); `Origin` and the `Sec-Fetch-*` headers are
derived and cannot be set. A Firefox persona sends what headers a script
may set, and the preflight before a request that needs one (§9); a Chrome
persona only `Referer`, `Accept` and `Content-Type`, and no preflight. The
request goes to a persona of an engine that can send it. Where none it
accepts can, or only one that has no level 1 here, it is
`header_not_placeable` (a header without a captured place, or one a script
cannot always set) or
`preflight_required` (a preflight Kage cannot send as the browser does); of
more than one engine, Firefox's reason is told. A page on `https` cannot ask
plain `http` (`mixed_content`). A site that does not permit the request ends
it `cors_refused`.

`behavior` is what a request may change of what the persona does on a
page, at level 3: `scroll_depth` from 0 (no scrolling) to 1, honoured as
given; `dwell_ms`, the median of a log-normal the attempt's seed draws
from (p95 at twice the median), never below the domain policy's
`min_dwell` (2 s unless set) and at most 60 000, and the persona's own
dwell when it is left out, above the same floor (§10.4). A
policy with `behavior_locked` ignores both, and the result says so.
At level 3 the pointer comes over the page of every visit at least once,
however short the dwell is, and wanders on in a longer one; a flow is no
visit: a short stay on one of its pages may pass without a movement. A page nobody touches is level 2. How long the persona
goes on scrolling a page is no field either: it is the patience Kage
draws for every page (§10.4), and the result says what it was. `timeout_ms`
is the time to reach the page, and in a browser bounds nothing after it;
it is at
least 15 000 at level 2 and 3 and 1 000 at 0 and 1, at most 300 000; a shorter one is `timeout_too_short`, not clamped:
a budget that only fits a bare load would make every visit one. `pacing`
is D9's: a profile's name or a custom profile, ignored and reported when
the policy locks it.

`include: ["extract"]` returns what the page says (§14), on either path;
`extract` (`markdown`, `links`, both true unless said) leaves a part out
and is refused without it. `cache_ttl_s` is for how many seconds the
result may be served from the response cache (§15): left out, the site's
policy decides (`cache.ttl`, never unless set); 0 is never; more than the
site's results may be served for is `cache_ttl_too_long`; in a session it
is refused. The
code `not_available_yet` is gone: nothing answers it any more.

### 16.5 FetchResult

```json
{
  "id": "0192…", "outcome": "ok", "level": 3, "status": 200,
  "final_url": "https://example.org/listing?page=2",
  "redirects": [], "headers": { "...": "..." },
  "dom_html": "<!doctype html>…", "raw_body": null, "raw_body_artifact": "art_…",
  "extract": { "title": "…", "markdown": "…", "links": [ ... ], "thin_content": false },
  "xhr": [ { "url": "…/api/items", "status": 200, "content_type": "application/json", "body": "…" } ],
  "artifacts": { "screenshot": "art_…" },
  "timing": { "ttfb_ms": 410, "load_ms": 2210, "total_ms": 9800 },
  "persona": { "id": "…", "engine": "chromium", "claimed_os": "windows", "country": "DE" },
  "attempts": [ { "n": 1, "render": "browser", "outcome": "ok", "status": 200, "total_ms": 9800,
                  "persona": "p_…", "engine": "chromium", "exit": null } ],
  "block": null,
  "pacing": { "applied": "human", "waited_ms": 3900 },
  "cached": false, "cached_at": null
}
```

Blocked example: `outcome: "challenge_failed"`, `block: { vendor, type,
confidence, evidence }`, `attempts` lists each persona tried, `status` is
the last status.

As built (the OpenAPI document is the contract):

- `id` is the request's id; `state` is `finished` (a `202` carries `state:
  "running"`, `job_id` and `result`, the path of the result).
- `headers` is a list of `{ name, value }` in the order received (a name
  may repeat). The values of `Set-Cookie` are `[redacted]`, with the
  cookie's name and attributes kept, unless `security.expose_set_cookie`
  is on: a session a persona holds with a site is not a caller's to take.
  A value is a field line as the site sent it, commas and all (a date's,
  a list's): the http path and Chrome give each line as sent; Firefox
  holds repeated lines of one name as one value joined with `, `, as its
  driver gives them, and its driver's split at commas is undone, so a
  comma the site wrote without a space after it comes back with one
  (F190). The
  lines Firefox joins with a line feed instead, those of names whose
  values hold commas of their own (`Set-Cookie`, `WWW-Authenticate`,
  `Proxy-Authenticate`), come back one line each, as Chrome and the http
  path give them: no value holds a line feed (RFC 9110 §5.5; QA round
  three, browser-01: two `WWW-Authenticate` lines came as one value with a
  line feed inside, in the result and in `kept-heads.json`, which the
  engine now reads as the lines). The order is the site's at the http
  path and on Firefox, whose one value of a name stands where its first
  line came; Chrome's driver gives its lines sorted by name, so the Chrome
  engine reads the order from the head as its debugger quotes it from the
  wire, where it has one (HTTP/1), and over HTTP/2 and HTTP/3, where it
  has none, Chrome's lines stay sorted by name (QA round three,
  browser-04: every Chrome page's lines came sorted). A page Chrome
  revalidated (below) has its lines in the order its debugger announces
  the kept head brought up to date, over any protocol, not the site's: the
  debugger quotes only the 304's own lines from the wire, so the order the
  site once sent the page in is nowhere to be read. Firefox's come in the
  order it kept them (QA round four, b85-02).
- `status` is the site's as it came, any from 100 to 999 (some sites
  answer `999`), of the page, of an attempt and of a webhook's receiver. A
  zero character (U+0000) in what a page holds is U+FFFD in the stored
  result, in every string of it, in the `extract` of the fetch's own answer
  and in what a flow's step says, as a browser shows one in HTML: the store holds none, and the write failed
  with the whole request (F521). Bodies kept as artifacts are the bytes
  that came.
- `status` and `headers` of a browser's page are those of the response the
  tab shows. For a page the browser revalidated (it asked with its
  validators and was answered `304 Not Modified`) that is the page it
  kept: its status, and its head brought up to date by the 304's fields
  (RFC 9111 §3.2), in both engines (F178), except those that describe the
  kept body and its validator, which neither browser takes from a `304`
  and the tab's page keeps (`Content-Type`, `Content-Encoding`,
  `Content-Length`, `Content-Range`, `Content-Location`, `Content-MD5`,
  `ETag`; Firefox's `nsHttpResponseHead::UpdateHeaders`, whose list the
  Firefox engine applies; QA round three, browser-03: a `304` that named
  another type made Firefox's result, and every later revalidation of the
  page, report it, and `extract` was null). Chrome's debugger announces it
  so. Firefox's driver gives only the wire's `304`, so the Firefox engine
  keeps the head of every page its browser answered with a validator
  (`ETag`, `Last-Modified`), without `Set-Cookie` and the fields of one
  connection, in the persona's profile (`kept-heads.json`, beside the
  browser's own cache that holds the same head; the 300 pages answered
  last, none answered more than 30 days ago, none larger than 64 KiB, its
  names and values together; read when the context opens,
  written whole when it closes, never through a page, never sent
  anywhere). A Firefox page whose head is not kept (it is larger than
  64 KiB, or the file was lost) is the
  wire's `304` with its own fields: a status Kage cannot know is not guessed.
- The body of a page the browser revalidated is the kept page's, in both
  engines: Chrome's driver serves it from the cache; Firefox's driver
  refuses a body for the wire's `304` (as for any `3xx`), so the Firefox
  engine reads the page's entry of the browser's own HTTP cache in the
  persona's profile (`cache2/entries`, the entry of the page's key, its
  `Content-Encoding` undone, no more decoded than the request's
  `max_body_bytes`), from the disk, never through the page; an entry that
  is not the whole page, one whose head the engine does not keep, one under
  a key it does not find, and a body under a compression dictionary
  (`dcb`, `dcz`: its decoding needs the dictionary) give `raw_body: null`
  (`docs/runbooks/engine-firefox.md`) (QA round three, browser-05).
- `raw_body` of a browser's page is read from the bytes the site sent, only
  their `Content-Encoding` undone, and `artifacts.raw_body` keeps those
  bytes, a byte order mark included (F565, F566). Chrome's driver hands a
  document over as text Chrome has already read, so the Chromium engine asks
  Chrome's network process for the bytes, which keeps them for it
  (`Network.configureDurableMessages`, on a debugger session of the tab's
  own and only where `raw` is asked for): nothing is requested again and no
  page takes part. Chrome has none of a document its network did not bring
  (one a service worker answered), none where what the page loads pushed
  the document out before it had ended, and none is asked for of a document
  of more than 8 MB unpacked: the body is then Chrome's text in UTF-8, with a
  byte order mark in front where it is not plain ASCII, so that it is read
  rightly by whoever reads it.
- A `raw_body` that is cut (`truncated`) loses nothing of what came before
  the cut, whatever its encoding: its text ends at the last whole character
  of the encoding the page is read in (F614).
- Of a PDF the browser shows, `raw_body` is the file, and never the page the
  browser shows it in (F609). Chrome gives its tab a page of its own, whose
  viewer loads the file beside it, so the file is waited for, as any body
  for 10 s at most (`timeout` after that). One of more than 16 MB and one that came with a
  `Content-Encoding` are not asked for again: `raw_body` is null and
  `missing` says `not_kept`.
- A body takes little memory whatever its size unpacked, in both engines.
  Chrome's driver keeps none that is too large (a page's above some 16 MB
  unpacked, a script's answer above some 20 MB), and it is left out.
  Firefox's keeps none of more than 10 MiB as sent (F334), and unpacks one
  whole, at some thirty times its size in memory, so the Firefox engine
  asks it only for one whose unpacked size is known: up to 8 MB always, up
  to 16 MB where the browser's HTTP cache does not hold it, and 16 MB at
  one time over all browsers of the sidecar (one of up to 256 kB waits for
  no other). Any other is read from that
  cache, from the disk, no further than its limit (`max_body_bytes`,
  `xhr.max_bytes`), and is cut there. One the cache does not hold (the
  answer to a `POST`, one with `Cache-Control: no-store`, one it did not
  take), or holds in an entry that may be another answer's, is left
  out, and so is one whose turn does not come in time: `raw_body` is null, has
  no artifact and is named in `missing` (F266), a script's answer has
  `bytes: null` and no body, and with Firefox the sidecar's log has a warning.
  The page itself is not affected.
  Only a browser that takes over 1 GB more than such a body needs is ended,
  as one is that writes too long a message: its running request fails with
  `provider_error` and is retried as after any such failure, by another
  persona, whose browser believes no size told on that site for a day, and so
  is not ended for it too; a flow ends as any whose browser ended
  (`browser_ended`, and `flow_acted` where it had acted, F388).
- `dom_html` and `raw_body` are inline when `include` asks; the http path
  (levels 0 and 1) has no document, so `dom` is refused there
  (`level_include_conflict`) and its body is `raw_body`.
  A file a browser saved (reason `download`, §10.2) is `raw_body` too, with
  `include: ["dom"]` as well as `["raw"]`, and `download.file_name` is the
  name the browser would save it under: the site's, else the last part of
  its address, else one of the browser's own; null when the browser named
  none. `missing` lists what `include` asked for and the result does not
  have though the site answered, as `{ what, reason }`.
  What `include` asked for is also kept as artifacts, named in `artifacts`
  by kind (`dom_html`, `raw_body`, `screenshot`, `pdf`) as `art_…` ids.
- `xhr` is `{ responses, dropped }`; a response's body is inline up to 256
  kB of text and an artifact (`body_artifact`) beyond.
- `persona.id` is a handle (`p_` and 16 hex digits) for every key without
  the admin scope: stable for one key, different for another, an HMAC of
  the key's and the persona's ids under a key derived from the master key.
  `engine`, `claimed_os` and `country` are shown. No response to such a key
  names a proxy, an address or an attempt's seed. A key with the admin
  scope sees the persona's id and the seeds.
- `level` is the level the request was made at (null for a result of
  1.x). `attempts[].persona` and `attempts[].engine` are null at level 0,
  whose attempts say `exit` (`host` or `pool`, never an address); then
  `reason`, `retry_at`, `session_id`, `side_effects`, `capture_notes`, `created_at`.
  `escalated` is gone with escalation.
- `pacing` (`applied`, `request_ignored`, `waited_ms`) and `behavior`
  (`applied`: `policy` or `request`, `request_ignored`, `scroll_depth`,
  `scroll_reached`, `scroll_ended_by`: `depth`, `patience` or `page`,
  `patience_ms`, `dwell_ms`, `moves`, `notches` (these three over the whole of
  a flow: the browser reports them of it, not of its last page; F705), and
  `consent` where the persona was asked to answer a consent dialog: its
  `outcome` (`not_seen`, `answered`, `no_control`, `not_on_control`,
  `still_shown`), `platform` (`text` for the fallback by visible text,
  null when none showed), `asked` and `answered` (`reject` or `accept`,
  null when nothing was pressed) and `layer` (1, 2 where the persona
  opened the dialog's settings, null when none showed); left out for a
  still visit, a flow, a visit whose persona last looked at a site whose
  policy says `consent: leave` and had seen no dialog before, a policy
  directory that recognises no dialog (§17), §10.4, F89) say what applied. They, `console`, `side_effects` and `capture_notes`
  (each a `capture`, a `kind` and a `message`, §10.2) are kept with the result
  (F36): the answer of `POST /v1/fetch`, `GET /v1/results/{id}` and an item's
  result in a job say the same. A result keeps at most the first 1000 entries
  of a browser's log, each text cut at 4096 bytes; the seed in `behavior` is
  the last attempt's and for a key with the admin scope only.
- `extract` is the object of §14, with `include: ["extract"]`; null for a
  fetch that did not get its page and for a response that is no HTML
  document, and null and named in `missing` where the document could not be
  read (§10.2). Of an answer without a body at levels 0 and 1 (a `204`, a `205`,
  a `HEAD`) it is an object of nulls.
- `advisories`, in the answer to the fetch itself and only when there is
  something to say: the site is asked for more than a day's reading
  (§16.7).
- `cached: true` says the result was served from the response cache:
  `cached_at` is when its page was fetched, `attempts` is empty, and
  `persona` is shown only to the key that had the page fetched. The page
  is the one that visit got, so `behavior`, `console`, `side_effects`
  and `capture_notes` are that visit's; `pacing` is the request's own,
  with `waited_ms: 0`: it waited for nobody. Its `artifacts` are its own.
- A result and its artifacts are a key's own: another key gets `404`, a
  key with the admin scope reads all. Both live for
  `artifacts.retention_days`; the result of a job's page stays as long as its
  job (§16.6), its artifacts do not. A result whose artifacts are over is a
  result still: it names them, `GET /v1/artifacts/{id}` is `404`, and
  `dom_html` and `raw_body` are null.

### 16.6 Jobs and webhooks

Extraction and the cache in a job (§14, §15): a batch's
`defaults` and items take `include: ["extract"]`, `extract`
and `cache_ttl_s` like a fetch, and an item the cache holds is
answered from it (no visit, no page of the budget). A flow's `include`
and its `extract` step take `extract`; a flow never reads or fills the
cache. A crawl's `defaults` take all three; its pages fill the cache and
are never answered from it (§15).

Job states: `queued`, `running`, `paused`, `succeeded`, `partial`,
`failed`, `cancelled`. A job ends `succeeded` when every item succeeded,
`failed` when none did, `partial` otherwise, and `cancelled` when a cancel
ended it before every item ran. A crawl has no item for a page it never
took up; one it had taken up and not asked for yet when it was cancelled has
one, `cancelled` (F549). When its deadline came with pages left to read, it ends `failed`
when no page succeeded, else `partial`, with the `error`
`expired: waiting`; when it is taken up only to be ended for another reason
(`key_disabled`, `worker_lost`), the same with that reason (F360). A job that
`succeeded` has no `error`.

**Acceptance.** `POST /v1/jobs` takes `{ "type": "batch", ... }`,
`{ "type": "flow", ... }` or `{ "type": "crawl", ... }` (§13; every seed
passes the checks of a fetch, the problem names it as `item`). A job is
accepted whole or refused whole, and
nothing is stored for one that is refused: every item of a batch passes
the checks of a synchronous fetch (the problem names it as `item`), every
`goto` of a flow passes the SSRF guard (`step`), a `session_id` must be
open and its persona one every item may use, and a webhook's receiver must
be one the operator listed. At most `jobs.max_items` items (10 000), at
most 100 steps. An `Idempotency-Key` (1 to 255 visible ASCII characters)
names the job it made for `jobs.idempotency_ttl` (a day, at most
`jobs.retention_days`: it goes with the job; F594) per API key: the
same request again, whatever the order of its members, is answered with
that job; another request under the key is `409 idempotency_key_reused`.
What is compared is a keyed fingerprint of the body, because the body
holds the webhook's secret. How much a job asks of a site refuses nothing:
more than its visitors read there in a day is said in the job's
`advisories` (§16.7).

**A batch** is `urls` (fetched as `defaults` says) and `items` (fetch
requests of their own, with whatever they set in place of the default), in
that order. The defaults are read by themselves as well: a member of theirs
that no fetch takes is refused also where every item has its own. Its items are worked site by site, sites side by side. Per
site a batch has **one visitor**: one persona reads its pages of that site
in the order given, in sittings, with the pauses a person makes, and comes
back after its breaks and its nights; another persona takes over only when
that one cannot go on (blocked there, at its daily cap, retired, its proxy
unusable), and whoever gets through is the visitor from then on. A site
therefore sees one household reading, not a list dealt out to several
addresses. Measured with the planner under the `human` profile: 50 pages
of one site take about an hour on one address (a median of 61 minutes) and
300 pages a working day, which is the daily cap of one persona; with three
visitors 50 pages take about 20 minutes on three to four addresses, and
dealing them out freely (three at a time, any persona) took 10 minutes
with 44 changes of address. `visitors` asks for more than one, up to the
`domain_concurrency` of the pacing in force for the site; more is refused,
never reduced. That is the way to trade stealth for time. A job-level
`session_id` pins every item to the session's persona under a fetch's
session rules, `visitors` above 1 beside it is refused (F709), and the job counts as use of the session while it is worked;
one that is `paused` does not (§16.7). A batch is planned by the same
planner as everything else (D37): it never wakes a sleeper and has the
priority of a job.

**An item that cannot be attempted now is not failed.** A paused site
(`domain_paused` for its breaker; `server_errors` for its own pause after
server errors in a row, §8.3, at any level; QA round three level0-02), a
visitor
that sleeps or is on a break, the bandwidth term, the key's daily page
budget, a pool with no persona ready (every proxy in backoff:
`no_persona`, asked again when the first backoff ends, F107, F156), the site's
plain exit at level 0 (`plain_exit_unavailable`, F193), a database
that does not take the count of a page about to leave (`store`, F522). A wait
that is known to end within five minutes is waited out in the scheduler: the
job stays `running` and keeps its place under `jobs.max_running` (F549).
Otherwise the item goes back into
the queue with the time to come back,
its site is left alone until then, and a job whose every remaining item
waits is `paused` in the store (`paused.reason`, `paused.until`) and in
nobody's hands until that time. The key's daily page budget holds a page
that is not counted yet: a page is counted once, when its request begins,
and its retry goes on while the budget is spent, on a later day too
(F268). One case is counted nowhere: a page the response cache held when
its request began is not counted, and where the entry goes away before it
is served, the visit made instead is not either. A crawl's sitemap that is put
off before any attempt is counted once as well: its request goes on at the next
try. One whose attempt was cut, or that was being asked for when the server was
killed, whether put off before or not (F500), is asked for with a new request,
which counts anew (F468); the old one ends first, as `provider_error` with
`interrupted` (F492): the crawl writes down which request it is before the site
is asked (F494). When a
worker loses the job while it asks for a sitemap, the next one does the same,
and takes nothing of what the first one brings back. Where nobody asks for a sitemap that was put off
any more, its request ends with the reason (F491), also where the crawl is
ended as a whole; one whose fetch failed inside Kage ends with `internal` (F494).
A retry that finds no
persona waits by itself: it may not have the personas that tried its page (§8.3), and
under `domain_concurrency: 1` one of them is the site's one visitor,
whose visit it waits to end; the site's other items go on to that
visitor meanwhile (QA round four, sched-03, F240: one page's retry held
the whole batch, and a crawl, `paused` `no_persona` for
`scheduler.visit_idle` while the site's visitor was free). Each of those
pages makes the visit longer, so under one seat, while
`scheduler.visit_idle` is longer than a job's five minutes of patience,
the retry is served after the job's last page of the site and
`scheduler.visit_idle`, asked again and told a later time at every turn
meanwhile; a job whose deadline comes first fails it `expired: …`. The
same holds for a page that stopped at a redirect to a site whose scout
its persona is (`redirect_scout`, §8.3): that persona may not have it
again, and may have the site's other pages (F289). It is
asked again before its time when a page of the site (in a crawl, of the
retry's own place) says the visit may be over: a persona that did not
try the retry read the page successfully, or one that tried it was
blocked on it or failed at its proxy, either of which ends that persona's
visit (F268). A proxy that failed ends its persona's visits of every
site, and so asks the job's retries that wait for that persona again on
whatever site and in whatever place they are. Only the attempts that a
page made since it was last sent count: those of its earlier sends (a
block long before, a job taken up again) say nothing of the visit now.
Who else the retry may not have (a crawl's scouts and other places'
visitors) is worked out again each time it is sent, from the crawl's
order and the scheduler's scouts: the worker keeps only who tried it.
It keeps its place in the job's order: a batch's item order, and in a
crawl, ahead of the pages of its place that are asked again after it;
a crawl's other places go on while a page waits for its own. A session's page excludes nobody, its persona is
every page's, so its retry never waits by itself: it waits with the
site. What an item waits for is stored with its time (F268), whether it
waits by itself is not: a worker that takes the job up again lets an item
whose request a persona tried wait by itself, and holds the site for any
other. A job given back says the reason and the
time of the first of its waits. An item waits in the scheduler for its
visitor for up to five minutes and is told to come back only when nobody
it may have could start in that time (a cooling, the daily cap, the
night, whatever room the site has for a visit; F130): a visitor in the middle of a page
counts from its slot (the end of the page and the rest after it are not
known before the page ends), and one that an earlier page waits for counts
too. A site left alone for want of a persona (`no_persona`) is asked again
as soon as one of its pages ends, which can change the answer; the other
reasons keep their time. With several visitors a site therefore never
stands still for the long break of one of them while another reads
(follow-up F54: 200 pages under `human` with three visitors took a median
of 146 minutes in the simulation of the release's load test, and take
61, as long as when every page may wait as long as it must). A job may wait `jobs.max_age` (7 days)
from its acceptance; at that deadline a batch, a crawl or a flow that is
being worked ends with what it has, whatever it waits for then (F320), and
so does a fetch carried on as a job (F322): a page or a flow that waits for
its persona is taken back, one under way is finished. A job nobody works
then (queued behind `jobs.max_running`, or paused) is claimed at once to be
ended, past that limit, as a cancelled one is (F321): nothing of it is
fetched any more. One whose last run failed inside Kage waits for its next
try first (F362). The items left fail with
`expired: <what it waited for>`, each its own: the reason it was given
itself, also when its time had come and it was with the scheduler again
(and when the server stopped then, F549), else that of the site it waits with, else
`waiting` (F268), as it stood at the deadline, however long after it the job
is ended (F397). A flow is one unit and has one.

**A flow** (§10.5) is one unit: one browser attempt of one persona. Its
items are its steps, in order, and one last item for the page it ended on.
A step's item says whether it ran and succeeded, how long it took and how
much of that was pacing; a step that captured the page (`extract`,
`screenshot`, `pdf`) names a result of its own, read, kept and deleted
like any other; the last item is the flow's own request with its attempts.
Steps after one that failed are `failed` with `not_run`. The items of a
flow end in one write, and a flow that is over is not run a second time
because what it came to was not written down (F374). One taken up again
with its result stored ends by that result. One without that had acted
(§10.5) ends with the outcome of its last attempt, or `provider_error` where
that is not known or was a success, and the reason `flow_acted`. Any other
request without its result, a page's as a flow's, ends as its last attempt
did where that attempt said that none was to follow (`attempts.is_final`,
F455), whatever is left of its retries. After a success whose result was lost
it is asked for again: nobody has what was read; a `POST` is not without a
retry its caller gave it (`post_not_repeated`, §8.3). The steps of a flow that
ends so say no more than that: what they did is not known any more, and what
they captured is named by none of them. A flow's attempt is written before
anything else it leads to, and the write of such a one is tried again three
times while the database cannot be reached. The persona does not wait for those
(F398): behind a locked table each try may take 10 minutes, and before them its
wait for a place (§18, F408). What its next visits go by is booked beside them,
before it is given back: a wall's cooldown, the breakers, the pages of other
sites the flow was led to (the gap and the day's pages at the site were when it
began). While the database cannot be reached for that either, it is tried again
from the write that failed, for 40 s and once more after that, whatever became
of the attempt (F432); after a flow that was cut, by its cancel or by the
server's stop, or whose persona's browser stayed busy through all its waits, it
is tried once. The persona is kept meanwhile. The bound is a time, since one
try behind a locked table takes up to 10 minutes, and more while others hold
every place its kind may have: one more follows it. What then still fails is
not made up for, and is told once the tries are over: the persona's next visit
goes by what was stored before, without the cooldown of a wall it just met. A
flow that is not made again goes on to its result all the same, once its
attempt is stored, and the log says what was lost (F435); one that is made
again ends there and is taken up again as below. A store that is fenced (below)
is tried again by neither. A flow whose server went away before its attempt was
written, or whose attempt could not be written because the database could not
be reached, is begun again, unless it had acted (§10.5), which ends it.
A cancel stops a flow at the step under way (F175):
Kage hangs up on the sidecar, which finishes that step and begins no other, so
that at most the page the step was reading is asked for after the cancel. The
job does not wait for that step, but the persona is given no other work until
its context runs nothing again, at most for the attempt's time and the
browser's grace (20 s) counted from the cancel, whatever the attempt spent
before it; meanwhile Kage holds that context, so that no other persona's room
and no idle close takes it, and a sidecar that cannot say what the context runs
ends the wait (QA round three, flows-01: the scheduler handed the persona out
at once, and every request it took meanwhile was refused `context_busy` and
booked as a failed attempt, a page of the day's cap included); the flow's items
are `cancelled`, its request ends `provider_error` with the reason `cancelled`
and the cut attempt in its record, and the job is `cancelled`. The steps it ran
are not reported: the sidecar's answer was not read to its end. A server that
stops cuts no flow: a flow under way is waited for like any page (F39).

**The worker.** Jobs are claimed with `SELECT ... FOR UPDATE SKIP LOCKED`
under a lease (`jobs.lease`, renewed while the job is worked), at most
`jobs.max_running` at once and `jobs.max_items_in_flight` items of all
jobs in the scheduler. The lease is a fencing token (F249): every claim
writes a token of its own into the job (`worker`, new for every claim,
the same server's included), and every write a runner makes of its job
under the lease (the job's end, pause, release, renewal, visitors and
what a crawl keeps; an item begun, deferred, ended or added; a request
begun (F497); a crawl's frontier written or one of its pages claimed) names the token in the
statement itself, against the job's row locked for it. A write whose
token is not the job's any more (another claim took the lease after it
ran out, or the job ended) changes nothing and is refused as such
(`LeaseLost`): its runner writes nothing more of the job, waits for what
it has in the scheduler and lets it go, with no pause for `error` and
nothing tried again; the one that holds the lease takes the items up as
it finds them. A write that was under way when the lease changed hands
is refused too: the claim waits for the row it locks, or the write waits
for the claim's and finds the token changed. A lease that ran out and
that nobody claimed is still its runner's. A server claims no job it works
itself, whatever the job's lease says (F407): behind a lock on `jobs` that
outlasts the lease, the renewal and a claim wait together, and the claim may
be let through first. A job whose row cannot be read (one a later version
wrote, or that was changed by hand) is left out of the claim, and the others
are worked: it is named in the log and stays under that claim's lease, so that
it is met once a lease until it is repaired, and its count of lost workers
begins anew (F466).
A lease is renewed no longer than its runner lives
(F427): the job of a runner that panicked is claimed again once the lease ran
out, as after a server that was lost. Kage drops the pages that runner had
under way, a fetch it carried on included; a browser finishes the step it is
in, which the next claim's visit may meet. A claim that finds the token of the one
before it follows a worker that was lost, since a job that is given back (a
stop, a wait, a write that was cut) has none; the claim counts it in the same
statement (`jobs.lost_leases`), and an item that ends sets the count to 0. The
claim that counts five fetches nothing more: what is left of the job fails
with `worker_lost`, and the job ends as one whose key was disabled does, its
webhook included (F434); a job that is cancelled or past its deadline ends as
that instead, unless that costs five more workers. A page that takes its
server down each time would otherwise be asked for until the job's deadline.
One whose fetch panics takes down nothing: its item ends `failed` with
`internal`, as a synchronous fetch does (api-08), and the job goes on; so it
does when the fetch of a crawl's sitemap panics (F456). A panic in
what the runner does with a page that was read ends the runner, and counts.
Whether it was the job's doing nobody can tell, so a server killed five times
during one long page counts as well, and so does a give-back the database was
away for, a claim whose answer was lost, or a server that lost its lock on the
database. The count is the job's and not a page's: in a large batch a page
that takes the server down can cost about as many restarts as other items
still end. A killed server loses every job it was working, so a job that
counts four or more is claimed before any other, one with five or more after
those with four, and only by a server that works none whose count is above 0;
while it is worked, or waits for that, none of those is claimed (F449). A job
on its last chance is so never beside one known to have been there when a
server went; one that lost no worker yet, or whose item just ended, is not
known. None is kept back for a job that waits itself. As long as one of these
jobs waits for another, a page of the other is refused by the scheduler for a
wait known to be longer than 30 s instead of five minutes, and the job is
given back once all it has left waits, however short the wait; one that is
worked when the other begins to wait is given back at once, its pages under
way finished first. A wait whose end nobody knows (every place at the site or
every tab is taken) is waited out, and where the pace of a site is slow and
sound jobs want it too, two of these jobs may give way to each other several
times. A job that is over (cancelled, past its deadline) is claimed beside any
other to be ended, and counts beside others only while its last pages are
finished. That holds for one that lost five workers or more as well: if the
ending of a job itself took the server down, nothing would bound that, and a
job on its last chance beside it would end with it (F472). The records
of a request (its attempts, its result) are not the job's and are written
whoever holds it: they are what the next holder finds the page came to. Of the
results that end a request, only one is written under the lease: the one that
ends a request the site never answered because its job's worker gave it
up (an item cancelled, expired or failed by the worker before its
attempt, F109), which says nothing the site said. A runner that lost the
job ends none of its requests that way, and stops at the first it tries
(review of #113). That result is written for a request of the job, or of
no job (a fetch carried on as a job whose request was written after the
job, which is made the job's then); a request of another job is refused
as such, never as a lease lost. A result the pipeline itself comes to (the site's
answer, and its refusals of the page: `ssrf_denied`, a wait it may not wait as
a job) is the request's record, like its attempts, and is written whoever holds
the job. A claim that takes a job over while the other runner's attempt is
under way runs the page again, and the site may then be asked for it twice at
once, by the same persona or another. Each worker numbers its attempts on from
what it read when it began, so the record keeps the attempt of a number that
was written first; the other's visit reached the site all the same, and is
logged (`info`: the request, the number, the persona and the outcome), not
stored; its worker goes no further with that request in this run, and its item
ends from the other's record or waits for it. Whichever writes the request's
result second writes none, and the bodies it kept are artifacts no result
names, removed when they expire (`artifacts.retention_days`). The item of the
claim that met the other's record ends from the stored result or, while there
is none, waits by itself (`request_under_way`, a minute; within the claim
nothing the site's other pages do ends the wait early, and they go on unless
nobody is known to have tried it) to be taken up again from the attempts
written. A claim that takes the job up again finds the reason of each item's
wait stored with it (F268), and a page's end lifts the wait or not by that
reason. A flow waits with its job, and a job whose every item waits so for
longer than it holds a wait is given back `paused` (`request_under_way`). Only
an item whose request was stored before this claim ran it is ended so: a
request it minted itself that meets a record fails `internal` and says so at
`warn`. Ten such waits of one item under one claim fail it the same way: a
safety net, since a claim that gives the job back and the next claim count
afresh (review of #113). A request taken up again whose last attempt read the
page but whose result was never written (the process went away between them)
and that has no attempt left ends `provider_error`, `interrupted`: the page
went with the process. A server keeps one nudge per job, its holder's: a runner
that stops after another claim of the job began on the same server leaves the
new one's. Kage is single-instance (ADR 0005): a server holds a Postgres
advisory lock on its database for its whole life, on a connection of its own,
and a second server on the same database refuses to start and says so; one that
lost its connection and finds the lock taken by another stops (F174). The lock
is looked at every 15 s, and each look has a deadline of its own: it answers
within 5 s or confirms nothing. A look that confirmed nothing leaves the lock's
connection behind what the network held up, so the next look takes the lock
again on a new connection instead of queueing behind it, and ends a session of
the server's own that still holds it (the lock's connection is opened with the
store's own options, never its pool's, which the fence points elsewhere, and a
fenced store takes no lock: F258); the first look after a cut heals confirms
the lock (QA round four lock-04: a 28 s cut over one look stopped a server 7.7
s after the heal, its own session still holding the lock). A server decides to
stop when a look made 40 s or more after its last confirmation fails to confirm
too, which is 45 to 50 s after that confirmation; it always looks first, since
a session that was silent for a while may answer again. At that instant it
fences its store: the pool is closed, so no new statement of the server's
leaves for the database from then on (no claim, lease renewal, item, job,
persona or session write), and its runners take their jobs as no longer theirs.
A statement or transaction already under way on a connection in use when the
fence came is not called back by it, and may still commit, though never a write
of a job that another server claimed meanwhile (the lease's token, above; QA
round four F249): the server ends its own sessions in the database (their
`application_name` is `kage <id>`, an id of the process's own) over a new
connection as soon as the database answers, which rolls back what was under
way, at once when another server took the lock, and keeps trying every second
while the database cannot be reached. It then cuts the pages under way at once
(`interrupted`; no `jobs.wind_down`; nothing of them is written), and exits,
with code 75 when no other server was seen, within 20 s of its decision. A
server that was already stopping at a signal when it decided so stops for the
lock from then on in the same way: a wind-down under way cuts its pages at
once, the watchdog below is armed and the bounds count from the decision (F267;
before, nothing watched the lock once a signal came). The lock is watched until
the browsers are closed; what a clean stop has left then, closing its
connections to the database, gets 5 s. The parts of the 20 s: 8 s for what runs
to end, 4 s for the browsers, 3 s for its sessions, 2 s for its last traces and
1 s for the runtime's blocking threads, which are not waited for past it, leave
2 s for what runs between them (QA round four F258: the parts were the whole 20
s, and a server that found its lock taken waited for its blocking threads with
no bound). The browsers' 4 s include the stop of the proxy forwarder, which
drains nothing when the store is fenced. What runs ends within its 8 s as soon
as its database calls fail: a call that waits for a connection fails at the
fence, its test of an idle connection included (F267: sqlx's own test of a
connection waited out the acquire timeout, `database.connect_timeout`, in a cut
network, and the stop always used its whole 8 s); a statement already sent on a
connection in use is not called back and is what the 8 s bound. Past the 20 s a
watchdog thread of its own, which no task can hold up, exits the process with
the code it would have had (review of #113). Postgres gives a silent session's
lock up about a minute after its last answer, so the server has stopped sending
new writes before another could take the lock. Every session of the server
keeps the lock's short keepalives (an idle session) and a 60 s TCP user timeout
(one with an answer of Postgres's that waits to be acknowledged, which
keepalives do not cover), so Postgres ends whatever of it the network cut off
about a minute after it last answered, as it does the lock's own session; the
jobs it held are claimed again once their leases run out (QA round three's
lock-02; QA round four lock-01: a server went on writing for 8 to 60 s after
its decision, its items `failed` `internal`, its jobs `failed`, and a claim and
persona writes after a second server had taken the lock). On its way out it
gives that ending 3 s in all: it takes its result when it ends by then, and
stops it when it does not, with nothing tried after it (a second pass could end
the first's connection, or be ended by a terminate the first had sent already);
it ends its sessions itself, in what is left of the 3 s, only when no ending
was started. It says whether they were ended: the lock is then free at once (QA
round four lock-02: the next server was refused five or six times as if another
ran). What a page came to that cannot be written because the database cannot be
reached (a cut, a fenced store, a statement ended at the store's limit, §18) is
never the page's failure: the item waits (`store`) for its worker, or for
whoever claims the job next; a statement the database refuses for what it is (a
constraint, a value it cannot take) fails the item as before (QA round four
lock-01, review of #98). A job whose worker stopped is claimed again when its
lease ran out, by the server started after it, and goes on where its items
stand: Postgres lets the lock go with the session of a server that was killed,
so the next one starts at once. The persona's context may still run the
operation of the server that was killed, or be open with that server's
parameters: the first attempts of the new server wait for it or count against
nothing (`context_busy`, `context_conflict`, §10.1; a job's page waits until
that server's browsers are closed, F523), and a page whose retry may
not have the domain's one visitor waits for that visit to end and is looked at
again then, so that no item stays `running` with nothing in flight (QA round
three, lock-01: a crawl's page stayed so for good). An item names the request
that carries it out before that request is written, so a request is never begun
twice. A cancel is read with every renewal of the lease and at once on the
server that works the job: what waits is cancelled, an item that waits for its
persona is taken out of the scheduler's queue, and an attempt that is under way
is finished, never cut, but a flow's, which stops at the step under way (F175).
A key that is disabled stops its running jobs the same way at the next renewal
(a third of `jobs.lease` at most): they end as cancelled ones do, with the
`error` `key_disabled` (F519), and a crawl with `crawl.ended` `failed`. One of
which nothing was left to stop ends as its items did, without that error (F608).
A job that nobody works when it is cancelled, when its key is disabled (it fails
with `key_disabled`), or when its deadline comes (F321), is claimed at once to be ended, past `jobs.max_running`: nothing of it
is fetched any more, and one that never ran has no `started_at` (F706). One whose key was disabled ends `failed`, or `partial`
where it had read a page. It may be queued behind that limit, paused, or its worker
gone. One whose last run failed inside Kage waits for its next try first, half
a minute, as any job does (F362); the cancel itself ends that wait, once (F520). A crawl of which the store will not take what
it found is ended without that once such a try has failed: its pages end as
they stand in the store (F520). An item that ends without its page
(cancelled, expired, failed before an attempt) ends its request with it, so
that `GET /v1/results/{id}` answers `200` with what ended it (F109). When the
database cannot end that request now, an item that was cancelled or expired,
whose key is disabled or whose job lost its workers (F434), does not end
either: what is under way is finished, and the job's next claim ends both
(F383, F391). One whose request has the result of its page already, since only
the item could not be written, ends by that result, whatever ends its job
(F393); a result that says the request was ended with its job leaves the item
to end as the job does. The two then differ where a cancel, or the key being
disabled, came between them: the item says how the job ended, the result what
ended the request first (F418). When the database refuses it for what it is, or
the item failed while its job goes on (its site may have been asked, and is not
asked again for this; the item of a job that is over waits for the next claim
like the others, F662), the failure is logged as an error, the item ends, and `GET
/v1/results/{id}` answers from the item. The request of a crawl's page that
failed is ended by the job's next claim when the item could not be written
either (F394). A write of a batch or a crawl that the database cuts gives the
job back, to go on half a minute later. The pages under way are finished before
that, for as long as they take, and recorded when the database takes it by then
(F416).

**A server that stops (F39).** A page that is being read when the server
is told to stop is a request the site has seen. Cut without a word, the
record says nothing of it, the request is taken up again after the
restart and the site sees the page twice: measured live in M9 for a fetch
that was carried on, and true of every item of a job whose page took
longer than the 20 s the worker then waited. So, from the moment of the
signal: the scheduler grants nothing more (what waits for a persona is
told `shutting_down`, a job's item is given back with its time), and the
server waits for the attempts that are under way, whoever they are for
(an item, a page of a crawl, a fetch that is carried on, a caller that
still waits), for at most `jobs.wind_down` (150 s: a visit under `human`
takes about 130 s at the 95th percentile). Each is finished and written
down like any attempt, and its request ends or goes on as it would have.
What is still under way when the wait is over is cut and written down as
cut: an attempt with the outcome `provider_error` and the reason
`interrupted`, which cools nobody, counts on no breaker and counts toward
the request's retries. A job's request stays open and is taken up again
after the restart, with that attempt in its record, and the persona that
made it may make the next one (F631); a fetch whose caller
still waited ends with it. `jobs.wind_down: 0s` waits for nothing. The
container must be given the time: `stop_grace_period` of the `kage`
service is 200 s (§22). The server then closes every browser, one that is
still starting or still at a page that was cut too: that page ends with it.
It opens none any more, and waits 30 s at most, however a sidecar answers.
A server that stops because it lost its lock closes only those that run
nothing: another server may read in the rest by then. A process that is killed writes nothing; its
pages are fetched again when the lease has run out. `kage fetch` that is
told to stop waits for no page (F675): its request ends in the same words
(`interrupted`, or `shutting_down` where it still waited for a persona),
its audit event is written, and the command then waits until the browser it
opened runs nothing and closes it, for `sidecar.timeout` at most. Told
again, it leaves at once. A self-test in a browser (`kage selftest
browser`, `kage persona selftest`) does the same: its audit event is a
failure, no run is stored and the persona stays as it was.

**Webhooks.** `webhook: { url, secret, progress_every? }` on a job. The
receiver must be an origin the operator listed in
`webhooks.allowed_origins` (none by default: no job may have a webhook
then); another one is `422 webhook_origin_not_allowed`. A webhook leaves
from the host's own address, and under any other rule a
key with the `jobs` scope could make that address post a signed request at
any public site, a target among them (D17). A listed origin passes the
SSRF guard like a target, unless it is also in `webhooks.private_origins`:
those are the operator's own (the compose network, the LAN, the host) and
may resolve to a private or loopback address; link-local, metadata and
multicast addresses are refused for everyone.

Events: `job.completed` or `job.failed` when the job ends, and
`job.progress` whenever `progress_every` more items are over. A batch or a
flow posts none for its last item; the job's end event follows instead
(F712). The end of a
job and its event are stored in one transaction (F364): while the event
cannot be stored the job has not ended, whatever its items say, and waits
like a job whose run failed inside (F362); every claim tries again to end
and report it. The body is thin:
`{ id, type, created_at, job }` with the job as `GET /v1/jobs/{id}` shows
it to its key (`webhook.deliveries` is empty), and nothing of items, URLs, personas or proxies.
`X-Kage-Signature: sha256=<hex>` is the HMAC-SHA-256, under the job's
secret, of `<X-Kage-Timestamp>.<body>` (the timestamp in Unix seconds, the
body exactly as sent); `X-Kage-Event` names the event and
`X-Kage-Delivery` its id, the same on every attempt, so a receiver drops a
repeat. Every attempt is signed anew. A receiver recomputes the signature,
compares in constant time and refuses a timestamp older than a few
minutes. The secret is 16 to 256 bytes, sealed at rest bound to its job,
and never returned; a job shows only its receiver's host.

Delivery: plain wreq without emulation and with an honest `User-Agent`
(`kage/<version>`), never through a proxy and never one named in the
environment. The sender resolves the receiver's name itself, refuses a
name any of whose addresses it may not post to, connects to the addresses
it checked and to no other, and follows no redirect; all of that again on
every attempt. Anything but a `2xx` is a failure: one attempt and five
retries (`webhooks.max_retries`) after 30 s, 2 min, 8 min, 32 min and
2 h 8 min, each moved by up to a fifth either way by the event's own seed;
a `Retry-After`, in seconds or as a date, is honoured up to an hour (F601);
`410` ends the retries; 10 s per attempt. One delivery is in flight per receiver, and while a
receiver's last attempt failed its other events wait behind the next probe
without spending attempts of their own. When the event that probed it is given
up after its last retry, the next one is the probe, `webhooks.first_retry`
(30 s) later; a `410` is about its own event, and the others go on at once
(F602). So do they after an event Kage itself cannot send
(`origin_not_allowed` where the list has changed since, `secret_unreadable`
after a change of the master key): the event fails at once, and its receiver was
not asked (F656). A `job.progress` that still waits
when a newer event of its job is queued is dropped (`superseded`). The
delivery log on the job (`webhook.deliveries`) has one row per event: its
state, how many attempts it took, and the status, the error and the time
(`last_attempt_at`, F603) of its last attempt (the error when the receiver did not answer:
`timeout`, `connect` for a connection that could not be made or broke off,
`tls` for a handshake the receiver's TLS refused or whose certificate Kage
refused, F208, `unresolved`, `address_denied`, `transport`; `internal` for an
attempt that failed inside Kage, which is made again at its time and holds no
other event of the receiver back); every attempt is a row of the store
(`webhook_attempts`), which the log reads (jobs-10). An answer that shows
the job before its end does not list the event of that end (F404), nor does
it say why a crawl stopped reading: `crawl.ended` is null until the job has
ended (F419). It is `failed` for a crawl that could not go on (its key was
disabled, it lost its workers again and again, or it could not be taken up),
and the job's `error` says why (F502); one that had stopped reading by itself
before that keeps its own reason. What waits survives a
restart.

**Retention.** A finished job, its items, their requests and results, and
what is left of their artifacts are deleted `jobs.retention_days` (14) after
it ended; a result that is no job's goes when it is as old as
`artifacts.retention_days`. An artifact goes at that age whosever it is: the
first documents of a job that took five days are gone five days before the
job is, unless `artifacts.retention_days` is that much longer. The admin purge
(§16.3) deletes for one key before that time.

### 16.7 What the caller is told of the volume

How much is asked of a site is the caller's decision: Kage sets no limit
per persona and request (the owner's ruling of 2026-10-25). The answer
that accepts a fetch (its `200` or `202`) or a job (`201`) carries
`advisories` when the pages asked of a site, with those the key has there
already, are more than the visitors in force read there in a day at their
daily caps. The member is absent when there is nothing to say. It is a
notice and never a refusal: the request is fetched the same with and
without it.

It measures the daily cap in force, not whether that cap is a person's:
under `fast` (5000 pages a persona and day) the first notice comes at
the 5001st page, and a custom pacing whose cap is 100 000 is told nothing
below that. Whether a pacing reads like a person is the caller's to
judge (§11, and README "Stay polite").

An advisory is `{ code, detail, sites_total, sites }`. `code` is stable,
and `volume_over_a_day` is the only one; a client ignores one it does not
know. `sites` has one entry per site that is over, the most days first
and then by name, at most 20; `sites_total` counts them all. An entry is

| Member | Says |
|---|---|
| `site` | The host, as the daily cap counts it (`www.example.org` and `example.org` are two). |
| `pages` | What this request asks of it: 1 for a fetch, the batch's items, 1 for a flow that goes there (the scheduler counts a flow once against each of its sites' caps, however many pages it opens), the crawl's `max_pages` (the most it may ask of any one host, named once for each host of its seeds). |
| `read_today` | The key's requests there that counted against a daily cap today: each attempt of its pages that a persona made, a flow's once per site. Since midnight UTC; in a session, only those of the session's persona, since the persona's own midnight. |
| `waiting` | The key's pages there that wait: the items of its open jobs that have not ended (a flow once, a crawl's `max_pages` less its items on each host of its seeds), and its fetches under way; in a session, only those of the session. |
| `visitors` | The personas that read at a time: a job's `visitors`; 1 in a session and for a flow; the pacing's `domain_concurrency` for a fetch outside a session. Under `egress.mode: direct` never more than `egress.direct.personas`. |
| `pages_per_visitor_per_day` | The daily cap of the pacing that decides `days`, or fewer where its gaps and breaks leave no room for that many in a persona's usual waking day (16 h with the defaults, 24 h under `active_hours: ignore`). |
| `days` | How many days of those visitors' reading `pages`, `read_today` and `waiting` are at their caps: at least 2. Below. |
| `changed_by` | What of the request would change it: `visitors` where a batch or a crawl may have more, never under `egress.mode: direct`; `pacing` unless the site's policy locks it. May be empty. |
| `ends_first` | `{ by, at, unread }` when the request certainly ends before those pages can be read, else `null`. Below. |

- **Levels 1 to 3 only.** Level 0 reads as nobody and has no visitors.
- **What the cap does.** A persona's day on a host is one count, held
  against the cap of the page in hand; it turns at the persona's own
  midnight (§11). A persona whose count is at the cap reads nothing more
  there until then. Outside a session the site's other personas read on
  meanwhile, each from an address of its own, as many at a time as the
  visitors in force; under `egress.mode: direct` every persona has the
  host's one address, and the advisory never offers more visitors. In a
  session its one persona waits for its next day.
- **`days` is arithmetic, not a forecast.** Pages under several pacings
  are over a day only when no order of reading fits them in one: for
  each cap, the pages under it and under lower ones are held against
  `days × visitors × cap`, and `days` is the largest of these, rounded up
  (4999 pages under `fast` and one under `patient` are one day). Pages
  in `read_today` and `waiting`, whose pacing is not known, are held
  against the highest cap only. The time on each page, `domain_rpm`,
  other keys' pages on the same personas and how many personas the pool
  has are left out.
- **What ends a request first.** A job fails its items left at its
  deadline (`jobs.max_age`, seven days, after it was accepted), with
  `expired`. A session ends `sessions.max_lifetime` (six hours) after it
  was opened, or `sessions.idle_ttl` (ten minutes) after it was last
  used (a fetch under way is a use until its end, whoever waits for it, and
  no page is cut when its session ends; F713), or when its persona is retired, and its job's items left then fail
  `session_not_found`, one that waits for its turn in the scheduler among
  them (its request ends `provider_error` with that reason; F711), also when
  a session was opened under the same id since: that is another one (F607).
  `idle_ttl` is at least `jobs.lease`. A job
  counts as use of its session while it is worked; one `paused` until its
  persona's next day does not, so a wait longer than `idle_ttl` ends the
  session. `ends_first` is set when the caps
  alone leave pages unread by then, whatever the order: `by` is
  `session` (counting the persona's days until `max_lifetime` ends the
  session, from its time zone) or `deadline` (counting a day begun now
  and one for each midnight until the deadline, for a persona anywhere),
  `at` is when, and `unread` the fewest pages left. An earlier end by
  `idle_ttl` is not predicted: the detail says it can come.
- **Counted cheaply.** `read_today` and the fetches under way are kept in
  memory: by the quarter hour for 26 hours, at most 2000 hosts a key and
  50 000 in all. A host past them is counted as nothing and the server
  logs a warning once a day for the key; a restart forgets them all. The
  pages of open jobs are read from the store with one query of the key's
  open jobs (and one of its open crawls) when a request is accepted. The
  first reads the waiting items of the request's sites alone (F316), the
  second the crawl's own count of its items and none of them (F363); a
  store that cannot be read counts none, with a warning, and the request
  is accepted all the same. A page answered from the cache is no visit:
  a fetch the cache answers has no advisory and is not counted. A
  refusal before any attempt (no persona, a session's persona that is the
  site's scout) is no request to a cap and is not counted.
- **What a job was told stays with it.** It is stored with the job's
  request, so the `201`, its replay under an `Idempotency-Key`,
  `GET /v1/jobs/{id}` and the webhook's body say the same. A fetch's
  advisory is in the fetch's own answer alone, not in
  `GET /v1/results/{id}`.

---

## 17. Configuration

`kage.yaml` layered with env `KAGE__SECTION__KEY=value` (figment, with
`serde-saphyr` reading the YAML: a repeated key and a merge key are errors
with line and column, depth 128, a million nodes and 16 MiB of scalars at
most, only `true` and `false` are booleans, and text that reads as a number
is written in quotes where text is expected; F45). The defaults are the
first layer, so every key, a member of an object included
(`KAGE__PERSONAS__WARMUP__VISITS__MIN`), can be set alone and the others
keep their default (F132); a list is replaced whole. An environment value
of `null` is what `null` is in the file: no value, which switches off what
an optional key does (`KAGE__PROXIES__HEALTH__GEO_URL=null`; F137). Secrets
MUST come only from env or files mounted via Docker secrets:
`KAGE__WEBSHARE__API_KEY`, `KAGE__DATABASE__URL`, `KAGE__SIDECAR__TOKEN`,
`KAGE__SECRETS__MASTER_KEY` (for encrypting proxy credentials at rest;
exactly 32 bytes as 64 hex characters, validated at load),
`KAGE__REPUTATION__ABUSEIPDB_KEY`, `KAGE__PROXIES__STATIC_LIST`,
`KAGE__LIST_URL__SOURCES` (URLs that hold tokens, §7.1). Every
secret may also be given as `<NAME>_FILE`; an empty variable does not
conflict with its `_FILE` form. Required for every command except
`healthcheck`, `openapi` and those of `echo`: database URL, sidecar token,
master key; the others are
optional. Startup fails on a missing required secret. A static list given
as `KAGE__PROXIES__STATIC_LIST_FILE` keeps its path
(`proxies.static_list_file`, set by the loader only) and is read again at
every sync (§7.1); a file without an entry in it is a declared list all the
same, where any other secret's empty file is no value (F508). `database.url` names only the parameters the driver
reads (`sslmode`, `application_name`, `options` and the rest of sqlx's
list): another is refused at load, naming the parameter and never its
value, which the driver would have written to the log (F133). A URL key
carries no credentials: the sidecars' URLs, a self-test page, an origin
of `server.cors_allowed_origins`, `webhooks.allowed_origins` or
`webhooks.private_origins` (F133); a refused entry is named by its place
(`webhooks.allowed_origins[1]`), never repeated (QA round three api-07);
so is a warm-up site (`personas.warmup.sites[0]`), which carries no
credentials either (QA round four api-01). **No refusal of a setting repeats
its value** (F511): a missing space in `kage.yaml` makes a secret part of a
text. It names the key and says what was found and what was expected, both
by their kind (`webshare: found a text, expected a section`), for the policy
files too; a key that reads as no name is not said either. A section of the
file that holds something else is refused even where a variable sets one of
its keys, which would have replaced it. An origin of either webhook
list on a port the browsers refuse is refused at load, and a job's
webhook URL on one is `422 ssrf_denied` whatever list its origin is on:
being the operator's own lifts the address check, not G3's port (QA round
four guard-04).
What the program cannot count with is refused at load: `database.max_connections` at most 1000,
`personas.retention_days` and `personas.archive_after` at most ten years,
`proxies.health.interval` at most a day (F137); every duration at most
ten years (`3650d`), and `artifacts.retention_days`,
`jobs.retention_days` and `personas.upgrade_backup_days` at most 3650
(QA round three api-08: a date counted with a longer one panicked every
fetch and every session). A date counted from a duration stops at the
last one a timestamp has rather than panic. `kage serve` does not start
with what `kage config check` refuses, and names the key: a browser major or
a probe profile this build does not have and a certificate file it cannot
read as well, before it opens anything (F678). `kage config check`
validates and prints the effective config as JSON with secrets redacted,
and reports under `proxies` the provider in force, its capabilities and
the operations it does not offer, the declared list's plain exits, the
health endpoints in force (`health_endpoints`: `proxies.health.echo_url`
and `host_ip_url` are optional and resolve by provider and egress mode,
§7.4) and warnings: entries without a country, the public echo in force,
and, under `egress.mode: direct`, the `proxies.health` keys that are
unused (`echo_url`, `confirm_url`, `interval`, `jitter`, `max_concurrent`,
`startup_spread`, `profile`).
Sections at this point: `server`, `database`, `secrets`, `sidecar`,
`policies`, `artifacts`, `proxies` (with `proxies.health`), `webshare`,
`list_url` (§7.1), `reputation`, `http` (with `http.subresources`, and
`http.ca_file`, the
operator's own certificate authorities, none by default; §9, F191),
`selftest` (`selftest.http`,
`selftest.browser` with its own pages and the third-party pages, each with
the `interval` of its scheduled run), `personas` (`dir`, `mix`,
`retention_days`, `upgrade_backup_days`, `archive_after`, `sweep_interval`,
`warmup`), `sessions`
(`idle_ttl`, `max_lifetime`, `max_open_per_key`, 100 and at least 1,
§16.2, `sweep_interval`),
`engines` (`engines.<engine>.browser_major`: 155 for the chromium image of
M4, 156 for the firefox image since the Camoufox 156 milestone (152 in
M5); a set major must be served by a profile,
verified or recorded as browser-only, or `kage config check` and `kage
serve` refuse it;
`engines.firefox.generator`, `camoufox-js` or `camoufox`, default
`camoufox-js`; `camoufox` draws the Windows personas only, macOS ones stay
with the default, and it is refused with a mix that asks for firefox on
linux, ADR 0019), `scheduler`
(the caps `max_browser_sessions` 6, `max_http_inflight` 20 and
`max_contexts_per_engine` 3, which is `SIDECAR_MAX_CONTEXTS`;
`context_idle`, `sync_wall_time`, `visitor_wait`, `visit_idle`,
`visit_start_spacing`, `retry_pause`, `cooldown_floor`,
`cooldown_jitter`, `server_errors`, `breaker_max_pause`,
`breaker_trial_timeout`, `active_hours`), `browser` (`timeout`,
`challenge_wait_ms`, `scroll_depth`, and `patience`: `min` 6 s, `median`
38 s, `p95` 110 s, `max` 4 min, the distribution a page's patience is
drawn from, §10.4), `crawl` (`default_max_depth` 3, `default_max_pages`
100, `max_seeds` 100, `max_frontier` 50 000, `back_limit` 3,
`near_duplicate_bits` 6, `max_sitemaps` 10, `max_sitemap_urls` 50 000,
`skipped_extensions`; §13), `extract` (`thin_words` 80; §14), `telemetry`
(`otlp_endpoint` none, `service_name` `kage`, `export_timeout` 10 s; §20),
`cache` (`max_ttl` 24 h, never longer than `artifacts.retention_days`; §15; a
policy's `cache.max_ttl` or `cache.ttl` longer than it is refused at load, at a
reload and by `kage config check`, F136), `bandwidth` and `forwarder` (§7.5).
`kage config check` reports the scheduler's caps, the budget and the forwarder.
`server` holds what the API's listener enforces (§19): `bind`
(`127.0.0.1:8080`), `metrics_bind` (unset), `metrics_max_domains` (500, at most
10 000: the distinct domains with a `domain` label of their own in the metrics,
§20), `max_body_bytes` (1 MiB), `max_header_bytes` (16 KiB), `max_headers`
(64), `max_uri_bytes` (8 KiB), `header_read_timeout` (10 s),
`body_read_timeout` (30 s), `request_timeout` (30 s, for everything but a
fetch, a self-test and a proxy probe), `shutdown_grace` (30 s),
`max_connections` (1024), `requests_per_minute` (600 over all keys; 0 for
none), `cors_allowed_origins` (none; each an origin as a browser sends it: a
scheme, a host and an optional port, no credentials, no path and no wildcard,
which would be compared as it is written and match nothing; F136; written as a
browser writes it, the scheme and host in lower case and the scheme's own port
left out, or refused at load with the form to write, QA round four api-07),
`docs` (true) and `audit_retention_days` (400, 1 to 3650: how long an event of
the audit trail is kept, §19, F227, and at least how long a bandwidth count and
a health event, §18, F595). `security` holds `allow_ip_targets`,
`resolve_on_host` and `expose_set_cookie`, all false. `jobs` holds `max_items`
(10 000), `max_running` (8), `max_items_in_flight` (24), `max_open_per_key`
(20, at least 1), `max_open_carried_per_key` (20, at least 1; §16.2),
`max_queued_items_per_key` (unset: twice `max_items`, at least 20 000; §16.2),
`max_age` (7 d, at least 1 m), `retention_days` (14), `lease` (1 m), `poll_interval` (2 s),
`idempotency_ttl` (1 d) and `wind_down` (150 s, at most 15 m: how long a server
that stops waits for the pages that are being read, §16.6). `webhooks` holds
`allowed_origins` and `private_origins` (both empty: no job may have a webhook;
a private origin must also be an allowed one), `timeout` (10 s), `max_retries`
(5), `first_retry` (30 s), `backoff_factor` (4), `jitter` (0.2),
`max_retry_after` (1 h) and `poll_interval` (1 s) (§16.6). `sidecar` holds the
token, each engine's URL, the timeouts and `connect_retries`; every section
rejects unknown keys and every non-secret key is listed in
`deploy/kage.example.yaml` (a test compares them).

Domain policy (`policies/domains.yaml`):

```yaml
defaults:
  min_level: 0
  pacing: human
  retries: 2
  breaker_threshold: 5
  breaker_pause: 30m
domains:
  "example.org":
    min_level: 3
    countries: ["DE", "AT"]
    engines: ["chromium", "firefox"]
    pacing: human
    pacing_locked: false
    cache: { shared: false, max_ttl: 6h, ttl: 10m }
    consent: reject
    min_dwell: 2s
    behavior_locked: false
    cooldowns: { rate_limited: 2h, forbidden: 24h }
  "api.lenient.example":
    pacing: fast
```

`min_level` (0 to 3, default 0) is the lowest level a request for the
domain may name (§25); the shipped file sets 3 for the detection pages.
A key the file format does not know is refused with its name.

`egress` (§25, ADR 0012) says where requests leave from: `mode`
(`proxies`, the default, or `direct`), `plain` (`pool` or `host`, the
exit of level 0, fixed by the mode: `proxies` with `host` and `direct`
with `pool` are refused at load and by `kage config check`),
`plain_user_agent` (`kage/<version>` unless set, at most 256 printable
characters; an operator's own, as `acme-bot/1 (+https://acme.example/bot)`)
and `direct`: `personas` (1, at most 4: the host's personas),
`country`, `locale` and `timezone` (declared, by the rule of every
declaration, §6.1; a lookup only verifies them),
`engines` (the host personas' engines, a subset of `personas.mix`: an
engine the mix lacks is refused at load, since no host persona could be
drawn on it; F137) and
`private_names` (exact names that may resolve to a private or loopback
address on the host's own connection, a wildcard refused since it would
match nothing; empty, and `kage config check` warns while it is not;
F136; a name no public site has is one too, §19, and the check says when
the list holds one that no list opens, F613). `kage config check` reports `egress` with its
warnings: a provider configured under `direct` (the pool is idle), no
way to place the host's personas, private names.

Resolution cascades per field: exact host, then each parent domain from
nearest to furthest (suffix on label boundaries), then `defaults`, then the
built-in defaults; each field takes the value from the first level that sets
it, and `pacing_locked`, `min_dwell` (between 500 ms and 45 s: the floor
below which neither a request nor the persona's own draw shortens its stay
on a page),
`behavior_locked`, the per-outcome cooldowns and each member of `cache`
cascade the same way. `cache.shared` (false) says that the site shows every key
the same and one key's page may serve another's; `cache.max_ttl` bounds how
long its results are served, inside the configuration's; `cache.ttl` is what a
request gets that does not name `cache_ttl_s` (nothing unless set). `consent`
is what a persona at level 3 and on a warm-up visit answers a consent dialog
the site shows, also to a visit that a redirect led there (§10.4, F89, F313,
D56): `reject` unless set (everything not essential refused, on the settings
layer where the first shows no refusal), `accept`, or `leave` (no dialog looked
for). A file in which more than 1000 entries say otherwise than what holds
around them is refused.

Consent dialogs (`policies/consent-dialogs.yaml`, F89, [ADR
0018](adr/0018-consent-dialogs-answered-by-hand.md)): the recognisers
Kage sends with every navigation that answers a dialog. `look` (0 s, at
most 10 s: no wait unless an operator sets one) is the longest a persona waits for a dialog a platform's
marker announces; `platforms` (at most 64, looked for in order) each
have an `id` (lower case, digits, `_` and `-`, at most 40, unique, not
`text`), `marker`, `dialog` (at least one), `reject` and `accept` (CSS
selectors, at most 8 each, at most 300 characters), an optional
`shadow_host` (the element whose open shadow root holds the dialog) and
an optional settings layer: `settings` (the control that opens it),
`panel` (the layer), `panel_reject`, `panel_save` and `choices` (the
checkboxes or switches of the purposes that are not essential; a save
needs `panel` and `choices`), CSS selectors bounded the same way; `text` is the fallback by visible text:
`container` words that mark a dialog, `reject`, `accept`, `settings`,
`panel_reject` and `save` what its buttons say (at most 256 each,
lower case, compared after the page's text is folded the same way). The
file is optional: a directory without it recognises no dialog. It is
validated and reloaded with the other policy files, and `kage config
check` reports how many platforms it names. While recognisers are in
force, a reload refuses the file when it is empty, as it does an empty
`domains.yaml` (below); `{}` clears them, and so does deleting the file
(F311).
Reloaded on file change with typed validation (unknown keys rejected,
semantic checks, every named pacing profile must exist, a duration at
most ten years, `3650d`, as everywhere a duration is read: QA round three
api-08); an invalid file keeps the last good policy and raises an alert,
and at start it is refused. An empty `domains.yaml` (no key: blank
lines, comments, document markers or a null) is the built-in defaults at
start and, on a reload, is refused as invalid: a writer's moment between
truncating the file and writing it changes nothing, as with the two other
files, which refuse an empty file; `domains: {}` clears every entry
(F127). While the built-in defaults are what is in force, an empty file
says the same and is not refused, so that the other files reload.

---

## 18. Storage schema (Postgres)

Tables: `proxies`, `personas`, `persona_domain_state`, `sessions`,
`requests`, `attempts`, `results`, `artifacts`, `jobs`, `job_items`,
`crawl_frontier`, `site_scouts`, `site_exits`,
`plain_exit_sites`,
`response_cache`, `api_keys`,
`audit_events`, `health_events`, `selftest_runs`, `domain_breakers`
(with how often the breaker opened since the domain last answered well,
`trips`, and when its one trial was let through, `trial_started_at`),
`http_cookies` (one row per cookie, keyed by proxy and persona; rows die
with the persona and with the proxy), `http_cookie_changes` (what of them
the http path changed and the persona's browser has not been given, §6.4;
it goes where they go), `http_assets` (what the http path remembers of a
persona's assets, one row per persona and address; rows die with the
persona; §9), `bandwidth_usage` (bytes up and down
through the forwarder per hour, persona and domain; §7.5),
`webhook_deliveries` and `webhook_attempts` (one row per event of a job on
its way to the job's webhook, and one per attempt at it; §16.6). A
session keeps the host it was opened for (`domain`, §5). A job
keeps its lease (`worker`, the token of the claim that holds it, new for
every claim, and `lease_until`; §16.6), its deadline, why and until
when it is paused, the keyed fingerprint of the request its
`Idempotency-Key` named, the visitors of each of its sites and how many
workers in a row it lost (`lost_leases`; §16.6); an item its
site, the time before which it is not to be taken up, how often it was
taken up, its outcome and what a flow's step reported. `job_items.request_id`
is not a foreign key: an item names its request before the request is
written (§16.6). A request says since when its flow may have acted, or when
its `POST` was last about to be sent (`acted_at`; §10.5, §8.3). An attempt
says whether none was to follow it
(`is_final`, F455). It stores its seed (`attempts.seed`: the persona's, the request's id and the
attempt's number, from which its behavior and its pauses are drawn), the
patience it had with its page (`patience_ms`, so that a visit replays
whatever the configuration says by then) and,
like a result, the `reason` of an outcome the site did not give. A crawl
keeps its frontier in `crawl_frontier` (per address: its position in the
crawl, site, depth, state and why it is not read, how and on which page it
was found, the positions it links to, where a redirect ended, content hash
and SimHash, what it repeats, a sitemap's `lastmod`, and the item that
carries its page) and, in `jobs.crawl`, its counters, its sitemaps and the
tab of each of its visitors; nothing of who reads is ever returned.
`site_scouts` names the one persona per site (registrable
domain) that asks for what no reader asks for; the row goes with the
persona. `site_exits` names the proxy a site's plain traffic leaves from
when it is one of the pool's own plain exits (§25): chosen once, the
site's from then on; a row whose proxy is retired, or has a country,
means "choose again", and the rows of a plain exit that is given a country are deleted.
`plain_exit_sites` keeps every site a proxy was ever
chosen for, with the exit address it left by, and no end, so that a persona
on that address reads none of them (§25, F74); it is written with the
choice, while the proxy has no country, and again before the exit is used
from another address. The
`proxies` row keeps what was declared besides the country: `locale` and
`timezone`. `response_cache` points from a cache key to the result it
serves, with the normalized URL, the API key the entry is for (null where
a policy shares the site's pages), when the page was fetched and when the
entry expires; an entry goes with its result and is swept when it
expires. A result served from the cache has `cached` and `cached_at`
(both or neither), and artifact rows of its own that point at the stored
bodies; the daily page budget counts requests whose result is not
`cached`. A result keeps what its answer says of the visit besides the
page in `results.visit`, one document with a member for each part that
has something to say: `pacing`, `behavior`, `console`, `side_effects`,
`capture_notes`, `retry_at` (F536) (§16.5; null for a result that keeps none of it), and, for a page of a
crawl until the crawl has recorded it, what the crawl took from the page
in `results.reading` (§13).
The retention job also deletes the rows of `bandwidth_usage` and
`health_events` that are older than `server.audit_retention_days` (F595), but
none that something still asks for: none of the budget's term that runs (§7.5;
until the provider's account was read, which says when it began, none at all),
and none younger than `personas.upgrade_backup_days`, since the event of a
browser upgrade is the way back from it (§6.2). The rows of `selftest_runs`
stay: their number decides the time of a persona's next run.
Postgres ends a statement of the store's after 30 s, its wait for a lock
included (`statement_timeout`, set as the pool connects; F365): a call that
was given up keeps its connection until its statement ends, and with a
table locked a few of them held the whole pool. Such a statement changed
nothing and is treated as a database that cannot be reached. The slowest
one whose rows something bounds took 0.2 s in Postgres 17.11 (the 100 000
open items a job may have). Three kinds of work have limits of their own:

- **What follows a site's answer may take 10 minutes**, its waits for a lock
  included. What it says is nowhere else: cut, the page would be lost or asked
  for again, a flow with its clicks and its forms. These are an attempt's
  record and what it says of its persona and its site (`attempts`,
  `persona_domain_state`, `domain_breakers`); a result, the end of its
  request, the bodies it keeps, and the request of a page a flow captured
  (`results`, `requests`, `artifacts`); what a page needs that was led to
  another site, the site's scout and the scout's request (`site_scouts`,
  `requests`); the job a fetch under way
  is carried on as; and every write under a job's lease, with the webhook
  events it leaves, since one that fails gives the job back (F416) (`jobs`, `job_items`, `crawl_frontier`,
  `webhook_deliveries`). Some of these are written where no site was asked as
  well, and wait as long there: a result from the cache or of a request that
  was refused, and what belongs to a scout, which cannot tell whether a page
  waits for it. The limit is the statement's, no promise about the page. As
  each holds its connection meanwhile, these writes have a share of the pool
  (F408): at most seven of ten connections (`database.max_connections`), never
  the last two, but always one. Those that nobody waits for, the records
  (`requests`, `attempts`, `results`, `artifacts`, webhook events and all of a
  job but its creation), hold at most four of the seven. The rest is for what
  others wait for: what an attempt says of its persona and its site, since the
  persona is held until it is written (F398), a site's scout, and the job a
  fetch is carried on as, whose caller waits for the `202`. With a pool of 3 or
  less both share one place. A write takes a place of the share before it takes
  a connection and keeps it until the database is done with its statement, also
  when nobody waits for the write any more. It waits for a place without a
  limit, and for its connection as long as others hold them all (what has no
  place is cut after 30 s); `database.connect_timeout` counts only where the
  database cannot be reached. Its 10 minutes begin after that. The log has a
  warning when the first has waited 5 s for a place and a line when none waits
  any more, not one per write. The renewals of the jobs' leases go one at a
  time beside them, each with a sixtieth of the lease for a lock
  (`lock_timeout`), 100 ms at least and 2 s at most: a job's writes hold its
  row, and behind a lock on their table the renewals took the rest of the pool.
  One that is cut comes again at the next third of the lease, in which twenty
  of them fit unless the lease is shorter than 6 s. A job whose lease
  (`jobs.lease`) runs out behind a lock on `jobs` stays with the server that
  works it (F407, §16.6). All of them, cut or refused, end as when the database
  goes away at that point (§16.6): the page is asked for again. What is only
  read after an answer keeps the 30 s: nothing but an `ACCESS EXCLUSIVE` lock
  (`VACUUM FULL`, `ALTER TABLE`) stops a read.
- **What nothing bounds** has a limit only on each wait for a lock: a round
  of the retention job's deletion of jobs and requests or of a purge (one of
  50 jobs with 10 000 pages each took 41 s), the sweeps of expired sessions
  and cache entries and of retired personas' http cookies and assets, `kage cookies clear`
  and the read of a crawl's whole frontier (0.9 s for half a million
  addresses, but `crawl.max_frontier` has no largest value) 30 s, the end of
  a job's waiting items 10 minutes. The sweeps of audit events and artifact
  rows go in batches, under the 30 s.
- **A migration** runs, and waits, without any limit.

An operator sets another limit than the 30 s in `database.url`
(`?options[statement_timeout]=2min`), and one longer than 10 minutes holds for
what follows an answer too; there is no key for it. A role's or a database's
own `statement_timeout` in Postgres does not count, since what the connection
asks for goes before it; a `lock_timeout` set there or in `database.url` does,
and ends a wait sooner, another migration's and one after an answer too. A pooler in
front of Postgres is not supported (§16.6: the server's lock needs a session
of its own): PgBouncer refuses the `options` Kage connects with, the TCP
keepalives' as well, and told to ignore them it drops the limit without a
word. Migrations in `crates/kage-store/migrations`, applied by `kage migrate`
and checked in CI (`sqlx migrate info`, offline query data committed). The
first is the whole schema of 3.0.0 and has the number 37, above those of every
earlier release. A database with a lower one is of such a release and is not
taken over: `kage migrate` and every command that reads the store refuse it,
change nothing in it and say to start with an empty one
(`docs/runbooks/fetching.md`, "Upgrading from 2.x"). Bodies
and artifacts live on disk under `artifacts/` keyed by content hash with a
retention job (`artifacts.retention_days`, default 14), which runs at start and
every `artifacts.sweep_interval`. A file goes with the last row that names it
when that row expires; where the rows went with their request or job (its
retention, a purge), with the first run that finds the file an hour old, since
a younger one may be one whose row is about to be written. That run also removes
what the sidecars wrote (§10.2) and Kage did not take, at the same age. Large
text bodies are gzip-compressed on disk.

---

## 19. Security

- **SSRF guard.** Every target, every redirect hop, every page a flow
  visited and every webhook URL is checked: non-http(s) schemes, credentials in the URL, port 0, the
  ports the browsers refuse to connect to (the union of Chromium's and
  Firefox's lists, which is the Fetch standard's "bad ports": 21, 22, 25,
  110, 143, 6000, 6667, … 82 of them, `kage_core::ssrf::UNSAFE_PORTS`; a
  service there is no web server, and a request could speak to it in
  another protocol, the security review's G3), names
  that never name a public site (`localhost`, `*.local`, `*.internal`, a
  name of one label, a name with an empty label such as `localhost..` or
  `127.0.0.1..`, …; one trailing dot is the name's own, §13, on a
  redirect hop as on a target, and a hop is asked for and judged without
  it, F181; under `egress.mode: direct` a name of
  `egress.direct.private_names` passes this check of the name exactly as it
  is listed, `nas.home.arpa` or `printer`, in every place a target's name is
  judged, but no list opens `localhost`, `localdomain` or a name under them,
  and for a webhook's host the list opens no name, F613) and literal
  addresses in loopback, link-local, RFC
  1918, CGNAT, multicast, IPv6 ULA and the cloud metadata ranges are
  denied, as is any literal address unless `security.allow_ip_targets`. A
  denied target is `422 ssrf_denied` (or `invalid_url`) before anything is
  fetched or stored; a denied hop ends the fetch with the outcome
  `ssrf_denied` and nothing read from it is returned or kept. A port the
  browsers refuse is `422 ssrf_denied` at every level (the browsers refuse
  it by themselves; Kage refuses it for the http path too, so one URL has
  one outcome), and a hop to one is `ssrf_denied`. A chain longer than
  `http.max_redirects` is no target the guard refuses: it ends
  `provider_error` with the reason `too_many_redirects` at every level,
  nothing of it kept (F181).

  By default Kage looks no name up: the proxy resolves every target, and a
  lookup from the Kage host would show the operator's resolver to the name
  servers of whatever a consumer asks for. With `security.resolve_on_host`
  the target of a fetch, the redirect hops of the http path and the
  assets its subresource emulation asks for (F148), webhook
  hosts, every name the forwarder relays through a proxy (a browser's own
  requests and those a page's redirect, script or form makes, the
  sitemaps a scout reads in one) and, after the fact,
  every name of a browser navigation's chain and of a flow's pages are
  also resolved with the system's resolver, and a name with any address
  in a denied range, or with none, is refused: a name the host cannot
  look up counts as one with none (F98, F57). Under `egress.mode: direct`
  a name of `egress.direct.private_names` may resolve to a private,
  loopback, CGNAT or unique-local address in this check too, as the
  forwarder lets it reach one (never link-local, metadata or multicast);
  until F181 the check refused every such name at acceptance while `kage
  config check` said it may resolve privately (QA round two, ssrf-03).
  Turn it on when the proxies
  could reach the operator's own networks (a static list of self-hosted
  proxies; `kage config check` warns about a declared list without it); a
  residential provider's exits cannot. The forwarder looks each name up
  once and keeps the answer for 30 seconds (`forwarder::NAME_KEPT`), a
  page's many connections to one host waiting for the one lookup: the
  system's resolver does not say a name's TTL, so the forwarder keeps an
  answer for less than a browser keeps one in its own host cache (a
  minute in Chromium) and leaves the TTL to the resolver beneath it, which
  honours it. Only an answer with addresses is kept: a lookup that failed,
  ran out of time or found no address refuses the connections that waited
  for it, and the next connection asks again at once, as the http path's
  check never keeps a failure either. The answer decides what the
  forwarder lets through, never where a proxy connects: the proxy resolves the name again, and a name
  can change its answer between the two lookups (the security review's
  G2, accepted).

  A webhook leaves from the host's own address, to an address a caller
  names (the other requests that do go only where the operator's
  configuration says, ADR 0023), so
  the guard alone is not its rule: it goes only to an origin the operator
  listed (`webhooks.allowed_origins`), and its sender always resolves the
  name itself, checks every address, connects to a checked address and to
  no other, and follows no redirect (§16.6). An origin that is also in
  `webhooks.private_origins` may resolve to a private or loopback address;
  `kage config check` refuses a private origin that is not listed as
  allowed.
- **Egress (§25).** Under `egress.mode: proxies` no request to a site
  leaves from the host's own address. What does leave from it goes to
  outside services on a closed list (ADR 0023, D60: the webhooks, the
  lookup of the host's own address, the proxy provider's API or list, the
  reputation lookups) and to the operator's own services at the addresses
  the operator configures (the sidecars, the database, the trace
  collector);
  `docs/runbooks/proxies.md`, "What leaves from the host's own address",
  names each with its setting. Under
  `direct` everything does and nothing leaves through the pool. Never
  both for one installation: a site that sees a visitor move from a
  residential address to the host's has seen a bot. With no proxy to
  resolve, the forwarder resolves a target itself, refuses it when any of
  its addresses lies in a denied range (unless the operator named it in
  `egress.direct.private_names`; link-local, metadata and multicast never),
  and connects only to an address it checked, as the webhook sender does.
  The pool's stops (a leak, the provider's budget) do not hold the host's
  connection.
- **Level 0 and a caller's credential.** A plain client sends what its
  caller gives, `Cookie` and `Authorization` included: a key with the
  `fetch` scope can make Kage replay the caller's own bearer token to the
  guard-allowed site it names. Kage holds no credential for any site and
  never logs in: the value is sent to the request's origin only, never
  across a redirect to another, never logged, and the stored request
  keeps `[redacted]`; a job refuses one. Any other header that could be a
  credential (`X-Api-Key`, a name Kage does not know) stays with the
  request's origin too (F307). A plain client says it is Kage
  (`kage/<version>`), so the address that sends it is one that must never
  read the same site as a person: under the pool it is the site's scout's
  (§25), under `direct` the operator guards it with `min_level`.
- **Secrets.** Proxy usernames and passwords both encrypted at rest with
  XChaCha20-Poly1305 under `KAGE__SECRETS__MASTER_KEY` (random 24-byte nonce
  per value; version byte, nonce, ciphertext and tag; associated data binds
  each value to its proxy id and field name so a value copied into another
  row or column fails to open); `kage proxy list --reveal-username`
  decrypts on demand and writes an audit event. The http path's cookie
  values are printed only by `kage cookies list --show-values`, which
  writes an audit event without them (§6.4, F8). API key secrets hashed;
  sidecar token constant-time compared; never logged (tracing field
  redaction tested).
- **Isolation.** Sidecars are on an internal network of their own
  (`browsers`) with kage and nothing else: no way out but kage's
  forwarder, no Postgres, no host, nothing published (`just hardening`
  checks the compose files, the smoke test the running stack); browsers run
  as non-root with every capability dropped, `no-new-privileges`, read-only
  root FS except profile and artifact mounts and `/tmp`; Chrome sandbox
  stays enabled (no `--no-sandbox`); the Kage container has no browser.
  The chromium sidecar runs under `deploy/seccomp/chromium.json`: Docker's
  default profile plus the four system calls Chrome's namespace sandbox
  needs (`chroot`, `clone`, `setns`, `unshare`), which the default
  refuses to a container without capabilities. The firefox sidecar keeps
  the default profile. The stack smoke test checks all of it on a running
  container of each engine with a context open.
- **Browser path.** Loopback is sent through the proxy (`<-loopback>`), so
  a page cannot reach the sidecar's own network. The redirect chain of a
  navigation, and every page of a flow, is checked after the fact with the
  same functions as the http path: by URL, and under
  `security.resolve_on_host` by the addresses of its names with the http
  path's own address check (`kage_http::check_target_addresses`, F57); a
  denied hop is `ssrf_denied` and nothing read from it is returned, stored
  or booked: not its links, nor the bot-protection signals, which name the
  hosts of its scripts and frames. Under the setting the forwarder has
  refused such a name before any request to it left; the check after the
  fact holds where its lookup and the forwarder's disagree. So is the address a page sent the
  tab to that never answered (`unanswered_url`): under the setting by the
  addresses of its name, as any hop, and by URL where the attempt's
  failure would or may yet be booked to it (it found no answer, or its
  proxy failed, which the forwarder's notes can make the site's failure).
  An address the guard refuses makes the attempt `ssrf_denied`, booked to
  no host. Every document the tab went through (`documents`, §14) is
  checked like a hop, answered or not, but for what is no web address: a
  link to an app asks the network for nothing, and only a server's redirect
  to another scheme is refused. A document that cannot be read as an
  address is refused; the sidecar writes so in place of one longer than
  8192 characters where the page was read from it and shows another
  address, where the tab asked for it while the page was read, and where it
  never answered (`unanswered_url` is then null), and in place of those it
  cannot list where more than 64 came while the page was read. Where nothing answered, a name with no address is a site that is
  not there and no refusal, under the setting too; one with an address in a
  denied range is refused all the same (F53). This check looks each name up
  once, eight at a time, and has 10 seconds for all the names of one page, or
  of all the pages one flow captured and ended on, those of what answered
  first: the persona is held meanwhile, and a page can send its tab to any
  number of names whose servers never answer. A name it did not get to counts
  as one with no address: something that answered there is refused, with a
  log line that the time ran out, and what never answered is not.
  The request to such a hop has left through the proxy by then; that is the
  limit of a check that does not intercept requests. So is what the hop's
  page stored in the browser (F138): a hop the forwarder passed and the
  check after the fact refused (a URL with a user name and password, which
  the browser sends as credentials and the forwarder never sees; a public
  address by number where `security.allow_ip_targets` is off; a name
  whose lookups disagree) was loaded and its page ran, and a cookie it
  set or `localStorage` it wrote stays in the persona's profile with the
  origin that wrote it, as any site's state does, and goes back to that
  origin on the persona's next visit there. "Nothing read from it is
  returned or kept" is Kage's word for the result and the store; the
  browser's own state is not cleaned, by design: the state belongs to an
  origin the browser did reach (an address the forwarder refused never
  answered and left nothing), it is read by nobody but that origin, and
  deleting a site's cookies from a persona's profile would end the
  persona's standing with a site it may visit in good faith, a tell of
  its own; Firefox could not delete an origin's storage without loading
  a page of it either. WebRTC sends no UDP
  outside the proxy. A page the browser could not load is reported where
  the tab was sent (the main frame's last request, or the `Location` of a
  redirect it did not get beyond), never as Chrome's
  `chrome-error://chromewebdata/` or another page of the browser's own, and
  nothing of such a page is kept: so a page that moves itself to a denied
  address (a meta refresh, a script, a form) and a redirect to a denied
  address or scheme are `ssrf_denied` in both engines (F102). A server's
  redirect may only send a browser to `http` or `https`: a `Location` with
  any other scheme (`file:`, `data:`, `ftp:`, `javascript:`, a local one
  included) is a refused hop, whether the browser followed it, refused it
  by itself (Chrome then tells only its debugger, which the Chromium
  engine reads for the main frame's document requests) or showed its own
  error page there (Firefox keeps the address in the tab and only the
  document's URI, `about:neterror?...`, says what the page is) (F167). A
  `Location` that is no URL at all (a port past 65535, `http://[zz]/`, an
  empty host, a `%zz` host) is a refused hop too, `ssrf_denied` at every
  level and in both engines: the http path refuses it as no valid URL,
  Firefox names the redirect and where it pointed, which the chain check
  refuses the same way, and Chrome refuses it by itself before its
  debugger hears the answer, so its error (`net::ERR_INVALID_REDIRECT`)
  stands for the hop, named by the address that answered with it (QA
  round four's guard-02, F242). Chrome's tab never left that address, so
  the result's `final_url` there is the page that answered with the
  redirect (the start page, for a first hop); the `redirect:1:` evidence
  and the reason, which names the hop, tell it from a start page that was
  itself refused. In a flow, a
  click or the way back that leaves for an address the browser could not
  load ends the step `navigation_failed` with that address, and a `goto`
  after a driver's click that no pace watched does the same: the flow ends
  where the tab was sent, and that is its last page. It is so in both
  engines: Firefox's page is known by its document's URI there too (F731).
  An error answer that names a file is such an end too: Chrome shows its own
  page in its place, Firefox stays on the page before, and in both the flow's
  last page is that answer, with its address and status (F735).
- **One outcome for a refusal (F102).** The forwarder keeps what the guard
  refused, per caller: a target refused by name or range, and a name
  refused for one of its addresses (under `egress.mode: direct`, and under
  the pool with `security.resolve_on_host`, F57). An
  attempt that failed because the forwarder refused the address it went to
  (its target or a hop: the addresses the plain client or the persona's
  http client asked for, the hosts of a navigation's chain, of a flow's
  pages and its `goto` steps) ends `ssrf_denied`, never retried, nothing
  of it kept, whatever its client made of the refusal (a browser shows a
  failed connection, a plain client fails to connect). A name that does
  not resolve is a failed network, not a refusal, except under
  `security.resolve_on_host`, where it counts as one with no address and is
  refused (F98, F57), unless a browser's tab was only led there by a page or
  a redirect and nothing answered (F53). A browser's error page is never a
  result: not kept, not judged as a block, nothing booked against the site
  (F167).
- **Forwarder.** The provider's proxy credentials never leave the kage
  process, nor do the stand-in self-test's of a proxy (§7.5):
  browsers and sidecars hold a per-persona credential that opens
  only that persona's own proxy, through the forwarder, which refuses what
  the SSRF guard refuses (§7.5). It is the one place where a browser's own
  background traffic and a page's redirect to the compose network would
  pass, and it is never published on the host.
- **Input limits.** A body of at most `server.max_body_bytes` on every
  endpoint (`413 payload_too_large`: a `Content-Length` beyond it on
  every endpoint, one that takes no body included, before anything is
  done; a body that does not say its length where a body is read; an
  endpoint that takes no body does not read one, F134)
  that arrives within `server.body_read_timeout` (`408`); headers of at
  most `server.max_header_bytes` and at most `server.max_headers` in
  number (`431 headers_too_large` as a problem). The HTTP layer reads a
  head, its request line included, of up to twice `server.max_header_bytes`
  plus `server.max_uri_bytes` (40 KiB by default) with up to twice
  `server.max_headers`, and answers one beyond either itself with an empty
  `431` (§16.1). The number is exact. The bytes are what it reads for
  certain: a head somewhat longer may still reach the API and get the
  problem, as the bound is looked at between two reads. The headers have to
  arrive within
  `server.header_read_timeout`, which runs from the moment a connection is
  accepted and so also ends one that sends nothing or trickles its headers
  (slowloris); a request target of at most
  `server.max_uri_bytes` (`414`, whatever its length up to the HTTP
  layer's bound); at most `server.max_connections`
  connections; `server.request_timeout` for every endpoint that does not
  wait for the network. At most `jobs.max_items` items per job (10 000)
  and 100 steps per flow. A caller's headers pass a denylist: what is the persona's identity or the
  transport's (`User-Agent`, `Accept-Language`, `Accept-Encoding`,
  `Cookie`, `Origin`, `Host`, `Sec-*`, `Proxy-*` and the rest of §9's
  list) cannot be set, nor can the caller's own `Authorization` above
  level 0. At level 0, which has no persona, only the transport's cannot
  (§16.4).
- **Rate limiting.** Per key and global; `429` with `Retry-After` (§16.2).
- **The API's surface.** Loopback by default; plain HTTP, so a deployment
  that serves other machines puts a TLS-terminating reverse proxy in
  front. No CORS header unless origins are named, never credentials, never
  a wildcard. `/metrics` needs the admin scope, or its own listener on a
  private network. An artifact is served as what a site sent, never as a
  page of the API's origin (`nosniff`, a sandboxing CSP).
- **What a consumer sees of the pool.** A key without the admin scope sees
  a persona as a handle of its own, never a persona's id, a proxy, an
  address or a seed; the values of the cookies a site set are redacted for
  every key unless `security.expose_set_cookie` (§16.5). A problem
  document says what the caller can change and nothing of what failed
  inside.
- **Supply chain.** Exact pins, committed lockfiles, `cargo-deny` (licenses,
  advisories, duplicates, sources), `cargo-audit`, `pnpm audit`, SBOM
  (CycloneDX) per image, Trivy on images, gitleaks on every PR, signed
  release tags, images pinned by digest in compose.
- **Data hygiene.** Results may contain personal data from target pages;
  retention defaults are short (`artifacts.retention_days`,
  `jobs.retention_days`); `POST /v1/admin/purge` deletes what a key
  fetched before that time, with an audit event (§16.3); the README
  states responsible-use expectations.
- **Audit.** Every admin API call and CLI mutation writes an audit event
  with key id, action, target, and outcome; an admin call whose event
  cannot be written is not answered as done, and a CLI mutation whose
  event cannot be written ends non-zero once it has shown what it did
  (F135). Every cancel of a job and an operator's read of another key's
  job are on the trail too (§16.3, F117). The trail is kept
  `server.audit_retention_days` (400): the retention job deletes older
  events every `artifacts.sweep_interval`, a statement per 10 000 rows
  (F227).

---

## 20. Observability

- Logs: JSON via tracing, one event per attempt with request id, persona
  id (or the exit of a level-0 attempt), domain, level, render, outcome,
  vendor, timing. Sidecar logs via pino in the same shape (F144):
  `timestamp` in ISO 8601, `level` in upper case, the text and the
  line's fields under `fields` (`fields.message`, `fields.persona`), the
  trace's ids at the top; both carry the trace id. A proxy is named by its
  id at `info` and above, never by its host, port or exit address, which
  an alert's details in the log have as `[redacted]` (F153); a redirect
  target a site sent is named by its origin only, at every level. A
  sidecar's line names every address (`http`, `https`, `ws`, `wss`) by its
  origin only, at every level, in its text, its fields and an error's
  message and stack alike; what a sidecar answers Kage is not cut.
  An error nobody caught and a failed start are a line of this shape too,
  level `FATAL`, on standard error, before the sidecar ends with exit code 1.
  A panic in Kage is an `ERROR` line with its place (`file`, `line`), its
  `thread` and the length of its text (`payload_bytes`), never the text; where
  the log does not take it, before the subscriber is there or past
  `RUST_LOG`, the same line goes to standard error.
  `RUST_LOG` and `LOG_LEVEL` reach Kage and the sidecars through the
  shipped compose file.
- Metrics (Prometheus): `kage_requests_total{domain,level,outcome,vendor}`,
  `kage_attempts_total{domain,level,outcome,vendor}`,
  `kage_attempt_duration_seconds{level,outcome}`, `kage_persona_state{state}`,
  `kage_proxy_state{state}`, `kage_scheduler_wait_seconds{kind}`,
  `kage_queue_depth{kind}`, `kage_scheduler_in_flight{render}`,
  `kage_scheduler_refusals_total{reason}` (callers' requests answered, or
  put off, without an attempt, each counted once, with the reason of the
  first refusal it met: a job's page that waits and is put off again is
  not counted again. Whoever refused it, the planner, or the pipeline
  before it asks the planner (`plain_exit_unavailable`,
  `shutting_down`, and `session_persona_conflict`
  where a session's persona is the site's scout). A scout's own request, for a
  sitemap, is not counted: the caller's page it
  was asked for is. F67, the review of #123), `kage_breaker_open{domain}` (1
  while a domain's pause runs, read from the stored breakers at the scrape,
  F126),
  `kage_policy_breaker_threshold{domain}` (the blocks per hour that pause a
  domain under its policy, set at each attempt there),
  `kage_bandwidth_bytes_total{direction,egress}`, `kage_bandwidth_budget_ratio`
  (the scheduler's are recorded through the `metrics` facade since M7 and
  exported with the API's since M8),
  `kage_selftest_score{persona,engine}` (no sample for a persona whose
  latest run judged nothing, F77), `kage_replacements_total`,
  `sidecar_contexts_open{engine}`,
  `sidecar_navigation_duration_seconds{engine,outcome}`,
  `sidecar_context_opens_total{engine,result}` (`opened`, `reused`,
  `refused`, which one answered `context_busy` is too, `failed`),
  `sidecar_context_closes_total{engine,reason}`
  (`requested`, `idle`, `failed`, `shutdown`),
  `sidecar_browser_recycles_total{engine}`,
  `sidecar_selftests_total{engine,result}` (`passed`, `failed`,
  `incomplete`: a page could not be read and nothing failed, or no page
  could be read at all), `sidecar_flows_total{engine,result}` (`ok`, `failed`,
  `error`), and each sidecar's process and Node.js families (`process_*`,
  `nodejs_*`), every one under its `engine` (F144).
  The values of every `domain` label are bounded (the security review's
  L3): the first `server.metrics_max_domains` (500) distinct domains since
  the start have a label of their own, the domains the policy files name
  first (so that a flood of hosts after a start cannot take their labels),
  and every later domain is counted under `other` (a domain has a dot, so no site is named so); a domain
  past the bound sets no `kage_policy_breaker_threshold`, and
  `kage_breaker_open{domain="other"}` is 1 while any of them is paused.
  A domain a policy reload adds is named at the reload while room is
  left; a label is never taken back from a domain that has one, so when
  the bound is reached the reloaded domain is counted under `other` until
  the next start names the policy files' domains first, and the server
  says so at the reload with a `warn` line naming how many and the first
  (QA round four, obs-01).
  The API adds `kage_api_requests_total{route,method,status}` (the route
  is the pattern, never the path a client sent; the method one HTTP
  defines, `other` for anything else a client sends, F131),
  `kage_api_request_duration_seconds{route,method}`,
  `kage_api_requests_in_flight` and `kage_api_refusals_total{code}` (what
  was refused for the key, its scope, its limits or the target's length;
  `scope_missing` counted where a handler asks for its scope, F182;
  `jobs_limited` where `POST /v1/jobs` refuses a job for the key's open
  jobs and where `POST /v1/fetch` refuses a fetch for its open carried
  ones, L2; `sessions_limited` where `POST /v1/sessions` refuses a
  session for the key's open ones, F264; `budget_exhausted` where a
  fetch spends its page, QA round three api-05). The server's lock on its
  database (§16.6, ADR 0005) is `kage_server_lock_held` (1 while the latest look found it held, 0 from
  a look that did not until it is held again) and
  `kage_server_lock_confirmed_timestamp_seconds` (when it was last seen
  held). During a cut the API's `/metrics` answers no scrape (its key
  cannot be looked up), while the metrics listener (`server.metrics_bind`)
  serves the series the server keeps itself whatever the database does,
  and leaves out those it reads from the database after 2 s: the age of
  the timestamp, taken at the scrape, grows past 30 s before the server stops at 45 to 50 s,
  and `KageServerLockUnconfirmed` fires (lock-02; QA round four lock-03).
  Jobs add `kage_jobs{job_type,state}`, `kage_job_items{state}` (what
  waits and what is being worked) and `kage_webhook_deliveries_pending`,
  read from the store at the scrape, and `kage_jobs_accepted_total{job_type,level}`,
  `kage_jobs_finished_total{job_type,state}`,
  `kage_job_items_total{job_type,state,level}` and
  `kage_webhook_deliveries_total{event,result}` (`delivered`, `retry`,
  `failed`) from the process. A crawl is a job (`job_type="crawl"`) and
  adds `kage_crawl_pages_total{reached}` (`typed`, `click`, `back_click`,
  `referer`), `kage_crawl_skipped_total{reason}` and
  `kage_crawl_duplicates_total{kind}` (`exact`, `near`). Extraction
  and the cache add `kage_extract_duration_seconds` (reading
  a page's document: its links, its text, its extraction) and
  `kage_cache_requests_total{result}` (`hit`, `miss`, `stored`,
  `bypass` for a result the cache does not keep, and `joined` for a
  request that waited for an identical one under way). A persona's answer
  to a consent dialog adds `kage_consent_dialogs_total{engine,platform,outcome,layer}`
  (one per page whose persona was asked something on the site it read,
  §10.4: the outcome of the report, the platform
  an id the navigation named, `text`, `none` when no dialog showed, or
  `other`, so that a sidecar cannot grow the series; F89). The scheduler's `kage_queue_depth{kind}` and
  `kage_scheduler_wait_seconds{kind}` have a `job` kind for what jobs have
  in the queue.
  `/metrics` is one exposition: the process's recorder (histograms of
  seconds with fixed buckets, so they aggregate), `kage_persona_state`,
  `kage_selftest_score` and `kage_breaker_open` read from the store at
  the scrape, and each
  sidecar's own `/v1/metrics` merged in by family; a sidecar that does not
  answer is missing from the scrape. No label is a secret, a token or a
  proxy's address. Every counter whose label values are known before any
  event exists at zero from the start of the process, a sidecar's own
  counters too (F150), so that its first
  event is a change and not the birth of a series, which `increase()`
  never counts (F110); a counter with a label that arrives with the event
  (a domain, a route's status) is born with it, and the rule and the
  panels that count a domain's blocks read the counter against its value
  an hour earlier instead. `kage_proxy_state{state}` counts a proxy under
  the state its last probe left it in: one whose backoff ran out and that
  waits for the probe that decides it counts as `backoff` until a probe
  passes, so an outage of the pool reads as no usable proxy through every
  expiry (F111); and while the outage guard of §7.3 holds, one whose latest
  probe failed counts as `backoff` though its counters are frozen, so a
  pool of four or more that died whole reads the same (F151); and a proxy
  marked `exit_shared_with` (§7.3), `degraded` by state but carrying
  nothing, counts as `backoff` while the mark lasts, so a pool whose only
  answering proxies share an exit reads as no usable proxy (F195).
- Traces: OTLP over HTTP with protobuf from both processes, to the
  collector `telemetry.otlp_endpoint` names (Kage, through wreq, never
  through a proxy) and `SIDECAR_OTLP_ENDPOINT` (a sidecar); without one
  nothing is sent. An export that fails is one warning in Kage's log, and
  fails no request (F716). One trace per request: `api.request` (the route as its
  pattern, the method, the status, the key's id) → `pipeline.fetch` (the
  request's id, its domain, its level and path, how it ended) →
  `scheduler.wait` → `attempt` (its number, its level and render, the
  persona's id or at level 0 its exit,
  outcome and vendor) → `sidecar.navigate` or `sidecar.flow`, on Kage's side
  as the client and on the sidecar's as the server, joined by the W3C
  `traceparent` of Kage's own request to the sidecar. A job's page is a
  trace of its own from `job.item`; a webhook attempt is `webhook.deliver`.
  No span holds a URL's path or query, a proxy's address, a seed, a token, a
  fingerprint or a body, nor does an event of a span: a log line written in
  a span leaves with it, so the attempt's line holds no seed (F182; the
  seed is kept as `attempts.seed`). This does not rest on each line: the
  exporter strips every span event to its level, its target and where it
  was written, under the name `log`, before a span leaves the process, so
  no message or field of a line is ever sent (F196); the line itself is in
  the log, with the span's ids. A line's own field named like one the
  exporter keeps (`level`, `target`, `code.*`) is dropped: the exporter
  keeps each where tracing-opentelemetry writes it. Spans keep their own
  fields and the error status an `ERROR` line gives them, without a
  description; an error's text never becomes the span's status
  description or its `exception.message` (tracing-opentelemetry's
  `error_events_to_status` and `error_records_to_exceptions` are off). Every JSON line of Kage and of a sidecar written
  inside a span carries `trace_id` and `span_id`, also when nothing is
  sent.
- Dashboards (optional profile): overview, per-domain block rate, persona
  health, pool, sidecar resources.

---

## 21. Testing and quality gates

| Layer | Tooling | What |
|---|---|---|
| Rust unit | cargo test | pacing math, classifier rules, policy resolution, URL normalization, SSRF guard, persona scoring, state machines |
| Rust integration | wiremock + a test CONNECT proxy + testcontainers Postgres | API handlers, provider client against a mock Webshare, the provider conformance suite (every provider against a mock of its API, and a deliberately broken one that must fail every rule; §7.1), store repositories, scheduler behavior with fake clock |
| Sidecar unit | vitest | behavior engine determinism, contract schemas, capture filters |
| Sidecar integration | vitest + Playwright against `tests/fixtures/site` | navigate, flow DSL, state export/import, artifact writing |
| Contract | both | zod schemas ↔ committed OpenAPI ↔ Rust generated types |
| E2E | compose + fixture site + mock Webshare | fetch, job, crawl, webhook, admin flows |
| Live (gated) | `KAGE_LIVE=1`, real proxies | fingerprint self-tests for every persona and engine, echo-service equality, detection page scores; nightly and pre-release |
| Static | rustfmt, clippy `-D warnings`, eslint, tsc, cargo-deny, cargo-audit, pnpm audit, gitleaks, trivy, SBOM | every PR |
| Coverage | cargo-llvm-cov, vitest coverage | ≥ 80 % lines on `kage-core`, `kage-store`, `kage-proxy`, `kage-http`, `kage-browser`, `kage-persona`, `kage-scheduler`, `kage-crawl`, `kage-extract`, `engine-core`; reported elsewhere |
| Mutation | cargo-mutants on `kage-core` | score reported; ≥ 70 % required from M7 on |

Branch protection on `main`: PRs only, required checks, linear history,
conventional commits enforced by a check. Release: semver tags, changelog
generated, images pushed with digests recorded in `deploy/compose.yaml`. A
release is tagged on `main`, or, as a fix of a released X.Y that `main` is
past, on the branch `release/X.Y`, which is protected in the same way; the
tag `latest` names the highest version (ADR 0025).

---

## 22. Deployment

- `deploy/docker/kage.Dockerfile`: multi-stage; builder has cmake, clang,
  nasm, perl, golang (BoringSSL build deps); runtime distroless or
  debian-slim non-root; `cargo auditable` build.
- `deploy/docker/sidecar.Dockerfile`: Node LTS base, build arg `ENGINE`;
  chromium variant installs Chrome stable at a pinned version, verified by
  the checksum of Google's package (`CHROME_VERSION`, `CHROME_SHA256`),
  Xvfb, Mesa and the font set of the distribution's desktop; firefox
  variant fetches the pinned Camoufox build by URL and checksum
  (`CAMOUFOX_VERSION`, `CAMOUFOX_RELEASE`, `CAMOUFOX_SHA256`); both install
  PulseAudio, which the sidecar starts with one output and one input that
  go nowhere (`SIDECAR_AUDIO=pulse`), and record versions under
  `/etc/kage/` (both: `engine`, `node-version`, `browser-version`,
  `display`, `audio`; chromium: `chrome-version`, `fonts`; firefox:
  `camoufox-version`). The Firefox image is built locally and not
  published (ADR 0008).
  `scripts/setup-chrome.sh` and `scripts/setup-camoufox.sh` install the
  same browsers on a CI runner or a developer machine from the same lines.
- `deploy/compose.yaml`: services, healthchecks, resource limits,
  `shm_size`, read-only FS, secrets, volumes, digests. The sidecars reach
  kage's forwarder at `http://kage:8899` on the compose network. `kage`
  has a `stop_grace_period` of 200 s: `jobs.wind_down` (150 s, §16.6) and
  50 s for the rest of a stop, because Docker kills a container 10 s
  after it was told to stop unless the file says otherwise. The sidecars
  have one of 45 s: a sidecar told to stop takes no request any more, ends
  the visits under way with their browsers and answers them, and closes
  every browser, which writes its profile to the end; one that does not
  close is killed after 30 s. Told to stop again meanwhile, it goes on as it
  was (F650). A sidecar that was killed, or whose container
  was replaced, leaves no profile locked: a profile is held by a lock that
  ends with its browser's process, and the lock file of a browser that is
  gone is cleared before the next one starts (F515).
- Runbooks in `docs/runbooks/`: first start, adding proxies, replacing an
  IP, rotating keys, upgrading an engine, reading a block report.
- Local dev: `just dev` brings up Postgres and sidecars in compose and runs
  `kage serve` natively (Linux/WSL2) with hot reload of policies.

---

## 23. Risks and mitigations

| Id | Risk | Mitigation |
|---|---|---|
| R1 | Camoufox and camoufox-js are labeled not production-stable; releases lag Firefox. | Firefox engine isolated behind the contract; Python fallback documented; persona mix can be set to 100 % chromium by config. |
| R2 | patchright and camoufox-js need different playwright-core versions. | Separate pnpm packages with their own pins; never hoist. |
| R3 | Chromium on Linux claiming Windows via injection may be caught on Client Hints coherence. | A chromium persona claims Linux only (§6.2, ADR 0009); a Windows machine beside the containers was considered and dropped (F14). |
| R4 | 20 IPs is a small pool; a few burns stall everything. | Conservative pacing, per-domain cooldowns, breaker, replacement budget, alerting at 25 % pool unavailable. |
| R5 | Vendors change checks weekly. | Signatures as data, nightly live suite, score history, fast pin bumps. |
| R6 | BoringSSL build fragility and OpenSSL conflicts. | CI check that no `openssl-sys` is linked; builder image pinned. |
| R7 | wreq-util has no profile for the engine's exact browser major. | Persona becomes browser-only automatically; alert so an upgrade is scheduled. |
| R8 | Residential ISP IPs are shared with other Webshare customers' history. | Reputation checks, replacement budget, per-domain cooldown learned from outcomes. |
| R9 | Legal and ethical exposure from scraping. | responsible-use README (a site's rules are the operator's to keep, D64), no credentialed scraping, short retention, purge endpoint. |

---

## 24. Future (v2 candidates)

Web Bot Auth signing module; pay-per-crawl (HTTP 402) handling; a Windows
engine host for native Chrome personas; more providers; a small web UI over
the admin API; per-site learned policies from outcome history; Redis-backed
scheduler if a second Kage instance is ever needed.

---

## 25. Camouflage levels and egress (2.0)

Decided by the owner on 2026-10-19 (D50, ADR 0012); built by M14. This
section is normative; the sections it touches (§1, §3.1, §6.1, §8.1,
§16.4, §17, §19) are updated by M14 to point here.

**The level.** Every request names `level`, an integer 0 to 3. A request
without one is refused with `level_required`, and one whose `level` is null
with `validation_failed`, in a job's `defaults` and in an item too, where it
does not stand for the default's (F714); a job's `defaults.level`
applies to its items and a crawl's to its pages; a flow names 2 or 3.
The result says the level applied, and the metrics of fetches, jobs and
attempts carry a `level` label.

| Level | Name | What runs | Persona | Pacing | A site sees |
|---|---|---|---|---|---|
| 0 | plain | wreq with its own TLS and HTTP/2 settings; `User-Agent: kage/<version>` unless the caller sets one; the caller's headers and body as given; no cookie jar (a `Cookie` header is the caller's); redirects as a plain client follows them, through the SSRF chain check | none; `persona: null` | none of a persona's; the key's limits, the daily budget and the policy's cache rules apply | a well-behaved HTTP client that says who it is |
| 1 | http-emulated | the persona's http client (§9): its verified browser profile, header tables, cookie jar, request kinds | yes | the persona's | a browser's wire fingerprint with no page behaviour; Firefox personas in this release (D55), refused with `level_unavailable` where only engines without a verified major may serve |
| 2 | browser-fast | the persona's real browser context, a plain navigation: no scrolling, no wandering pointer, no patience, the dwell at the site policy's `min_dwell`; captures, screenshots and extraction as at 3 | yes | the persona's pacing, visits and nights (the address's rhythm, D37) | a real browser that loads a page and leaves |
| 3 | human | everything of 1.0: the behaviour engine, the patience and the rest, the reader's order, the floors of D40 and D44 | yes | the persona's | a person |

**The floor.** A site's policy may set `min_level` (0 to 3, default 0;
the shipped policy file sets 3 for the detection pages). A request below
the floor is refused with `level_below_policy` and never raised. The
level is also the request's ceiling: nothing escalates (§8.1), and a
block at level 0 or 1 is reported, not retried in a browser.

**Egress.** `egress.mode` is `proxies` (the pool; the default)
or `direct` (the host's own connection). Under `direct`, one persona
stands for the host (`egress.direct.personas`, default 1, at most a
small number): its country, time zone, locale and languages come from
the host's observed geo through the pool's lookup (§7.4), or from
`egress.direct.country`, `egress.direct.locale` and
`egress.direct.timezone` when declared (a declaration the lookup only
verifies, as for a declared list, §6.1); it is
generated, warmed, paced and self-tested like any persona; the forwarder
fronts every client and browser with no upstream, so the SSRF guard and
the byte count hold. Level 0's egress is `egress.plain`: `host` (the
default under `direct`) or `pool` (the default under `proxies`): the
site's plain traffic leaves through one address, as a plain proxy under a
credential of its own (`plain-<proxy id>`): one of the pool's own **plain
exits** when it has any (a declared entry without a country, which carries
no persona and so reads no site as a person; chosen once per site by a
draw seeded by the site and recorded in `site_exits`, ADR 0013), else its
scout's (chosen by the scout rule when the site has none, and its scout
from then on); when that proxy cannot carry traffic the request waits or
is refused (`plain_exit_unavailable`), never sent from another address. A
proxy that leaves by an older proxy's address carries no level 0, nor one
a suspected outage of the pool holds (§7.3, F193).
The pool **has** plain exits of its own while one entry without a country is
in it, in any state but `retired`: not probed yet, in backoff, being replaced,
leaving by another proxy's address, or a former provider's (§7.1). While none
of them is usable, a site that has no exit yet waits as one whose exit is down
does, and is given no scout for it: the scout's address now and an exit's
later would be two addresses for one site (the owner, 2026-12-27). Only an
exit whose address a persona ever read the site from (below) is not waited
for: it can never be that site's. What does not come back is `retired`: by the
sync, when its entry is off the list (§7.3), or by `kage proxy retire`. After
the last one sites leave by their scouts.
Sitemaps at level 0 go the same way, and so does a redirect hop of
a level 0 fetch that leads to another site: it is
asked for from that site's own plain exit (the site's own, else its
scout's), and when that exit cannot carry traffic the hop is not asked
for at all and the attempt ends `provider_error` with the reason
`hop_exit_unavailable` (F166). Under the pool, an address that sends
`kage/<version>` to a site is never one that reads it as a person while
it is the site's plain exit or its scout's (under `direct` the host's one
address does both; the site's floor is the guard there,
`levels-and-egress.md`). Nor is one of the pool's own plain exits that is
given a country later: its sites choose another exit (`plain_exit_released`),
and the persona its proxy carries from then on, or a later one of that
proxy, reads nothing of a site it was ever chosen for (F74). The address
counts and not the row: so it is for another row of the same entry (its
`id`; taken off the list and put back), and for any proxy that leaves by an
address the exit had when the site was read through it. A shared
`host:port` alone says nothing: behind a gateway every login has its own
exit. The scheduler keeps
it out as it keeps out the site's scout: from a request's attempts, from
every later site of a flow, from a hop a client of level 1 would follow
(`redirect_scout`), from the scout's place, from warm-up visits, and from
sessions (`409 session_persona_conflict`, constraint `egress.plain_exit`).
A request that nobody else could make ends with the reason
`known_as_plain_exit`, with no moment to ask again; the proxy's admin view
(`kept_from`) and `kage persona show` name the sites. The other order is
closed too: a proxy whose entry loses its country becomes a plain exit, and
is never chosen for a site a persona ever read from its address
(`persona_domain_state` says so, the rows of retired personas included);
the site gets another exit, waits for one that is down, or, without any
other, leaves by its scout's. The exit a site has is weighed
the same way before each request, and once more when the request's turn
comes: a vendor may have moved it. The record has no end, unlike §14's
quarantine. A browser follows a redirect before
anybody can tell where it leads, as for a scout (§14); and where the one
persona of a host is its own scout, and does both by design, the rule is off
as the scout's is. What an exit did under a release before 3.0.0 left no
record, since its database is not taken over (§18). A scout
that was replaced (`POST
/v1/admin/sites/{site}/scout`, or its persona retired, as by
`exit_shared`) is an exception: its address may have said `kage`
to the site at level 0, and its persona, or one its proxy carries later,
reads the site like any persona from then on. That is the replacement's
price, one address more that has said `kage` to the site, as §14's
quarantine is the price of a scout that once read the site. There
is no mixed mode and `kage config check` refuses one: a site that sees a
visitor move from a residential address to the host's has seen a bot.

**What a level never changes.** Persona handles, sessions (a session
needs a persona: `session_needs_persona` at level 0), jobs, crawls,
flows, webhooks, extraction, the cache (its key includes the
level) and the shape of a result. The SSRF guard, the key's scopes and
rate limits and the daily page budget apply at every level.

**Costs, said plainly** (the runbook's table, the OpenAPI description
and the README repeat it): below 3 Kage is not pretending to be a
person. Level 0 is for pages that can be read with `curl`; level 2 for
sites that need a browser but not a reader; level 1 is a Firefox
persona's wire fingerprint without its page behaviour, and Chrome
personas wait for a verified major. A request's level is the caller's responsibility and a
site's floor is the operator's.
