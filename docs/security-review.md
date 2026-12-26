# Security review for 1.0.0

Kage's own security review before its first release (milestone M12, spec
§19 and §22), made by reading the code at the commits named here and
running the tests that hold each claim. It covers every road a request
can take into a network, every secret, the limits of the API, the
forwarder, the sidecars and the operator on the same host. Each finding
says what became of it: fixed (with its commit), accepted (with the
reason), or a follow-up for after 1.0, numbered by the planner.

Reviewed on 2026-10-17 at the M12 branch; the fixes are commits of the
same branch. Severities: **high**, Kage's master key or another party's
data within reach of a hostile page that takes over a browser;
**medium**, another promise of §19 broken once a component is taken
over; **low**, defence in depth; **info**, a decision written down.

## Who is trusted with what

| Party | Trusted with | Not trusted with |
|---|---|---|
| The operator (shell on the host, `deploy/.env`, `docker`) | everything: the master key, the database, the provider key, the CLI | — |
| An API consumer (a key) | the scopes of its key, its own requests, results and jobs | other keys' data, the admin endpoints without `admin`, any address the SSRF guard refuses, the identity headers of a persona |
| A page Kage fetches | nothing; its content is hostile by default | anything but the exit of its persona's proxy |
| A sidecar | the persona profiles (the `personas` volume), the files it writes (the `sidecar-files` volume, since round E), one shared token | the provider's credentials, the master key, Postgres, any way out but kage's forwarder |
| The proxy provider and its exits | the traffic of the personas (TLS is end to end) | the operator's own networks |

The sidecar is the component a hostile page is most likely to take over
(a browser exploit), so much of this review asks what a sidecar that was
taken over can do.

## SSRF, road by road

The guard is `kage_core::ssrf`: scheme `http`/`https`, no credentials in
the URL, not port 0 and none of the ports the browsers refuse (`UNSAFE_PORTS`,
the union of Chromium's and Firefox's lists; since round E, G3), no name that never names a public site
(`localhost`, `*.local`, `*.internal`, one label, a name with an empty
label such as `localhost..`, `127.0.0.1..` or `.example.org`, …; until
F104 the guard dropped one trailing dot and let a second one through on
every road, QA round one's ssrf-04; one trailing dot is dropped from a
redirect hop as from a target since round E, F181), no literal address
in a denied range (loopback, link-local, RFC 1918, CGNAT, multicast, ULA,
cloud metadata, the reserved and documentation networks, and an IPv4
address embedded in an IPv6 one), and no literal address at all unless
`security.allow_ip_targets`. By default Kage resolves no name: the proxy
does (§19). With `security.resolve_on_host` the names below marked
"resolved" are also looked up on the host and refused when any address
is in a denied range, or when the host cannot look them up (F98); since
2.0.3 every road is (F57).

| Road | Checked by | Where | Shown by |
|---|---|---|---|
| A fetch's URL (`POST /v1/fetch`, a job's item, a crawl's seed, `kage fetch`) | the guard at acceptance (`422 ssrf_denied` / `invalid_url`), resolved | `kage-api/src/resolve.rs::guard`, `kage-api/src/fetch/request.rs` | `kage-api/src/resolve.rs` tests, `tests/fetch.rs` |
| Any request of the pipeline: pages, sitemaps, scouts | the guard again before anything is sent | `kage-scheduler/src/pipeline.rs::run` | `kage-scheduler/tests/pipeline.rs` |
| A redirect on the http path | every hop before it is asked for, resolved: the persona's client and the plain client of level 0 alike (until F98 the plain client was built without the resolver and skipped the lookup; QA round one, ssrf-01) | `RedirectChain`; `kage-http/src/fetch.rs::check_addresses` with the host resolver, which both clients run before every request they send | `kage-http` tests `with_a_resolver_every_hop_is_checked_by_address_too` and `with_a_resolver_the_plain_client_resolves_every_hop_before_asking_for_it`, the `kage` test `the_hosts_resolver_reaches_both_clients_of_the_http_path_when_the_setting_is_on`, `kage-api` tests |
| A redirect in a browser | the whole chain after the navigation, resolved (F57); a refused hop is `ssrf_denied` and its captures are dropped; a hop the browser could not load is reported where it was sent, never as the browser's own error page (F102), Firefox's error page told by its document (F167); a server's redirect to any scheme but `http` and `https` is a refused hop, the one Chrome refuses by itself read from its debugger (F167); every document the tab went through in between, a script's or a `meta` refresh's included, whether or not it answered, but for a link to an app, which asks no site; where nothing answered, a name with no address is no refusal (F53) | `kage-browser/src/ssrf.rs::check_chain`, `chain_hops` and `document_hops`; `kage-scheduler/src/executor.rs::denied_by_address` with `kage_http::check_target_addresses`; engine-core `PageSession` (`sentTo`, `isBrowserErrorPage`, `errorPageTarget`, `unansweredRedirects`); engine-chromium `DocumentRequests` | `kage-browser/tests/client.rs`, `a_redirect_to_a_denied_address_ends_the_fetch_and_returns_nothing_of_it`; `ssrf.rs`, `a_page_the_browser_could_not_load_is_judged_where_it_was_sent`, `a_guarded_document_in_the_middle_of_the_way_is_refused` and `a_link_to_an_app_is_no_document_and_a_redirect_to_one_is_refused`; engine-core `a page the browser could not load (F102)`; the lab's `paths::with_resolve_on_host_a_browsers_chain_is_judged_by_its_addresses`, `with_resolve_on_host_a_silent_address_is_refused_for_its_address_alone` and `a_browsers_redirect_to_a_scheme_is_ssrf_denied_at_once`; `tests/e2e/guard.sh` |
| A page a flow visited | the same check on every captured page and on the last one, resolved (F57) | `check_capture`, `capture_hops` | `kage-scheduler/tests/flows.rs`, `with_resolve_on_host_a_flows_pages_are_judged_by_their_addresses`; `tests/e2e/guard.sh` |
| A link a crawl follows | the guard before the page is asked for, resolved; a refused page is `ssrf_denied` in the frontier | `kage-api/src/jobs/worker/crawl.rs` | `kage-api/tests/crawl.rs` |
| Everything a browser asks for by itself (subresources, scripts' requests, a redirect before the check), and the sitemaps a scout reads through the forwarder | the forwarder, on every `CONNECT` and absolute-form request and every later request of a kept connection: by URL, and resolved (F57: before 2.0.3 by URL only, G1) | `kage-scheduler/src/forwarder.rs::check_target` and `screen` | `kage-scheduler/tests/forwarder.rs`, `with_resolve_on_host_every_name_relayed_through_a_proxy_is_judged_by_its_addresses`; `tests/e2e/guard.sh` |
| A browser that tries to leave another way (direct, WebRTC, the compose network) | there is no other way: the sidecars are on an internal network with kage alone, loopback goes through the proxy (`<-loopback>`), WebRTC sends no UDP outside the proxy | `deploy/compose.yaml`, the engines | smoke test, `tests/e2e/fetch.sh`, `just hardening` |
| A webhook | `webhooks.allowed_origins` first; then the sender resolves the name itself, checks every address, connects to a checked address, follows no redirect | `kage-api/src/jobs/webhook.rs` | `kage-api/tests/jobs.rs` |
| The provider's API, AbuseIPDB, the health probes, the echo, the OTLP collector | the operator's configuration; the provider and AbuseIPDB roots must be `https` (plain `http` only to loopback); the OTLP endpoint takes no credentials or query | `kage-core/src/config/` | config tests |

What the guard cannot do, by design (§19): a browser's redirect has left
through the proxy before its check runs, and what the check prevents is
that anything read there is returned or stored. Names are resolved by
the proxy; `resolve_on_host` is for proxies that could reach the
operator's own networks. Since 2.0.3 it reaches a browser's own requests
too: the forwarder looks up every name it relays and refuses one in a
denied range before the proxy is asked for it (G1, F57). The proxy still
resolves the name again where it connects (G2).

## Every secret

| Secret | Lives in | Protected by | Rotation |
|---|---|---|---|
| The master key | `deploy/.env` → kage's environment (`KAGE__SECRETS__MASTER_KEY`, or `_FILE`) | never logged (`Secret`), redacted by `kage config check`; seals proxy credentials and webhook secrets (XChaCha20-Poly1305, AD bound to row and field); derives the forwarder's token key (HMAC) so the key itself signs nothing | `docs/runbooks/rotating-keys.md` |
| An API key's secret | its holder; the `api_keys` table holds its SHA-256 | compared in constant time (`subtle`); shown once | `kage key rotate` |
| The sidecar token | `deploy/.env` → kage and both sidecars (`SIDECAR_TOKEN` or `SIDECAR_TOKEN_FILE`) | compared in constant time (`timingSafeEqual` over digests); the header goes to the sidecars only | runbook |
| A persona's forwarder credential | the persona's browser and http client | HMAC of the persona id under the derived key, compared without an early exit; opens that persona's proxy only | follows the master key |
| Proxy credentials (provider or declared list) | sealed in Postgres; in kage's memory; the declared list in its variable or its secret file, read again at every sync | never leave the kage process (the forwarder adds them); since 2.0.2 the stand-in self-test of a proxy's browser leaves through a forwarder of the command's own too (F105) | runbook |
| The provider key, the AbuseIPDB key | kage's environment | sent only to their `https` roots | runbook |
| A webhook secret | sealed in Postgres | signs deliveries (HMAC-SHA256); never in an answer of the API | a new job |
| The database password | Postgres's secret file and kage's `DATABASE_URL` | the database is on the stack's own network | runbook |
| The Grafana admin password | Grafana's own database | Grafana on loopback only | runbook |

No secret reaches a log line, a span or a metric label: the observability
end-to-end test greps every line and every span of a running stack for
ten secrets of the run and found none (`tests/e2e/observability.sh`, the
redaction audit: 2121 lines, 10 secrets, no finding). The `Secret` type
zeroes its memory on drop; the 32 bytes of the master key are copied into plain arrays where the
cipher and the token key are made, and those copies are not zeroed (S5).
Two roads past the redaction were closed after QA round one: a request
body or a flow's text with a NUL character is refused at the API before
anything is stored (F112; Postgres had logged the value in clear while it
refused it), and a parameter of `database.url` the driver does not read is
refused at load, naming the parameter only (F133; the driver logged its
value). A URL with credentials is refused by `kage fetch` before it is
stored, as by the API.

## The API's limits

On every endpoint: a body of at most `server.max_body_bytes` (1 MiB) read
within `server.body_read_timeout` (30 s), a head of at most 16 KiB and 64
headers read within 10 s (slowloris), a request target of at most 8 KiB,
at most 1024 connections, `server.request_timeout` (30 s) for every
endpoint that does not wait for the network, 600 requests a minute for
the whole API and each key's own rate, concurrency and daily page budget.
At most 10 000 items a job and 100 steps a flow, and per key 20 open jobs
and 20 000 of their items waiting, a crawl's `max_pages` counted from its
acceptance (L2). A caller cannot set the
identity or transport headers of a persona. Keys have scopes; the admin
endpoints need `admin` and every admin call is in the audit log. The API
listens on loopback; beyond it the connection is plain HTTP and needs a
TLS-terminating proxy in front (the server warns at start). CORS is off
until origins are named. Every error is a problem document with a stable
code; the one exception is a head the HTTP layer cuts off before the API
sees it (twice the limits or more, or no HTTP at all), which gets an empty
`431` or `400`. Every metric label of the API is bounded: the route is the
pattern, the method one HTTP defines or `other` (F131).

## The forwarder

Every persona's traffic, browser and http alike, leaves through kage's
forwarder: it checks the persona's credential, looks up that persona's
own proxy and no other, refuses what the guard refuses, relays the target
as it checked it and never the client's text (G5), adds the
provider's credentials, counts every byte, and relays nothing while a
leak is on record or the budget is spent. A refusal looks like a network
that does not answer. It listens on `0.0.0.0:8899` inside kage's
container and is never published; on the compose networks it is reached
by kage's name. A forwarder bound on a host is reachable from that host's
network, and opens nothing without a persona's credential (L5).

## The sidecars

A sidecar that was taken over

- **cannot** reach Postgres, the host or the internet: it is on the
  internal `browsers` network with kage alone (fixed, L4);
- **cannot** learn the provider's credentials: its browsers hold a
  per-persona credential of the forwarder (fixed for the command-line
  self-test of a persona, G4);
- **cannot** make Kage read a file of Kage's own container into a result:
  Kage takes a file only below `sidecar/`, as a plain file, with the size
  and SHA-256 the sidecar named (fixed, S1);
- **cannot** exhaust Kage's memory with an answer: at most 128 MiB is read
  (fixed, S4; an honest answer of that size ends `answer_too_large`, F304);
- **can** read and change every persona's profile (the `personas` volume
  is the sidecars' by design) and the files the sidecars wrote and kage
  has not yet taken; **cannot** read or delete the stored results of other
  requests: the sidecars mount a volume of their own (`sidecar-files`)
  that kage mounts below `sidecar/` of its artifacts directory, and never
  the artifacts volume (fixed in round E, V1; `just hardening` refuses a
  sidecar with any other volume, `tests/e2e/api.sh` looks from inside both);
- **can** lie in its answers: a page, a verdict input or a self-test
  report. Kage judges blocks from what it is told; a lying sidecar can
  make a persona look blocked or healthy. That is the trust a browser
  host needs.

The images run as 65532 with a read-only root, no capabilities,
`no-new-privileges`, Chrome's sandbox on (with a seccomp profile of four
added calls) and Firefox's own seccomp filter, and carry no setuid or
setgid file (`just hardening`, `just hardening-images`, the smoke test).

## The operator on the same host

The operator is trusted with everything; what this review asks is that
nothing is handed to whoever is not. `deploy/.env` is mode 600 and
ignored by git, and the gate's secret scan covers the whole history. A
secret given as an environment variable is visible to whoever may run
`docker inspect`, which is as much as root (S2; every Kage secret also
takes a `_FILE` form). `kage proxy list --reveal-username` writes an audit
event. Grafana is published on loopback only, with its own admin
password, and its plugins are not downloaded. `/metrics` and `/healthz`
without a key are on the compose network only, in the observability
profile; they hold no secret (the redaction audit).

## Images and dependencies

Every dependency is pinned exactly, the lockfiles are committed, there is
no `openssl-sys` in the graph, and `just deny` runs cargo-deny,
cargo-audit, pnpm audit and the license policy. Every image is pinned by
digest. Trivy finds no fixed critical or high vulnerability in the three
images Kage builds (`just scan-images`, in `just ci`): none on
2026-10-17, with the Trivy database of that day. The first scan of that
day found three in `libcurl4t64` of the Chromium image (CVE-2026-8286,
-8927, -92392, fixed in Debian's 8.14.1-2+deb13u7): the sidecar images take
their Debian packages from the archive when they are built, and that local
build had reused layers from before the update. Rebuilt without the
layer cache, all three images are clean. CI builds without one; locally,
`docker compose build --no-cache` before a release build. CycloneDX
SBOMs of the workspace, the sidecar and each image are made by `just
sbom` and `just sbom-images` (in `just ci` too), and the release
workflow attaches them to the release and binds each image's SBOM to its
digest. The release workflow pushes an image before it scans it: an image
that fails the scan is in the registry, unsigned, without attestations,
and in no release.

## Findings

| ID | Severity | Finding | Outcome |
|---|---|---|---|
| S1 | high | Kage read whatever path below the artifacts directory a sidecar named, followed links and ignored the declared size and SHA-256: a sidecar that was taken over could have Kage store its own `/proc/self/environ` as a screenshot (shown by `a_sidecar_cannot_hand_over_a_file_outside_its_part_of_the_artifacts_directory` against the old code), read it back from the shared volume and, before L4, send it anywhere | fixed in `d0e11da` |
| G4 | medium | `kage persona selftest` and `kage selftest … --persona` handed the persona's browser the provider's proxy with its password | fixed in `ebe019c` |
| L4 | medium | the sidecars were on the stack's default network: a browser that was taken over could reach Postgres and the internet past the forwarder | fixed in `7923f05`, `f1b0c4f` |
| S4 | medium | an answer of a sidecar was read whole, without a bound | fixed in `f3c944f` |
| G6 | low | an IPv4-translated address (`::ffff:0:a.b.c.d`) was not judged by its IPv4 address | fixed in `72a2ffe` |
| C1 | low | the provider's and AbuseIPDB's API roots accepted plain `http` to any host, which would send their keys in clear | fixed in `a04983c` |
| G1 | critical (low until QA round two; F57, raised by the owner on 2026-11-04) | with `resolve_on_host`, a browser's own requests (and the sitemaps and `robots.txt` a scout reads in one) are judged by URL only: a name that resolves into the operator's network passes the forwarder. QA round two (2026-11-03, ssrf-01) measured it under the pool: a public page's 302, meta refresh, script redirect, form, click or submit sends the browser to a name that resolves to a private address, the request reaches it, and the private page comes back `ok` at levels 2 and 3, while the same name asked for directly is `422 ssrf_denied` | resolved in 2.0.3: the forwarder resolves every name it relays under the setting, the chain of a navigation and a flow's pages are resolved after the fact, and `kage config check` warns about a declared list without it (Q6 below) |
| G2 | info | between the host's lookup and the proxy's own, a name can change its answer | accepted: the proxy resolves where it connects, and only it could close this; with a residential provider the operator's networks are out of the exit's reach |
| G3 | low | any port but 0 may be asked for: an API consumer can send an HTTP request through an exit to a port that serves something else | fixed in round E (F57): the guard refuses the 82 ports the browsers refuse (Chromium's `kRestrictedPorts` and Firefox's `gBadPortList`, the Fetch standard's bad ports) on every road, so one URL is `422 ssrf_denied` at every level, a hop to one is `ssrf_denied`, and the forwarder refuses a tunnel to one (`ssrf::the_ports_browsers_refuse_are_refused`, `forwarder::what_the_guard_refuses_is_not_relayed`, `tests/e2e/guard.sh`) |
| G5 | low | the forwarder checks its own parse of a request's target but relays the target as the client wrote it; a proxy that parses it otherwise could connect elsewhere | fixed in round E (F57): the request target that goes upstream is the one the forwarder parsed and checked, the authority `host:port` of a tunnel and the serialized URL of a plain request, the host in its normal form; only the header lines go on as written (`forwarder::the_target_relayed_is_the_one_checked`, `the_proxy_is_asked_for_the_target_the_guard_checked`) |
| S2 | info | secrets are environment variables in compose | accepted: `docker inspect` needs root's access anyway; every secret has a `_FILE` form for Docker secrets |
| S3 | — | no test showed that logs and traces hold no secret | resolved: the redaction audit of the observability end-to-end test |
| S5 | info | copies of the master key's bytes are not zeroed | accepted: they live as long as the process, which holds the key anyway |
| L1 | info | the API's global rate is spent before the key is checked | accepted, by design: it bounds the key lookups an unauthenticated flood causes; a deployment that serves other machines limits clients at its reverse proxy |
| L2 | low | jobs have global limits only: one key can queue many jobs | fixed in round E (F57): a key may have `jobs.max_open_per_key` (20) jobs open and `jobs.max_queued_items_per_key` (unset: twice `jobs.max_items`, at least 20 000) of their items waiting, a crawl counting its `max_pages` from its acceptance less the pages it has begun; past either `POST /v1/jobs` is `429 jobs_limited`, counted in `kage_api_refusals_total{code}`, checked and stored under one lock per key (F230: and looked at once before the job is planned), where the same `Idempotency-Key` sent twice at once is a replay; and a key may have `jobs.max_open_carried_per_key` (20) fetches carried on as jobs (`sync_overflow`) open, which the first bound does not count, its next `POST /v1/fetch` refused `429 jobs_limited` when it is accepted; counted at acceptance, so with fetches still within `sync_wall_time` a key reaches at most `max_open_carried_per_key + max_concurrent - 1` (23 by default) (QA round four, api-05, the owner's decision) (`jobs::a_key_may_have_so_many_open_jobs_and_waiting_items`, `a_key_may_have_so_many_fetches_carried_on_as_jobs_open`, `kage-store` `a_keys_carried_fetches_are_counted_apart_from_its_jobs`, `the_same_key_sent_twice_at_once_is_a_replay_not_a_job_past_the_limit`, `kage-store` `the_crawl_frontier_holds_one_entry_per_url_key_and_is_claimed_once`, `tests/metrics.rs`) |
| L3 | low | the `domain` label of the request and attempt metrics grows with every domain asked for | fixed in round E (F57): the first `server.metrics_max_domains` (500) distinct domains since the start have a label of their own, the domains the policy files name first, and every later one is `other`, in every metric with a `domain` label (`kage_scheduler::metrics::DomainLabels`, `the_domain_label_values_are_bounded`, `kage-api` `tests/metrics.rs` with the bound set through the configuration) |
| L5 | info | the forwarder binds `0.0.0.0` by default | accepted: it opens nothing without a persona's credential and is never published; a bare `kage serve` on a host names `forwarder.bind` |
| D1 | info | the database connection has no TLS by default | accepted: compose's Postgres is on the stack's own network; a remote database takes `sslmode=verify-full` in `database.url` (sqlx over rustls with the webpki roots; a private CA is named with `sslrootcert`) |
| V1 | low | the artifacts volume is shared: a sidecar that was taken over can read and delete stored artifacts | fixed in round E (F57): the sidecars mount the `sidecar-files` volume at `/var/lib/kage/artifacts/sidecar`, kage mounts it at the same place below its `artifacts` volume, and no sidecar mounts `artifacts` (`deploy/compose.yaml`, both Dockerfiles create the directory for the image's user; `scripts/check-hardening.mjs`, `tests/e2e/api.sh`) |

## 2.0: camouflage levels and egress

Milestone M14 (spec §25, ADR 0012) added two roads and one new kind of
request. Each threat below names what holds it and the test that shows
it.

| ID | Severity | Threat | What holds it |
|---|---|---|---|
| E1 | medium | Under `egress.mode: direct` there is no proxy to resolve a name: a target that resolves into the operator's networks would be reached from the host itself | the forwarder's route with no upstream resolves every target, refuses it when any address lies in a denied range (private, loopback, CGNAT and ULA only for a name in `egress.direct.private_names`; link-local, metadata and multicast for every name), connects only to an address it checked, and answers a `CONNECT` itself (`a_route_with_no_upstream_connects_only_to_addresses_it_checked`); `kage config check` warns while private names are listed. Since round E (F181) the guard's host lookup under `security.resolve_on_host` follows the same list, so a listed name is no longer refused at acceptance while the forwarder would reach it, and a name spelled with its one trailing dot is the listed name (`resolve::a_listed_private_name_passes_under_direct_and_only_there`, `forwarder::a_listed_private_names_trailing_dot_is_the_same_name`). Since F613 a listed name also passes the check of the name itself, which refused `nas.home.arpa` or `printer` before the list was asked: exactly the listed names, only on a route with no upstream, never `localhost`, `localdomain` or a name under them, never for a webhook, and with the addresses judged as before (`ssrf::a_listed_name_passes_the_check_of_the_name_and_nothing_near_it_does`, `forwarder::a_listed_name_no_public_site_has_is_relayed_without_a_proxy_only`) |
| E2 | medium | One installation using the pool and the host's own address for one site by turns: the site sees a visitor move from a residential address to the host's | the mode is one for the whole installation: `proxies` with `egress.plain: host` and `direct` with `plain: pool` are refused at load and by `kage config check`; under `direct` the backend schedules only the host's personas and the routes refuse a pool persona, under `proxies` the host's rows are retired at start and a host persona is refused (`where_requests_leave_from_is_reported_and_a_crossing_is_refused`, `the_hosts_own_rows_are_never_probed_and_take_the_place_the_host_looks_up`) |
| E3 | low | The host's own rows taken for proxies: probed, counted as a leak, replaced at the provider | they are never probed, never in the leak check, the outage share or the capacity, and refused for replacement; the pool's stops (a leak, the provider's budget) do not hold the host's connection, which uses neither (same test) |
| E4 | medium | Level 0 sends what its caller gives, `Cookie` and `Authorization` included: a key with the `fetch` scope can make Kage replay the caller's own bearer token to any site the guard allows | accepted as the caller's request with the caller's own credential (consult 1e): the value goes to the request's origin only and is dropped on a redirect to another, as is every other header but `User-Agent`, `Accept-Language` and those known to carry no credential (so `X-Api-Key`, a `Referer`, any unknown name; F307, `a_change_of_scheme_host_or_port_leaves_a_callers_own_headers_behind`), is never logged, and the stored request keeps the header's name with `[redacted]`; a job, which keeps its items, refuses it, and a fetch carried on as a job after a restart is not made again without it (`interrupted`) (`a_plain_client_sends_the_callers_own_headers_and_never_keeps_a_credential`, the plain client's tests in kage-http) |
| E5 | low | A plain client says it is Kage: the address that sends `kage/<version>` to a site is marked for it, and a persona that reads the same site from that address is a bot that also said so | under the pool a site's plain traffic leaves through its scout's address only, the one persona that never reads the site; never from another (`plain_exit_unavailable`). Under `direct` the host has one address for everything: the runbook says so and names `min_level` as the operator's guard |
| E6 | info | A caller's own `User-Agent`, `Accept` or other headers at level 0 make the plain client look like anything | accepted: level 0 is the caller's request as given and makes no claim to be a person, and its `User-Agent` and `Accept-Language` stay the caller's over a redirect to another origin (F307); the transport's headers, `Proxy-*`, the forwarding family and `Accept-Encoding` are still refused |
| E7 | info | The plain client's credential at the forwarder names an exit, not a persona (`plain-host`, `plain-<proxy id>`) | an HMAC token per exit under the forwarder's key; another exit's or a persona's token is refused, and the host's exit only when the mode allows it (`a_plain_clients_credential_names_its_exit_and_nothing_else`) |

## 2.0: providers and declared lists

Milestone M15 (ADR 0013, spec §7.1, §7.4) made the provider a plugin
surface and the operator's own list a first-class way to run. Each threat
below names what holds it and the test that shows it.

| ID | Severity | Threat | What holds it |
|---|---|---|---|
| P1 | medium | A declared list is a secret: it holds every proxy's user name and password, now read again from its file at every sync | it is taken only from `KAGE__PROXIES__STATIC_LIST` or its `_FILE`, refused in the configuration file; `kage config check` prints `[redacted]` and the path only; a parse error names the entry and the rule and never quotes the list (`malformed_lists_are_rejected_without_quoting_them`, `a_declared_list_is_read_again_and_a_broken_edit_changes_nothing`); credentials are sealed at rest as any provider's |
| P2 | medium | A provider module, Kage's or a contributor's, logs, prints or reports a credential or an API key | the conformance suite runs every operation and every failure of a provider (a 429, a refused key, a source that cannot be read) under a captured log subscriber, and fails it when any credential or key is in a log line, a `Debug` output or an error's text; a provider written to break that rule fails it (`the_suite_finds_what_a_broken_provider_breaks`) |
| P3 | low | With a declared list and the defaults, the public echo's operator (`checkip.amazonaws.com`) sees every proxy address on the probe's schedule; in 1.x a declared list's probes read Webshare's echo instead, so a vendor that sold the operator nothing saw the pool and the host | the default is now per provider: the provider's own echo when it runs one, else the public echo (the owner's choice, D51); the host's own address is read from another operator's echo (`api.ipify.org`), so nobody outside sees both; `kage config check` warns while the public echo is in force and the runbook names the operator's own echo as the private choice (`the_endpoints_follow_the_provider_and_the_mode`, `the_proxy_provider_in_force_is_reported`) |
| P4 | low | A declared identity the address does not have: a persona that claims a country a site's geo database places elsewhere is a tell on every page | a lookup verifies the declaration: two that disagree are `proxy_geo_mismatch`, the proxy `degraded`, and the alert says what a site sees; the operator corrects or removes the declaration (`a_declared_list_makes_personas_of_what_it_declares`); a declaration no persona can be made from (a country the tables do not know, a locale of another region) is refused at load rather than falling back to `en-US` |
| P5 | low | Two entries that leave by one address (a gateway's sessions) would put two personas on one address (D6), linking them | a probe that sees an older proxy's exit address marks the later proxy: it carries neither a persona nor level 0 until it leaves by its own (`a_proxy_that_leaves_by_an_older_ones_address_carries_nothing`); two entries with the same proxy and login are refused at load |
| P6 | info | A plain exit (an entry without a country) that the operator later gives a country reads as a person the sites it served at level 0 | its sites choose another exit (`plain_exit_released`, warning, says how many), and since F74 no persona on its address reads any of them, for good: `plain_exit_sites` remembers them with the address, written with the choice, before the first request (`the_sites_a_plain_exit_served_are_kept_from_every_persona_on_its_address`, `a_plain_exit_is_remembered_by_the_addresses_the_site_met`, `a_site_is_never_read_from_the_address_that_was_its_plain_exit`). The other order: an entry that loses its country is no plain exit of a site a persona read from its address (`an_address_a_persona_read_a_site_from_never_becomes_its_plain_exit`), nor stays one once a vendor moved it onto such an address (`an_exit_moved_to_a_personas_address_is_weighed_before_it_is_used`). Left: exits released or retired before the upgrade have no record; for the other order a persona's address is the one its proxy has now or had last, not every one it ever had; and a browser follows a redirect before anybody can tell where it leads |
| P7 | low | A proxy without a login (F73) admits whoever leaves by the host's address, another program or a neighbour behind the same NAT too: the credential that kept them out is gone | the operator's choice, with their vendor; Kage's forwarder still asks every client for its own credential, so a sidecar's page or another container cannot use it as an open way to the proxy; half a login is refused at load, so a password that was forgotten is an error and not an open entry; such a proxy is sent no `Proxy-Authorization` (`a_proxy_without_a_login_is_sent_no_credential`, `a_proxy_without_a_login_is_probed_without_one`) |
| P8 | low | An emptied or half-written declared list would retire the pool and its personas; since F72 a list cut by more than half is believed | an empty list is still refused (`provider_list_suspect`), one that does not parse fails the sync, and an entry is retired only after `proxies.missing_syncs` syncs without it; the log and `kage proxy list --sync` say how many went (`a_declared_list_cut_by_more_than_half_is_believed_and_an_empty_one_is_not`) |
| P9 | medium | The URL of a served proxy list (`list_url`, F70) usually holds the token that opens it: whoever reads it has every proxy's login. A redirect would carry the request, and an answer over http the logins, to anybody | the URL is a secret (`KAGE__LIST_URL__SOURCES` or its `_FILE`, refused in the configuration file, `[redacted]` in every print); a failure is told by the source's name and its kind, never in the HTTP client's words, which name the URL, nor in the server's; the conformance suite runs the provider under a captured log at the finest level (`the_lists_served_at_a_url_conform`). https only, checked at load and again by the provider (`a_source_that_is_not_https_builds_no_provider`), no redirect followed, a size cap |
| P10 | low | Requests that leave from the host's own address under the pool tell their receivers where Kage runs; one more such client, added unnoticed, could reach a site | a closed list decided by the owner (D60, ADR 0023), in one place (`docs/runbooks/proxies.md`); a test fails when a source file builds a client without a proxy that it does not know (`crates/kage/tests/direct_calls.rs`) |
| P11 | info | The trace collector (`telemetry.otlp_endpoint` and `SIDECAR_OTLP_ENDPOINT`, off by default) may lie outside the operator's network, and the spans are asked for by nobody's proxy: whoever runs it reads them | what the spans carry was read through in both programs: the route's pattern and method, ids (request, job, delivery, persona, context, and an API key's id, which opens nothing), the level, the engine, times, statuses, outcomes and block vendors, and the **host name** of the page asked for (`pipeline.fetch`, `domain`; an address where the caller gave one). No path or query, no header's name or value, no caller's `Cookie` or `Authorization`, no proxy's address or login, no webhook's or list's URL, no seed. A log line inside a span leaves without its text and fields (`EventsWithoutFields`, F196), and the libraries' own spans, which `RUST_LOG=trace` turns on, name frames and never a header; the end-to-end redaction audit searches every span of a running stack for its secrets. Left: the collector's operator learns which sites are read and when, so the runbook says to keep it on one's own network |

## 2.0.2: the QA round's critical findings

QA round one (2026-10-30, `docs/qa/2026-10-30.md`) found behaviour of the
running stack against the promises above. Each row names what holds it
now and the tests that show it.

| ID | Severity | Threat | What holds it |
|---|---|---|---|
| Q1 | high | A persona's tab kept its history from request to request: a flow's `back` walked into the page another key's request had left there, and its capture reported that page's address and document (F96, finding jobs-01), against "other keys' data" above and §16.5; Chromium reported a way back onto the blank start page as a success | every navigation, flow and self-test starts in a fresh tab of the persona's window, which holds nothing of what came before, and a way back never lands on the blank page a tab begins with (`PageSession.tabFor` and `goBack` in engine-core, each engine's `freshPage`); only a crawl's pages share a tab, named by Kage with the crawl's job (`NavigateRequest.tab`, contract 1.7.0), and no API consumer can name one (engine-core `the tab a request runs in`, the parity suites' `starts every request in a fresh tab`, the scheduler's `paths` and `crawl` tests; the finding's `repro.sh` ends `NOT-REPRODUCED` on both engines) |
| Q2 | critical | A page of 5000 nested elements read for extraction, or reached by a crawl, overflowed a worker's stack and ended the kage process with every fetch, job claim and webhook delivery in flight (F97, finding extract-01) | the walk that reads a page's links and text for a crawl is a loop over the tree with a stack of its own, like the parser and every walk of the extractor already were (`kage-crawl/src/html.rs`, `Reader::read`); tests on a thread with a worker's 2 MiB stack read pages of 5000 and 20 000 nested elements at three layers (`kage-crawl/tests/deep.rs`, `kage-extract/tests/deep.rs`, `kage-scheduler/src/pipeline/read.rs`), and `tests/e2e/extract.sh` reads a page nested ten thousand deep through Firefox with the kage container's restart count at 0; the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q3 | critical | With `security.resolve_on_host` on, a level 0 redirect hop to a name that resolves into a private network was followed through the proxy and its body returned to the caller, while the same name asked for directly was refused (F98, finding ssrf-01) | both clients of the http path run `fetch::check_addresses` before every request they send, and a name the host cannot look up counts as one with no address: the row "A redirect on the http path" above names the function and the tests; the finding's `repro.sh` ends `NOT-REPRODUCED` with the hop never asked for |
| Q4 | high | One promise, "a denied target is `ssrf_denied` and nothing of it is kept", did not hold everywhere (F102; findings ssrf-02, api-04, ssrf-03, ssrf-07): in Chromium a page that moved itself to a denied address ended `ok`, status 200, with the browser's error page kept as its document and screenshot; a browser's redirect to a denied address (Chromium) or scheme (both engines) was `provider_error`, and a flow kept its earlier captures; under `egress.mode: direct` a name refused for its private address was `provider_error connection_failed`, tried three times. Nothing reached a denied target in any case | the sidecar reports a page the browser could not load where the tab was sent and keeps nothing of the browser's error page, so the chain check sees the hop; a flow's click or way back that left for such a page ends the flow there, with that address as its last page; the forwarder keeps what the guard refused per caller (`forwarder::Denials`) and the executor turns an attempt whose own address was refused into `ssrf_denied`, never retried (`executor::denied_by_forwarder`; both clients of the http path have a `fetch_traced` that names every address they asked for, so a refused redirect hop is matched at level 0 and level 1 alike). Tests: engine-core `a page the browser could not load (F102)` (a `goto`, a click, the way back), the lab's `flows::a_flow_that_a_click_sent_to_a_refused_address_is_ssrf_denied_at_once`, `kage-http` `a_traced_fetch_names_every_address_it_sent_a_request_to_the_failed_one_included` for both clients, `kage-browser` `a_page_the_browser_could_not_load_is_judged_where_it_was_sent`, `kage-scheduler` `forwarder::what_the_guard_refuses_is_not_relayed` and `a_route_with_no_upstream_connects_only_to_addresses_it_checked`, the executor's `a_refusal_of_the_forwarder_is_the_guards_outcome_for_the_hosts_the_attempt_went_to`, `tests/e2e/direct.sh`; the four findings' `repro.sh` end `NOT-REPRODUCED` |
| Q5 | high | A page could stop a sidecar for good (F103, finding extract-02): a script nesting 3000 elements crashed Chrome's renderer, patchright spun on the crash on the sidecar's main thread, and every Chromium persona was out of service until an operator restarted the container (an availability threat any page a persona visits could pose) | every read of a page is bounded and a crash cuts it (engine-core `PageSession.answer`); the server bounds a navigation and a flow, closes the context past the bound and fails its health check while an abandoned operation does not end; a watchdog thread ends a process whose event loop stopped answering, so compose restarts it (`server/src/watchdog.ts`, `SIDECAR_STALL_MS`). A page whose renderer crashes ends its own request only (F146): the engine ends the driver's retries on a crashed frame, lets go of the answers Chrome sends late for it, and ends its own commands to the tab (`engine-chromium/src/driver-crash.ts`, ADR 0016). Tests: engine-core `a page that stops answering (F103)`, the parity suites' `answers a navigation whose page stops answering within its bound`, the server's `an engine that does not answer (F103)` and `the watchdog of the event loop (F103)`, engine-chromium's `a page whose renderer crashes ends its own request only (F146)`, `tests/e2e/extract.sh`; the finding's `repro.sh` ends `NOT-REPRODUCED` |

## 2.0.3: QA round two's critical and high findings

QA round two (2026-11-03, `docs/qa/2026-11-03.md`) found these against the
promises above. Each row names what holds it now and the tests that show
it.

| ID | Severity | Threat | What holds it |
|---|---|---|---|
| Q6 | critical | With `security.resolve_on_host` on, a public page's 302, meta refresh, script redirect or self-submitting form, or a flow's click, sent the browser to a name that resolves into the operator's network; the forwarder judged the request by its URL alone, the request reached the private target through the proxy, and the private page came back `ok` with its `dom_html` kept, at levels 2 and 3 in both engines, while the same name asked for directly was `422 ssrf_denied` (F57, finding ssrf-01; the review's G1, raised from low) | under the setting the forwarder looks up every name it relays through a proxy (every `CONNECT`, every absolute-form request, every later request of a kept connection: a browser's own requests and the scout's reads alike) and refuses one with an address in a denied range or with none before the proxy is asked; the refusal is the guard's, kept per caller (`forwarder::Denials`), so the executor ends the attempt `ssrf_denied`, never retried, nothing kept. One lookup per name, an answer with addresses kept 30 s (`forwarder::NAME_KEPT`, spec §19 says why) and a failed one never (`a_lookup_that_failed_is_asked_again_by_the_next_connection`); the proxy resolves again where it connects (G2, accepted). After the navigation the chain, and every page of a flow, is resolved with the http path's own address check (`kage_http::check_target_addresses`, which `fetch::check_addresses` runs since F98), so a hop that got past the forwarder is `ssrf_denied` with nothing of it returned, stored or booked. `kage config check` warns about a declared proxy list without the setting. Tests: `kage-scheduler` `forwarder::with_resolve_on_host_every_name_relayed_through_a_proxy_is_judged_by_its_addresses` and `without_resolve_on_host_the_pool_looks_up_no_name`; the lab's `paths::with_resolve_on_host_a_browsers_chain_is_judged_by_its_addresses`, `paths::without_resolve_on_host_nothing_of_a_browsers_chain_is_looked_up` and `flows::with_resolve_on_host_a_flows_pages_are_judged_by_their_addresses`; `kage-browser` `ssrf::the_hops_of_a_chain_are_its_network_addresses_numbered_as_the_check_numbers_them`; the `kage` test `config_cmd::a_declared_list_without_the_hosts_lookup_is_warned_about` for the warning; `tests/e2e/guard.sh` (redirect, meta refresh, script and form in both engines, a flow's click; the private page never asked for, no proxy asked for its name); the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q7 | high | F102's one outcome did not reach schemes or Firefox's error page: a browser's redirect to `file:`, `data:`, `ftp:` or `javascript:` ended `provider_error` (Chromium refuses such a redirect by itself and tells the driver only that the navigation failed; Firefox showed its error page for `data:` and kept it as `dom_html`, retried), and under `egress.mode: direct` a Firefox meta refresh to a name the forwarder refused ended `soft_block` with Firefox's error page kept and a block booked to the site (F167, findings ssrf-06 and ssrf-02) | a server's redirect may only send a browser to `http` or `https`: a `Location` with any other scheme, a local one included, is a refused hop of the chain check (`kage-browser/src/ssrf.rs`); the Chromium engine reads the main frame's document requests from Chrome's debugger (`DocumentRequests`: the answer and its `Location` that the driver never sees) and the capture reports that redirect as a hop and its target as where the tab was sent (`unansweredRedirects`); engine-core tells a browser's error page by its document's URI as well as by the tab's address (`about:neterror?...`, which Firefox shows under the address it could not load), so nothing of it is kept, it is never judged a block, and the page is reported where the tab was sent. Tests: `kage-browser` `ssrf::a_page_the_browser_could_not_load_is_judged_where_it_was_sent` (file, ftp, data, javascript, about); the lab's `paths::a_browsers_redirect_to_a_scheme_is_ssrf_denied_at_once`; engine-core `is Firefox’s error page by its document, under whatever address the tab shows (F167)` and `names a redirect the browser refused to follow and told only its debugger of (F167)`; engine-chromium `document-requests.test.ts`; the parity suites' `reports a redirect to a scheme where it pointed, and keeps nothing of the browser’s own page (F167)` in both engines (a redirect to `file:`, `data:`, `javascript:`, and a meta refresh where nothing answers); `tests/e2e/guard.sh` (four schemes, both engines; a meta refresh to a refused name in Firefox); the findings' `repro.sh` end `NOT-REPRODUCED` |
| Q8 | high | A level 0 redirect to another site was followed from the first site's plain exit: the second site got `kage/<version>` from a second address, one that read it as a person, against §25 and D50's one-address rule; the same for a level 0 `robots.txt` that redirects to another site (F166, finding http-02) | the plain client asks each redirect hop through the client its caller names for the hop's site (`kage_http::HopExits`, `PlainClient::fetch_routed`); the executor names that site's own plain exit, as the pipeline knows it (its own of the pool's, else its scout's; `Pipeline::plain_route_of`), or refuses the hop typed when that exit cannot carry traffic now: the attempt ends `provider_error`, reason `hop_exit_unavailable`, the hop asked for from nowhere. A refusal of the forwarder is matched under whichever exit the hop left by. Tests: `kage-http` `plain::a_hop_to_another_site_leaves_from_that_sites_own_exit_or_not_at_all`; the lab's `paths::a_plain_clients_hop_to_another_site_leaves_from_that_sites_own_exit`; the executor's `a_failed_http_attempt_says_what_failed_and_whose_fault_it_was`; `tests/e2e/guard.sh` (the hop from the other site's exit only); the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q9 | high | A tab a flow's click opened (`target=_blank`) took the persona's later clicks and typed text, since the browser shows it in front and the display's input goes to the front tab, while every step reported `ok` on the flow's own page; with the link on another site the text reached that site, and the tab ran on across other keys' requests for up to 17 minutes (F184, finding flows-02), against "other keys' data" above and §16.5 | the flow's page stays the flow's: engine-core puts it in front again as soon as the browser reports a tab the page opened, before every step that acts and between a `type` or `select`'s click and its keys, and fails a step whose input could not reach it; such a tab is captured never, named in the step's `opened_tabs` (contract 1.8.0, the job item's `step`), and closed when the flow ends; a tab a page opens outside a flow is closed at once, and every request closes what a tab left (`PageSession.keepFront`, `tabFor`; each engine's `otherTabs`, `front`, `onOpenedTab`). Tests: engine-core `a tab a flow’s page opens (F184)` and the flow executor's F184 tests; the parity suites' `keeps a tab its page opened behind the flow’s page, reports it, and closes it with the flow (F184)` in both engines (the opened tab hears no key, sends nothing after the flow); the lab's `flows::a_tab_a_flows_page_opened_is_reported_with_the_step_that_opened_it`; `tests/e2e/jobs.sh` (both engines); the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q10 | high | `kage selftest browser --persona` and `kage persona selftest` exited 0 on a run that read none of its pages, so an operator's script that gates a persona on its self-test (the check that it leaks nothing, §7.4) took a run that tested nothing for a pass (F185, finding flows-04) | the persona's self-test commands exit with what `passed` says: a part that could not read its pages or its echo is `inconclusive`, its table says what was not tested, the JSON document has a `verdict`, and the command exits non-zero on every road (`persona_cmd::failure_of`). Tests: the `kage` crate's `persona_cmd::a_selftest_that_read_no_page_exits_non_zero_on_every_road` and `every_ending_of_a_selftest_has_the_exit_and_the_verdict_its_parts_give`; `tests/e2e/api.sh` (both engines, three roads); the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q11 | high | On Firefox a proxy's refusal of a plain `http://` target (an empty `403`) was kept as the site's page (Firefox's own error page as `dom_html`) and judged the site's `forbidden`: the persona cooled for 15 minutes and the breaker counted a block the site never gave, so a provider's blocklist could pause a site for every persona; the attempt ran to `timeout_ms`, and both engines blamed a proxy that refused a `CONNECT` with 403 as a failed proxy (F189, finding left-02) | an error answer a browser replaced with its own page is nobody's block: the engine ends the navigation when Firefox shows its page (`PageSession.load`, by `document.documentURI`), keeps nothing of it and reports the status Firefox saw, and the classifier judges no block from a failed navigation of which nothing was read where it came over plain `http:` (`verdicts::nobodys_block`; over `https` the status the browser saw stays the site's verdict, so a WAF's empty `403` is still `forbidden`); a tunnel the proxy refuses with a 4xx other than 407 is noted by the forwarder by caller and target (`Meter::note_refused`, an `info` line with the proxy and the host) and the executor ends such an attempt `proxy_refused`, not retried, nothing against the site or the proxy (`executor::blame_the_refusal`); a 5xx to the tunnel stays the target's failed connection (F108). Tests: `kage-scheduler` `forwarder::the_meter_says_whose_tunnel_the_proxy_refused_and_with_what`, `forwarder::only_a_4xx_to_a_tunnel_is_the_providers_refusal_of_the_target`, `forwarder::a_proxy_that_refuses_or_is_gone_is_a_failed_connection`, the executor's `at_the_proxy::only_a_proxy_that_failed_the_attempts_own_page_is_blamed` and `at_the_proxy::a_page_whose_own_tunnel_the_proxy_refused_ended_at_the_refusal`, `verdicts::an_error_answer_the_browser_replaced_is_the_sites_over_https_and_nobodys_over_plain_http`, the lab's `paths::an_error_answer_the_browser_replaced_with_its_own_page_is_nobodys_block`; engine-core `ends where Firefox shows its own page for an error answer, with the status it saw and nothing else (F189)`; the parity suites' `ends at the browser’s own page for an empty error answer ... (F189)` in both engines (Firefox at once, not at the timeout); `tests/e2e/fetch.sh` (both engines, a plain and a tunnelled target the proxies refuse); the finding's `repro.sh` ends `NOT-REPRODUCED` |
| Q12 | medium | A page that sent the tab on at once (a meta refresh of `0`, a script) while the persona's hand read it could end a level 2 or 3 navigation as `sidecar_error`: on Firefox the hand's read failed with "Execution context was destroyed" and the error escaped the navigation as a 500, so a hop the SSRF guard refused was reported as the sidecar's failure instead of `ssrf_denied` (a race; F192, seen in `tests/e2e/direct.sh` on #53's CI) | a read of the hand that fails because its document went away, on a page that asked for a new document or changed its address meanwhile, is a `PageMoved` (`PageSession.handRead`): the behavior of that navigation ends there, the tab is given up to 3 s to load where it went, and the capture judges it (the refused name is `ssrf_denied`); any other failed read fails as before. Tests: engine-core `a page that moves itself away under the hand (F192)` (both cases); the parity suites' `lets a page that moves itself away under the persona’s hand end where it went (F192)` in both engines, 20 runs green, and failing on Firefox with the F192 lines neutralised (the CI's error, two runs in three) |
| Q13 | low | Other keys' data at rest (F178): to report a page Firefox revalidated (`304`) as the page it shows, the Firefox engine keeps the heads of the pages its browser was answered with a validator, in a file of the persona's profile, which every key's request through that persona feeds and reads | the file holds what the browser's own cache entry holds (a site's status and header fields), never `Set-Cookie`, `Set-Cookie2` or a field of one connection; the 300 pages answered last, none older than 30 days; read and written by the engine alone, never through a page, never sent anywhere; it lives in the persona's profile directory beside `user-data` (`kept-heads.json`, mode 600, written whole by a rename) and goes with the profile when the persona is retired; a key reads of it only the head of a page that key's own request revalidated, as it reads the page itself from the shared cache (spec §16.5). Since QA round three's browser-05 the engine also reads the body of such a page, where `include` asks for it, from the browser's own cache entry of that page in the persona's profile: read only, by the page's key (an entry holding another key gives nothing), never written, never through a page; Chrome's driver serves the same body from Chrome's cache, so neither engine gives a key more than the page its own request revalidated (engine-firefox `cache-entry.test.ts`, the parity suites' F178 case with `raw`). Tests: engine-core `kept-heads.test.ts` (the merge, the bound, no state kept, a file it did not write is nothing); the parity suites' `reports a page the browser revalidated as the page it shows (F178)` in both engines, across two contexts, and the fallback to the wire's `304` without the file |
| Q14 | low | What a refused hop's page leaves in the browser (F138, finding ssrf-06 of round one): a hop the forwarder passed and the chain check refused afterwards (a URL with a user name, a public address by number) was loaded, and the cookie and `localStorage` its page set stayed in the persona's profile and went back to that origin on the next visit, where §19 said nothing of a denied hop is kept | accepted, and said in spec §19: nothing of the hop is returned, stored or booked by Kage; what its page stored stays with the origin that wrote it, read by nobody but that origin, as any site's state; an address the forwarder refused never answered and left nothing. Cleaning was weighed and refused: it would delete a site's cookies from a persona that may visit it in good faith (a tell of its own), and Firefox cannot delete an origin's storage without loading a page of it |
| Q15 | medium | On Firefox a page that sent the tab on before its `load` (a script, a self-submitting form) to an address the forwarder refused ended `ssrf_denied` only at `timeout_ms` (60 s in `tests/e2e/guard.sh`), holding the persona and the scheduler's grant for that long; any page could so tie up a Firefox persona for a minute per visit (F200) | the engine looks at the document once the tab was sent on from a page that answered and ends the navigation when Firefox shows its own page there (`PageSession.mayShowErrorPage`, in `load`): `navigation_failed` where the tab was sent, in a fraction of a second. Tests: engine-core `ends at once where the page sent the tab on before its load and nothing answered there (F200)` (a navigation and a flow's `goto`); the parity suites' case of that name in both engines (the test proxy closes a plain request to `refused.kage.test` as the forwarder does); `tests/e2e/guard.sh` |

## Accepted exceptions

- **RUSTSEC-2026-0543 (`chrono` 0.4.45, unmaintained)** is ignored in
  `.cargo/audit.toml` until 2027-03-31. No build of Kage has `chrono` in it
  since `jiff` took its place (ADR 0028): `Cargo.lock` names it as an
  optional dependency of `serde_with`, which comes with the tests'
  `testcontainers`, and cargo-audit reads that file. `cargo deny`, which
  reads the graph, ignores nothing. RUSTSEC-2026-0555 (`chrono-tz`) went
  with the crate. The three `zstd` 0.13 advisories accepted from 2.0.1
  (RUSTSEC-2026-0391,
  -0398, -0403) are fixed by `zstd` 0.13.4 and `zstd-safe` 7.4.0 since
  2026-12-17 and no longer ignored (F91).
- **RUSTSEC-2026-0459 (`libsqlite3-sys`, C SQLite CVE-2026-119375)**: no
  longer an exception since 2026-12-18. sqlx 0.9.1 allows `libsqlite3-sys`
  0.40.0, which bundles SQLite 3.54.1 (the advisory is patched from
  0.39.0). It is still only an entry of `Cargo.lock`, the dependency of
  sqlx's SQLite driver, which no crate of Kage enables.
- **RUSTSEC-2026-0440 (`astral-tokio-tar`, unmaintained)**: no longer an
  exception since 2026-12-18. `testcontainers` 0.29.2, with
  `testcontainers-modules` 0.16.0, packs the archives it exchanges with
  Docker with `tar`, and `astral-tokio-tar` left `Cargo.lock`.
- **The stand-in self-tests of a proxy**: no longer an exception since
  2.0.2. `kage selftest browser --proxy` hands its browser a forwarder of
  the command's own under the stand-in's credential, and `kage selftest
  http --proxy` sends its client from the command's own process: the
  provider's credentials stay in kage (F105, §7.5).
- **The browser's redirect check is after the fact** (§19): without
  `security.resolve_on_host` the request to a hop refused by its name's
  addresses has left through the proxy; nothing read from it is returned
  or stored. With the setting the forwarder refuses that name before the
  proxy is asked (F57), and only a name whose answer changes between the
  forwarder's lookup and the proxy's still leaves (G2).

## Known tells

Added by the Camoufox 156 milestone (2026-10-18), T4 to T7 by the Chrome
switch audit (2026-10-19), T9 by QA round three (2026-11-08). A tell is not a breach
of §19, but it is what the product exists to avoid, and one that every
persona of a host or of an engine shares is a risk for the whole pool:
it can link personas that live behind different addresses. The tells of
one persona and one engine are listed in the engine's runbook
(`engine-firefox.md` and `engine-chromium.md`, "Known tells"); these are
the pool-level ones.

| ID | Engine | Tell | Outcome |
|---|---|---|---|
| T1 | both | Canvas pixels and text metrics are the host's (Mesa and FreeType): every persona of a host draws the same canvas while each names its own graphics card. A vendor that knows which canvas hash goes with which card, or that clusters hashes across addresses, can link them. Since Camoufox 156 this holds for Firefox as it did for Chromium (the 152 build varied the canvas per persona, which upstream removed as a tell of its own) | accepted (ADR 0011); the field campaign measures how rare the hash is; if an answer is needed it is a real GPU or per-persona rendering, never noise |
| T2 | chromium | A cross-site frame read its site's first-party `localStorage` and IndexedDB, and an `http` address of a public host was never tried over https: patchright's default switches turned `ThirdPartyStoragePartitioning` and `HttpsUpgrades` off, where a Chrome nobody configured has both | fixed in 1.0.2 by the Chrome switch audit (ADR 0014): Kage names every switch Chrome gets and leaves the rest to Chrome; the parity suite states partitioned storage for both engines, an integration test the upgrade, and another the browser's whole command line |
| T4 | chromium | Every Chromium persona of 1.0.0 and 1.0.1 showed a page a bar over it on every start ("an unsupported command-line flag: `--disable-blink-features=AutomationControlled`"): the viewport 56 px shorter than the window's (`outerHeight − innerHeight` 143 where a stock Chrome shows 87). The switch stays, since the driver's pipe would make `navigator.webdriver` true without it | fixed in 1.0.2 (ADR 0014): `--test-type` suppresses the bar and changed nothing a page reads; an integration test holds the height |
| T5 | chromium | Google's properties (search, YouTube, reCAPTCHA's frames) see a Chrome 155 that never fetched a variations seed or a component and sends no `X-Client-Data` header, persona after persona: `--disable-background-networking` | accepted (ADR 0014): measured live in the switch audit, an idle persona-hour costs about 89 kB with the switch and 139 kB without, which adds the variations seed and Safe Browsing to the hosts asked for (`docs/runbooks/engine-chromium.md`); no target sees the background traffic |
| T9 | chromium | Chrome asks Google's Autofill server (`content-autofill.googleapis.com`) about every page with a form it reads, at levels 2 and 3, as a stock Chrome does (feature `AutofillServerCommunication`; `--disable-background-networking` does not turn it off). It sends the form's signature, hashes of the form's and its fields' names and structure, from which Google can tell which site and which form the persona is on. Answered, it is one query per page with a form; refused, Chrome asks again with a growing pause (7 to 10 connections in a minute in QA round three's closed world). Under `egress.mode: proxies` it leaves through the persona's proxy, so Google sees the persona's address; under `direct` the forwarder looks the name up and connects from the host's own address, for every persona of the host. A page without a form asks nothing; Camoufox makes no such call | accepted by the owner on 2026-11-08 (QA round three, bgcalls-01): stock Chrome does it, so the call stays on and is documented (`docs/runbooks/engine-chromium.md`, "What an idle browser costs"; `levels-and-egress.md`); the site read sees none of it. Unlike T5's traffic it is not idle: it is made per page read and carries what the page holds |
| T6 | chromium | The built-in AI APIs answer `unavailable` (`LanguageDetector`, `Summarizer`, `LanguageModel`) where a stock Chrome 155 says `downloadable`: `OptimizationHints` stays off | accepted (ADR 0014): otherwise a page's `create()` after a click makes the persona download a model through the pool, gigabytes for `LanguageModel`; the field campaign looks for sites that probe the APIs |
| T7 | chromium | WebGL comes from Mesa's llvmpipe through `--ignore-gpu-blocklist`; a stock Chrome on such a machine refuses llvmpipe and has no WebGL at all, so the configuration is one no stock Chrome reaches by itself, the same for every persona of a host | accepted (ADR 0009, ADR 0014); the answer is the host's GPU (`SIDECAR_GL=host`), like T1's |
| T8 | chromium | Under `inject: window` (cross-OS claims, off by default) a tab a page opens asks for its first page with the browser's own `User-Agent` and Client Hints, which say Linux, while the persona's tab says Windows (F203) | gone in 3.0.0: a Chromium persona claims the Linux it runs on, and nothing is injected (ADR 0009) |
| T3 | firefox | The 1.0.0 Firefox personas (Camoufox 152) showed four things stock Firefox does not: a page could construct `new Worker("chrome://juggler/…")`, a cross-site frame read first-party cookies and storage, `window.open()` without activation opened a window, and pages had 15 extra `set…` functions | fixed by the move to Camoufox 156 (ADR 0011): each persona at its next open after the deploy |
