# Kage build plan

Companion to `01-spec.md`. Each milestone is sized for one focused agent
session and lands as exactly one PR into `main` through the CI gates. Section
numbers (§) refer to the spec.

## How agents work this plan

1. Read `CLAUDE.md`, `00-decisions.md`, the spec sections the milestone
   names, and `versions.md`. Do not re-open settled decisions; write an ADR
   if a decision must change and stop for owner review.
2. Start from `main`, branch `m<N>-<slug>`, conventional commits.
3. Definition of done for every milestone, in addition to its own criteria:
   - all new code has tests at the layer the spec names in §21;
   - `just ci` passes locally; CI green;
   - no new `unwrap`/`expect` in library crates outside tests;
   - public types documented; OpenAPI regenerated and committed if touched;
   - `docs/versions.md` updated for any new dependency;
   - a short entry in `CHANGELOG.md` under Unreleased;
   - the PR description lists how each acceptance criterion was verified.
4. If a milestone turns out larger than one session, split it into
   `M<N>a`, `M<N>b` with the same acceptance criteria divided, and say so in
   the PR.
5. Live tests (`KAGE_LIVE=1`) need real proxies and the owner's Webshare
   key. Agents never run them against real target sites, only against the
   echo and detection test pages listed in configuration.

## Dependency graph

```
M0 ─▶ M1 ─▶ M2 ─▶ M3 ─▶ M6 ─▶ M7 ─▶ M8 ─▶ M9 ─▶ M10 ─▶ M12 ─▶ M13
            │      ▲            ▲                 ▲
            └─▶ M4 ┴───▶ M5 ───┘           M11 ──┘
```

M4 and M5 (sidecar) can run in parallel with M2 and M3 in separate sessions
because they touch disjoint directories. M11 (extraction) can run in parallel
with M9 and M10.

---

## M0 — Repository scaffold and CI

**Goal.** An empty but fully gated monorepo that builds, tests and ships
images.

**Scope.** §4, §21, §22, `versions.md`.

**Deliverables**
- Cargo workspace with all crates from §4 as empty libraries with a smoke
  test each; `rust-toolchain.toml`; edition 2024; workspace lints (clippy
  `all` + selected `pedantic`, `unsafe_code = "forbid"` in libs).
- Sidecar pnpm workspace with the five packages, TypeScript strict, eslint,
  prettier, vitest, a `/v1/health` endpoint, `ENGINE` switch stub.
- `justfile` with targets: `setup`, `fmt`, `lint`, `test`, `test-e2e`,
  `test-live`, `cov`, `deny`, `audit`, `sbom`, `build-images`, `dev`,
  `ci` (runs everything a PR runs), `migrate`, `openapi`.
- Dockerfiles for kage and both sidecar variants (engines may be stubs);
  compose with Postgres 17 and healthchecks; `.dockerignore`.
- GitHub Actions: `ci.yaml` (rust, node, security, images), `nightly-live.yaml`
  (skeleton that fails clearly without secrets), `release.yaml` (tags →
  images with digests). Branch protection documented in `docs/runbooks/repo.md`.
- `cargo-deny` config with license allowlist (MIT, Apache-2.0, BSD, ISC,
  MPL-2.0 for Camoufox pieces), `cargo-audit`, `gitleaks`, `trivy`,
  CycloneDX SBOM artifacts.
- `cargo tree -i openssl-sys` check script that fails if non-empty.
- `README.md` with purpose, responsible-use section, quick start; `LICENSE-MIT`,
  `LICENSE-APACHE`; `CHANGELOG.md`; `CODEOWNERS`.
- Pin verification: update `versions.md` with the exact versions resolved.

**Acceptance**
- `just ci` passes on a clean clone in WSL2 and in CI.
- `docker compose up` starts kage (serving `/healthz`), both sidecars
  (serving `/v1/health`) and Postgres.
- A PR without tests for a new Rust module fails the coverage gate (verify by
  a throwaway PR, then close it).

**Out of scope.** Any real feature.

---

## M1 — Core domain, configuration, store

**Scope.** §5, §17, §18, §12 (signature data model only).

**Deliverables**
- `kage-core`: all domain types and enums, `Outcome`, `Block`, policy model
  with resolution order and suffix matching, pacing profile model and
  samplers (seeded RNG), classifier rule model with matchers, SSRF guard
  (pure functions over resolved addresses), URL normalization (§13).
- Configuration via figment with env layering, secrets from env/files,
  `kage config check`, redaction tested.
- `policies/*.yaml` initial files with schema validation and hot reload
  (notify) keeping last-good on error.
- `kage-store`: migrations for every table in §18, repositories with
  sqlx offline data, testcontainers-based integration tests, artifact store
  (content-addressed, gzip for text, retention job).
- Block signature fixtures: at least one recorded page per vendor in §12 in
  `tests/fixtures/blocks/` (sanitized) with classifier tests.

**Acceptance**
- Classifier identifies every fixture with the expected vendor and type.
- Policy resolution tests cover exact, suffix, defaults, lock, invalid file.
- Migrations apply from empty and are idempotent; `sqlx migrate info` clean.
- SSRF guard tests cover every denied range and redirect re-check semantics.
- Coverage ≥ 80 % on `kage-core` and `kage-store`.

---

## M2 — Proxy provider, pool, health, replacement

**Scope.** §7, §19 (credential encryption).

**Deliverables**
- `ProxyProvider` trait, `WebshareProvider` on wreq with token buckets and
  429 backoff, `StaticListProvider`.
- Mock Webshare server for tests (wiremock) covering list paging,
  replacement lifecycle, replaced list, account, stats, 429s.
- Pool state machine with persistence, reconciliation loop, backoff math
  with jitter, replacement budget and alert event.
- Health checker: reachability/latency, leak, country match, IP reputation
  trait with AbuseIPDB implementation (disabled without key), account sync.
- Credential encryption at rest (XChaCha20-Poly1305) with key from env.
- CLI: `kage proxy list|health|replace`.

**Acceptance**
- Verified Webshare endpoint paths and parameters recorded in the PR with
  links; any deviation from §7.2 noted in the spec.
- State machine property tests: no transition outside the diagram; backoff
  never exceeds the cap; budget never exceeded.
- Health checks run against a local echo in integration tests; leak and
  geo mismatch produce the right states.
- Live (gated): `kage proxy health` against the owner's real list reports
  all 20 proxies with latency and country.

**Status.** Merged as `6b28ca2`. Live check passed on 2026-10-09 (20 of 20,
no leak, observed geo equals provider geo; `m2-live-handover.md` in the
planning session's notes). Follow-ups it raised, each small and owned by the
milestone named:
- **F1 (M6, kage-proxy):** count the replacement budget per provider
  subscription term when the account reports one, else per UTC month.
- **F2 (M3):** the probe reports one latency for CONNECT plus TLS plus GET;
  measure connect and request time separately, because the four GB proxies
  (one ASN, one /16) take 3.2 to 4.0 s per fresh tunnel against 0.2 to 0.6 s
  elsewhere, and a slow connection setup shows on every new connection a
  persona opens.
- **F3 (owner):** several exits sit in carrier or business ASNs rather than
  consumer access networks; an AbuseIPDB key (free tier) in `deploy/.env`
  turns on the usage-type lookups that classify them.
- **F4 (owner):** `auto_replace_invalid_proxies` was still on at the live
  check; the other three were off.

---

## M3 — HTTP path (wreq)

**Scope.** §9, §6.1 step 4, §7.4 http self-test.

**Notes from M2.** All outbound HTTP already goes through wreq; replace the
body of `kage_proxy::health::probe::EmulatedClientFactory` with kage-http's
client builder and keep the `ProbeClientFactory` seam. wreq-util's
`emulation-compression` feature is on, so an emulated client sends the
browser's `Accept-Encoding`; record fingerprint fixtures with it on. Do F2
above. A live probe through a real proxy is possible now (`KAGE_LIVE=1`
with the owner's key in `deploy/.env`), but only against the echo and
fingerprint test endpoints listed in configuration.

**Deliverables**
- `kage-http`: client factory per persona from `wreq_profile`, proxy with
  credentials, persistent cookie jar (store-backed), header coherence rules
  and denylist, `Sec-Fetch-*` for navigation vs in-session requests,
  per-phase timing, raw capture, redirect limit, body cap.
- Profile mapping table (engine, major, os) → wreq-util profile with a test
  that enumerates wreq-util's available profiles and fails loudly when a
  configured engine major has no profile.
- Subresource emulation (off by default).
- Fingerprint self-test (http): fetch an echo endpoint and compare JA4,
  HTTP/2 Akamai string, header order with expected values stored per
  profile in `tests/fixtures/fingerprints/`.
- CLI: `kage selftest http --proxy <id> --profile <name>` (the `--persona`
  form arrives with M6).

**Acceptance**
- Integration tests through a local CONNECT proxy to wiremock verify
  proxy use, cookie persistence, header order and casing, timing fields.
- Live (gated): self-test passes for at least one Chrome and one Firefox
  profile through a real proxy; expected values recorded as fixtures.
- `cargo tree -i openssl-sys` still empty.

**Status.** Merged as `b330822`. Beyond the list above it shipped the
in-repo fingerprint echo (`kage echo serve`, compose profile `echo`) that
makes the per-PR fingerprint gate possible, kage-http-owned header tables
per browser family and request kind, the gated profile derivation
(`VERIFIED_MAJORS`, empty until M4 and M5 record captures), the cookie jar
with browser rules, subresource emulation, and `connect_ms`/`tls_ms` timing
(F2). Live self-test passed on 2026-10-09 (`m3-live-handover.md`):
`chrome_149` and `firefox_151` through two real proxies against
`tls.peet.ws` equal their committed fixtures on HTTP version, JA4, HTTP/2
string, header order and User-Agent; a real CONNECT tunnel changes nothing.
Follow-ups:
- **F5 (M4, M5):** capture the real browsers' navigation and fetch()
  requests against the echo; set `engines.<engine>.browser_major`; add the
  verified majors or leave the engine browser-only and say why.
- **F6 (M8):** the fetch()/XHR request kind and its API field, from the
  M4 captures; `security.resolve_on_host` as an opt-in host-side resolver.
- **F7 (M6):** `--persona` on the self-test, the scheduled 24 h run against
  the operator's echo only, the persona-keyed jar, persisting the asset
  freshness cache per persona.
- **F8 (any, done by the server-store lane):** a `kage cookies` operator
  command (list, clear per proxy or domain). `kage cookies list` shows
  every http jar, one proxy's, a domain's or both, values hidden unless
  `--show-values` (audit event `cookies.show_values`, without the values);
  `kage cookies clear --proxy|--domain` deletes them (audit event
  `cookies.clear`, exit 1 when it cannot be written) and refuses while a
  server holds the database's lock, which it holds itself while it runs:
  a running server keeps each jar in memory and would write it back. A
  live clear through a running server is not built. Browser cookies are
  in the profiles and not its. Tests: `kage-store` `repositories.rs`
  (`the_operator_lists_and_clears_jars_by_proxy_and_domain`), `kage`
  `cookies_cli.rs`; the personas runbook, spec §6.4 and §19, the README.

---

## M4 — Browser sidecar: contract, server, Chromium engine

**Scope.** §10.1–10.3 (chromium), §10.6, §6.2 Client Hints check.

**Deliverables**
- `contract`: zod schemas for every endpoint in §10.2, OpenAPI emitted and
  committed, breaking-change check script.
- `server`: fastify, token auth, metrics, health, context manager with
  caps and idle close, artifact writing to the shared volume.
- `engine-chromium`: patchright with real Chrome channel, headful under
  Xvfb (screen set per persona), persistent profile dirs, authenticated
  proxy per context, fingerprint generation via fingerprint-generator and
  application via fingerprint-injector from a persisted fingerprint,
  `navigate` with waits and full capture (DOM, raw, headers, XHR, console,
  screenshot, PDF, timing, challenge signals), `state/export|import`,
  `selftest` endpoint running the detection page set and returning findings.
- `kage-browser` Rust crate: types generated from the OpenAPI file, client
  with timeouts and retries on connection errors, contract test.
- Sidecar Dockerfile for the chromium variant with Chrome version recorded.

**Acceptance**
- vitest integration: navigate the fixture site through a local proxy with
  auth; captured XHR JSON present; screenshots and PDFs written; two opens of
  the same persona reuse cookies.
- Determinism: generating a persona with a seed twice yields identical
  fingerprints; applying the persisted fingerprint yields identical
  `navigator` and screen values across context restarts.
- Client Hints coherence test on the fixture site: UA, `Sec-CH-UA-Platform`,
  `navigator.userAgentData.platform`, `navigator.platform` agree for a
  Windows-claiming persona; if this fails on the pinned Chrome, document it
  and set `allow_cross_os_claims` default to false in config with an ADR.
- Live (gated): selftest on bot.sannysoft and CreepJS shows no automation
  flags; findings stored as a fixture for regression.
- Container runs non-root, Chrome sandbox enabled, read-only root FS.

**Status.** Merged as `b30e87a` + `2e126ed`. Measured outcome, recorded in
ADR 0009: no way of claiming Windows from a Linux Chrome is coherent in
web workers, and the injection library costs the HTTP cache, so a chromium
persona claims Linux and its identity is set by launch parameters (own
Xvfb display, `TZ`, language preferences, CPU affinity, Mesa llvmpipe,
a real distribution's font set) with no script in the page;
`allow_cross_os_claims` defaults to false. Chrome 155 is browser-only
(`BROWSER_ONLY_MAJORS`): its TLS differs from the `chrome_149` profile in
one extension and three signature algorithms. The sidecar runs real Chrome
with its sandbox under its own seccomp profile. Live self-test passed on
2026-10-09 (`m4-live-handover.md`): two Chromium contexts through two real
proxies, bot.sannysoft all rows pass, CreepJS headless 0 % and stealth 0 %,
score 100, worker scope coherent with the window; the baseline is
`tests/fixtures/selftest/chromium-155-live.json`. Chrome's own idle traffic
measured at about 92 kB per persona-hour (roughly 1.1 GB a month for twenty
personas), because the driver starts Chrome with background networking
disabled. Remaining container tells CreepJS still sees are F9 and F12.
Follow-ups:
- **F9 (M5 or M12):** a dummy audio sink in the image so media devices and
  `AudioContext` exist.
- **F10 (M7):** a local forwarder per context (credentials out of Chrome,
  bytes per persona).
- **F11 (any):** fix the flaky M2 test
  `kage-proxy/tests/reputation.rs::a_lookup_that_fails_is_tried_again_an_hour_later`
  (random per-proxy offsets can exceed the 65-minute window; use fixed ids
  or a longer window).
- **F12 (M5):** a minimal window manager or panel so the work area is
  smaller than the screen; link navigation with a real `Referer` captured
  for the http path's followed-link table.
- **F13 (M12; fixed by the field and load lane):** an e2e test running the
  compose `echo` profile with a browser self-test (`tests/e2e/echo.sh`, both
  engines); drop the setuid bit of `chrome-sandbox` after checking
  Chrome still picks the namespace sandbox. The bit was dropped with the
  container checklist already; the smoke test now shows the namespace
  itself, by the user map of each renderer.
- **F14 (dropped by the owner on 2026-12-24):** a Windows engine host running
  the same sidecar for common and coherent Chrome personas (risk R3). Kage is
  an API that is hosted in containers; it takes no PC of its own.
- **F15 (M6):** read `engines.chromium.allow_cross_os_claims` on the Rust
  side when generating personas; apply the §6.1 mix.
- **F16 (M6, kage-proxy):** D31 keeps `auto_replace_invalid_proxies` on;
  add `webshare.accepted_auto_replace` (default
  `[auto_replace_invalid_proxies]`) so an accepted flag logs an
  informational event instead of raising `provider_auto_replace_enabled`,
  and make sure a Webshare-initiated swap (`reason: auto_invalidated` in
  the replaced list) retires the persona and generates a new one through
  the same `PoolEvent` path as a Kage-requested replacement.

---

## M5 — Firefox engine and behavior engine

**Scope.** §10.3 (firefox), §10.4, §10.5.

**Deliverables**
- `engine-firefox`: camoufox-js with its own playwright-core pin,
  deterministic fingerprint from persisted JSON, explicit locale, timezone,
  geolocation, virtual display, proxy per context, the same capture as
  chromium; Dockerfile variant fetching the pinned Camoufox build.
- `engine-core` behavior engine: mouse, scroll, dwell, typing, idle, referer
  strategies; seeded; used by both engines; unit tests on trajectory
  statistics (no straight lines, velocity profile, overshoot frequency).
- Flow executor with the v1 action DSL and NDJSON streaming; shared by
  both engines.
- Engine parity test suite: the same contract tests run against both
  engines.

**Acceptance**
- Parity suite green on both engines.
- Behavior engine produces input events visible to a fixture page that
  records them; statistics within configured bounds.
- Live (gated): Firefox persona selftest shows claimed OS, timezone and
  locale; no automation flags.
- Python fallback for the Firefox engine documented in `docs/runbooks/engine-firefox.md`
  with the exact contract endpoints it must implement.

**Status.** Merged as thirteen commits ending `b3d2911`
(`m5-handover.md`). Measured outcomes: Camoufox `152.0.4-beta.30` passes
the worker-inclusive coherence bar for Windows and macOS claims, so the
§6.1 mix is chromium/linux 40 %, firefox/windows 45 %, firefox/macos 15 %;
the engine opens through its own launch plan (camoufox-js's launcher
mis-points fontconfig, is unseeded and downloads an addon); all human input
goes through XTEST on the context's display because driver input is
distinguishable on both engines; `link` entry and a never-forged
`search_engine` entry exist; Firefox 152 is browser-only (one cipher suite
fewer than `firefox_151`); ADR 0008 option B applied with the Firefox
image not published; F9 and F12 done (PulseAudio null devices, a work area
below the screen). Live Firefox self-test pending the owner's in-session
approval when merged. Follow-ups:
- **F17 (M5.1, next):** page reads grant user activation on both engines
  (spec §10.2 known violation). Chromium: read title, text, DOM, selector
  waits and element boxes over the engine's own CDP session in an isolated
  world without the gesture flag. Firefox: raise it upstream with Camoufox
  and, if needed, repack `omni.ja` with our own checksum. Probe: report
  `userActivation` against recorded trusted input so the self-test catches
  a regression. Also fix F11 for good (the flaky reputation test fails
  about four gate runs in nine): fixed ids in the test rig or a window
  longer than the spread.
- **F18 (M3 owner, small; fixed by [Serpe-nt/Kage#131](https://github.com/Serpe-nt/Kage/pull/131)):** `Accept-Language` weights for Firefox http
  profiles: Firefox 152 sends `en-US,en;q=0.9`, kage-http builds `q=0.5`;
  measure 144 to 151 before changing the table. Fixed: the weights follow
  the rule of the profile's major (Firefox 147 and later lower them by
  0.1, as Chrome does; before 147 they spread evenly), confirmed with a
  four-language capture of Camoufox 156 (ADR 0017).
- **F19 (M6):** the Firefox generator's screen data is narrow (six sizes,
  38 % on one) and one persona in ten has no taskbar; constrain per persona
  when generating twenty.
- **F20 (M8):** `kage selftest browser --engine firefox` should refuse a
  language without a region before calling the sidecar; the nightly live
  workflow fails for firefox until a baseline is recorded
  (`KAGE_LIVE_ENGINES=chromium` narrows it meanwhile).

---

## M5.1 — Page reads without user activation, and the flaky test

**Scope.** F17 and F11 above; spec §10.2 known violation; §21.

**Deliverables**
- Chromium: an adapter in `engine-chromium` that performs every page read
  the engine makes (title, page text, DOM capture, selector waits, element
  boxes for the behavior engine) through the engine's own CDP session with
  `Runtime.evaluate` in an isolated world and no `userGesture`, leaving
  patchright's driver for launch and navigation only.
- Firefox: an issue filed upstream with the measurement; a documented
  repack of the Juggler `Runtime.js` inside `omni.ja` with our own
  checksum, applied in the image only if the measurement after the repack
  shows no activation and the parity suite stays green; otherwise the
  runbook records the open tell.
- Probe: `navigator.userActivation.isActive` and `hasBeenActive` and a new
  `AudioContext` state reported next to the count of trusted input events
  the page saw; a hard failure when activation exists without input.
- `kage-proxy/tests/reputation.rs`: deterministic proxy ids or a window
  longer than the lookup spread, so the two listed tests never flake.

**Acceptance**
- On chromium an untouched page reports `isActive` false,
  `hasBeenActive` false and a `suspended` `AudioContext` at `load`, 300 ms
  later and 4 s later, with the DOM and text captures still taken.
- The same on firefox, or the exact remaining state documented in the
  runbook and the probe finding marked `warn` for firefox with the reason.
- The parity suite and `just ci` green; 24 consecutive runs of the
  reputation test binary pass.

**Status.** Merged as six commits ending `b56eb35` (`m5-1-handover.md`),
followed by the three M5 live-check commits (Firefox baseline
`tests/fixtures/selftest/firefox-152-live.json`, score 100 through two
real proxies, and the sannysoft judge reading the Chrome row by the
browser it saw). Both engines now leave an untouched page with no user
activation and a suspended `AudioContext` at every sample, in the hardened
images too; the probe fails hard on activation without input; the
reputation tests passed 84 consecutive runs. Decisions D32 and D33 record
the backport and the read path. Follow-ups:
- **F21 (M8/M9):** patchright's `goBack` and `waitForURL` hang when a page
  comes out of the back/forward cache; flows must not rely on `goBack`
  until handled.
- **F22 (Camoufox v156 milestone, or earlier if cheap):** audit every
  `defaultPref` in `camoufox.cfg` against a stock Firefox with the
  reference method (both browsers started with nothing driving them); the
  autoplay line was found by accident and any page-readable difference is
  a pool-wide tell.
- **F23 (M6 or M12; done after 2.1.0 by the self-test lane):** CreepJS
  `like headless` warning threshold per engine (Chrome sits at 44 %, Firefox
  at 6 %). `selftest.browser.like_headless_warn`: 40 % for Chrome, which is
  recorded at 38 % since the launch-switch audit, and 10 % for Firefox, so
  that one trait more warns on either (contract 1.12.0).
- **F24 (live suite):** measure a Firefox context's idle traffic as M4 did
  for Chrome (`KAGE_LIVE_IDLE_SECONDS`).
- **Camoufox v156 line (after M6, fingerprint-critical):** new browser
  build, camoufox-js and playwright-core pins, removes the ADR 0010
  backport, re-measures coherence, re-records the capture and the live
  baseline, re-checks `camoufox.cfg`.

---

## M6 — Persona manager and session binding

**Scope.** §6, §5 (Persona, Session, PersonaDomainState).

**Deliverables**
- Persona generation on proxy health (geo → timezone/locale/geolocation,
  engine/OS mix, sidecar generate call, wreq profile mapping, profile dir).
- Lifecycle handlers for proxy state changes, retirement with archive and
  retention, warm-up visits (configurable list, off in tests).
- Sessions: mint, pin, idle and max TTL, caller ids, cleanup job.
- Domain state: cooldowns, daily caps in persona timezone, block counters.
- State export/import between browser and http path with the profile-major
  rule.
- CLI: `kage persona list|show|retire|selftest|regenerate`.

**Acceptance**
- Pool of N healthy proxies yields N personas with the configured mix
  within tolerance over repeated runs (statistical test).
- Replacing a proxy retires its persona and generates a new one; archived
  profile removed after retention (fake clock).
- Cookie handoff test: cookie set in the browser path is sent by the http
  path and vice versa; blocked when majors differ.

**Status.** Merged as eight commits ending `151f45b` (`m6-handover.md`).
New crate `kage-persona`; versioned identity tables (screens, locales,
mix) in `kage-core`; personas derived from the observed geo record;
warm-up on by default gating real work on `warmed_at`; sessions, per-domain
state, cookie handoff with the major rule, profile archive on the personas
volume, scheduled self-tests against the operator's own pages only; the
Finding A `oscpu` defect fixed at generation. Decisions D34 to D36 record
the tables, the warm-up gate and the self-test hosting question (O5). The
live persona check passed on 2026-10-10 (`m6-live-handover.md`): `kage
serve` ran against the real pool for the first time, twenty personas for
twenty proxies within three minutes, mix 8/8/4 with both engines in every
country, stock language lists as observed by a third-party page, and one
persona per engine scored 100 against the recorded baselines. Not yet
exercised live: a replacement, a failing proxy, a geo change, a warm-up
visit, the profile archive on the real volume.

**Follow-ups closed by M6.** F1 (budget per subscription term), F7 except
the persisted asset cache (see F26), F15 (the cross-OS rule on the Rust
side and the §6.1 mix), F16 (`webshare.accepted_auto_replace`, one path for
a swap whoever made it), F19 (screen classes by exact bounds from Kage's
own tables).

**Follow-ups raised by M6**
- **F25 (closed by the CI and harness lane: documented in `fetching.md`, as
  the owner decided on 2026-12-21):** a chromium persona's processor count is clamped to
  the engine host's CPUs when its context opens (ADR 0009), so twenty
  chromium personas on a small host report the same count whatever the
  generator drew. Size the host, or record the accepted spread.
- **F26 (fixed by the http-path lane):** persist the asset freshness
  cache of the http path per persona. It was in memory only, and lost at
  each restart. The table `http_assets` (migration 0028) keeps it by
  persona and address: validators, freshness, and for `Vary` a keyed
  digest of what the request carried. It is read before the persona's first
  page whose assets are wanted, bounded, and deleted when the persona
  retires, with the sweep behind it; `kage cookies clear` clears it too.
  When an asset is asked for again now follows a capture of the pinned
  Camoufox (`tests/fixtures/http-cache/`), which changed five rules:
  `immutable` no longer means a year, the limit without an expiry is a week
  and not a day, `Date` and `Age` count, a `304` is merged into what was
  stored, and a `410` is kept as Firefox keeps it, without end when it
  names no lifetime.
- **F27 (M7):** one owner per persona context. The manager's own browser
  work (warm-up visits, scheduled self-tests) and the scheduler's real
  work open the same context of a persona; M7 must route both through one
  gate per persona so that neither closes the context under the other.
- **Next to F22 (Camoufox v156 milestone):** a stock localized Firefox
  reports the bare language as its `Intl` locale (`de`) where Camoufox
  with the persona's locale reports the regional tag (`de-DE`, `de-AT`).
  Measured on Camoufox only; compare with a stock Firefox when the
  defaults are audited.

---

## M7 — Scheduler, pacing, block handling, escalation

**Scope.** §8, §11, §12 (runtime), §3.2.

**Notes from M2 to M6.** Honour `Pool::egress_unsafe()` before every
dispatch and call `Pool::report_traffic_ok` after a success (M2); add the
politeness pause after consecutive 5xx and scale cooldowns by
classification confidence through `Cooldowns::resolve` (M1); use
`Persona::is_ready()` (active and warmed) and `DomainStates::eligibility`,
apply `PacingProfile::for_persona(persona::pacing_factor(&persona.seed))`,
route browser attempts through `PersonaManager::browser_to_http` and
`http_to_browser`, and take the proxy from `route(&persona)` (M6); F27: one
gate per persona context shared with the manager's warm-up and self-test
work; F10: the local forwarder per context for bandwidth accounting; the
domain-policy default for a browser render MUST request human behaviour
(`dwell: "human"`, scroll depth around 0.6 to 0.9, wander on) because a
bare load is the http path's signature (M5); track bandwidth against the
250 GB cap and warn at 80 % (D5).

**Deliverables**
- Queue with priorities, per-domain and per-persona gates, pacing samplers,
  global caps, fake-clock testable.
- Persona selection scoring, retry with persona switch, cooldowns, circuit
  breaker with persistence, http → browser escalation, timeout handling and
  sync-to-job conversion hook.
- Attempt executor abstraction over http and browser paths, classifier
  integration, challenge self-resolve wait on the browser path.
- Metrics from §20 for scheduler and attempts.

**Acceptance**
- Simulation tests with fake clock: pacing distributions match profiles;
  bursts and breaks occur; daily caps respected; breaker opens and closes.
- Retry tests: three distinct personas used across three blocked attempts;
  escalation happens exactly once for `auto`.
- Mutation score ≥ 70 % on `kage-core`.

**Status.** Merged as sixteen commits ending `f0bedbf` (`m7-handover.md`).
New crate `kage-scheduler` with the pure rules in `kage_core::schedule`
under mutation testing (91.7 % caught); visits, persona days and start
spacing (D37); escalation, cooldowns by confidence, the half-open breaker
and the 5xx pause (D38); the in-process forwarder counting bytes to the
byte against the proxies' own sockets, adding under a millisecond per
connection, and the budget with its hard stop (D39); `kage fetch`; the
compose end-to-end test through both real browsers with real personas.
Spec §3.2, §8.2, §8.3 and §11 now carry the visit and escalation models.

**Follow-ups closed by M7.** F10 (the forwarder: the provider's credentials
stay in the kage process, bytes are counted per persona and domain; the
command-line self-tests still hand the sidecar the provider's proxy, see
F29), F27 (`kage_persona::Contexts` owns every persona context and the
manager's own browser work asks the scheduler's gate first), and F25 as far
as M7 goes (recorded in `docs/runbooks/fetching.md`; sizing the host stays
with M12).

**Follow-ups raised by M7**
- **F28 (M10):** the later pages of a visit are typed navigations in M7.
  A person follows a link: when the open page has a link to the target,
  click it (the sidecar's `link` entry on the page that is open, not on a
  page loaded for the purpose), else type. Needs a contract addition
  (1.2.0) on both engines.
- **F29 (M8):** an operator's self-test of a persona runs in its own
  process, hands the sidecar the provider's proxy, and meets
  `context_conflict` while the server holds that persona's browser open
  (up to `scheduler.context_idle` after its last page). Run it in the
  server, behind the admin API, through the gate and the forwarder.
- **F30 (with the first engine major that has an http path):** the
  compose end-to-end test (`tests/e2e/fetch.sh`) fetches through the
  browser path only, because no persona of this release has an http
  profile. Add the http path, the http to browser escalation and the cookie
  handoff with real personas to it; until then they are proven one layer
  down (`crates/kage-scheduler/tests/paths.rs`). Fixed by [Serpe-nt/Kage#131](https://github.com/Serpe-nt/Kage/pull/131): the
  compose test fetches at level 1 by a Firefox 156 persona, compares its
  navigation's headers with the browser's, follows the cookie from the
  browser to the http client and back, and checks that level 1 only
  Chrome personas may serve is refused (`level_unavailable`).
- **Question for M13:** should a persona forget a site after a hard block
  (clear that site's cookies and storage from its profile before it comes
  back after the cooldown)? M7 closes the browser and takes nothing of the
  wall into the http jar, but the profile keeps what the site set.

---

## M8 — Public API v1 and admin

**Scope.** §16 (fetch, sessions, admin, keys), §19, §20 (API metrics).

**Deliverables**
- axum router with utoipa OpenAPI 3.1, Swagger UI behind admin scope,
  problem-details errors, request ids, body limits, timeouts, CORS off by
  default.
- API keys: create/rotate/disable, hashing, scopes, per-key limits with
  governor, audit events.
- `POST /v1/fetch` end to end, `GET /v1/results/{id}`, artifacts streaming,
  sessions endpoints, policy preview, admin endpoints from §16.3.
- SSRF guard wired to targets and redirects.
- CLI: `kage key create|list|revoke`, `kage serve`.

**Acceptance**
- OpenAPI validates with an external validator in CI; generated client
  (any language) can call `/v1/fetch`.
- Auth tests: missing, wrong, disabled, out-of-scope, rate-limited keys.
- E2E: fetch through compose against the fixture site via both engines and
  the http path; artifacts retrievable; audit rows written for admin calls.
- Security tests: SSRF cases, header denylist, oversize bodies, slowloris
  timeout.

**Status.** Merged as eighteen commits ending `e1a3871` (`m8-handover.md`).
The public API v1 with 25 operations and a committed OpenAPI 3.1 document
validated by an outside validator and exercised by a generated TypeScript
client; keys, scopes, limits and the audit trail; sync fetch with the
behaviour floors, request kinds and refusals of D40; sessions that never
move; admin endpoints with self-tests in the server; the SSRF guard on
targets, hops and webhook URLs with the host-side lookup off by default;
`/metrics` finally exported; a listener that cuts silent connections. The
first clean-clone gate failed on a shell race in the new e2e script, fixed;
the second passed every gate. F34 is decided (deny the forwarding headers,
M9 does it); F31 to F37 stand as listed.

**Follow-ups closed by M8.** F6 (the request kind of a `fetch()` and an
`XMLHttpRequest` on the http path and its API field, from the captures of
M4 and M5), F20 (the stand-in of `kage selftest browser` refuses a firefox
language without a region), F29 (a persona's self-tests run in the server
behind the admin API, through the gate and the forwarder, in the context
real work has open).

**Follow-ups raised by M8**
- **F31 (evaluate at M13 with field data; build only if the field data
  wants it):** an in-page `fetch()` made by the browser, for JSON APIs
  behind a pool that has no http path. Known tell: a request the page did
  not make shows in the page's own `performance` entries. Until then the
  way to such data is rendering the page that calls the API with
  `include: ["xhr"]`.
- **F32 (fixed for Firefox by the http-path lane; Chrome open, with F30's
  milestone):** the http path sends the CORS preflight before a script's
  request that needs one, honours and remembers its answer, and gives a
  script's headers their place, all as the pinned Camoufox 156 was captured
  doing (`tests/fixtures/http-preflight/`; `crates/kage-http/tests/
  preflight.rs` compares every request the path can express). The capture
  corrected what was sent before: the place of `Connection` and of an
  XHR's `Referer`, the order after a redirect, the cookies of a chain that
  came back home, and redirects without permission, which were followed.
  A script on an `https` page gets nothing of plain `http`, preflight or
  none, and a redirect there ends the chain (captured too).
  `Authorization`, which this entry once named among the headers to place,
  gets none: a caller's own credential is sent at level 0 only (D50); what
  Firefox does with it is in the capture. Chrome's preflight and the place
  of its scripts' headers are to be captured when Chrome has an http path
  again; until then they are refused (`preflight_required`,
  `header_not_placeable`).
- **F33 (M9, with the retention work):** the admin purge endpoint spec §19
  names (delete a key's results and artifacts before their retention
  ends). M8 has retention only.
- **F34 (decided, M9 does it):** the forwarding headers
  (`X-Forwarded-For`, `Forwarded`, `X-Real-IP`, `True-Client-IP`,
  `X-Client-IP`, `CF-Connecting-IP`) join the header denylist of §9 with a
  test each; a browser never sends them and a proxy that does is a tell.
- **F35 (M9):** a fetch that outlasts the wall time runs on in a task of
  the server and is lost when the server stops (its result is then
  `result_not_found` after an hour). M9's job takes it over; `job_id` in
  the `202` is null until then.
- **F36 (M11 or M12):** a stored result does not keep `pacing`,
  `behavior`, `console` and `side_effects`; `GET /v1/results/{id}` returns
  them null. Store them if consumers of stored results want them.
- **F37 (M12):** `hickory-resolver` is pinned and unused; decide with the
  webhook sender of M9 and remove the pin if it stays unused. The API
  test client is linted by `tsc --strict` and prettier only; give it
  eslint if it grows.

---

## M9 — Jobs: batch and flow, webhooks

**Scope.** §16.6, §10.5 via API.

**Deliverables**
- Job tables and worker loop (SKIP LOCKED), idempotency keys, progress
  counters, cancel, pagination of items, retention.
- `batch` and `flow` job types; sync-to-job conversion on wall-time overflow.
- Webhooks with HMAC signatures, retries, SSRF guard, delivery log.

**Acceptance**
- E2E: batch of 50 URLs completes with per-item results; flow job runs a
  multi-step DSL on the fixture site and returns captures per step.
- Idempotent re-submit returns the same job; cancel stops within one item.
- Webhook signature verified by a test receiver; retry schedule observed
  with fake clock.

**Status.** Merged as fifteen commits ending `68ab0e9` (`m9-handover.md`).
Jobs under a worker lease (`SELECT … FOR UPDATE SKIP LOCKED`, counters
moved with the item), `batch` and `flow` with idempotency keys, cancel,
paginated items with their results, a deadline and a pause (D41); flows as
one paced browser attempt under contract 1.2.0 with the F21 `back` fix
(D42); webhooks to listed origins only, signed per attempt, five retries on
the jittered schedule, a delivery log (D43); the overflowed sync fetch
carried on as a one-item job under its own request id across a restart
(F35); the audited admin purge and the retention of jobs and of results
that are no job's (F33); the forwarding-header family on the denylist
(F34). `crawl` answers `not_available_yet` until M10. The gate passed on
the fourth clean-clone run: the first failed on an M8 test that is flaky
(F42), the second on example webhook secrets gitleaks took for real ones
(made plain words), the third on the smoke test's table count (22 now).
Coverage: kage-api 93.2 %, kage-scheduler 93.7 %, kage-store 98.6 %.
Measured: 50 pages of the fixture site dealt out freely take 10 min on
3 to 5 addresses with 44 changes of address; one visitor takes about an
hour on one address, 300 pages a day; so one visitor per site is the
default and `visitors` is the caller's trade. Real Chrome clicks 0.95 to
1.19 s after a load and a constant 1.2 s after every click without
pacing; paced, the first click comes about 6 s after the load and the
quiet time after a click is 1.8 to 2.4 s and never the same. `goBack`
with `load` hangs 8 s on Chrome; with `commit` it returns in 11 ms.

**Live check (2026-10-11, `m9-live-handover.md`, merged as four commits
ending `47f7738`).** Jobs ran against the real pool for the first time,
against the two allowed detection pages only, with the shipped `human`
profile and `active_hours: ignore` for those two hosts (it was 23:00 in
the pool's countries and a job never wakes a persona). Four of five steps
passed: a sync fetch per engine, a batch of four read by one visitor per
site in 171 s, three webhooks signed and verified at a loopback receiver
with the first retry after 33.1 s, and an overflowed fetch carried across
a server restart under its request id (the cut attempt unrecorded and the
page fetched twice: F39, seen live). The Firefox flow failed at its human
`scroll`: a scroll on a page too long for its step time was failed by
that time after finishing its flick and rest (Chrome passed by 74 ms,
Firefox missed by 2 ms). Fixed in the sidecar without a contract change:
the scrolling ends two seconds before the step's time and sits out no
rest past it, so a tall page is scrolled as far as the time allows and
the step succeeds (spec §10.5). The fix was verified in both real browsers
without keys, then on 2026-10-12 against the real pages on the owner's
word (`KAGE_LIVE_JOBS_ONLY=flows`, midday in the pool's countries, shipped
policies untouched): both flows succeeded 10 of 10 steps in one attempt,
70 s in Chrome and 69 s in Firefox, the scroll ending inside its 30 s
(about 28 s of scrolling in each), the human `back` 0.4 s beside its dwell,
the flow's webhook delivered on its retry after 26.1 s. Every step of the
live check has passed (`m9-evidence/live/run-2/`). Measured: a tall page takes 46 to 107 s
under the shipped behaviour (53 wheel notches, dwell 5 to 7 s), so the
default 60 s attempt budget would have cut the Chrome fetch (F44); the
next page of a sitting begins 0.1 s after the persona left the one before,
because the profile's gap is start-to-start and a minute's read uses it
up (F43); eleven page loads cost 1.59 MB through the forwarder, about
145 kB a page, and Webshare's own counter moved 1.79 MB because the
health probes and geo lookups of twenty proxies do not pass the
forwarder; four of twenty personas were used, because the scheduler kept
each page with the persona that had read its site. Still never exercised
live: a replacement, a blocked page inside a job, a job paused for a
closed site, a webhook to a public receiver, the http path (F30).

**Follow-ups closed by M9.** F21 (`goBack` on commit, the sidecar's own
look at the address, `wait_for url` with its own matcher), F33 (the purge),
F34 (the whole forwarding family, not only the six named), F35 (the
overflow as a job).

**Follow-ups raised by M9**
- **F38 (M10, in the sidecar):** a human `back` with no history still
  reports success after its 5 s watch while the driver's `back` fails
  after 1 s; and a human `back` to a history entry with the same URL,
  served from the cache, is not detected as having left the page. Make
  both report what happened.
- **F39 (M12):** a carried fetch's attempt that is under way when the
  server stops is cut and not recorded; the job is taken up after its
  lease (`jobs.lease`, 1 min) and the page is fetched again, so the site
  sees it twice. Record the cut attempt, or wait for it on shutdown.
- **F40 (built after 2.2.0 by the jobs lane):** no `GET /v1/jobs` (a key's
  jobs) and no `kage job` at the command line; the API was the only way and
  a job was found by its id. `GET /v1/jobs/{id}/items` read each item's
  result with three queries (a page of 200 items was 600). Built:
  `GET /v1/jobs`, the key's own jobs newest first and page by page, never
  another key's, not for an `admin` key either; `kage job list` for the
  operator, every key's or one's; and a page of items with their results in
  one query. The cursor is the last job's moment and id, so the pages hold
  while jobs are added or deleted. No migration: `jobs_key_created_idx`
  (0013) serves a key's list; the operator's reads the whole table, which
  retention bounds. The deliveries of a webhook are left out of it.
  `kage-api` `job_list.rs` counts the statements, `kage-store` `jobs.rs`
  reads the plan.
- **F41 (M13, measure):** Chrome sends one `mousemove` of its own about
  110 ms after a load in a paced flow (the pointer resting over a fresh
  page); Kage sends nothing before the dwell ends. Compare with a person's
  trace before deciding whether the first wander should start earlier.
- **F42 (M10, first commit):** the M8 test
  `keys_are_made_rotated_and_revoked_and_their_tokens_shown_once` in
  `crates/kage-api/tests/admin.rs` takes `token.rsplit('_').next()` as
  the secret; a base64url secret may contain or end in `_`, so about 3 %
  of runs fail. Take everything after the second underscore
  (`token.splitn(3, '_').nth(2)`).
- **F43 (M10, with F28, consult first):** a hand's rest between leaving a
  page and asking for the next one of the same sitting. The profile's gap
  (median 4.5 s, floor 1.5 s) is start-to-start, so after a long read the
  next typed navigation leaves 0.1 s after the last; a person who has
  finished reading still takes a moment to type or to find the link. A
  seeded thinking time after the dwell (the flow pacer already draws one
  between steps), never counted against the gap. F28's click on the open
  page gets the same thinking time before the click.
- **F44 (M10, consult first):** the attempt budget against the shipped
  behaviour. `timeout_ms` (60 s by default) covers the load and the whole
  visit of the page, and a tall page under `human` takes up to 107 s, so
  the default cuts it with `timeout`, the retry goes to another persona
  and the site sees the page twice for nothing. Options to weigh: the
  behaviour's time separate from the load's (`timeout_ms` for the load, a
  policy `max_dwell` for the visit); or the budget derived from the depth
  asked; or a higher default with the runbook saying that a tall page
  takes far longer than the table's median. A crawl of a real site meets
  tall pages constantly, so M10 decides this before its first crawl.
- **F37 stands** (M12): the webhook sender uses the system resolver;
  `hickory-resolver` is still pinned and unused.

---

## M10 — Crawler

**Scope.** §13.

**Starting point (after M9).** A job already has its lease, items,
counters, visitors, cancel, pause, deadline, retention and webhooks
(`crates/kage-api/src/jobs/`, `crates/kage-store/src/repo/jobs.rs`); the
planner already holds a job to its visitors (`Work.visitors`, D41); a
`crawl` job is refused with `not_available_yet`. M10 adds the frontier
(`crawl_frontier`, §18), discovery and dedupe in `kage-crawl` with URL
normalization in `kage-core`, and the `crawl` job type on top of what M9
built; it does not build a second worker. F28 (a click on a link of the
open page as the way from one page to the next in the browser, so that a
crawl looks like reading; its contract addition is 1.3.0 now that M9 took
1.2.0) is M10's, and so are F43 (the rest before the next page) and F44
(the attempt budget on a tall page), both decided with the planner before
the crawler is built, because a crawl of a real site is a long sitting of
typed or clicked pages, many of them tall. F38 and F42 are M10's first
commits. Read `m9-live-handover.md` for what the real pool showed.

**Deliverables**
- Frontier, sitemap discovery and parsing, allow/deny, depth, caps,
  same-site rule, dedupe by URL and content hash, link discovery from DOM
  and raw HTML, one-persona-per-site default.
- `crawl` job type wired into jobs and the API.

**Acceptance**
- Fixture site crawl yields the expected page set and depth; sitemap-only
  pages discovered; duplicates and near-duplicates flagged.
- Politeness verified with fake clock; crawl respects breaker and
  cooldowns.

**Status.** Merged as seventeen commits ending `ee3444f`
(`m10-handover.md`). `kage-crawl` (page reader, SimHash, site, sitemaps,
scope, the frontier) and the `crawl` job on M9's worker; contract 1.3.0
(a patience per page, an arrival by a click from the page that is open
with up to three keyboard backs, the links of a document with whether
each is rendered); migration 0014 (frontier columns, `jobs.crawl`,
`attempts.patience_ms`); the patience of a page and the rest between two
pages (D44); the reader's order, the scout for sitemaps, the dedupe and
the normalization defaults (D45). The gate passed on a clean clone in 43
min: 1320 Rust tests, 651 sidecar tests in both browsers, five e2e suites
including a crawl by real personas of both engines; `kage-crawl` 99.66 %
of lines, every gated crate above 92 %; mutation score of `kage-core`
92.1 % (2213 mutants, run with 24 jobs as M7 did, see F47). Measured
before the change: the 60 s default never timed a tall page out, it ended
the visit `ok` at exactly 56.0 s in six of six runs in both browsers, so
every tall page of a crawl would have been left at the same instant; the
next page of a sitting was asked for 1 to 3 ms after the last; a
breadth-first crawl types 80 to 96 % of its addresses (no `Referer`,
`Sec-Fetch-Site: none`, no activation on the page that is left), the
reader's order with text links within three backs before menu links 0.3
to 8 %. In the compose e2e the fixture's reading room of 21 pages is typed
4, clicked 5 and reached by a back and a click 12, in both engines; the
page that is left sees a trusted click with user activation 9 to 14 ms
before `pagehide`; a hidden link is never asked for; the sitemap is read
by a Firefox scout at another address than the reader's; under a profile
with a rest the next page comes 1.4 s later at the median than without.
Contract and OpenAPI regenerated, client extended, runbook "Crawls". The
day's disk incident (C: full, Docker Desktop down) was the owner's to
clear; the session deleted nothing. No live check was run.

**Follow-ups closed by M10.** F28 (the click from the open page, both
engines, contract 1.3.0), F38, F42, F43 (`rest_ms`), F44 (the patience).

**Follow-ups raised by M10**
- **F45 (M12):** move the YAML reading off `serde_yaml` and
  `unsafe-libyaml` (RUSTSEC-2024-0449, ignored in `deny.toml` with the
  review date 2026-12-31).
- **F46 (M11, first commit):** `stored_spec` in
  `crates/kage-api/src/jobs/request.rs` puts a webhook's `progress_every`
  at the top of the stored spec, and the worker parses a flow's spec back
  into `FlowJob`, which denies unknown fields; a flow job with
  `webhook.progress_every` is accepted and then fails in the worker.
  Found by reading, not tested: write the test first, fix it, check the
  batch and the crawl take the same road.
- **F47 (M11, first commit):** `just mutants` as written runs one mutant
  at a time, about seven hours since M10; M7 and M10 ran its command with
  `--jobs 24`, each job in its own build directory, and the recipe's own
  score check after. Give the recipe a `jobs` parameter (default 1, the
  comment naming what the two runs used and that a busy machine turns
  slow tests into timeouts), and fix the surviving mutant on M10's lines
  (`config/crawl.rs:166`, the 16-letter bound of an ending) with a test
  at the boundary.
- **F48 (M12):** the sidecar's older `link` and `search_engine` entry
  (`enter()`) reports `ttfb_ms` 0, a download as `arrived` with the start
  page's document, and misses a link wrapped over two lines in Chrome;
  the new arrival from the open page has none of these. A page that
  answers a click itself (`pushState`) is `link_not_found` and then typed,
  so on client-routed sites every page is a click and a typed load.
  `visible` does not see overflow clipping; links in shadow roots are not
  listed.
- **F49 (M12):** a page reached while a crawl changed hands between its
  stored result and its item is recorded as read without its links.
- **M13, observations:** in Camoufox the window gets its first `focus`
  only at the first press, so a page that is only read never has the
  focus; Chrome fires `blur` before `pagehide` on a typed navigation; a
  page gone back to sees two `keyup` and no `keydown`; the pointer stays
  still during the rest. The runbook's line that a crawl costs what a
  batch of as many pages costs is inferred, not measured.

---

## M11 — Extraction, robots, cache

**Scope.** §14, §15.

**Starting point (after M10).** The links and the main text of a page are
already read by `kage_crawl::html` (`scraper` 0.27.0, `html5ever`), which
`kage-extract` may take over or call; `extract` in `include` is refused
until M11 and a crawl's items take `include` through `defaults`. A crawl
does not read `robots.txt`: the frontier has `robots_denied` among its
reasons, `kage_crawl::sitemap::parse` takes whatever `Sitemap:` lines
name, and who asks for `robots.txt` is M11's first consult, because a
reader never requests it (M10's scout rule, a persona that never reads
the site, is the proposal to weigh; the verdict cache in Postgres means
one request per site per TTL, never one per page). The response cache
(§15) is keyed on the normalized URL (`kage_core::urlnorm`) and the
include set, and a cache hit is a result with `cached: true` and no visit
at all: it must never shorten or skip a visit that a persona is in the
middle of, and a crawl's dedupe by address happens before the cache. F36
(stored results keep `pacing`, `behavior`, `console`, `side_effects`) is
M11's or M12's; F46 and F47 are M11's first commits.

**Deliverables**
- `kage-extract`: metadata, JSON-LD, OpenGraph, links, readability text,
  markdown, headings, thin-content heuristic; golden tests on fixtures.
- robots.txt fetch/cache/verdict with the Google matcher; policy modes.
- Response cache with key rules and TTL.

**Acceptance**
- Golden extraction tests on ten varied fixture pages.
- robots verdict correct for allow, disallow, wildcard and crawl-delay
  cases; enforcement only under `enforce`.
- Cache hit returns `cached: true`; different include sets miss.

**Status.** Merged as fourteen commits ending `4adc07e`
(`m11-handover.md`). `kage-extract` (Readability's scoring ported onto
the tree the crawler already keeps, one parse per page, the text and the
markdown from one walk, metadata and times, a robots.txt parser and
matcher of Kage's own); `robots.txt` asked for only where a site's policy
says so and then by the site's one scout (D46, which changes D15); the
response cache that answers without a visit (D47); extraction from the
captured document at the end of the attempt (D48); migration 0015
(`site_scouts`, 23 tables). The gate passed on the third clean-clone run
in 44 min (the first fell to the secrets scanner on an invented key-shaped
value in a fixture page, the second to the smoke test's table count):
1435 Rust tests, 651 sidecar tests, six e2e suites with the new
`extract.sh` by real personas of both engines, `kage-extract` 98.86 % of
lines, mutation score of `kage-core` 92.5 %. Measured: the port reads a
mean F1 of 97.0 on the ten tuned fixture pages and 97.7 on three pages
written afterwards by a subagent that saw neither the rules nor the
fixtures, against 89.4 and 78.2 for the best crate; a typed `robots.txt`
in both browsers is one document navigation of a person who typed the
address, the file there in under 100 ms and the visit 3 to 16 s; a crawl
served page by page from a half-warm cache types 19 to 45 % of what it
still asks for, so a crawl fills the cache and never reads it; in the
e2e the cache answered in 13 to 15 ms against a visit of 0.8 to 1.2 s,
the reader never asked for `robots.txt`, the scout asked once from an
address that read nothing, a crawl under `enforce` never asked for the
denied page, and the sitemaps came from the address the file named. Two
bugs found on the way and fixed: a crawl never sent `job.progress` (with
F46), and a navigation a browser turns into a download (a gzipped
sitemap in Chrome) was classified as a soft block and cooled the persona
for hours. The `robotstxt` crate panics on input a site controls and is
the test oracle only. The session removed its container and volumes;
image `kage-dev:m11` stays for M12. No live check was run.

**Follow-ups closed by M11.** F46, F47.

**Follow-ups raised by M11**
- **F50 (M12, first commit):** a test for the value of
  `MAX_ROBOTS_BYTES` (the one surviving mutant on M11's lines), and
  `kage fetch` at the command line gets `--extract`, `--cache-ttl` and
  `--robots` and shows what they return.
- **F51 (M12, decide):** a site every persona has read has no scout for
  good, and a scout that is not ready (its proxy down, the persona
  cooling) closes an enforced site until it is back or retired. Give the
  rule an end (a persona that has not read the site for
  `robots.scout_quarantine`, 30 days, may scout) and an admin call that
  gives a site another scout. The scout's preference for a Firefox can
  take a site's only Firefox reader; `readers_needed` counts readers,
  not engines.
- **F52 (M12):** two identical requests in flight are both fetched; join
  the second onto the first inside one process. A whole crawl asked for
  again inside the cache's lifetime visits every page again; an
  all-or-nothing replay of an identical crawl is the stealth-neutral way
  to serve it.
- **F53 (M13, observe; a redirect's target is checked since
  [Serpe-nt/Kage#124](https://github.com/Serpe-nt/Kage/pull/124), every document a tab reaches since [Serpe-nt/Kage#141](https://github.com/Serpe-nt/Kage/pull/141), and
  a request asks for five files of where it was led at most since [Serpe-nt/Kage#144](https://github.com/Serpe-nt/Kage/pull/144)):**
  `Crawl-delay` is a floor per persona and host,
  not per site; two visitors of one site may land closer than the delay
  from two addresses. A fetch that ends `robots_denied` costs a page of the
  daily budget. Thin content keeps a page out of the cache only when
  `extract` was asked for. Under `report`, a page already queued when
  the scout was chosen can still go to the scout (closed under
  `enforce`).
- **F36 stands** (M12): a cache hit, like every stored result, has
  `pacing`, `behavior`, `console` and `side_effects` null.

---

## M12 — Observability, hardening, docs, release 1.0

**Scope.** §20, §22, §19 review, §21 nightly.

**Starting point (after M11).** Every feature of the spec is built
(M0 to M11); what remains is to make the whole observable, hard and
releasable. The verification image `kage-dev:m11` is on the host with
the pinned browsers inside; each session builds its own container on
fresh volumes and removes them when done. The gate takes 44 min on a
clean clone and the mutation run 93 min with 24 jobs; nothing has ever
run on GitHub Actions because nothing is pushed (D30): M12 is where the
repository goes to origin, the PR workflow starts, and the nightly live
workflow runs for the first time with the owner's secrets documented and
never committed. Carried into M12: F36, F37 (the unused resolver pin),
F39 (a carried fetch's attempt cut on shutdown), F45 (the YAML parser
behind the ignored advisory, review by 2026-12-31), F48, F49, F50, F51,
F52, and the Camoufox 156 line as a fingerprint-critical change of its
own that removes the ADR 0010 backport (D32). The security review of §19
must cover the SSRF guard on every road a URL enters (targets, hops,
sitemaps, robots.txt, webhooks, redirects) and the secrets that exist
(`KAGE_MASTER_KEY`, the sidecar token, the provider key, API keys, the
webhook secrets).

**Deliverables**
- OTLP traces end to end, dashboards and alert rules in the observability
  profile, log redaction audit.
- Container hardening checklist applied and tested (non-root, read-only,
  seccomp, no-new-privileges, digests).
- Security review document in `docs/security-review.md` following the
  spec's threat list; fixes applied.
- Runbooks complete; README quick start verified from a clean machine.
- Nightly live workflow fully wired with secrets documented; release
  workflow produces signed tags and images.

**Acceptance**
- A single trace shows API → scheduler → sidecar spans in Jaeger.
- Trivy: no critical or high findings; SBOMs attached to the release.
- Load test (k6 or oha) of 200 queued fetches on the fixture site completes
  within pacing expectations without errors.
- Tag `v1.0.0` published.

**Status.** Done. **1.0.0 was released on 2026-10-18**
(https://github.com/Serpe-nt/Kage/releases/tag/v1.0.0,
`m12-handover.md`). The first push took `origin/main` to `adb8ba3` (M0
to M11, no pull request, as D30 said); the milestone's 55 commits came
in as PR #1 by rebase, two fixes found by the merged `main`'s own run as
PR #2, and the released digests as PR #3; `main` is `6308a36` with
`ci-ok` green. The tag is annotated and signed with an SSH release key
the owner made for it, listed in `.github/allowed_signers`, which
`release.yaml` checks before it builds; the two published images
(`ghcr.io/serpe-nt/kage`, `ghcr.io/serpe-nt/kage-browser-chromium`) are
signed keylessly by the workflow's identity with SLSA provenance and a
CycloneDX SBOM attested to each digest; the Firefox image is not
published (ADR 0008). Built in the milestone: the carried follow-ups
F36, F37, F39 (a stop waits up to `jobs.wind_down`, 150 s, and writes
what it cuts), F45 (YAML by `serde-saphyr` behind a provider of Kage's,
the advisory's ignore gone), F48, F49, F50, F51, F52 and F54 (a batch no
longer stands still for one visitor's long break); traces end to end
(OTLP/HTTP through wreq, the sidecar's spans under Kage's `traceparent`
on the compose network only), the `observability` profile with the core
collector, Jaeger v2, Prometheus and Grafana at pinned digests, eight
dashboards and the alert rules, a redaction audit over the e2e logs; the
container checklist as a gate, no setuid file in the images, the
sidecars on an internal network with kage alone; `docs/security-review.md`
with its fixes (a sidecar's file taken only as described, IPv4-translated
addresses, https-only provider roots, a 128 MiB bound on a sidecar's
answer, the command-line self-test through a forwarder of its own); the
runbooks; the README quick start proven on a Docker-only machine (the
stack healthy in 563 s from empty); the load test (design A, 200 pages
in 68 s, in every PR; design B before a release, 582 s with the
20-a-minute cap reached on Kage's clock, D49); the three workflows. The
local gate was green on a clean clone (47 min) and the mutation score
92.6 %. GitHub's 4-vCPU runners then found what no local gate had: on a
slow host a fresh document draws no frames for about half a second, so
the hand lost its wheel and read every page as one that does not scroll
(a product fix: the hand waits for two frames and turns the wheel once
more before it gives up, reproduced with a cgroup holding four CPUs to
0.6 of one), a Chrome screenshot right after a load could fail, a
scheduler test flaky since M7, a coverage report counting a cached older
build, and six assumptions of a fast host or a daytime run. The nightly
workflow's `load` job runs by schedule; its live job waits for the
owner's secrets and the `KAGE_LIVE_ENABLED` variable. One slip reported:
an early crates.io API call carried the owner's e-mail address in its
User-Agent.

**Still the owner's, after 1.0.** The repository settings of
`docs/runbooks/repo.md` (branch protection with `ci-ok` required,
Actions restricted and SHA-pinned, read-only token, fork approval,
secret scanning with push protection, e-mail privacy); the two Actions
secrets and the first run of `nightly-live.yaml`; deleting the three
merged branches on GitHub.

**Follow-ups raised by M12** (after 1.0; each a pull request of its own)
- **F55 (fixed by [Serpe-nt/Kage#32](https://github.com/Serpe-nt/Kage/pull/32)):**
  drop the `zip` ignore when `utoipa-swagger-ui` is on `zip` 9.
- **F56 (M13, observe):** count `domain_rpm` at the moment a page's
  request leaves, if a site is ever seen to count by the minute.
- **F57 (security review; critical since QA round two, the owner's
  word of 2026-11-04):** with `resolve_on_host` on, the forwarder
  resolves the names it relays and refuses denied ranges, and `kage
  config check` warns about a static proxy list without it (G1); the
  http path refuses the browsers' unsafe ports (G3); the forwarder relays
  the authority it checked, not the client's text (G5); a per-key limit
  of open jobs and queued items (L2); a bound on the distinct `domain`
  label values (L3); a volume of the sidecars' own for their files (V1).
  QA round two (ssrf-01) measured what G1 costs under the pool: a public
  page's 302, meta refresh, script redirect, form, click or submit sends
  the browser to a name that resolves to a private address, the
  forwarder judges the browser's request by its URL alone, the request
  reaches the private target and the private page comes back `ok` at
  levels 2 and 3, while the same name asked for directly is `422`
  `ssrf_denied`. The forwarder resolves every name it relays under the
  setting, and the after-the-fact check of a navigation's chain resolves
  names as the http path's hops do since F98; first of the round two
  fixes. The G1 part is fixed by [Serpe-nt/Kage#51](https://github.com/Serpe-nt/Kage/pull/51) (2026-11-05): under the setting
  the forwarder looks up every name it relays (one lookup per name, a
  failed one never kept) and refuses a denied or unresolvable one before
  the proxy is asked, and a navigation's chain and a flow's pages are
  checked by address after the fact; G3, G5, L2, L3 and V1 stay open.
  G3 and G5 are fixed by [Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74) (the browsers' unsafe ports refused on
  every road; the forwarder relays the target it checked), L2, L3 and V1
  by [Serpe-nt/Kage#77](https://github.com/Serpe-nt/Kage/pull/77) (a key's open jobs and waiting items, crawls reserving
  their pages; a bound on the `domain` label; the sidecars' own volume):
  F57 is closed (2026-11-08).
- **F58 (CI, fixed by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120)):** the report-only mutants job reaches 78 of 2375 mutants
  in its 30 min on a runner; run the mutants of the pull request's diff
  (`cargo mutants --in-diff`) or a weekly job on a larger runner. The
  release workflow pushes an image before Trivy scans it; scan before
  the push.
- **F59 (M13, measure; `min_dwell` bounds a persona's own dwell since
  [Serpe-nt/Kage#124](https://github.com/Serpe-nt/Kage/pull/124)):** whether `min_dwell` should bound a persona's
  own dwell too (a draw of 600 ms was seen on a page that fit its
  window); whether a first look before the hand moves belongs in the
  motor profile (the hand moves 100 to 400 ms after a load, two frames
  since the fix); what Firefox's select looked like to the page on the
  runners (the `parity-notes` artifact).
- **The Camoufox 156 line** as a fingerprint-critical milestone of its
  own: removes the ADR 0010 backport, re-checks `camoufox.cfg` against
  stock Firefox defaults, new baselines, a live self-test on the owner's
  word (D32). **Done, 2026-10-19:** merged as
  [Serpe-nt/Kage#5](https://github.com/Serpe-nt/Kage/pull/5), thirteen
  commits (`camoufox156-handover.md`), released in 1.0.1. Measured
  before the change: the 1.0.0 Firefox personas had four tells no stock
  Firefox has, each one line of script for a page (the `chrome://juggler`
  worker hCaptcha probes for, unpartitioned cross-site storage, a popup
  without activation, fifteen `set…` globals); 156 removes all four with
  no launcher or driver pin moved, since the driver already runs it and
  the parity suite passed 31 of 31 without the backport. 156 brought
  three regressions, two fixed in the pull request (`Intl` and the
  browser's messages in English for a German persona; Global Privacy
  Control claimed without its header) and one accepted (the host's
  canvas for every Firefox persona, security review T1). The audit of
  `camoufox.cfg` (411 rows, `docs/evidence/camoufox-156-prefs-audit.tsv`)
  set two preferences to stock and documented the rest as known tells.
  Existing personas move at their next open and keep their cookies; a
  profile is one-way, so a copy is kept seven days. The live self-test
  scored 100 of 100 for a Windows and a macOS persona and recorded
  `firefox-156-live.json`. The same parity check found Chrome's one tell:
  unpartitioned third-party storage from patchright's default switches
  (T2), left for the next milestone. Follow-ups raised: **F60** the
  Chrome launch-switch audit (started 2026-10-19 as its own milestone,
  with the Chromium "paces a flow" test that fails under the slow cgroup
  on main); **F61 (M13, measure)** how rare the host's canvas hash is
  among real Windows and macOS Firefox users; **F62 (data needed)**
  speech voices, EME/Widevine, the macOS colour gamut, `maxTouchPoints`
  for 13 % of Windows devices, WebGPU's null adapter (2026-12-24: the gamut
  is closed, no Firefox 156 answers more than sRGB, Mozilla's bug 1771373;
  touch points are fixed for 3.0.0, `shownTouch`); **F63 (a milestone
  of its own if wanted)** the official `camoufox` launcher as a second
  generator (fpgen, per-identity fonts, voices, media labels; brings
  ua-parser-js 2.x and python-random, ADR 0008 again): built 2026-12-22 as
  the owner decided, off by default, without `ua-parser-js` and without the
  media labels, which no page can read (ADR 0019, D57,
  `engines.firefox.generator`, contract 1.14.0), for Windows personas
  only since 2026-12-23: macOS ones stay with the default generator.
  Firefox is at 158; a Camoufox build for it is a routine fingerprint-critical pull
  request when upstream publishes one.
- **The Chrome launch-switch audit (F60). Done, 2026-10-19:** merged
  as [Serpe-nt/Kage#8](https://github.com/Serpe-nt/Kage/pull/8), five
  commits, ADR 0014 (`chrome-switches-handover.md`), released in 1.0.2.
  Measured against a stock Chrome 155 that nothing drives: every
  Chromium persona of 1.0.0 and 1.0.1 showed a page three things no
  stock Chrome does, all from the driver's default switches: a yellow
  "unsupported command-line flag" bar over the page on every start
  (the viewport 56 px short of a real Chrome's), unpartitioned
  third-party storage, and no https-first attempt on a bare host. Kage
  now owns the switch list (D53): thirteen of the driver's defaults are
  left out, twelve kept with a reason each, `--test-type` removes the
  bar, and three features stay off as known tells (the built-in AI
  models, which would download gigabytes through the pool; media
  routing, which would multicast; background networking to Google,
  measured live at 89 kB per persona-hour with it off against 139 kB
  with it on). The wire did not move and no fixture changed. The live
  self-test scored 100 of 100 for two Chromium personas. Follow-ups:
  **F64 (M14 or later, level 3)** a typed navigation made by the hand
  through the address bar, since the driver's navigation leaves the
  address bar focused (closed without it on 2026-12-25: "The owner's
  decision on F64", below); **F65 (M14, first commit)** the server-sync test
  of the proxy CLI suite is racy on a slow runner (the proxy is healthy
  before its `proxy_added` event is written): wait for the events, and
  check the order the pool writes them in.

---

## M13 — Field validation campaign (ops, repeated)

**Goal.** Measure and tune against real protected sites chosen by the
owner, never in CI.

**Starting point (after 1.0).** Nothing of the field campaign can begin
until the owner names the sites; the plan does not choose them. Before
the first report the owner's to-dos above should be done, so that the
nightly live suite (the echo and detection pages, the real pool) runs
and the released build has been seen on the real proxies at least once.
A campaign session runs the released images on the owner's host, never
in CI, with the owner's keys under the owner's typed approval, one site
at a time, with `report` for robots.txt unless the owner says `enforce`
for that site, and writes `docs/field-reports/<date>.md`. What it may
change: `policies/domains.yaml` (pacing profile, cooldowns, breaker,
`robots`, `cache`, `driver_input`), block signatures with new sanitized
fixtures, the persona mix; what it may not change without a milestone
of its own: anything fingerprint-critical (`docs/versions.md`). F31, F41,
F53, F56 and F59 wait for its data.

**Deliverables**
- `docs/field-reports/<date>.md`: per site, vendor detected, outcome rates
  per engine and render mode, pacing used, policy changes made.
- Policy updates in `policies/domains.yaml`, signature updates with new
  fixtures, persona mix adjustments.

**Acceptance**
- Each report includes before and after outcome rates and the exact
  configuration diff.

**Status (round 1).** Run from 2026-10-24 to 2026-10-29 by session M13,
started on the owner's typed "start M13" and run against twenty sites the
planner picked and the owner approved by name in that session (the list,
the two controls, `robots: enforce`, the `Claude-User` groups, the budget
and the stops, and that the sites' terms were not read). Twenty EU retail,
classifieds, property, rail-information, price-comparison and publishing
sites, four per country in AT, DE, FR, GB and IT, one new persona per site
behind a Webshare static residential address (9 Chrome, 11 Firefox by a
seeded draw), level 3 only, the pages kept inside the stack and the
committed report naming a site only by index, country, category and
vendor. The owner changed the plan on the second day ("the caller must
know it himself"): from then on each site got one crawl of 40 pages at
depth 3, five sites at a time and one per country, no page cap per site
or per round, pass 2 four hours or more after a block. Result, 442 pages
asked and 851 MB (half of it warm-up), 0.3 % of the proxy plan's term:
fifteen sites read cleanly for tens of pages, among them every Akamai
site given another hour of the day, three of the four DataDome sites and
a Kasada site nobody had expected; three were refused at the first page
on the last evening and had no second pass (two Akamai, one DataDome);
one Cloudflare site refused twice (a managed challenge, then a bare 403
to the scout's robots.txt) and is "refuses a gentle visitor"; one site
closed its robots.txt to the first scout and read 38 pages for a second.
The round found four product bugs, one false positive of the classifier
and the round's main product finding: a consent dialog that covers the
page stops the hand, and the persona then types every address (under
Didomi no click landed; under Usercentrics 8 of 9 did; without a dialog
24 of 40 pages were reached by click). Merged as
[Serpe-nt/Kage#24](https://github.com/Serpe-nt/Kage/pull/24): the
runner `tests/field/` with `just field`, its unit tests and an e2e
against the fixture site, `max_body_bytes` 16 MiB in the shipped
signatures (F88) with a classifier test, the rule
`akamai-reference-error` with a synthetic fixture, the `patient` pacing
profile, the runbook's "A session runs it" and the report
`docs/field-reports/2026-10-29.md`. Decided from its data: F59 (19 of
439 dwells under the policy's 2 s `min_dwell`, the floor must bound the
persona's own draw too) and F53 (a redirect's target is checked by
neither robots.txt nor a crawl's `deny`); F31, F41, F56, F61 and F62 got
no data. Raised: F83, F85 (fixed in 2.0.0), F86, F88, F89 and F90 (the
list under "After 2.0.0"); the merge review of the runner raised F94,
its own debts. A second round, when the owner wants it, F94 fixed
first: return visits for the clean sites, a second pass for the three
refused at page 1, and the consent answer once F89 is built. Lessons: the
machine must stay on for the round's days (it went off twice and two
slices never ran); a session's background launcher does not survive a
shutdown; keep a batch's record even when it is cut.

---

## Phase 2.0 — levels, egress, providers, the public face

Decided by the owner on 2026-10-19 (D50 to D52, ADR 0012 and ADR 0013)
after 1.0.1. Three milestones, in this order, one pull request each on
the PR workflow; the phase releases as **2.0.0** (the required `level`
breaks every 1.x request on purpose). Before M14 lands: the Chrome
launch-switch audit (F60, its own fingerprint-critical pull request,
released as 1.0.2). The field campaign (M13) runs whenever the owner
names sites, on whichever release is current.

### M14 — Camouflage levels and egress (2.0 core)

**Scope.** Spec §25, ADR 0012, D50; §1, §3.1, §8.1, §16.4, §17 and §19
updated to it.

**Deliverables**
- `level` required on every request and in a job's `defaults`
  (`level_required`, `level_below_policy`, `level_unavailable`,
  `session_needs_persona`); the policy's `min_level`; the OpenAPI, the
  TypeScript client, `kage fetch --level`, the results' `level`, the
  metrics' `level` label.
- Level 0: the plain client in `kage-http` (wreq's own TLS, the default
  `User-Agent`, the caller's headers and body, no jar), no persona,
  egress per `egress.plain`, through the SSRF guard, the key's limits and
  the daily budget; the pool used as plain proxies in turn when
  `egress.plain: proxies`.
- Level 2: the sidecar's plain load (contract 1.5.0, additive: a
  behaviour mode with no scrolling, no wander, no patience, the dwell at
  `min_dwell`), the scheduler keeping the persona's pacing, visits and
  nights.
- Level 1: the path exists and is refused with `level_unavailable` while
  `VERIFIED_MAJORS` is empty (F30), tested with a fixture major.
- Egress `direct`: the host persona generated from the host's observed
  geo or the declared country and locale, the forwarder with no upstream,
  the pool untouched; `kage config check` refuses a mixed configuration.
- The security review's new threats (direct mode, level 0), the runbook's
  table of what each level costs and what a site can tell at each.

**Consult first.** Level 0's TLS and header defaults (what wreq sends
untouched, and whether a `kage/<version>` User-Agent is right for a
"plain" client or a caller must always name one); what pacing level 0
gets per domain (none beyond the key's limits, or a `plain_rpm` in the
policy); level 2's dwell and whether the pointer should move at all; the
host persona's generation when the host is behind a carrier NAT or a VPN;
how a crawl behaves at level 0 (links from raw HTML only, no clicks).

**Acceptance.** Compose e2e: the same fixture page fetched at every level
with the site's own log proving what differed (no persona and the plain
User-Agent at 0; the persona's browser without scrolling at 2; the full
behaviour at 3); a request without a level refused; a policy floor
enforced; `egress: direct` end to end with the host persona on the
compose network (the world's "host" address) and nothing through the
pool; `just ci` green; the mutation gate on `kage-core`.

**Status.** Merged on 2026-10-20 as
[Serpe-nt/Kage#11](https://github.com/Serpe-nt/Kage/pull/11), four
commits (F65 first, the feature, the docs, the tests that catch the
mutants on its lines); the hand-over is the pull request's body
(`m14-consult-answers.md` holds the decisions). Built: `level` on every
request with the codes `level_required`, `level_below_policy`,
`level_unavailable`, `level_needs_http`, `level_kind_conflict`,
`level_include_conflict`, `session_needs_persona`; `render` gone from
requests and from the policy file, escalation removed; the plain client
(`kage-http`'s `plain.rs`, wreq's own TLS recorded as
`tests/fixtures/fingerprints/plain.json`, a minimal well-formed header
set with `kage/<version>` unless `egress.plain_user_agent` or the caller
names one, in-chain cookies only, caller `Cookie` and `Authorization`
at level 0 only); level 2 as the sidecar's still visit (contract 1.5.0,
`behavior.mode: still`, no input, a seeded dwell above `min_dwell`);
the host persona on a synthetic proxy row (provider `host`, declared
values winning, a lone host persona its own scout, `egress.direct.private_names`);
`egress.plain` `host | pool` with both crossings refused; the site's
scout's address as the one plain exit under the pool; migration 0017;
the runbook `levels-and-egress.md`; the security review's E-series.
Measured: untouched wreq has a fingerprint no common client has, sends
no `Accept` and puts `Host` last, hence the header set; a stock browser
shows a page zero input for a short visit, hence level 2's stillness;
the gate green on a clean clone in 50 min with all nine e2e scripts
(a new `direct.sh`), the mutation score 92.6 % with the twelve survivors
on M14's lines caught. Known limit, documented: level 0 under the pool
needs a site scout that has read none of the site, so a small pool that
has read a site answers `plain_exit_unavailable` for it until one
qualifies. Follow-ups: **F66 (M16, first commit)** the crawl e2e's "a
page that is left" fails about once in four runs under load (a hover
that does not settle on the link while the page still scrolls makes the
hand fall back to typing; 1.x code); **F67 (M16)** refusals made in the
pipeline are not counted in `kage_scheduler_refusals_total`; **F68
(M15)** under `direct` with a provider configured the idle pool is
still probed; **F69 (M16)** the `AttemptView` nullables of level 0.
The planner amended D50, ADR 0012 and `CLAUDE.md` to what was built
(the scout's address as the plain exit, `egress.plain` `host | pool`,
up to four host personas, the credential sentence).

### M15 — Provider-agnostic pool and declared lists

**Scope.** ADR 0013, D51; spec §6.1, §7.1, §7.4, §17 updated.

**Deliverables**
- `ProxyProvider::capabilities()`; the pool, the CLI and the health page
  showing unsupported operations as such; the conformance suite in
  `crates/kage-proxy/tests/provider_conformance.rs` run against the
  Webshare mock and the static list; `CONTRIBUTING.md`'s provider guide
  (a template module, the mock, the suite, the versions row).
- Static entries with `country`, `locale`, `city`; personas generated
  from them; an entry without a country usable at level 0 only, with the
  warning; verification by geo lookup with `geo_mismatch`.
- `proxies.health.echo_url` with the public default for providers
  without an echo, the runbook's note on what the echo's operator sees,
  and the operator's own echo as the alternative.
- `docs/runbooks/proxies.md` rewritten for three ways to run: Webshare,
  a declared list, no proxies (direct).

**Consult first.** Whether a second built-in provider should ship as the
worked example of the guide (a "list URL" provider that fetches
`host:port:user:pass:country` lines from an authenticated URL, which
several vendors offer), and the exact YAML shape of an entry.

**Acceptance.** A declared list of the e2e world's proxies with countries
and locales produces personas whose languages and time zones match the
declarations; a geo mismatch is alerted and the proxy degraded; the
conformance suite passes for both providers and fails for a deliberately
broken mock; `kage proxy health` on a list without a provider shows live
and dead proxies from the echo; `just ci` green.

**Status.** Merged on 2026-10-20 as
[Serpe-nt/Kage#14](https://github.com/Serpe-nt/Kage/pull/14), three
commits (`m15-handover.md`). Built: provider capabilities with the
optional operations shown as unsupported by the pool, the CLI and the
admin view; the conformance suite with a deliberately broken provider
that makes every rule report; `CONTRIBUTING.md` with the provider guide;
declared entries (YAML with a `url` form, or the line form with country
and locale) that build personas, verified by the geo lookup, a mismatch
degraded and alerted with the declared identity kept, a corrected
declaration regenerating the persona; a declared `timezone`; unknown
countries refused at load; shared exits detected; entries without a
country as the pool's plain exits, one per site and kept, which closes
M14's known limit; the echo defaults put right (a provider's echo only
for that provider, the public echo for a list, the probe reading the
operator's own `kage echo serve`, the host's address from a second
public echo); F68 (no probe of the idle pool under `direct`); migration
0018; the runbook `proxies.md` rewritten for three ways to run. Gate
green on a clean clone with ten e2e scripts (a new `declared.sh`),
mutation score 93.4 % with no new survivor. Found and fixed on the way:
1.x probed Webshare's echo through every proxy of any vendor's list and
read the host's address from it. The list-URL provider stays a
follow-up written from the guide. The planner amended D50, D51, ADR 0012
and `CLAUDE.md` for the plain-exit rule.

**Follow-ups raised by M15** (after 2.0.0 unless said)
- **F70:** the `list_url` provider, the first written from the guide (a
  URL per source with its declared country, locale and city; plain wreq,
  https only, no redirects, a size cap, the URL never logged; list-only
  capabilities); whoever writes it notes where the guide fell short.
  *Done (after 2.2.0):* `ListUrlProvider`, migration 0027. The list is
  fetched from the host's own address, and the rule about it was corrected
  with it (D60, ADR 0023). The guide did not say: that a provider's client
  is one of the few that leave from that address, what to do when the URL
  itself is the secret (wreq's errors name it), that a proxy may have no
  login, whose word a list is, the operator's certificates, a cap on
  answers, and which tests and documents name every provider. It does now.
- **F71 (M16, first commit):** a proxy that never answered gets a
  persona once its backoff ends, because `backoff_expired` makes it
  `degraded` and usable; generate only for a proxy with one successful
  probe.
- **F72:** shrinking a declared list by more than half trips the
  `provider_list_suspect` guard; a declared list is the operator's own
  word, so trust the file (guarding an empty one) or add `kage proxy
  retire`. *Done (after 2.2.0):* the declared list is believed however
  short it got; an empty one and one that does not parse are not, and a
  list that came over the network keeps the guard. The log and the sync's
  result say how many entries went.
- **F73:** IP-authorised entries without a username and password. *Done
  (after 2.2.0):* `host:port`, or `host:port:::country`, and YAML entries
  without a login; the forwarder, the probes and the http self-test send
  such a proxy no `Proxy-Authorization`; the browsers only ever have the
  forwarder's credential. Half a login is an error that says so.
- **F74:** a plain exit later given a country releases its sites and
  carries a persona; quarantine those sites for that persona as the
  scout rule does. *Done (after 2.2.0):* for good, by the address and not
  the persona (`plain_exit_sites`, migration 0026), at every place the
  scout is kept out, and in warm-up visits; a request nobody else could
  make says so (`known_as_plain_exit`). In the other order, an entry that
  loses its country is never the plain exit of a site a persona read from
  its address.
- **F75 (M16, first commit):** the `--language` error of the browser
  self-test command prints a literal line break.

### M16 — The public face, and 2.0.0

**Starting point (after M15).** Every feature of 2.0 is built and the
contract is what main holds: the levels (§25), the egress modes, the
providers and declared lists, the Chrome and Camoufox engines of 1.0.2.
M16 makes the public face and cuts the release: the README, the badges
from Kage's own data, the community files, the quick start re-proven on
a Docker-only machine, F66, F71 and F75 as its first commits, the host
persona's live self-test on the owner's word (the only live run of the
phase), and 2.0.0 per the release runbook with the breaking changes
first in the changelog. The repository settings of `docs/runbooks/repo.md`
are still unset and the nightly live suite still has no secrets; both
are the owner's and the README must not claim either.

**Scope.** D52; the README, the community files, the badges, the
release.

**Deliverables**
- The README rewritten (D52): the badges with Kage's own data (a CI job
  writing the coverage JSON to `gh-pages`, shields.io endpoint badges),
  the light ninja voice, the audiences, the levels in plain words, the
  quick start re-verified on a Docker-only machine, the responsible-use
  section kept.
- `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, the issue and
  pull-request templates, `CODEOWNERS`.
- The 2.0.0 release per the runbook: the version bump, the changelog
  with the breaking change first, the owner's signed tag, the digests
  pull request.

**Acceptance.** Every badge renders from the repository's own data on a
fresh fork with no secret; the quick start transcript; `just ci` green;
the release published with the attestations verified.

**Status.** Merged on 2026-10-21 as
[Serpe-nt/Kage#16](https://github.com/Serpe-nt/Kage/pull/16), eleven
commits (`m16-handover.md`); the release steps follow on the owner's
words (the bump pull request, the load job by hand with the nightly's new
`suite` input, the signed tag `v2.0.0`, the digests pull request). Built:
the README of D52 (the shinobi voice in five places, the levels, the
egress modes, the three ways to run the pool, a result explained,
"Measured, not promised" with the live scores quoted as they are and the
known tells named, nothing claimed that is not set up); the five badges
from the repository's own data (a `coverage-badge` job on pushes to
`main` only, `contents: write` on that job alone, one orphan commit of
one JSON file on `gh-pages`, shields.io rendering it; a lint check that
holds the static badges to `rust-toolchain.toml` and `Cargo.toml`);
`SECURITY.md` (GitHub's private advisory form, the latest line
supported, tells as documented limits), `CODE_OF_CONDUCT.md`
(Contributor Covenant 2.1), the issue forms, the pull-request template,
`CODEOWNERS`, `CONTRIBUTING.md` polished with the gates and the provider
guide; the compose pass-throughs for `KAGE_EGRESS_MODE` and
`KAGE_STATIC_LIST_FILE`; the nightly's `workflow_dispatch` input `suite`;
F66 (the hand goes to an element once the page rests from the wheel:
not reproduced on `main` in eight crawl runs and thirty parity runs
under the slow cgroup, but the suspected mechanism reproduced one layer
down and fixed there, then twenty crawl runs green), F69, F71, F75, and
a command-line forwarder fix that a host persona needed. Measured: the
quick start proven word for word on an empty Docker machine (up in
346 s, level 0 in 84 ms, level 3 by the host persona's Chrome in 38 s);
the host persona's live self-test from the owner's home connection, 100
of 100 for a Chrome and a Firefox persona, every check as in the pool's
baselines, so no baseline of its own; the gate green on a clean clone
with ten e2e scripts, the workspace's line coverage 95.7 % (the badge's
figure), kage-core 99.5 %. The owner turned private vulnerability
reporting on before the merge.

**The release.** Six pull requests after #16, all rebase-merged on the
owner's words: #18 and #20 (`fix(deps)`, advisories that appeared during
the release gates, with two test fixes beside them), #19 (`chore(release):
2.0.0`), #21 (F85, found by the running field campaign: every warm-up
visit was judged a soft block because the visit captured no document, in
every 1.x too), #22 (`fix(deps)`: `zstd` 0.14.3, `zstd-safe` 8.2.0,
`zstd-sys` 2.1.2, and the 2.0.1 bump), #23 (the digests of 2.0.1 in
`deploy/compose.yaml`). **2.0.0 was published on 2026-10-27** on the
owner's signed tag at `6b94d80`; RustSec advisories against both `zstd`
lines had been published between its last load run and its tag, and by
reading the code the one against legacy frames (RUSTSEC-2026-0403) is
reachable at level 0 and in the proxy probes, where a site's compressed
body is decoded by the Rust process; not reproduced. Published tags do
not move, so 2.0.0 stands with a security note at the top of its release
page and **2.0.1, the version to run, was published on 2026-10-29** at
`552008b`, verified like 2.0.0 (the tag's signature, cosign on both
images, the SLSA provenance and CycloneDX SBOM attestations, the SBOM
listing the fixed crates). The older `zstd` 0.13 under `wreq-util`
decodes only TLS certificates with a fresh decoder each and is accepted
in `deny.toml` and `.cargo/audit.toml` until 2026-12-31 (F91). The load
test's two failures on the way (59,689 and 59,893 ms against a 59,900 ms
threshold, with every later binding window's median at 60,003 ms) were
the measurement's own noise, not pacing drift (F84). Lessons for the
next release: re-audit right before the tag whenever days pass after the
gate; clear the nested Docker build cache before a release gate (a cached
Debian layer kept an old `libbrotli1`); a hold must reach the owner
before the tag.

**Follow-ups raised by M16** (after 2.0.0)
- **F76 (fixed by [Serpe-nt/Kage#123](https://github.com/Serpe-nt/Kage/pull/123)):** the 56 schemas whose always-sent response members are
  optional in the OpenAPI document (220 nullable, not required,
  properties; request fields among them where optional is right).
- **F77 (done after 2.2.0 by the self-test lane):** the sidecar's self-test
  report of a page that could not be read says `passed: true, score: 100`
  beside the verdict `inconclusive`; a report that read no page should not
  say it passed. It says `passed: false`, `complete: false` now (contract
  1.12.0; `score` stays a number there, since null would break an older
  Kage). The sidecar counts it as `incomplete`, and Kage stores and shows no
  score for it, from an older sidecar too.
- **F78 (fixed by the CI and harness lane):** nothing tests that the issue
  forms render; GitHub shows a broken form as plain text, seen on the first
  new issue. `scripts/issue-forms.test.mjs` holds each form to GitHub's
  documented rules (GitHub publishes them as prose only), and found one:
  `provider.yml` offered an unquoted `No`, a boolean in YAML 1.1.
- **F79 (fixed by [Serpe-nt/Kage#123](https://github.com/Serpe-nt/Kage/pull/123)):** `kage persona list` under `docker compose exec` prints a pool
  INFO line on stdout before the table.
- **F67** (after 2.0.0; fixed by [Serpe-nt/Kage#123](https://github.com/Serpe-nt/Kage/pull/123)): pipeline refusals in
  `kage_scheduler_refusals_total`.
- **F80 (fixed by [Serpe-nt/Kage#61](https://github.com/Serpe-nt/Kage/pull/61)):** `setxkbmap`'s 10 s timeout on a loaded runner (a longer
  timeout or one retry for the layout step).
- **F81 (fixed by [Serpe-nt/Kage#56](https://github.com/Serpe-nt/Kage/pull/56)):** a Firefox parity test read a button hold of 19 ms on a loaded
  runner.
- **F82 (fixed by [Serpe-nt/Kage#31](https://github.com/Serpe-nt/Kage/pull/31)):**
  the `fast-uri` override to 3.1.9 / 4.2.3 in the sidecar and
  the API client (four advisories, moderate and low, below the `pnpm
  audit` gate; 2.0.0 and 2.0.1 ship with them, their changelogs do not
  name them).
- **F84 (fixed by the field and load lane):** the load test measures from
  the grant time (or the gate's own clock), not from a start recorded after
  a database read, with its tolerance argued against the measurement's
  noise; the site-side count (21 to 23 arrivals in a busiest minute) is its
  other question. The scheduler says each grant at `debug`, and
  `tests/load/starts.mjs` measures by it, with no tolerance. Design B on
  2026-12-23 (6 CPUs of a machine of 32 with three other builds on it,
  load 8 to 12; 200 pages in 574 s): 21 grants in a row took 60.003 s or
  more; by `started_at` 21 took 59.949 s, because it is written 4 to
  264 ms after the grant. The site: up to 22 arrivals in a minute, 21 in a
  row within 58.8 s. They come 40 ms to 2.7 s after their grants (median
  0.2 s), so a minute at the site can hold the last starts of the minute
  before: the cap is kept, and it is a cap on starts. To count at the
  moment the request leaves is F56, a change of what a site sees and the
  owner's to decide.
- **F86 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** `observe_page` reads an absent body as empty, so a page
  captured without a document is judged on nothing (how F85 hid); a page
  with neither `dom_html` nor `raw_body` should say so, not look blank.
- **F91 (fixed on 2026-12-17, the RustSec pull request):** `zstd` 0.13.4
  and `zstd-safe` 7.4.0 fix the three advisories and the ten unsound ones,
  and the ignores are gone. Was: drop the three `zstd` 0.13 ignores
  (RUSTSEC-2026-0391, -0398, -0403) with the first `wreq-util` on `zstd`
  0.14, or review them by 2026-12-31. Since 2026-11-05 `cargo-deny` also warns of nine "unsound"
  advisories of the same `zstd-safe` 7.3.0 (RUSTSEC-2026-0395 to -0402,
  -0405, -0406), which do not fail the gate: review whether any reaches the
  read decoder `wreq-util` uses. And RUSTSEC-2026-0440 (`astral-tokio-tar`
  unmaintained, test-only through `testcontainers`) was accepted until it
  went with `testcontainers` 0.29.2 ([Serpe-nt/Kage#110](https://github.com/Serpe-nt/Kage/pull/110); [Serpe-nt/Kage#54](https://github.com/Serpe-nt/Kage/pull/54)).
- **F92 (fixed by [Serpe-nt/Kage#25](https://github.com/Serpe-nt/Kage/pull/25)):**
  the README's CI badge read "failing" while `ci-ok` was green, because
  the report-only mutants job reached its 30-minute cap and
  `continue-on-error` does not cover a timeout, so every run on `main`
  ended `cancelled`; the run is bounded inside the job (`timeout
  --signal=INT --kill-after=1m 26m just mutants`, exit 124 accepted as
  the budget spent) and the runbook's jobs table says so.
- **F93 (fixed by [Serpe-nt/Kage#32](https://github.com/Serpe-nt/Kage/pull/32)):**
  five advisories against `zip` <= 9.0.4 (CVE-2026-115905 to
  -115909) are on GitHub and will reach RustSec; `zip` 8.6.0 is build-only
  under `utoipa-swagger-ui` (F55's reasoning): extend F55's exception or
  move `utoipa-swagger-ui` when they do. Moved: `utoipa-swagger-ui`
  10.0.2 on `zip` 9, F55 with it, the three ignores dropped.
- **F94 (fixed by the field and load lane):** the field runner's merge
  review (`tests/field/`, at #24,
  nothing blocking, for the session that runs the second round): the
  watch loop of `run()` has no retry around its API calls, so one
  transient error leaves the crawl unwatched with its session open
  (retry a few times, then cancel the crawl and close the session);
  `afterBlock` and `COOLDOWN_MS` copy the domain policy's cooldowns by
  hand, without their jitter (the admin persona view says
  `cooling_reason` but not `cooling_until`; expose it and read it);
  `SITE_BYTES` counts from `date_trunc('hour', from)`, so a batch
  started mid-hour is charged the hour's earlier traffic; `record()`
  aborts when a consent artifact is gone (`GET /v1/artifacts/{id}`
  expects only 200; a 404 is "no consent read"); `consentIn`'s "unnamed"
  heuristic counts any cookie or consent class with accept or agree
  anywhere in the page; `entry` rebuilds `site-${index}.example` instead
  of calling `anonymousKey()`, without its lowercase; `leaks()` takes
  redirect hosts as `extra` that `report()` never passes; the
  hour-rounding regex is written twice (`summary()`, `renderVoid()`).
  F88's two notes are under "After 2.0.0". A persona asked for by its id
  now has `cooldowns`, each with a `cooling_until`: a block cools a persona
  on one site, so it is a list and no single moment beside
  `cooling_reason`. `tests/field/run.test.mjs` runs the runner itself
  against a stand-in API with each of these errors.
- **F95 (fixed by [Serpe-nt/Kage#29](https://github.com/Serpe-nt/Kage/pull/29)):**
  the browser self-test retries an unreachable detection page once; the
  first nightly live run of 2026-10-30 failed on one timed-out load of
  bot.sannysoft.com through one proxy while the other three self-tests
  passed. The sidecar loads a page whose navigation failed (a timeout, a
  proxy or a network error) a second time after a fixed pause of five
  seconds, through the same context, proxy and persona, and judges it by
  that load; a page that fails twice stays `unreachable`, a page that
  arrived is never loaded again. The page report says how many loads a
  page took (`attempts`, contract 1.6.0, additive), the live check prints
  it, and its rule that a verdict rests on all checks is unchanged.

---

## QA round one (2026-10-30)

One QA agent per topic, eleven in all, ran against the released stack in
the closed fixture world (commit `15ba60e`, 2.0.1 and what followed),
hunting for behaviour that contradicts the specification, the OpenAPI
document, the runbooks or plain correctness. The report is
`docs/qa/2026-10-30.md`
([Serpe-nt/Kage#33](https://github.com/Serpe-nt/Kage/pull/33)): 103
findings after merging duplicates, 3 critical, 14 high, 32 medium, 54 low,
every one reproduced by the session on a stack of its own, and what each
topic covered and found clean. No code was changed. The session's evidence,
a `finding.md` and a `repro.sh` per finding that prints what it sees and
ends `REPRODUCED` or `NOT-REPRODUCED`, is in the planner's notes folder
(`qa-evidence/`), not committed: a fix session gets the scripts of its
findings with its brief and keeps them as the regression check. The round
broke its own rule once, recorded in the report: one agent ran the debug
binary's `kage proxy health` outside the firewall rule, so one GET probably
left to the default public host-address lookup, with no credential and no
site's data in it; the way out was closed at once.

The findings as plan items, several of one root under one number, in the
order of severity (the report's "Proposed plan items" names the rows):

- **F96 (critical, fixed by [Serpe-nt/Kage#37](https://github.com/Serpe-nt/Kage/pull/37)):** a persona's tab keeps no history across flows or
  keys, and `back` at a flow's start fails; today a flow's `back` walks
  into the page another key's flow left in the persona's tab, on both
  engines (jobs-01; §10.5, §16.5, the security review).
- **F97 (critical, fixed by [Serpe-nt/Kage#36](https://github.com/Serpe-nt/Kage/pull/36)):** a page cannot overflow the stack: the parse and the
  walk of the extractor are bounded and the result says what they could
  read; today 5000 nested elements kill the kage process, and everything
  in flight with it (extract-01).
- **F98 (critical, fixed by [Serpe-nt/Kage#35](https://github.com/Serpe-nt/Kage/pull/35)):** `resolve_on_host` resolves the redirect hops of the
  http path at level 0 too, each before it is asked for; today a hop to a
  name with a private address is followed and its body returned
  (ssrf-01; §19).
- **F99 (high, fixed by [Serpe-nt/Kage#43](https://github.com/Serpe-nt/Kage/pull/43)):** level 0 reads robots.txt and sitemaps from the plain
  attempt's body; today a robots.txt first asked for at level 0 is stored
  empty for a day, so `enforce` enforces nothing at any level, and a
  level 0 crawl reads no sitemap (api-01, crawl-02, ssrf-05, crawl-03).
- **F100 (high, fixed by [Serpe-nt/Kage#43](https://github.com/Serpe-nt/Kage/pull/43)):** the http path decodes a document as a browser does,
  by header, `<meta>` and sniffing; today every page is read as UTF-8,
  and a crawl asks for addresses no page names (extract-03, crawl-04).
- **F101 (high, fixed by [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)):** every `goto` of a flow meets its own site's policy as
  a fetch of that address would, and a wall is booked to the site that
  showed it, not to the flow's first site (jobs-05, jobs-06).
- **F102 (high, fixed by [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)):** one outcome, `ssrf_denied`, for a denied hop in both
  engines and both egress modes, never retried and nothing kept; today
  Chromium ends `ok` on `chrome-error://chromewebdata/` with the error
  page as artifacts, a browser's redirect to a denied target is
  `provider_error`, and `direct` says `connection_failed` three times
  (ssrf-02, api-04, ssrf-03, ssrf-07).
- **F103 (high, fixed by [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)):** a page cannot stop a sidecar: a bound on a read, and
  a restart when the sidecar does not answer; today a script that builds
  a DOM 3000 levels deep leaves Chromium at 100 % for good and every
  Chromium fetch `sidecar_error` until an operator restarts it
  (extract-02).
- **F104 (high, fixed by [Serpe-nt/Kage#43](https://github.com/Serpe-nt/Kage/pull/43)):** one normal form of a host: one trailing dot is the
  same site to the breaker, the cooldowns, the pace and the plain exit,
  and two or more are refused on every road (policy-01, ssrf-04).
- **F105 (high, fixed by [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)):** `kage selftest browser --proxy` works on the shipped
  compose or says it cannot, and a run that read no page is no pass
  (cli-02).
- **F106 (high, fixed by [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)):** waiting synchronous fetches keep to
  `domain_concurrency` and `visitor_wait` as a batch does, instead of
  recruiting every persona in turn (sched-01; D37, §8.2).
- **F107 (high, fixed by [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)):** a batch sent during a pool outage is `paused` with
  `no_persona` and resumes when the proxies return, not `failed` within
  two seconds (sched-04; §16.6).
- **F108 (high, fixed by [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)):** an attempt that failed before the site had a say is
  the proxy's failure, not the site's: it counts nothing against the
  domain, the next attempt takes a healthy persona, and the reason says
  so (sched-05).
- **F109 (high, fixed by [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)):** a cancel reaches a carried fetch and a job queued
  behind `jobs.max_running` at once, and a request whose job ended
  without it answers `200` with what ended it, not `202` (sched-07,
  jobs-07, jobs-03, auth-03).
- **F110 (high, fixed by [Serpe-nt/Kage#39](https://github.com/Serpe-nt/Kage/pull/39)):** counters exist from 0 at start, or the alerts and
  panels see a first event; today `increase()` misses every series'
  first value, so `KageWebhookFailing` and `KageBlockRateAboveThreshold`
  fire one event late, and `alerts.test.yml` starts its series where the
  real exposition never does (secrecy-01).
- **F111 (high, fixed by [Serpe-nt/Kage#39](https://github.com/Serpe-nt/Kage/pull/39)):** `KagePoolUnavailable` holds through backoff's
  expiries; today each expiry shows a proxy `degraded` for one scrape and
  the rule's `for: 10m` starts again, so it never fired in 18 minutes
  with every proxy down (secrecy-02).
- **F112 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** a NUL in a string is refused at the API with 422 naming the
  field, not `500 internal` with the body in Postgres' log (api-02,
  secrecy-10).
- **F113 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** `POST /v1/admin/personas/{id}/selftest` reads its body under
  the rules of §19 like the other routes: 408, 413 as a problem, 415,
  400 (api-03).
- **F114 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** the OpenAPI document names every status an operation answers
  (401, 403, 429, 400, 408, 413, 415, 422, 500) and a binary schema for
  `GET /v1/artifacts/{id}` (api-05, docs-02).
- **F115 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** a parse refusal is 422 and names its field and step, a null
  or a wrong type for an enumerated field included (api-06, api-07,
  jobs-08).
- **F116 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** a verdict needs a document to judge, with F86: a successful
  HEAD, a step that captures without the document, a 204, a page whose
  content is in frames and an empty 200 with no type get one outcome at
  every level, and none of them is a block (api-08, jobs-02, policy-08,
  policy-09, extract-07).
- **F117 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** decide what a key with `admin` and `jobs` reads and cancels
  of another key's jobs, write it into §16.3, and put a cancel on the
  audit trail (auth-02).
- **F118 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** a crawl takes links from HTML only (crawl-01).
- **F119 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** `enforce` covers the sitemaps it would ask for: none under a
  disallowed prefix (crawl-05; D46).
- **F120 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** a link answered with a file to save ends the item with one
  request, the reader stays and the tab is not forgotten (crawl-06).
- **F121 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** `/readyz` answers `503 stopping` for as long as the server
  stops, or the runbook and §16.1 say the listener goes at the signal
  (jobs-04, api-16).
- **F122 (fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** a body cut at `max_body_bytes` says so, and the half page is
  neither called complete nor cached (extract-04; §9).
- **F123 (fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** `extract.links` at levels 2 and 3 leaves out, or marks, what
  the browser reports hidden, as the crawl already does (extract-06;
  D48).
- **F124 (fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** a cache hit whose body is gone is a miss and a visit, not
  `cached: true` with `raw_body: null` (extract-08).
- **F125 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** every signature rule has a status or text bound, so a long
  article quoting a vendor's text is not a block (policy-02).
- **F126 (fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** after a breaker's pause level 0 goes on without waiting for
  a browser request, and `kage_breaker_open` is read from the store at
  the scrape (policy-03, secrecy-03).
- **F127 (fixed by the server-store lane):** an empty `domains.yaml`
  changes nothing on a reload, like the two other files (policy-04;
  §17). A reload that reads a document with nothing in it (no node, or
  a null: an empty file, comments and markers alone, `~`, a BOM) is
  refused as an invalid file, with the alert, and the policy in force
  stays; at start such a file is still the built-in defaults, as there
  is no policy in force yet, and while those defaults are in force an
  empty file is no error. `domains: {}` clears every entry.
- **F128 (fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a client that hangs up leaves the queue, and
  `kage_api_requests_in_flight` comes down (sched-02, sched-03).
- **F129 (fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** one backoff cycle per backoff, whatever an operator probes
  (sched-06; §7.3).
- **F130 (fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a page that waits for a persona says `paused`, with its
  reason and until when (sched-08; §8.4).
- **F131 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** a bounded `method` label on the API metrics (secrecy-04).
- **F132 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** every nested key can be overridden alone by the environment
  (cli-01).
- **F133 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** a password in a URL is refused or redacted on every road:
  `kage fetch`, `config check`'s four URL keys, the database URL's
  unknown parameters (cli-03, cli-06, cli-08).
- **F134 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** the API's small conformance items: `created_at` equal in the
  answer and the read-back, `%ff` in a path as a problem, the HTTP
  layer's 431 and 400, 414 for a long target, a body on an endpoint that
  takes none, duplicate keys in a job, `+json` media types,
  `daily_page_budget`'s maximum (api-09 to api-15, auth-01).
- **F135 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** the audit trail's gaps: `/metrics` and `/docs` refusals, and
  a CLI mutation whose audit event fails (auth-04, auth-06).
- **F136 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** what the loaders take and cannot mean: a wildcard CORS
  origin, a wildcard in `private_names`, a TTL over the bound, a preview
  of what is no host name (auth-05, cli-12, extract-11, policy-06).
- **F137 (fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** the CLI and compose edges: a bare relative
  `KAGE_STATIC_LIST_FILE`, `dev-secrets.sh` on a last line with no
  newline, values the check takes that `serve` panics on,
  `egress.direct.engines` outside the mix, `--output` to an unwritable
  path, `--timeout` outside the API's bounds, `null` from the
  environment (cli-04, cli-05, cli-07, cli-09, cli-10, cli-11, cli-13).
- **F138 (decided in [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64): state stays with its origin):** a refused hop's cookie and storage: clean them, or say in
  §19 that they stay with their origin (ssrf-06).
- **F139 (fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** crawl counters: a link no request can be made for is
  `skipped`, and a page that waits is not `fetching` (crawl-07,
  crawl-08).
- **F140 (fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** flow and webhook words: `human` on every action or the spec
  says which, `webhook.deliveries` per attempt or the text says per
  event, a `wait_for` cut by its timeout is no success (jobs-09,
  jobs-10, jobs-11).
- **F141 (the owner's decision of 2026-11-05: a `<main>` is content whatever it holds, fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** is a `<main>` of only a table, a
  list or short paragraphs content? D48 says a page without a candidate
  has none; an ADR, or a sentence in §14 and the runbook (extract-05).
- **F142 (fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** artifacts honour a client's refusal of gzip, and markdown
  escapes what the page says (extract-09, extract-10).
- **F143 (fixed by [Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)):** what a result and a label say of a block or a visit: the
  metrics' `vendor` is who blocked, `referer_strategy: search_engine` is
  refused or the result says typed, a 407 keeps its status (policy-07,
  policy-10, policy-11).
- **F144 (fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** observability's small items: `engine` on the sidecars' event
  loop series, `span_id` in sidecar lines, the sidecar log shape, §20's
  list of families, `RUST_LOG` and `LOG_LEVEL` through compose, a
  redirect target's query at debug (secrecy-06 to secrecy-09,
  secrecy-11, secrecy-12).
- **F145 (fixed by [Serpe-nt/Kage#80](https://github.com/Serpe-nt/Kage/pull/80)):** a document sweep: `block.type` in the block report runbook,
  the coverage-gated crates and packages in `repo.md`, `monthly_cap_gb`,
  the changelog's dates, `docker compose` commands with their file, the
  pacing "that never fetches", D2, D4, D17 and D38 marked as replaced,
  the first-start sizes (docs-01, policy-05, docs-03 to docs-09).
- **F146 (high, fixed by [Serpe-nt/Kage#128](https://github.com/Serpe-nt/Kage/pull/128), after 2.1.0; ADR 0016):** a scripted page a few thousand elements deep cannot
  tie up a Chromium persona: the sidecar hands the document back, or the
  fetch ends with a typed outcome, within a bound; today Chromium's
  sidecar does not answer the navigation of a page whose script nests
  2000 elements, Kage reports `sidecar_error` after about 113 s, and a
  synchronous fetch meets the 180 s wall first, while Firefox returns the
  same page in two seconds (found by the F97 session, 2026-10-31; F103 is
  the same page stopping the sidecar for good, and one bound may serve
  both; the bound is [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)'s, 2026-11-03: where the renderer's stack
  does not hold the page (a container with an 8 MB stack; GitHub's
  runner renders it whole in seconds) the fetch ends typed and the page
  costs one restart of the Chromium sidecar per attempt, and the cure
  is the owner's to choose, measured by that session: a renderer
  stack of 64 MiB in `chrome-affinity.sh`, after which a page can tell
  the persona from a stock Chrome that shows "Aw, Snap!", or a
  `pnpm patch` of patchright-core so that a crashed session throws, a
  change of a fingerprint-critical package in a pull request of its own).
  The owner keeps the bound (2026-11-03): no change of the renderer's
  stack and no patch of patchright-core, so F146 stays a watch item.
  The owner's decision of 2026-12-20: try a cure at run time, the package
  unchanged. [Serpe-nt/Kage#128](https://github.com/Serpe-nt/Kage/pull/128) is that cure, not in 2.1.0: its tests of a
  crash in real Chrome did not pass on GitHub's runner. With it a crashed
  frame fails at once with
  the driver's own error, the engine's own sessions fail what they wait for
  as a tab crashes or closes or the browser ends, and a browser that ended
  is replaced (its ADR 0016); what a crash would still cost is in its
  §10.6: one as a
  tab opens ends `internal`, a flow's wait for an element runs its step's
  budget, and one while printing gives a raw error.
- **F147 (medium, fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** the parse of a page is bounded in time as it is in
  bytes: html5ever's parse grows with the square of the nesting depth
  (5000 elements 31 ms, 20 000 479 ms, 200 000 77 s), so a page under
  `http.max_body_bytes` can hold hours of one blocking thread; a depth or
  a time budget with a typed outcome, and the result saying so (found by
  the F97 session).
- **F148 (medium, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** under `resolve_on_host` the subresource emulation of
  level 1 resolves an asset's name before asking for it, as the redirect
  hops are since F98; today an asset's URL is judged by `check_url`
  alone, like a browser's own requests (found by the F98 session; the
  ground of F57/G1).
- **F149 (medium, fixed by [Serpe-nt/Kage#40](https://github.com/Serpe-nt/Kage/pull/40)):**
  `minimatch` 11.0.1 and `glob` 14.0.2 under the sidecar, by overrides,
  for GHSA-g3hv-75wg-m249 and GHSA-3g3m-2fjr-6pw4 (Dependabot alerts 18
  and 19 of 2026-10-31, both moderate; 2.0.0 and 2.0.1 ship 10.2.6 and
  13.0.6, neither on a request's path). Alert 20, `minimatch` 5.1.9
  under `@redocly/openapi-core` in the API test client, stays: the core
  pins it and calls the module as a function, a shape minimatch 9 and
  later do not export, and its one call is off the advisory's path
  (`docs/versions.md`, the client's table); move it when a release of
  the core without minimatch 5 is within the generator's range.
- **F150 (medium, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** the sidecars' own counters (`sidecar_flows_total`,
  `sidecar_context_opens_total`, `sidecar_browser_recycles_total`, read
  by panels only) exist from zero for the label values known at start,
  as Kage's do since F110; today each is born with its first event, which
  `increase()` never counts (found by the F110 session).
- **F151 (high, fixed by [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50)):** `KagePoolUnavailable` fires when a pool of four or
  more dies whole: the outage guard of §7.3 freezes every proxy's state
  while more than half fail their latest probe, so such a pool stays
  `healthy` by state and the alert cannot fire, a mechanism apart from
  F111's; the guard tells a pool-wide outage from a scrape of failures,
  or the gauge reads the probes' verdicts under the freeze as it does
  through a backoff (found by the F111 session).
- **F152 (medium, fixed by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120), the script only, never run live):** the live http self-test (`tests/live/http-selftest.sh`)
  tries another proxy when one does not open the tunnel, and its report
  says which; today one proxy fails the night: the nightly of 2026-11-02
  ended on "the proxy did not open the tunnel" through one proxy for both
  profiles, a minute after proxy-health read every proxy ok.
- **F153 (medium, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** the nightly's log on GitHub prints the pool's proxy
  hosts and ports at INFO: redact them as the credentials are, since the
  log is public and the proxies are the operator's (seen in the nightly of
  2026-11-02).
- **F154 (high, fixed by [Serpe-nt/Kage#56](https://github.com/Serpe-nt/Kage/pull/56)):** the end-to-end suite ends on a run that spans 00:00
  UTC: today a gate whose field suite (`tests/field/field.sh`) is under
  way at midnight UTC never ends, on the owner's machine and on GitHub's
  runners (the rerun of [Serpe-nt/Kage#39](https://github.com/Serpe-nt/Kage/pull/39) reached the stage at 00:08 UTC on
  2026-11-01 and was cancelled at 01:11; QA round one saw the same
  locally), and `tests/e2e/field.sh` fails at its second site whenever
  that site's wall lands between 00:00 and about 01:11 UTC (the round B
  scheduler session, 2026-11-03); find what the day's turn stalls, give
  the end-to-end sites a window that ends a day on from the run or have
  the runner read a pause past the day after a block as a block past the
  site's day, bound the suite, and say so in the CI runbook; until then
  no gate, rerun or merge whose end-to-end stage runs between 22:00 and
  01:15 UTC.
- **F155 (medium, fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** `GET /v1/jobs/{id}/items` shows the result of an
  item that ended without its page, as `GET /v1/results/{id}` answers
  `200` with what ended it since F109; today the list shows `null`
  (the review of [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)).
- **F156 (low, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a job paused for the pool's return looks again at the
  earliest end of a proxy's backoff, not every minute: today
  `UNREADY_RECHECK` cycles the job through claim and release each
  minute while a backoff can last an hour (F107, the review of
  [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)).
- **F157 (medium, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a cancel ends a crawl's items a dead worker left
  `running`, as it ends a batch's (requeued by the runner) and a flow's
  (`end_flow`) since F109; a crawl's were not looked at (the F109
  session).
- **F158 (low, fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** the doc comment of `GET /v1/results/{id}` says
  `pacing`, `behavior`, `console` and `side_effects` are null where
  spec §16.5 says they are kept with the result (F36): one of the two is
  out of date (the F109 session).
- **F159 (medium, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** an attempt through a proxy nobody listens on fails
  within seconds: in the QA world the forwarder's connect to a stopped
  proxy took 40 s (`proxies.connect_timeout`, or the name lookup of a
  stopped container), and every attempt through a dead proxy costs that
  long before it is `proxy_failed` (the F108 session).
- **F160 (medium, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** level 0 reads the two kinds of page it still reads
  otherwise than levels 2 and 3 (spec §9, F100): a `<meta charset>` past
  the first 1024 bytes, which a browser's tree builder still honours
  while its guess is tentative (Chrome scans on in the head, Firefox
  parses the page again), and an undeclared page in another legacy
  encoding, which Chrome's detector names (Shift_JIS, GBK and others)
  and level 0 reads as windows-1252: a scan on through the head and a
  detector (the review of [Serpe-nt/Kage#43](https://github.com/Serpe-nt/Kage/pull/43)).
- **F161 (low, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** the two known differences of spec §9: a link's query
  written in a legacy encoding is encoded as UTF-8 where a browser uses
  the document's encoding, and the subresource emulation of level 1
  reads an asset's URL from the HTML bytes as UTF-8 (the F100 session).
- **F162 (medium, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a later site of a flow is booked its own server
  errors: today `Planner::complete` records a leg's server errors for the
  first domain only, so a later site's server-error pause never sees
  them, and a flow that ends with no status at a later site is not
  `shown_by` it, so its timeout or server-error courtesy goes to the
  first domain (F101, the review of [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)).
- **F163 (low, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** three nits of F101 and F102: `verdicts::saved_not_shown`
  is used only by tests; `forwarder::Denials` keeps a bounded queue per
  caller and never drops a caller (bounded by the number of personas);
  the robots check of a later `goto` reads `policies().current()` at
  gate time while `course.legs` holds the policy as of `begin` (the
  review of [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)).
- **F164 (low, fixed by [Serpe-nt/Kage#57](https://github.com/Serpe-nt/Kage/pull/57)):** the reading room's hand sometimes does not reach a link
  already in view: in `tests/e2e/crawl.sh` the link on `/leave/` was
  typed instead of clicked (`element_not_reachable` after two attempts,
  `Human.reveal` giving up when a flick no longer moves `scrollY`) in
  two of three gate runs of the round B browser session on the same
  images, and once on GitHub (run 41752925582 on [Serpe-nt/Kage#46](https://github.com/Serpe-nt/Kage/pull/46), the Chromium
  reading room, 2026-11-04); find why a reveal flicks for an element in
  view and what the hand does when the page cannot scroll further (the
  round B browser session, 2026-11-03).
- **F165 (low, fixed by [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)):** the executor's test
  `only_a_proxy_that_failed_the_attempts_own_page_is_blamed` (F108,
  [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)) failed once in a targeted run of the round B browser session
  and passed twenty-five times after: `dead_proxy()` frees a port and
  treats it as one nobody listens on, and a test run beside it may take
  that port; keep the port held, or listen and close every connection at
  once (the round B browser session, 2026-11-03).

The round did not reach level 1 (F30), `https` targets, a replacement
that replaces, real-length timers, two servers on one database, DNS
rebinding, WebRTC, the /24 and ASN rules, or the Grafana, Jaeger and
Collector images; the report says so under "What the round did not
cover". A second QA round ran on 2026-11-03, those gaps first (below).

## QA round two (2026-11-03)

One QA agent per topic, six (`tls`, `pool`, `ssrf`, `timers`, `http`,
`flows`) and a seventh for what they named as not reached, ran against
`main` at `91b7ab2` (2.0.1 with rounds A and B, F96 to F111 fixed) in the
closed fixture world, the gaps of round one first, then a regression sweep
of round one's 111 reproductions, then the edges of what rounds A and B
fixed. The report is `docs/qa/2026-11-03.md` ([Serpe-nt/Kage#46](https://github.com/Serpe-nt/Kage/pull/46)): 32 findings, 9
high, 11 medium, 12 low, none critical, every one reproduced by the
session; the harness and the worlds it built (TLS with a private CA, a
fake provider, five proxies in three /24s and four ASNs, two servers on
one database, DNS rebinding, WebRTC catchers, real-length timers) are
`tests/qa/`. The 28 reproductions of F96 to F111 all end
`NOT-REPRODUCED`; every open item of round one still reproduces but two a
fix took in passing. A DROP rule on the nested Docker and on the
container's own way out held from before the first stack; nothing reached
anyone. Out of reach, and why: level 1 (F30: wreq-util 0.2.0's newest
profiles are Chrome 149 and Firefox 151, the images run 155 and 156, so
no persona can have an http profile until a verified profile exists),
level 0 over `https` and a provider stand-in over `https` (level 0 and the
provider client trust wreq's built-in roots only: F191), persona
exclusivity and seats across two servers (per process by design, ADR
0005), and the timers past a two-hour window. Two of the report's
questions are decided: F57 is critical and goes first; F191 is wanted.

The findings as plan items, in the order of severity (the report's
"Proposed plan items" names the rows):

- **F166 (high, fixed by [Serpe-nt/Kage#51](https://github.com/Serpe-nt/Kage/pull/51)):** a level 0 redirect to another site leaves through that
  site's own plain exit, or is refused with a typed reason; today the hop
  is followed from the first site's exit, so the second site sees
  `kage/<version>` from an address that read it as a person, against
  §25 and D50 (http-02).
- **F167 (high, fixed by [Serpe-nt/Kage#51](https://github.com/Serpe-nt/Kage/pull/51)):** F102 for schemes and for a Firefox meta refresh under
  `direct`: a browser's redirect to `file:`, `data:`, `ftp:` or
  `javascript:` is `ssrf_denied` in both engines, never
  `provider_error`, and a meta refresh to a name the forwarder refuses
  is `ssrf_denied`, never `soft_block` with the browser's own page kept
  and a block booked (ssrf-06, ssrf-02).
- **F168 (high, fixed by [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50)):** the retry after a block keeps §8.2's rule, never the
  blocked persona's /24 and minus two for its ASN while another persona
  is eligible; today each persona's own retry pause decides who is ready
  first and the score only orders the ready (pool-01).
- **F169 (high, fixed by [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50)):** F107 for a pool of four or more: a suspected pool
  outage pauses jobs and answers `no_persona` with `retry_at` as backoff
  does; today the outage guard freezes the counters, no proxy reaches
  `backoff`, and a batch fails `proxy_failed` within half a minute
  (pool-02; with F151).
- **F170 (medium, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** a certificate level 0 refuses, and a site's own
  `407` over `https`, are the site's answer (`connection_failed`), not
  `proxy_failed`: wreq reports a refused handshake as a connect error,
  so `HttpError::Tls` is never produced, the proxies stay blamed and a
  robots file is `robots_unavailable` for a minute instead of an hour
  (tls-01, tls-03).
- **F171 (medium, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** a site's NUL bytes (a UTF-16 `robots.txt`) are read
  or refused as data and cached once, never `500 internal` on every
  fetch of the origin (http-01).
- **F172 (medium, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** level 0 decoding edges: a `<meta charset>` inside an
  inline script is not the page's, an undeclared UTF-8 page reads as the
  browsers read it, a sitemap in a declared legacy encoding is read in it
  (http-06, http-05, http-04).
- **F173 (medium, fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** the markdown of nested quotes and lists grows
  linearly in size and time; today 4000 nested blockquotes make 32 M
  characters in 18 s and 6000 take 105 s on one core (http-07).
- **F174 (medium, the owner's decision of 2026-11-05: refuse a second server at start; ADR 0005 stands and §16.6 stops promising a take-over by another server, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** two servers on one database:
  refused at start, or supported with a lost context closed or the
  attempt retried, never an item `running` with nothing in flight after
  a lease moved; ADR 0005 and §16.6 say different things and one must
  give (pool-03).
- **F175 (medium, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a flow's cancel stops at the step under way, or the
  cancel's documents say a flow cannot be stopped; today the flow runs to
  its last step and the job ends `succeeded` (pool-04).
- **F176 (medium, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** Grafana's trace search by service works on the
  pinned Jaeger: its data source asks the removed v1 search and gets
  `404` (timers-01).
- **F177 (medium, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** a shared exit is judged against live proxies' latest
  probes only; today a proxy that comes back on an address a dead proxy
  once had is `exit_shared_with` that proxy by its stale address and its
  persona is retired for good (timers-04).
- **F178 (low, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** a revalidated page (`304`) has one `status` and the shown
  response's headers in both engines (tls-02).
- **F179 (low, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** robots.txt and percent-encoding: RFC 9309's decoding of
  unreserved characters or Google's matcher, decided and written
  (http-03).
- **F180 (low, fixed by [Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)):** a binary body with no type gets no `extract`, as it gets
  no `raw_body` (http-08).
- **F181 (low, fixed by [Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74)):** the guard's edges, all failing closed today:
  `private_names` with `resolve_on_host` under `direct`, a hop's trailing
  dot, and one outcome for one redirect too many at every level (ssrf-03,
  ssrf-05, ssrf-07).
- **F182 (low, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** no seed in a span event (§20), and
  `kage_api_refusals_total{code="scope_missing"}` counts the 403 it
  names (timers-03, timers-02).
- **F183 (low, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** the Firefox runbook's WebRTC row: Camoufox gathers no
  candidate at all (ssrf-04).
- **F184 (high, fixed by [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)):** a tab a flow's click opens is the flow's and ends with
  it; later steps act on the flow's page or fail; today the persona's
  later clicks and typed text land in the new tab while every step
  reports `ok`, and the tab outlives the flow across other keys'
  requests (flows-02; with F96 and the security review).
- **F185 (high, fixed by [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)):** F105 for `kage selftest browser --persona` and
  `kage persona selftest`: a run that read no page exits non-zero, and
  the hint names options that exist (flows-04).
- **F186 (medium, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a flow's result carries the robots verdict of the
  address it ended on, not the first site's (flows-01).
- **F187 (medium, fixed by [Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)):** a fetch redirected to another site's wall books the
  block to the site that showed it, as a flow does since F101 (flows-03).
- **F188 (high, fixed by [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50)):** a flow's later site keeps its `domain_concurrency`
  against open visits, not only pages in flight: today F101's hold
  counts pages in flight (`site_hold`), and the flow reads the site from
  a second address while a visitor's visit is open (left-01).
- **F189 (high, fixed by [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)):** F108 for Firefox: a proxy's refusal of a target (a
  `403` to its CONNECT) is never the site's `forbidden`; nothing booked,
  no browser page kept, one answer in both engines (left-02).
- **F190 (medium, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** Firefox's result headers are the field lines as
  sent, not split at commas: today `Last-Modified` comes as two values
  (left-03).
- **F191 (medium, the owner's word of 2026-11-04, fixed by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60)):** an operator trust
  anchor for the http path and the provider client (a CA file in the
  configuration, none by default), so that level 0 reaches a site under
  a private CA and the QA world can test level 0 over `https` and a
  provider stand-in over `https`; the self-test's `echo_ca_file` reaches
  the self-test's clients alone today.

The fixes of round C (2026-11-05 and 06, on the owner's standing approval
of 2026-11-05 to merge reviewed, green pull requests) found these; F192
and F193 are fixed already:

- **F192 (high, fixed by [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)):** a
  page that moves itself away (a meta refresh of `0`, a script) while the
  persona's hand reads it to scroll ends where it went, never
  `sidecar_error`: on Firefox the read failed with "Execution context was
  destroyed" and escaped the navigation as a 500 (found on
  [Serpe-nt/Kage#53](https://github.com/Serpe-nt/Kage/pull/53)'s CI in
  `tests/e2e/direct.sh`; a race, in production too).
- **F193 (high, fixed by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59)):** a
  site's plain exit at level 0 is held by the outage guard like a persona's
  proxy (F169): under a suspected outage a level 0 job waits
  (`plain_exit_unavailable` with `retry_at`) instead of meeting dead exits
  (the review of
  [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50)).
- **F194 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** `kage-proxy/src/health/mod.rs` adds a span to a date with
  `+`, which panics on overflow in a library crate: `checked_add_signed` or
  a saturating helper; unreachable since
  [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58) bounds
  `proxies.health.interval` to a day (the round C API session).
- **F195 (medium, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** `KagePoolUnavailable` counts a proxy marked
  `exit_shared_with` as usable (`degraded`) though it carries nothing (the
  round C pool session).
- **F196 (medium, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** tracing-opentelemetry exports every event written
  inside a span as a span event: a guard, so that §20's rule (no seed, path,
  address or token in a span) does not depend on each call site (the round C
  pool session).
- **F197 (low, fixed by [Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74)):** F159's rest: a proxy that drops the SYN still costs
  `forwarder.connect_timeout` (20 s) once before the 15 s of immediate
  refusals (the round C pool session).
- **F198 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** `tests/qa/stack.sh` is mode 100644 in git, and `stack.sh
  fast` calls `"$0"`, which fails when the harness runs it through `bash`
  (the round C pool session).
- **F199 (low):** revisit the Jaeger 2.20.0 pin of
  [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59) (F176) when
  Grafana's Jaeger data source searches through the v3 API
  (grafana/grafana-jaeger-datasource#87), and before Jaeger drops its v1
  trace-by-id (jaegertracing/jaeger#10003). Read on 2026-12-22: the first
  is still open, its pull request (#123) not merged, so the pin stays. The
  second is close: Jaeger's `main` dropped the v1 trace by id on 2026-11-08
  (jaegertracing/jaeger#10048), after 2.23.0, the newest release, so the
  next one has no v1 at all. Look again when the data source's #123 is in a
  release.
- **F200 (medium, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** the guard check's Firefox `script` and `form` roads
  take the whole `timeout_ms` (60 s) before ending `ssrf_denied`, where the
  other roads end in 0.2 to 6 s (the round two browser session).
- **F201 (low, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** a result's `title` comes from the look at the page before
  the behaviour, so a page that moves itself during the dwell keeps its old
  title (F192's path looks again; the general case does not).
- **F202 (medium, fingerprint-critical, a pull request of its own, fixed by [Serpe-nt/Kage#69](https://github.com/Serpe-nt/Kage/pull/69)):** `planTyping`
  holds a key 35 to 160 ms while the next press may come 60 ms later, so a
  doubled letter is pressed again while still held and the X display drops
  the second press (`hello` arrived as `helo` once in Firefox).
- **F203 (low, documented in [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64); the cause upstream is F218):** under Chromium's `inject: window` a tab a page opens gets
  no user-agent override or injection (its first request leaves before the
  driver attaches); the default `inject: none` is unaffected (F184's
  session).
- **F204 (low, fixed by [Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64)):** Chrome names no status for an empty error answer it
  replaced with its own page, so an `https` site's empty `403` is booked on
  Firefox (F189's review) but not on Chrome: take the status from the
  debugger's `Network.responseReceived`, which `DocumentRequests` already
  hears.
- **F205 (low, considered):** relay plain `http://` through a `CONNECT`
  tunnel to the provider, so that a proxy's refusal of a target is always
  certain (F189's consult, option C); a change of how all plain traffic
  leaves.
- **F206 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** `kage-persona`'s test
  `the_manager_follows_the_pool_until_it_is_told_to_stop` asserts the
  directory right after waiting for the store's row; find whether the
  store-then-directory gap can leave a request without the persona of a
  proxy that has one in production, and wait for the directory in the test.
- **F207 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** the `rust` job's `setup-rust` step stalled to the job's
  45-minute timeout once (run 42081090157 on
  [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55)): a timeout
  on the step, and a cache restore that cannot hang.
- **F208 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** the webhook client logs a receiver's refused certificate
  as `connect`; it could tell a refused handshake from a failed connection
  as level 0 does since F170 (the round C http session).
- **F209 (medium, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** F90 at level 0 over `https`: a `304` to the scout drops
  the kept file for an hour; reachable since F191 (the round C http
  session).
- **F210 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** the health probe takes any `407` as the proxy's credential
  refused, also one an `https` echo's own server sent (the round C http
  session).
- **F211 (low, fixed by [Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74)):** a `407` from Kage's own forwarder for a bad persona
  credential carries no caller, so a page whose next connection it refused
  would count as the site's; the forwarder could note such refusals by the
  credential's persona (the round C http session).
- **F212 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** Chrome decodes character references in a `<meta>`
  attribute (`charset=&quot;...`); level 0's scan does not (rare; the round
  C http session).
- **F213 (low, fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** `Fetched::decoded()` is computed twice for a page with the
  subresource emulation on; a cache of the decoded text would spare one
  decode (the round C http session).
- **F214 (low, fixed by [Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58)):** `kage-persona`'s
  archive sweep took a span too long for a date as `now` and so found
  everything due; found and fixed in passing by the round C API session.

---

## QA round three (2026-11-07)

QA round three tested 2.0.4 with round D on `main`: 41 findings in
`docs/qa/2026-11-07.md` and six of the crawl and the classifier in
`docs/qa/2026-11-08.md`, 47 in all, six of them high (flows-01,
flows-02, lock-01, level0-01, browser-06, crawl-02); its sweep of rounds
one and two's 144 scripts found no regression. Rounds E and F fixed them
beside the plan's own items, each finding's `repro.sh` its regression
test:

- level0-01: [Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74).
- flows-01, flows-02:
  [Serpe-nt/Kage#76](https://github.com/Serpe-nt/Kage/pull/76).
- lock-01: [Serpe-nt/Kage#78](https://github.com/Serpe-nt/Kage/pull/78)
  (with [Serpe-nt/Kage#87](https://github.com/Serpe-nt/Kage/pull/87)).
- browser-06, browser-07:
  [Serpe-nt/Kage#82](https://github.com/Serpe-nt/Kage/pull/82).
- crawl-02, class-01, crawl-03, crawl-01:
  [Serpe-nt/Kage#84](https://github.com/Serpe-nt/Kage/pull/84).
- api-01 to api-09, lock-02's metrics:
  [Serpe-nt/Kage#83](https://github.com/Serpe-nt/Kage/pull/83).
- extract-01, extract-02, extract-03, extract-05, ops-02, level0-03,
  level0-04, level0-05, extract-08, level0-06, flows-03, lock-02:
  [Serpe-nt/Kage#86](https://github.com/Serpe-nt/Kage/pull/86).
- bgcalls-02, ops-01, ops-03 (and bgcalls-01 written down):
  [Serpe-nt/Kage#80](https://github.com/Serpe-nt/Kage/pull/80).
- browser-01 to browser-05, extract-04, extract-06, class-02, crawl-04:
  [Serpe-nt/Kage#85](https://github.com/Serpe-nt/Kage/pull/85).
- flows-04, level0-02, extract-07:
  [Serpe-nt/Kage#89](https://github.com/Serpe-nt/Kage/pull/89).

The owner's decisions of 2026-11-08: Chrome's Autofill query (bgcalls-01)
stays, as a stock Chrome makes it, and is written down as T9 of the
security review; F203 and its cause F218 stay documented; force pushes
with a lease are allowed for pull request branches, never `main`.

Rounds D to F and their reviews found these:

- **F215 (fixed by [Serpe-nt/Kage#70](https://github.com/Serpe-nt/Kage/pull/70)):** kage-core's
  `alert` log test failed cargo-mutants' unmutated baseline: with one
  dispatcher alive, tracing-core 0.1.36 caches a callsite's interest from
  the thread that registers it, so a test beside it that raised an alert
  with no subscriber left its scoped subscriber deaf (the test keeps a
  second dispatcher alive). The same race met a robots test in #81's gate,
  fixed the same way.
- **F216 (fixed by [Serpe-nt/Kage#70](https://github.com/Serpe-nt/Kage/pull/70)):** `release.yaml`
  pushed each image with its tags before Trivy scanned it, so the `kage`
  image of v2.0.3, which the scan refused, carried `2.0.3`, `2.0` and
  `latest` unsigned; images go by digest and a `tags` job tags them once
  both are scanned, signed and attested.
- **F217 (fixed on 2026-12-17, the Debian 13.8 base):** `.trivyignore` accepts CVE-2026-76844
  and CVE-2026-85091 in the distroless base's `zlib1g` until 2026-11-21 (the
  `kage` binary never loads `libz.so.1`); move `RUNTIME_IMAGE` to the first
  `cc-debian13` build with Debian's `+deb13u1` and drop both lines, or every
  image scan fails on that day.
- **F218 (low, the owner's decision of 2026-11-08: left documented; since 2.1.0 the engine handles the rejection, F286):** patchright-core
  1.63.0's `CRPage` calls `setRequestInterception(true)` unawaited, so a tab
  closed before its renderer answers rejects unhandled; the cause of F203.
  No `pnpm patch`.
- **F219 (fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73) and [Serpe-nt/Kage#81](https://github.com/Serpe-nt/Kage/pull/81)):** a
  persona cooled on a redirect's target site was not held from the site that
  redirects there; it is now, for a day after the last redirect, and the
  robots.txt scout is never held.
- **F220 (fixed by [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73)):** a
  daily scan of `main`'s images (`image-scan.yaml`), so a new CVE shows
  before a tag rather than at the release.
- **F221 (fixed by [Serpe-nt/Kage#80](https://github.com/Serpe-nt/Kage/pull/80)):** the
  local gate pulls the k6 and observability images before the egress DROP
  rule and captures dropped packets with NFLOG (a nested namespace logs
  nothing with LOG).
- **F222 (low, fingerprint-critical, research):** the 15 to 45 ms uniform
  pause before a key pressed again after its release (F202): measure
  same-key up-to-down gaps of real typists and draw from their shape.
- **F223 (low, fixed by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120)):** tests that lean on wall clocks: F147's deep-page test
  outran the 10 s parse budget under coverage (fixed by #86), the e2e byte
  count compared once after 2 s (fixed in
  [Serpe-nt/Kage#84](https://github.com/Serpe-nt/Kage/pull/84)), and
  kage-api's `a_job_waits_where_it_must…` (paused against failed, seen once
  in a gate) is still open.
- **F224 (low, fixed by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120)):** the `node` CI job ran 35 to 39 minutes against its
  40-minute limit and past it once #72's parity cases landed; it has an hour
  since [Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73). Run
  the browsers once (tests and coverage in one pass) or the parity cases in
  a job of their own.
- **F225 (done, contract 1.13.0):** a download answers no body at levels 2
  and 3 in either engine since #85 (crawl-04); Chrome's download API could
  hand the bytes over over `https`, where it does not hold the file. The
  owner decided that it returns the file. Both browsers save it into the
  driver's own directory, from where the sidecar reads it: one request in
  every case, measured. It is cut at `max_body_bytes`, where the browser
  gives the rest up, and removed when its request is over; the other files
  a page saves have limits of their own (spec §10.2, §10.5).
- **F226 (low, fixed by round G's fix wave, page loads):** Firefox's kept
  body read from `cache2` (browser-05) missed where Firefox writes the
  partition key differently (an IP literal with a non-default port, a
  single-label host, IPv6) and for compression dictionaries (`dcb`/`dcz`):
  such a body was null. Measured on Camoufox 156, only IPv6 was keyed
  otherwise (its colons written `+`, its brackets percent-encoded); the
  port is never part of the site and a single-label host is its own, as
  the engine already keyed them. The engine now keys IPv6 as Firefox does;
  every form has a test with the key and file name Camoufox wrote. A body
  under a compression dictionary stays null, a documented limit: its
  decoding needs the dictionary, and Node's Brotli decoder takes none.
- **F227 (low, fixed by the server-store lane):** `audit_events` has no
  sweep, and since api-04 every limiter refusal of an admin call writes a
  row; the API runbook says how to prune it. `server.audit_retention_days`
  (400, 1 to 3650) is the trail's retention now: the retention job of jobs
  and results deletes older events at start and every
  `artifacts.sweep_interval`, 10 000 rows a statement, and a stop does not
  wait for the rest (spec §17, §19; the API runbook).
- **F228 (medium, fingerprint-critical, fixed by the review of [Serpe-nt/Kage#115](https://github.com/Serpe-nt/Kage/pull/115), measured after 2.1.0):** Camoufox does not compose dead
  keys on the display (it hears `Dead`, then a plain letter), so Firefox
  lends é, ç and the like a key of their own, which a page sees with an
  empty `code`; find why (input method, keymap) and type them as Chrome
  does. Why: `focusmanager.testmode`, which the build turns on, kept the
  focus from GTK's input method; #115's review turned it off and composes
  (spec §10.4). The owner's word was to type them as a person does,
  measured: stock Firefox 156.0.1 and the bare Camoufox build typed into
  with `xdotool` on the German, French and Canadian French layouts, on
  Ubuntu's GTK and the image's Debian one, give the same events, event
  for event, and so does Kage's Firefox: `Dead`, a composition that shows
  the accent, the letter's key as the plain letter that ends it empty, the
  letter inserted as text. Chrome composes the letter in the composition
  (`Process` for both keys; Kage's Chrome, not measured on a Chrome
  nothing drives). The fixture records composition events, and the parity
  suite asserts every key press, composition and input event of each
  composition on the German layout in both engines. Firefox on Windows and macOS stays F272's.
- **F229 (low, fixed after 2.1.0 by the typing lane):** a text with more
  than twelve distinct characters the layout lacks falls back for the rest
  to lending at the press: `"\u0000"` on Chrome and holds of a few
  milliseconds (spec §10.4 says so). Measured before the fix, since #105:
  named in Chrome, but held 0 to 1 ms and 0 to 13 ms after the key before,
  in both engines. Fixed: the text's own keys are lent again while it is
  typed, each to the character needed soonest, from one not needed soon,
  once up for 60 ms, and 60 ms or more before the press; a text that gets
  few keys (another typing holds them) can still wait up to 60 ms out of
  a hold, as lending at the press does where it is left.
  X11 tests and parity cases in both engines, one with dead keys composing
  while keys are lent again.
- **F230 (low, fixed after 2.2.0 by the jobs lane):** L2's acceptance takes
  one lock for every key and checks the key's limits after the planning and
  its DNS lookups; a per-key lock and a cheap check first would refuse a key
  at its limit sooner. Fixed: the limits are looked at as soon as the
  request is read, with the items it asks for, and decided as before under
  a lock that is the key's own. A job that is wrong and over the limits is
  told of the limits first; the same `Idempotency-Key` sent twice at once
  is still one job and a replay.
- **F231 (done):** small sidecar items of #85's review: `wireLines` does not
  check the status line against the status, a Firefox download cut at
  `max_body_bytes` says `truncated` with no `raw_body`, and a
  `kept-heads.json` written before #85 may hold a 304's `Content-Type` until
  the page's next 200. Now a head text of another status is not taken, a cut
  download has its first bytes (F225), and the heads of an older file are
  read without their type.
- **F232 (medium, fixed by [Serpe-nt/Kage#89](https://github.com/Serpe-nt/Kage/pull/89)):** a
  scout chosen inside a request was forgotten after 30 s (`RECHECK`), so a
  robots.txt fetch that took longer let it read the page.
- **F233 (high, fixed by [Serpe-nt/Kage#88](https://github.com/Serpe-nt/Kage/pull/88)):** a
  `type` step that ran out of its budget kept typing after the flow
  returned: a retry on the same context typed beside it, a lent key could be
  cleared under it or a key stay down, and its keys reached the next
  request's tab (#82's review).
- **F234 (low, fixed by [Serpe-nt/Kage#96](https://github.com/Serpe-nt/Kage/pull/96)):** the hand's own mouse work (a reveal's wheel turns and
  pointer moves) can still reach the display after a step whose budget it
  outlived: since F233 only the keys and the keymap watch the step's signal;
  `Human.click`, `reveal` and `play` should take it too (#88's review).
- **F235 (medium, fixed by round G's fix wave, page loads):** on Firefox a
  flow whose click sends the tab to a page that never answers ends `ok`
  with the page from before the click, while Chromium ends `timeout`: the
  caller gets the old page labelled a success and the dead site is never
  paused for Firefox personas (#89's gate and review). The parity case of
  #89 checks the addresses only; it should check the click step's outcome
  in both engines. Now a flow's reads for its result (`assert`, `wait_for`
  an element, the look at whether a matched address loaded, `extract`,
  `screenshot`, `pdf`, the final page) wait on Firefox until the address
  the tab was sent to answers, as Chrome's do, and fail as that address's
  timeout where its time is over; a step that failed otherwise is named
  that timeout by the same rule as on Chrome. What acts on the page is not
  held, so what the site sees does not change; a step after such a read
  acts as late as on Chrome. The parity cases of flows-04, flow-01 and
  sched-01 (#89's two) check the steps' outcomes and the final error in
  both engines. Left: a navigation's capture (`/navigate`) on Firefox is
  still of the page before where that page sent the tab on by itself
  after its `load`; Chrome's hand still waits where Firefox's acts; and
  between an answer and the page Firefox shows (a body that comes slowly)
  a read is still of the page before (F278). Holding until that page is
  shown was tried: it holds a capture while the page it describes fetches
  its data (the review of #119) and stops a young answered load F261 lets
  arrive, so it waits for F278.
- **F236 (low, fixed by the server-store lane):** #89's review: a page that is itself a 5xx and moves on to
  an address that never answers books the error to that address, not the
  site (`shown_by`, `pipeline.rs`; guard with the page's own status);
  `fetching.md` names a `kage domain` command that does not exist; `api.md`
  ("A job that waits") and spec §8.3 do not name `server_errors`; the
  request's `max_body_bytes` description does not say the operator's limit
  caps it. `shown_by` takes the address that never answered only when the
  shown page is not itself a 5xx (test
  `a_page_that_is_itself_a_server_error_is_its_own_sites_though_its_click_went_on`),
  or when it was the flow's own `goto` that failed, which stays the later
  site's (F162);
  `fetching.md` names `policies/domains.yaml` instead; `api.md` and §8.3
  name `server_errors`; the fetch's and a flow job's `max_body_bytes` say
  that `http.max_body_bytes` caps them (OpenAPI regenerated).


## QA round four (2026-11-09)

QA round four tested `main` after rounds D to F in two halves: the core
(`docs/qa/2026-11-09-core.md`, 25 findings on f61fc9e, [Serpe-nt/Kage#94](https://github.com/Serpe-nt/Kage/pull/94)) and the
browsers (`docs/qa/2026-11-09-browsers.md`, 6 findings on 98506e9,
[Serpe-nt/Kage#102](https://github.com/Serpe-nt/Kage/pull/102)). Nine were high by the round's rule (a fix of rounds D to F that
does not hold, or does not reach the road next to it). The sweep of rounds
one to three's scripts (124 core, 59 browsers) found no fixed item back
except browser-07 (typing-01 below). The firewall held: no SYN left the
host but DNS.

Where each finding went:

- sched-01 (high): [Serpe-nt/Kage#95](https://github.com/Serpe-nt/Kage/pull/95).
- lock-01 (high), lock-02, lock-03, lock-04: [Serpe-nt/Kage#98](https://github.com/Serpe-nt/Kage/pull/98).
- guard-03 (high): [Serpe-nt/Kage#92](https://github.com/Serpe-nt/Kage/pull/92).
- pool0-01, pool0-05 (high): [Serpe-nt/Kage#91](https://github.com/Serpe-nt/Kage/pull/91).
- pool0-04 (high): [Serpe-nt/Kage#93](https://github.com/Serpe-nt/Kage/pull/93).
- pool0-02, pool0-03: [Serpe-nt/Kage#99](https://github.com/Serpe-nt/Kage/pull/99).
- api-01 to api-07, guard-01, guard-04, obs-01, sched-02: [Serpe-nt/Kage#97](https://github.com/Serpe-nt/Kage/pull/97).
- input-01 (high): [Serpe-nt/Kage#96](https://github.com/Serpe-nt/Kage/pull/96).
- flow-01 (high): [Serpe-nt/Kage#112](https://github.com/Serpe-nt/Kage/pull/112) (F238).
- typing-01 (high by the rule): [Serpe-nt/Kage#105](https://github.com/Serpe-nt/Kage/pull/105) (F239).
- sched-03, lock-05, guard-02, typing-02, typing-03, typing-04: F240 to
  F245.
- b85-01, b85-02: [Serpe-nt/Kage#106](https://github.com/Serpe-nt/Kage/pull/106).
- After #85 merged, a short pass over its areas (`docs/qa/2026-11-09-browsers-85.md`,
  [Serpe-nt/Kage#104](https://github.com/Serpe-nt/Kage/pull/104)): round three's nine repros hold;
  b85-01 and b85-02 are F256 and F257.

The owner's decisions of 2026-11-09: a key's carried fetches are capped
(`jobs.max_open_carried_per_key`, default 20; security review L2, in
[Serpe-nt/Kage#97](https://github.com/Serpe-nt/Kage/pull/97)); RUSTSEC-2026-0459 (`libsqlite3-sys`, only an entry of
`Cargo.lock`) was accepted until `sqlx` 0.9.1 ([Serpe-nt/Kage#110](https://github.com/Serpe-nt/Kage/pull/110)) fixed it ([Serpe-nt/Kage#100](https://github.com/Serpe-nt/Kage/pull/100)); the planner
pushes #85 with a lease where its session's own push was refused.

Round four's fixes and their reviews found these:

- **F237 (high, fixed by [Serpe-nt/Kage#95](https://github.com/Serpe-nt/Kage/pull/95) and [Serpe-nt/Kage#101](https://github.com/Serpe-nt/Kage/pull/101)):** a flow's timeout behind
  a redirect was booked to the flow's first site (a `goto`) or the
  redirecting site (a click): the sidecar dropped where the redirect sent
  the tab (sched-01). #101 took #95's review: a `back` from a
  pending redirect names nothing, `unanswered_url` is never the shown page,
  only http(s) targets; the driver's back that aborts a pending hop is no
  failure.
- **F238 (high, fixed by [Serpe-nt/Kage#112](https://github.com/Serpe-nt/Kage/pull/112)):** flows-04's fix books a click's unanswered navigation
  only when the click is the flow's last step (flow-01): a later step's
  read waits on the pending navigation (Chrome's `keepFront` reads
  `document.hasFocus()`; patchright's evaluate waits for the commit), hits
  F103's 10 s read limit and marks the renderer stuck. A read that waits on
  a pending navigation is no stuck renderer; the step after it reports the
  unanswered navigation.
- **F239 (high by the rule, fixed by [Serpe-nt/Kage#105](https://github.com/Serpe-nt/Kage/pull/105)):** browser-07's Chrome half
  came back (typing-01): Chrome reads the display's key map at its first key
  and when the display announces a new keyboard, so a key lent after the
  first key was named `"\u0000"`; it depended on what the persona typed
  before. The input now announces a new keyboard after each remap. #105's
  review, left for later: the spec and the Chromium runbook still say a
  character past the twelve spare keys is `"\u0000"` (unmeasured since the
  announcement); send only the narrower `XkbSetMap` (the "restore" is a
  no-op that could widen a range read once at open); cache only a lasting
  "no XKB" as permanent; compare the parity case per letter; say that
  giving keys back announces too.
- **F240 (medium, fixed by [Serpe-nt/Kage#109](https://github.com/Serpe-nt/Kage/pull/109) and [Serpe-nt/Kage#117](https://github.com/Serpe-nt/Kage/pull/117)):** under `domain_concurrency: 1` one page whose retry
  waits for the visit to end holds the whole batch `paused` `no_persona`
  for `scheduler.visit_idle` while the site's visitor is free (sched-03).
- **F241 (low, fixed by [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114)):** a server killed while a page is read and started again at
  once relays the dead server's browser navigation (round three's lock-03,
  now lock-05): refuse a context the forwarder never opened, or close the
  sidecars' contexts before it listens.
- **F242 (low, fixed by [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114)):** an unparseable redirect `Location` is `ssrf_denied` at
  level 0 and in Firefox, `navigation_failed` in Chromium (guard-02): one
  outcome at every level.
- **F243 (medium, fixed by [Serpe-nt/Kage#115](https://github.com/Serpe-nt/Kage/pull/115)):** a persona's keyboard layout follows its language
  only: fr-CA types France's AZERTY (Canadian French is QWERTY), fr-CH and
  it-CH get Swiss German, fr-LU AZERTY (typing-03).
- **F244 (low, fixed by [Serpe-nt/Kage#115](https://github.com/Serpe-nt/Kage/pull/115)):** `\r\n` is typed as two Enters (typing-02); the typo
  neighbour table is German QWERTZ for every layout (typing-04); a lent
  capital is typed without Shift; `^` and the grave accent on the German
  layout are typed on a lent key, not as the dead key and a space; the `select`'s
  arrow keys follow one another with no gap (the browsers report's
  proposals).
- **F245 (low, fixed by [Serpe-nt/Kage#111](https://github.com/Serpe-nt/Kage/pull/111)):** the round's harness: round three's api-09 script says it
  needs a stack that is up; pool-03 and api-08 bring their stacks down; a
  round that sweeps ops-02 and ops-03 pulls the 2.0.2 images before its
  firewall.
- **F246 (low, fixed by [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114)):** under `egress.mode: direct` or a host row, a target with no
  address that answers is `Refused::Unreached`, answered `403` and noted
  nowhere, so the client's `proxy_failed` stands and the host row is
  reported to the pool (#92's review; guard-03's road without a proxy).
- **F247 (low, fixed by [Serpe-nt/Kage#111](https://github.com/Serpe-nt/Kage/pull/111)):** §25 says what happens to the address of a scout the
  operator replaced (it said `kage` at level 0 and may read the site as a
  person afterwards; `replace_scout`'s comment says it reads like anybody),
  as §14 and `levels-and-egress.md` do (the core report; #93's review).
- **F248 (low, fixed by [Serpe-nt/Kage#113](https://github.com/Serpe-nt/Kage/pull/113)):** a session opened before its site had a scout can see its
  persona chosen as the scout later; its fetches there are then `409
  robots.scout`. Avoiding it needs sessions to record their domain (#93's
  review).
- **F249 (low, fixed by [Serpe-nt/Kage#113](https://github.com/Serpe-nt/Kage/pull/113)):** the stop for the lock fences new statements, not
  transactions already under way; ownership predicates on the job writes
  (`worker = $me AND lease_until > now()`) would be the fencing token
  (#98's review).
- **F250 (low, fixed by [Serpe-nt/Kage#109](https://github.com/Serpe-nt/Kage/pull/109)):** `open_carried_of_key` runs on every uncached fetch and
  scans the key's retained jobs; a partial index on `jobs (api_key_id)`
  where the job is a carried one under way would make it cheap (#97's
  review).
- **F251 (low, fixed by [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114)):** the fetch e2e's byte count missed 45 bytes once, exactly a
  proxy's empty `403` to a refused tunnel (#93's CI): a tunnel refusal's
  answer is sometimes not counted.
- **F252 (low, fixed by [Serpe-nt/Kage#115](https://github.com/Serpe-nt/Kage/pull/115) and [Serpe-nt/Kage#116](https://github.com/Serpe-nt/Kage/pull/116)):** #96's review, older than it: `unprepare`'s reset of a key
  to "no symbol" can race a new `prepare` of the same keycode (#88);
  abandoned step work still reads `this.page`/`this.document`, which
  name the next request's tab after `freshPage` (F96's class); Firefox's
  PDF polling loop outlives its step and shares `pdfPath` with the next
  PDF.
- **F253 (low, fixed by [Serpe-nt/Kage#112](https://github.com/Serpe-nt/Kage/pull/112)):** #101: Chrome's back from a pending redirect fails while
  F238 stands (a read after the hand's click waits on the navigation); its
  parity case asserts the failure until F238's fix.
- **F254 (low, documented by [Serpe-nt/Kage#111](https://github.com/Serpe-nt/Kage/pull/111)):** `jobs.max_open_carried_per_key` is counted when a fetch
  is accepted, so a key may hold `max_open_carried_per_key + max_concurrent
  - 1` (23 at the defaults); the documents say so (#97's review).
- **F255 (low, fixed by [Serpe-nt/Kage#116](https://github.com/Serpe-nt/Kage/pull/116)):** a driver step (`human: false`) now gets only the time
  left after its element wait, and a Playwright timeout then names that
  left-over time (`Timeout 37ms exceeded`), not the step's budget; rethrow
  it as the step's own `did not finish within <timeout> ms` (#96's
  follow-up check).
- **F258 (low, fixed by [Serpe-nt/Kage#113](https://github.com/Serpe-nt/Kage/pull/113)):** #98's last check: the stop's 20 s bound has no margin (10 +
  5 + 3 + 2 s), and the "taken" road returns from `main`, where dropping the
  runtime waits for blocking threads with no bound; the 503 covers less than
  everything before the site is asked (a session lookup, the carried count,
  a job's idempotency lookup still answer 500, which is safe); the lock code
  reads the pool's options, which the fence redirects (nothing calls it
  after a fence today).
- **F259 (low, fixed by [Serpe-nt/Kage#109](https://github.com/Serpe-nt/Kage/pull/109)):** `a_key_may_have_so_many_fetches_carried_on_as_jobs_open`
  (#97) fills the cache with a fetch under a 300 ms `sync_wall_time`; on a
  loaded runner that fetch is carried on (`202`, not `200`) and the test
  fails (seen once in #98's CI).
- **F260 (done):** #106's review beyond its blocking point: the click road to
  Chrome's unkept `304` is still `timeout` (straight) or reason `download`
  (behind a redirect); §10.5 should say what the steps after a page-less
  `goto` act on (Chrome stays on the page before, Camoufox shows the
  `304`'s empty page). A link entry's click now arrives at that `304` as at
  a `204`; the sentence came with #106. A flow's click still tells nothing
  of it: the flow stays on the page before.
- **F256 (high by the round's rule, harm low, fixed by [Serpe-nt/Kage#106](https://github.com/Serpe-nt/Kage/pull/106)):** class-02's fix (#85) reaches
  only a typed address: in Chromium a `304` to an address nothing was kept
  for, behind a `302` or as a flow's `goto`, is `provider_error aborted`
  (`final_url` about:blank; the goto `flow_step_failed`), where spec §10.2
  says `ok 304` in both engines (QA round four's pass over #85, b85-01;
  `docs/qa/2026-11-09-browsers-85.md`).
- **F257 (low, fixed by [Serpe-nt/Kage#106](https://github.com/Serpe-nt/Kage/pull/106)):** Chrome's revalidated page (a `304`) over HTTP/1 has its
  header lines sorted by name again: browser-04's order from the wire
  reaches only pages that were not revalidated (b85-02).

---

## Round G (2026-12-18 to 21)

Round G fixed what QA round four had left open, in lanes of one branch
each, every pull request reviewed by a session that had not written it:

- [Serpe-nt/Kage#106](https://github.com/Serpe-nt/Kage/pull/106): F256, F257 and what their reviews found (a flow's page-less
  `goto` carries nothing of the tab).
- [Serpe-nt/Kage#109](https://github.com/Serpe-nt/Kage/pull/109), [Serpe-nt/Kage#117](https://github.com/Serpe-nt/Kage/pull/117): F240, F250, F259.
- [Serpe-nt/Kage#110](https://github.com/Serpe-nt/Kage/pull/110): `sqlx` 0.9.1 and `testcontainers` 0.29.2, for the last two
  accepted advisories.
- [Serpe-nt/Kage#111](https://github.com/Serpe-nt/Kage/pull/111): F245, F247, F254 and F239's documents.
- [Serpe-nt/Kage#112](https://github.com/Serpe-nt/Kage/pull/112): F238 and F253. A tab that waits for its next page is no stuck
  renderer, and a timeout is booked to the address that was silent.
- [Serpe-nt/Kage#113](https://github.com/Serpe-nt/Kage/pull/113): F248, F249, F258.
- [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114): F241, F242, F246, F251.
- [Serpe-nt/Kage#115](https://github.com/Serpe-nt/Kage/pull/115): F243, F244, the code of F239 and F252's race. The owner's
  decision of 2026-12-19 is D54 and ADR 0015: an existing persona gets the
  corrected keyboard at its next context. With it the coverage run became
  a CI job of its own (`node-coverage`): the two runs of the sidecar's
  suite no longer fit the `node` job's 60 minutes.
- [Serpe-nt/Kage#116](https://github.com/Serpe-nt/Kage/pull/116): F255 and the rest of F252. A worn browser is replaced as its
  context is opened, before the cookies go in.
- [Serpe-nt/Kage#118](https://github.com/Serpe-nt/Kage/pull/118): F261. A load that failed or never came ends with its
  request, as by the browser's own Stop button.
- [Serpe-nt/Kage#119](https://github.com/Serpe-nt/Kage/pull/119): F263, and the jobs test of F259 that still failed now and
  then.
- [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120): a pull request's run in about 20 minutes (it took 48) with
  every test still run once: the sidecar's suite in five jobs under
  coverage, the images built once, the end-to-end scripts in four legs
  (F224); the mutants of a pull request's own lines (F58); four tests that
  judged the machine (F223, F274); F152.
- [Serpe-nt/Kage#121](https://github.com/Serpe-nt/Kage/pull/121): F262. A PDF on Firefox is never another request's print.
- [Serpe-nt/Kage#122](https://github.com/Serpe-nt/Kage/pull/122): F264. No key's sessions close a site for every key, and a key
  has at most `sessions.max_open_per_key` (100) open.
- [Serpe-nt/Kage#125](https://github.com/Serpe-nt/Kage/pull/125), [Serpe-nt/Kage#126](https://github.com/Serpe-nt/Kage/pull/126), [Serpe-nt/Kage#127](https://github.com/Serpe-nt/Kage/pull/127): F280, and what the review of #121
  found of a crawl's next PDF. A tab whose site has not answered ends with
  its request, and a flow looks at it and goes back to its page after a
  pause (the owner's decision of 2026-12-20, for both browsers).

[Serpe-nt/Kage#128](https://github.com/Serpe-nt/Kage/pull/128), F146's cure (a page whose renderer crashes ends its own
request only; the engine wraps two private methods of the pinned driver
while it runs, the package unchanged, the owner's decision of 2026-12-20,
its ADR 0016), was still open as round G ended.

lock-05 (F241) was run again on the compose stack after [Serpe-nt/Kage#114](https://github.com/Serpe-nt/Kage/pull/114) merged,
with the commit before it as the control. Before, a killed server's browser
asked the site for the cancelled page after the restart (Chromium 6 of 6
runs while the page loaded; both engines 3 of 3 for a page that navigates
by itself); on `main` no such request was seen in any run. A page that
polls under a persona that is taken up again gets at most one request
through, as §7 says. The server that lost its lock exited after about 12 s
(three runs; the bound is 20 s).

What the round's fixes, reviews and runs found:

- **F261 (medium, fixed by [Serpe-nt/Kage#118](https://github.com/Serpe-nt/Kage/pull/118)):** a load that failed or timed out is asked for again
  after Kage's attempt has ended, by the browser alone, outside pacing,
  breakers and cancels. Chrome reloads its error page after about 1, 5, 30
  and 60 s, then after minutes; after a timeout both engines retry the load
  that is still under way. The tab's load is stopped now once the attempt
  is over; a young one, as a form a flow's last step submitted, is let
  arrive for up to 10 s. The launch switch that turns Chrome's reload off
  works too, but a site that hangs up could tell, flows would end
  differently, and it does not reach the timeouts. What it left is F277.
- **F262 (high, fixed by [Serpe-nt/Kage#121](https://github.com/Serpe-nt/Kage/pull/121) and [Serpe-nt/Kage#127](https://github.com/Serpe-nt/Kage/pull/127)):** in Firefox a page's own `window.print()` writes the file
  Kage's PDFs are read from, and nothing tied a file to the keys that asked
  for it. Measured on local pages: the page of the request before, printing
  itself about 110 ms after the next request was asked, was returned as
  that request's PDF in 6 of 6 runs, and a page that queued several prints
  had its 100 pages returned as the next request's PDF up to 8.5 s later
  (15 of 15). A PDF is now the first file Firefox writes after Kage's own
  print, in a folder of its own per launch, and it is refused where another
  print may have come first; a Firefox that loaded another request's page
  and could still print is replaced first, at about 0.8 to 1 s. A crawl's
  page whose click opened a tab no longer refuses the next PDF (#127). The
  limit that stays: a page's own `window.print()` in the request's own tab
  may come instead of Kage's, which the page itself asked for.
- **F263 (medium, security class, fixed by [Serpe-nt/Kage#119](https://github.com/Serpe-nt/Kage/pull/119)):** a capture can say something of another
  page than its own: the console of every page a flow passed, the requests
  and the challenge of the page that stayed open under an answer with no
  page outside a flow, the words of steps on pages that were not captured
  (#106's reviews). What it left is F278.
- **F264 (medium, fixed by [Serpe-nt/Kage#122](https://github.com/Serpe-nt/Kage/pull/122)):** nothing capped the sessions of one key, so one key's
  sessions could hold every persona that could be a site's scout, for all
  keys (#113's review). A site's scout is chosen before a session takes a
  persona, a last resort takes one from the key with the most sessions, and
  a key has at most `sessions.max_open_per_key` open (`429
  sessions_limited`). What it left is F283.
- **F265 (low, fixed by round G's fix wave, page loads):** where a step
  timed out on one address and the page has just sent the tab to another
  that is still unanswered, the timeout is booked to the second. It needs
  the failed address reported apart from where the tab is (#112's review).
  `unanswered_url` now names the address a step was failed for before
  where the page sent the tab since, as its description already said;
  where the tab still waits is in the final page's error. Kage books the
  timeout to `unanswered_url` as before: no change to the contract or to
  Rust. A field of its own for the address the tab still waits for would
  need a contract version; not done.
- **F266 (done, contract 1.13.0):** a flow's final PDF may be missing though the flow
  succeeded, and only the sidecar's log says why: a field of the result
  that names what is missing and the reason. And an open refused because
  the persona's old browser still closes answers `internal` and costs the
  request an attempt, where `context_busy` would cost none; both change the
  contract (#116's reviews). `missing` of a result names each part it lacks
  with the reason, and such an open answers `context_busy`.
- **F267 (low, fixed by the server-store lane):** the stop for the lock
  always uses the whole 8 s of its first part, because something still
  waits for a database connection (not traced); a `SIGTERM` followed by
  a lost lock is not watched; the lookup of a key and a session's scout
  lookup still answer `500` when the store is gone (#113's reviews, the
  run above). What waited was sqlx's test of an idle connection before
  it is lent, a ping that does not hear the pool's close and, in a cut
  network, waits out `database.connect_timeout` (10 s, measured); the
  store tests a connection itself now, and the fence ends that test at
  once (`kage-store` `fence.rs`). A lock lost while a signal's stop is
  under way makes it a stop for the lock: the fence, a wind-down cut at
  once (`Pipeline::hurry_wind_down`) and the watchdog, its bounds
  counted from the decision (`serve.rs` `finish_the_stop`), until the
  browsers are closed (`close_the_browsers`: the lane's review found the
  lock unwatched there). The key's and a session's scout lookups answer
  `503 unavailable` (`auth.rs`, `sessions.rs`, the shared 503 of every
  keyed operation). Left as it was: a statement already sent on a
  connection in use, which the 8 s bound, and a TCP connect under way at
  the fence, which `database.connect_timeout` bounds.
- **F268 (low, fixed after 2.2.0 by the jobs lane):** of a job's retry that
  waits by itself: a proxy's failure does not end the wait; a crawl whose visitor changes asks once more; a
  counted retry waits with a site whose budget is held; the expired reason
  is the job's and not the item's; the attempt of a writer that lost its
  lease is missing from the metrics; a cached fetch is not counted to a
  key's carried cap (#109's, #113's and #117's reviews). *Fixed: a failure
  at its visitor's proxy, on any site of the job, asks the retry again; a retry goes while its key's
  day is spent, since its page was counted when it was first sent; what an
  item waits for is stored with it (migration 0025) and is what it says at
  the deadline and after the job changed hands; an attempt is counted before
  its record is written. A crawl's retry is asked again once when its
  visitor leaves, not twice: #117 had resolved it, and a test now holds it.
  Left as it is: a fetch the cache answers is not checked against the
  carried cap. It can be carried only when the entry goes away between the
  acceptance and the fetch; it then counts for the key's next fetches as
  any other, and to refuse it in the middle of its wait is what the owner
  ruled out (L2).*
- **F269 (low, documented and guarded by the server-store lane):** an index is created without `CONCURRENTLY` and holds the
  table's writes while the server starts, which matters on a large `jobs`
  (#109's review). `0021_jobs_open_carried_idx` stays as 2.1.0 shipped it
  (changing it would change its checksum, and accepting an old one is a
  precedent not wanted for a low finding). Measured on one million jobs
  (780 MB) in Postgres 17.11: 0.1 s in memory, 0.35 s from an SSD, a write
  to `jobs` waiting until the build ends; `fetching.md` ("Upgrading
  Kage") and `first-start.md` say so, and not to make the index
  beforehand. `kage-store` `migrations.rs`
  (`an_index_on_a_table_in_use_is_built_concurrently`) fails for a
  migration after 0022 that, on a table it did not create (`IF NOT
  EXISTS` does not count), builds an index without `CONCURRENTLY`,
  reindexes without it, or adds a `UNIQUE`, `PRIMARY KEY` or `EXCLUDE`
  constraint without `USING INDEX`; and for one that builds concurrently
  without `-- no-transaction` or next to other statements. 0008, 0010,
  0012, 0013, 0014, 0017 and 0021 are its recorded exceptions, checked to
  be exactly those (an independent review found 0017's constraint).
- **F270 (low, fixed after 2.1.0 by the typing lane):** typing: two presses that both need Shift get no wait for
  Shift's own release; the same key with and without Shift counts as two
  keys; the key intervals are clamped at their bounds and not drawn inside
  them (#115's reviews). Fixed: `Shift` and `AltGr` go down again no
  sooner than 15 ms after they came up, in a text and from one key or
  chord to the next; a key is the same with or without its modifiers, and
  any key two presses share waits for its own release; the key interval
  is drawn inside its bounds as the repeat and the hand's travel are
  (spec §10.4). Unit tests, red without the fix; a parity case in both
  engines, red without the fix in Chrome (Firefox's page heard no Shift
  again under 14 ms for the same persona).
- **F271 (low, fixed by the Firefox windows and focus lane):** Firefox's focus is given once, to the largest window: one
  that is just going takes it along, and a second popup can get it in the
  middle of a step; the half second bounds the search, not the connection
  to the display; the function that must never fail a launch has no test of
  its own (#115's review). The context now knows its open tab's window (the
  one shown at the launch, and the one Juggler opens for each fresh tab) and
  raises it and gives it the focus, not the largest; the largest takes its
  place only where it went, which is logged. Each call is bounded, the
  connection included (`WindowFocus`, engine-core); its tests cover no
  display, no window shown, a window that went and a display that stops
  answering.
- **F272 (low, needs machines we lack):** keyboards not measured on the
  system claimed: the events of composed letters in Firefox on Windows
  (the shape measured is GTK's), Canadian French on a Mac (Microsoft's
  table says nothing of Apple's default), Dutch on `us(intl)`; no input
  method is pinned (`GTK_IM_MODULE`) (#115's reviews).
- **F273 (low, fixed by round G's fix wave, page loads):** a `wait_for` on
  an error page waits out its whole time instead of failing at once;
  outside a flow nothing bounds a read across several navigations (#112's
  reviews, F261's lane). A `wait_for` an element or an address now fails
  at once, `navigation_failed` naming the address the browser could not
  load, where the tab shows the browser's own page (a failed navigation,
  Chrome's page, Firefox's for an error answer with an empty body). A
  read that waits for the tab's next document waits no longer than a
  navigation's own time (its patience's where it has one) or a self-test
  page's, with the capture's reserve past it, across every navigation of
  the page. It took the failure alone for that page at first, which F300
  corrects.
- **F300 (high, fixed before the release that has F273):** in Firefox a
  `wait_for` after a click whose link redirects to an app failed at once
  as `navigation_failed`, though the tab kept its page; Kage booked that as
  a failed connection and tried again. A failed navigation is no proof of
  an error page: Camoufox 156 keeps the page after a redirect to an app,
  `file:`, `about:` or a blocked port, and shows its own 14 to 106 ms after
  the failure otherwise (a refused connection, an unknown name, a redirect
  to `data:` or to an address that cannot be parsed); until then the page
  before still answers. A step, and what reads the page for a result, now
  waits until the tab shows which it is: the document's own address says
  so, which asks nothing of the site. Where no error page comes (0.3 s
  after a failure Firefox is known to keep the page for, 2 s after any
  other) the failure is forgotten. The names alone settle nothing: a typed
  address of an app has the same one, and brings the error page. The final
  page of a flow whose tab shows that page names the failure, also where
  no answer of the page before is left to tell it by.
  **Left:** after a redirect to `mailto:` Firefox's driver reports neither
  an answer nor a failure. By hand the click's step fails by itself after
  about 4 s (13 of 13), and the page answers every read meanwhile (336 of
  336). The driver's own click waited out its time until F573. An address
  opened directly that redirects there still ends as `timeout` after its
  whole time (4 of 4).
- **F274 (low, fixed by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120)):** tests that judge the machine and not the code: the parity
  suite's `intervalSpread` (`parity.ts`, fails when a move has one
  interval, seen once in CI), its stall test (it depends on the second
  key), the live suite's strict dwell floor (`tests/live/check-jobs.mjs`;
  a timer may end a millisecond early, as #113's CI showed for the
  end-to-end one); the parity title that calls Firefox's fresh tab one "of
  the same window" (it is a window of its own).
- **F275 (low, fixed by the CI and harness lane):** small things of the documents and the harness: the
  Firefox runbook's `ro(std)` holds for the systems personas claim, not for
  every persona; its count of changed preferences (23 of 401) was corrected
  by hand, so run the audit script again; `stack.sh fast` and `add-domains`
  can exit 141 after a reload that worked (`head -n 1` under `pipefail`).
  The audit ran again on 2026-12-22, seven times for a Windows claim: 23
  visible every time, of 401 (once 402). `scripts/pref-audit.test.mjs`
  holds the runbook's figures and its list to the table.
- **F276 (low, fixed by round G's fix wave, page loads):** an answered
  page whose body stalls costs its request on Camoufox up to 10 s beyond
  its own time: the driver tells the answer's protocol only once the whole
  body is there, and the read of it waits out the read limit (F103). If the
  body comes within those 10 s the result is still a timeout, and the page
  then loads and may ask the site (#118's and #119's lanes). The protocol
  and a `raw_body` are now waited for until the request's own time is
  over, a quarter of a second more, and never past the read limit; after
  it they are null, and nothing marks the page as one that does not
  answer. The request is over then, and its load, which ran out of its
  time, is stopped with it (F261), before the page can load.
- **F277 (low; in part fixed by round G's fix wave, page loads: a caller
  who leaves a navigation or a self-test is now seen, the server telling
  the engine as it does for a flow, and what the operation leaves loading
  is stopped as it ends):** of a load that outlives its request (#118's reviews):
  Firefox's own tries at a site that hangs up at once go on inside the
  10 s a young load has (8 requests at a site that hangs up after 0.7 s);
  a caller who leaves during a plain navigation or a self-test is not
  seen; a flow that ends on a `back` from Chrome's error page has that
  load cut as Chrome's own retry; where the page before changes only its
  fragment while it is at the stalled load's own address, that load is not
  stopped; a tab Chrome does not close lives until the next operation
  replaces the browser, not only until its own ends, and may open a popup
  within its own flow until then; two tabs of one request that both refuse
  to close take about 12 s, more than the 10 s a flow has for its end;
  Firefox's close of a tab has no bound of its own.
  Firefox's own tries are decided (the owner, 2026-12-21): they stay as a
  real Firefox makes them. The driver reports none of them (they are
  Firefox's restarts of one request), so only a stop of the young load at
  once or a lower retry preference could end them, and either changes
  what a site sees; spec §10.6 says so. Still open, with what the page
  loads lane found: the `back` from Chrome's error page is cut because the
  stop of a load left behind takes any load while the tab shows Chrome's
  page for Chrome's own retry; Chrome's retry asks again for the address
  that failed, so the address of the awaited load would tell the two
  apart. The fragment change ends the wait for an answered page because
  the driver reports a fragment change of the page before as it reports
  the new document's arrival at the same address (`framenavigated`);
  telling them apart needs a look at the document itself (when it was
  made) or a signal the driver does not give. The three points of a tab
  that does not close were not looked at.
- **F278 (low):** of what a result says of other pages (#119's reviews): a
  flow over three pages carries the middle one's requests and console to
  the last; what comes between an answer and its commit needs a signal the
  driver does not give (`timing`'s late `load` on Camoufox too; on
  Firefox a flow's reads for its result are of the page before in that
  while, F235's hold ending at the answer); a step's
  outcome and error text on a page the result does not name; the same
  address typed twice; on Camoufox a page half loaded at its timeout makes
  a request for a PDF throw; the title of a page that moves during the last
  wait for its body; a page that sends itself to a `204` gives the `204`
  and nothing of the page; the driver never names a file's answer, so a
  page that fails there still names the file's site; requests and console
  between a file's answer and a second file or a fragment change; a flow's
  click onto a page that goes to a file before its `load` waits 4 s beyond
  its watch time. Still open: the page loads lane of round G's fix wave
  took none of these points (its scope ended with F235, F265, F273, F276
  and part of F277), and found nothing of them beyond the entry. A point of
  the same kind it left: a navigation's capture (`/navigate`) on Firefox
  is of the page before where that page sent the tab on by itself after
  its `load` (F235's entry): holding that capture as a flow's is held
  would also hold every Firefox navigation until a load its page left
  young is out of time, which F261's stops rest on.
- **F279 (low, fixed by the Firefox windows and focus lane):** Camoufox's window has an inner height of 963 at a
  profile's first start and 913 or 914 after every later one (F262's
  lane). A site that knows the persona could see it once. It was Firefox's
  bar that offers the session before, 50 px above the page, which Firefox
  shows once, on a profile's second start; it is never shown now
  (`browser.startup.couldRestoreSession.count` -1, as Firefox's remote
  agent sets it), and the page area is a stock Firefox's at the window's
  size (85 px of bars) on every start.
- **F280 (medium, fixed by [Serpe-nt/Kage#125](https://github.com/Serpe-nt/Kage/pull/125), [Serpe-nt/Kage#126](https://github.com/Serpe-nt/Kage/pull/126) and [Serpe-nt/Kage#127](https://github.com/Serpe-nt/Kage/pull/127)):** a tab a page opens is known to the driver only once
  its site answers. One whose answer was held back was counted by nothing,
  and it outlived its request in both engines: what F184's fix promises,
  that no tab is left to a later request, was not true of it (the review of
  F262's fix); a flow's clicks and typed text went into it while its steps
  said `ok`. Each engine now hears of such a tab as it opens and closes it
  with its request, and a flow looks at it for 0.7 to 2 s and goes back to
  its page (the owner's decision of 2026-12-20). What a page can notice of
  the look is in §10.5; a window of its own size is F281.
- **F281 (medium, fixed by the Firefox windows and focus lane):** a window of its own size (`window.open` with a `width`
  or a `height`) is not covered by F280's look in Firefox: where its site
  has not answered it keeps the flow's typed text while every step says
  `ok` (0 of 4 and 2 of 6 reached the page), and where it answered it
  sometimes does too (1 of 3 in review, 4 of 4 in the lane). So it is on
  `main` before F280 as well. Chrome puts the page in front again and the
  text arrives (11 of 11). A `refocus()` after `bringToFront()` did not help
  (0 of 10). The parity suite holds it as a known gap on Firefox (#127's
  review). The window opens at the screen's corner above the page's field,
  and with no window manager nothing lowered it: the X focus stayed on the
  page's window, but the click landed in the window above. The context now
  raises the page's window as the persona goes back (F271's `WindowFocus`),
  and the parity case passes in both browsers.
- **F282 (low, what a site sees; fixed by the Firefox focus lane, ADR 0021):** on Firefox the
  flow's page heard one `focus` at the document, with no `blur` before it,
  when the persona came back from an empty tab, no `visibilitychange`, and
  `document.hasFocus()` stayed `true`. A page in a person's Firefox hears
  that it was hidden while another tab was in front (#127's review). The
  owner chose to match real Firefox (2026-12-21). Measured: a stock
  Firefox 156.0.1 that nothing drives tells the page `blur`, then
  `visibilitychange` to `hidden`, and back `visible`, then `focus` at the
  document, the window and the element; Camoufox's driver kept every page
  focused and shown (`overrideHasFocus`, `forceActiveState` in Juggler's
  `main.js`), driven or not. The two statements are taken out of the
  pinned build's `omni.ja` at install (ADR 0021, as ADR 0010 once did),
  the engine runs the changed archive only, and the context's first page
  is a tab the driver opens, so that a page has the focus from its first
  script. With the focus real, a page did not get it back from a window of
  its own size: Camoufox lets such a window's page take the focus, and the
  window before forgets what had it. One statement is added to the driver
  (the owner, 2026-12-22), and the session puts the page in front again,
  three times a go at most, while it has no focus. The page then hears one
  `blur` and one `focus` each of such a window, as a stock Firefox's does
  under a window manager. One that closes as it loads could go untold (up
  to 1 opening in 5 on two processors) until the engine gave each window
  the display's focus as it is shown, as a window manager does, and the
  persona goes back from it once its page has the focus. Chrome still
  tells only the pointer (§10.5).
- **F283 (low; fixed after 2.2.0 by the page-judging lane, but for what is
  accepted below):** of F264's fix (#122's reviews): level 0 fetches queued
  before a site's scout changed leave by the old scout's address; a
  reader's row stays after a turn given back; a caller who leaves while a
  fetch waits for a persona that `still_reads` keeps the page and the
  breaker's trial; a `409` after a wait costs a page of the daily budget;
  an IPv6 address is not put in brackets at `caches.rs:157`; a key that is
  not the heaviest can still shift the odds of the last resort; a persona
  that becomes the scout of a flow's later site keeps that seat; a
  request's own `robots: enforce` at a `report` site can still be
  `robots_no_scout` while sessions hold every persona; a persona whose first
  fetch waits for its turn is no reader yet when a scout is chosen.
  Level 0 that waited came right with F74 (a test holds it). A turn nobody
  used now goes back whole: the persona's page of the day, when it last
  asked, the breaker's trial and the seat on every site of a flow. The
  readers of a site named by an IPv6 address are found. Accepted and
  documented: a `409` after a wait is a page of the key's day; a request's
  own `enforce` takes no persona from a session for its scout.
  Accepted as they are: the odds of the last resort, and the persona whose
  first fetch still waits.
- **F284 (low; fixed by the CI and harness lane, but for the mouse parity
  test, which waits for the lane that has `testing/parity.ts`):** CI's
  leftovers (#120's review): `release.yaml` checks
  the pushed image's layers after the push, which fails safe but needs the
  disk; the mouse parity test passes with one move that has a spread; the
  guard tests miss a job key followed by a comment, `continue-on-error` on
  an end-to-end leg and a `docker save` of the Firefox image in a workflow;
  a rerun after the one-day `images` artifact is gone fails; the Firefox
  image is built five times per run; F152's script tries another pair only
  where a proxy opened no tunnel, not on a timeout; `setup-chrome` depends
  on the runner's apt lists (a `403` from `packages.microsoft.com` failed a
  parity leg in 48 s). 2.1.0 is the first release that runs the new scan
  and the `tags` job; it did, and both passed (run 50866549567). The five
  builds of the Firefox image stay: whatever would hand the image or its
  layers on is a copy that leaves the job, which ADR 0008 rules out
  (`repo.md`). Seen only on GitHub: the fallback for a missing artifact at
  the first rerun after a day, the layer check at the next release. The
  check pulls nothing any more; the SBOM step after it reads the pushed image
  again, and whether that needs the disk is not known.
- **F285 (low):** small things the round met: a flow's `Tab` into Chrome's
  address bar fails a flow whose popup answered (F184's path); a Chrome
  that dies about 190 ms after it started makes `launchPersistentContext`
  wait out its 60 s; a single fetch whose personas have all read their day
  waits its whole wall time and is never told `no_persona` with a
  `retry_at`; the first level 0 fetch under the pool costs a small pool one
  reader; `a_key_is_shown_without_its_secret` fails when the key's random
  id contains `abab` (#123's and #125's lanes). The last three are done
  after 2.2.0 by the page-judging lane: a synchronous fetch is refused
  `no_persona` with its `retry_at` at once when every persona that may take
  it cools or is at its daily cap until after its wall time; the reader a
  small pool loses is documented (ADR 0013: one plain exit avoids it); the
  test's key has a fixed id.
- **F286 (high, security; fixed in 2.1.0 by [Serpe-nt/Kage#125](https://github.com/Serpe-nt/Kage/pull/125), [Serpe-nt/Kage#126](https://github.com/Serpe-nt/Kage/pull/126) and [Serpe-nt/Kage#127](https://github.com/Serpe-nt/Kage/pull/127)):**
  a page could stop the Chromium sidecar, from v1.0.0 to v2.0.4. The page
  opened a tab to an address that never answered. As Kage closed the
  request's context, patchright 1.63.0 rejected a promise it never awaits
  (F218), and Node ended the process. Every request that sidecar held
  failed, and Docker restarted it. The engine now gives that promise a
  handler before the browser opens its first tab, and closes such a tab
  with its request (F280). The finding was kept out of the change list
  until 2.1.0 was out; its release notes describe it.
- **F287 (low, fixed by the Firefox windows and focus lane):** the parity
  test of what the flow's page hears of the look at an empty tab failed now
  and then on Firefox (CI runs 50817348213 and 50817433987, part
  `parity-firefox-2`; 5 of 10 on `main` in the gate's container). Its
  window of 2.8 s was not the cause: Firefox sometimes does not tell the
  pointer's come-back as the page is put in front, and the page hears it
  only as the hand moves for the next step. A stock Firefox 156 does the
  same (8 of 10 looks told it, the keyboard and no driver). The test now
  takes what the page hears up to the type step and accepts the pointer's
  come-back whole or not at all on Firefox (spec §10.5).
- **F288 (low, fixed after 2.1.0):** a unit test of Firefox's prints (F262)
  wanted two readings of one clock to be the same millisecond, and failed
  once on CI ([Serpe-nt/Kage#139](https://github.com/Serpe-nt/Kage/pull/139)). It wants them in order now, within a second.
- **F289 (low, fixed after 2.2.0 by the jobs lane):** a job's page that ends
  `redirect_scout` while no other persona for it is ready makes the job hold every page of that site,
  though only this page has to avoid the scout: `alone` in the pipeline
  looks at the personas that tried the page, and a stop at a redirect
  names none. Pages wait longer; none goes to a wrong persona (found by
  the level 1 lane, 2026-12-22, by reading). *Fixed: a request with an
  attempt that stopped so waits by itself, and the scout it stopped for
  stays kept out of it whatever its later attempts came to.*
- **F290 (low, fixed after 2.2.0):** a page that opens an app's link (`tel:`,
  `zoommtg:`) before its own `load` never gets that `load`, in both engines, so
  the attempt runs to its timeout with the page's status 200 (found by the lane
  of F53's second part, 2026-12-22). It counts as loaded once the browser has
  held still for 3 s.
- **F291 (low, fixed after 2.1.0):** the test of F59 wanted 24 drawn
  dwells to be 24 different milliseconds, which two of them are not in
  about one run of fifty, and failed so on CI. It allows two repeats now.
- **F292 (low, fixed after 2.2.0; what a site sees, the owner decided on
  2026-12-22: "Close it like a person"):** in Firefox a click on
  `<input type=file>` opens the browser's own dialog, which is modal and
  stayed: later clicks and typed text of the flow did not reach the page,
  though the steps said `ok`, nor the page after a navigation in the same tab.
  The persona looks at it, presses Escape and goes on; the page hears `cancel`
  and `focus` as it does of a person. No file is chosen.
- **F293 (low, fixed):** a page that opens a tab at an address longer
  than 8192 characters can break the answer of its flow, as
  `unanswered_url` did until [Serpe-nt/Kage#142](https://github.com/Serpe-nt/Kage/pull/142): `opened_tabs` takes no longer
  one, and `openedTabs()` passed it on as it is. Words that are no address
  stand in its place now, and one too long only with its fragment is named
  without it.
- **F294 (low, fixed by [Serpe-nt/Kage#148](https://github.com/Serpe-nt/Kage/pull/148)):** the tests `cli.rs` and `key_cli.rs` give `kage serve` a
  port that was free a moment before, and do not say so when it is taken
  meanwhile. `proxy_cli.rs` does since [Serpe-nt/Kage#142](https://github.com/Serpe-nt/Kage/pull/142).
- **F295 (low):** what F282's fix leaves on Firefox
  ([Serpe-nt/Kage#139](https://github.com/Serpe-nt/Kage/pull/139)'s
  reviews). A window a page opens 20 to 60 ms before the `p` of a print cost
  the PDF (20 of 169 prints, measured): none came, never a wrong one (F572).
  A text goes on after a window from the first key the page was not given,
  or its step fails (ADR 0021): before, 98 of the 113 keys sent while
  Firefox built a window were lost, and 7 of the 35 sent in the 30 ms before
  that, with the step `ok`. Three things stay. A letter that Firefox gave to
  the new window's own field cannot be taken back: it stands there, and the
  page has it too. The step fails where nobody can tell: an accent among the
  lost keys, an address's or a number's field, a field its page changes or
  selects as it loses the focus or has it again, one that hands the focus on
  as a code's boxes do, a page that wrote itself anew. Two losses are not
  noticed. Where the page moves its focus inside a closed shadow root as the
  window comes, the text is split over two fields (29 of 30). A window
  between two `press` steps closes the open list of a `select`, and the
  `Enter` goes to the closed one (90 of 90): the choice is lost, not the
  key. A `select` step chose right or failed (128 of 128). Letters lost to a
  window open since an earlier step were not seen without an error (0 of
  260). The runbook names the first two.
- **F296 (low, fixed by [Serpe-nt/Kage#143](https://github.com/Serpe-nt/Kage/pull/143)):** a persona's first virtual display was
  given 10 seconds, which a machine that reads its libraries for the first
  time can need; one more is started now, on another number.
- **F297 (closed, the owner's decision of 2026-12-24):** the browsers' half of
  F90. A scout in a browser whose request for `robots.txt` is answered `304`
  with nothing kept does not ask a second time, since the site would see it. It
  stays so. By default nobody asks for the file at all (D46).
- **F298 (fixed; the owner's decision of 2026-12-23):** a Firefox persona's
  window is placed as the pinned Camoufox build can show it, for new
  personas and for stored ones from their next start. The document stays as
  it is.
- **F301 (waits until Kage pins a Camoufox build of Firefox 159):** a matter
  of the pinned build, to be measured again on that one.
- **F302 (the width fixed with F298; the rest waits until Kage pins a
  Camoufox build of Firefox 159):** a window recorded wider than its screen
  gets the screen's width.
- **F303 (fixed for new personas; the owner's decision of 2026-12-23):** a
  card is drawn that fits the processor of a new Firefox persona. Stored
  personas stay as they are.
- **F305 (closed on 2026-12-23, no fault):** a `304` to a request that asked
  for no revalidation. Chrome breaks the load off and Firefox shows an empty
  page; the caller gets `ok` with the site's `304` from both, as spec §10
  says.

The release review of the server (2026-12-22, `66c5aafe` against 2.1.0)
and what came of it, all by [Serpe-nt/Kage#144](https://github.com/Serpe-nt/Kage/pull/144) where it says fixed:

- **F306 (high, fixed):** the `headers` of a crawl's `defaults` went to
  every page the crawl found. A page whose origin is no seed's gets only
  those known to carry no credential.
- **F307 (decided, for after 2.2.0):** at level 0 a redirect to another
  origin took along every header of the caller's but `Cookie` and
  `Authorization`; level 1 takes only those known to carry no credential.
  Asked "Should level 0 also hold back every header that could be a key, as
  level 1 already does?", the owner answered "Yes, hold them back", and on
  2026-12-23, asked about `User-Agent` and `Accept-Language`, "Yes, let both
  follow". So these two and level 1's list go on at level 0, but for a
  caller's `Referer`, which level 0 would send whole. A page of a level-0
  crawl whose origin is no seed's gets the same. Level 1 is unchanged. A
  redirect back to the request's origin has the caller's headers again, as
  `Cookie` and `Authorization` had before.
- **F308 (documented):** the values of a caller's other headers are kept
  readable with the stored request. The runbook says so.
- **rel-01 (high, fixed by [Serpe-nt/Kage#143](https://github.com/Serpe-nt/Kage/pull/143)):** level 1 took a caller's
  `Authorization`.
- **rel-02 (high, fixed):** a Firefox persona's browser was given its http
  jar's copy of its own cookies before every page. It is given only what
  level 1 changed, where it still holds what level 1 went on from
  (migration 0024).
- **F309, F310 and F312 (medium, fixed; the documents in 2.2.0, the rest of
  F310 after it):** the way to 2.2 and back. A sidecar of an older contract
  is named in the log and by `/readyz` (`outdated_sidecars`), and a warm-up
  visit it refuses counts for nothing.
- **F311 (medium, fixed):** an emptied `consent-dialogs.yaml` turned every
  answer off on a reload.
- **F313 (low, fixed in 3.0):** after a redirect to another host the
  consent answer of the host that was asked applied, not the one the other
  site's policy names. The site that shows the dialog counts now (the
  owner, 2026-12-24), a client redirect included: a navigation names the
  answer of every site that has one of its own (contract 2.0.0).
- **F314 (low, fixed after 2.2.0):** the start log and the reload's answer
  did not say how many consent platforms are known.
- **F315 (low, decided on 2026-12-24, fixed with D61):** a Firefox persona stored
  on an older major ends level 1 as `level_unavailable`, though it gains level 1
  once its browser opens. The owner chose to move it to the new major before its
  first request at level 1.
- **F316 (low, fixed after 2.2.0):** the advisory read all waiting items of
  a key at every fetch above level 0. It reads those of the request's sites
  from an index (migration 0029) and sorts none of them. With 100 000
  waiting: 52 ms before and 3.7 ms after when all are on the site that is
  asked, 27 ms and 0.3 ms when they are on others. The query of the key's
  open crawls went on counting their items: F363.
- **F317 (low, fixed after 2.2.0):** a site's scout that a browser led to a
  page of the site could stay its scout after a crash, and in a flow. It
  gives the role up in both cases; of a flow a crash cut off only the way
  of the page it ended on is known (spec §14).
- **F318 (low, fixed after 2.2.0):** five log lines of the server wrote a
  whole address where the origin is promised.
- **F320 (low, fixed after 2.2.0):** a batch or a crawl could notice its
  `deadline` up to five minutes late. The deadline is one of the moments a
  job is woken at, a waiting flow's too.
- **F321 (low, fixed after 2.2.0):** a job past its deadline that nobody
  works (queued behind `jobs.max_running`, or paused) ended only when a
  running job left its place. The claim of cancelled jobs, which no limit
  holds back (F109), takes those past their deadline too (spec §16.6).
- **F322 (low, fixed after 2.2.0):** a single fetch carried on as a job did
  not watch the job's deadline, and could wait up to five minutes past it
  for its persona. It is taken out of the queue at the deadline, as for a
  cancel, and its job ends `expired`; a page under way is finished.
- **F323 (low, fixed after 2.2.0):** a flow whose key was disabled while the
  server was away, after one of its attempts was stored, had its request
  ended without the flow's steps, so that a site one of them names passed
  for one the flow was led to: its page was counted a second time for the
  persona. The request is ended with the plan of the steps, as a cancelled
  flow's is. A flow that cannot be planned any more: F361.

The release review of the browser side (2026-12-22, the same commits):

- **F331 (medium, fixed):** in Firefox a visit that asked for a PDF failed
  where the click that answered a consent dialog also opened a tab.
- **F332 (low, fixed after 2.2.0):** the search for a consent dialog by
  visible text could press a "Decline" that refuses no cookies, in a box
  whose name says `cookie`. A refusal of one word is pressed only where the
  dialog's text says "cookie" and something in it accepts; else the dialog
  is left. The persona may answer another one in view, usually the real
  cookie dialog (the owner, 2026-12-23: "Yes, answer the other"; ADR 0018).
- **F333 (medium, fixed by the Firefox captures lane, after 2.2.0):** a
  full-page screenshot of a page over 32,767 pixels high failed the whole
  visit in Firefox, and the server closed the context (3 of 3 at 40,000
  px). The driver refuses such a picture before it draws anything, by its
  longest side and by its pixels together. The engine then takes the first
  part, of at most 32,767 pixels a side and 48,000,000 in all, and the
  page result says so (`capture_notes`, contract 1.15.0, kept with the
  result, a flow step's with the step's). Where even that fails the page
  comes without a picture and with the reason, and is not put into the
  response cache. Other failures of a capture still end the visit, as
  before: any other error of the driver's first try
  (Chrome that has drawn no frame for 2 s among them), a PDF that could
  not be printed outside a flow's final page, a failing
  `Page.printToPDF`, and an artifact that could not be written.
- **F334 (low, as in 2.1.0, fixed in 2.2.1):** a raw body of more than about
  9 MB in Firefox and 15 MB in Chrome came as null, and nothing said so. In
  Firefox its beginning is read from the browser's cache now. One that is left
  out is in `missing` (F266), and the API's description says when.
- **F335 (closed, no fault):** where a site really breaks a download off,
  Chrome goes on with its page at once. The review's own test proxy had kept
  the connection open. Looking at it found F389 and F390 in Firefox.
- **F336 (low, fixed after 2.2.0):** a flow's step that a closed tab cut
  short counted as the script's failure, and a flow whose steps had all
  succeeded and whose tab closed then ran again. Both end by what went:
  `tab_closed` is not tried again; `browser_ended` is, where no step had
  acted on the page, else it is not (`flow_acted` since F388). In Firefox a
  page can close the flow's tab while it is the first the tab shows; in
  Chrome none of six ways did (both measured).
- **F337 (low, fixed after 2.2.0):** the documents behind the code that the
  report lists, the sidecar's idle time in the runbooks and
  `deploy/.env.example`, and ADR 0016's count of the driver's wrapped
  methods.
- **F338 (low, fixed):** a tab the answer to a consent dialog opens is
  looked at as in a flow (F280), and closed as the persona is back at its
  page.
- **F339 (low, fixed):** where a page goes on to another document on the
  answer, the persona rests on the new document before the first turn of the
  wheel, as on any page.
- **F340 (medium, the documents and the note fixed after 2.2.0, the paper
  for 3.0.0):** a PDF printed by Firefox had a page of the persona's screen
  (1440 by 810 points at 1920 by 1080), where the runbook said A4. Camoufox
  gives the printing device the size of `screen.width` and `screen.height`,
  too, so the paper preferences have no effect. The Firefox captures lane
  corrected the documents, and the result says with every PDF of Firefox that
  `format` and `landscape` were not followed, and `print_background: false`
  where it was asked for (`options_ignored`). The owner chose the paper a new
  Firefox takes for "Save to PDF" (2026-12-24, in place of paper by the
  persona's country, 2026-12-23): US Letter on Windows and macOS for every
  country, by the system's locale on Linux. The browser now starts without the
  two screen keys, reads its display instead, and prints on that paper; the
  note is there only where something else was asked for. Firefox's own header
  and footer (title, address, page number, date) stay, as a person gets them.
- **F345 (medium, fixed by the Firefox captures lane, after 2.2.0):** a page
  whose print styles load an image of their own got no PDF from Firefox
  where the image took a while (3 of 3 at 500 ms): the visit failed and the
  browser was replaced. Firefox makes the print's file only once the image
  came, and the engine judged 20 ms after the page answered. It now waits
  up to 16 s, in a flow no longer than its caller does. It takes no file
  where a document may have printed unheard, before the keys or since: one
  that stopped listening, went without saying that it still did, or does not
  answer, and a tab that went. Where the image never comes the visit
  is kept without the PDF and with the reason (`capture_notes`), and the
  browser is still replaced.
- **F346 (medium, fixed; in 2.2.0 and earlier):** in Firefox the print of a
  tab that was open before could be taken for the PDF of the page asked for.
  While such a print may still come, the PDF is refused now and the browser
  replaced.

After 2.2.0:

- **F347 (medium, fixed after 2.2.0):** a step of the end-to-end suite
  failed by chance and ended `main`'s run on the 2.2.0 commit
  (51305681194). The world of `api.sh` has one Firefox persona, whose tenth
  page of one host fell into a break of its `human` pacing, 643 s long; the
  fetch was answered `202` after 180 s, as it should be. The worlds' default
  is `fast` now (`tests/e2e/policies.sh`), and
  `scripts/e2e-policies.test.mjs` holds the suite to it. No other step was at
  risk; `guard.sh` had been, until 2026-11-05. The list of every script is in
  `docs/runbooks/repo.md`.
- **F351 (done):** in Chrome, after a flow went back from a redirect that
  never answered, the result still named its address (`unanswered_url`). A
  parity test failed over it in CI, on a change that touches no file of the
  sidecars, and passed when it ran again. A caller can meet it. Measured in
  100 runs of that test's flow, half of them with every CPU busy: one busy
  run failed so. The way back came after Chrome had asked for the last hop
  and before the driver told of it: the driver then says that the hop before
  failed, and next tells of the last one as a navigation of its own, with no
  redirect before it. Such a request is known by the chain Chrome's debugger
  saw, and nothing told of the navigation a way back leaves is taken for the
  page that came back.
- **F352 (done):** a flow's `back` with `human: false` failed where the page
  a click asked for had not answered at all, though the browser went back:
  with `net::ERR_ABORTED` in Chrome, and in Firefox too, with
  `NS_BINDING_CANCELLED_OLD_LOAD`. The driver's word for the load that a way
  back breaks off is no failure of the way back now, unless the tab stays. A
  parity case holds both browsers to it, by the driver and by the keys.
- **F353 (done):** a redirect told late counted as the answer of the way
  back, and the flow could then read the page it was leaving. Such a
  redirect was told while the tab went back in 6 of 210 measured runs of the
  old code; the wrong page was seen only in the scripted tests. Fixed with
  F351.
- **F354 (after 2.2.0):** a screenshot of Firefox is drawn from the page as
  it is and changes nothing in it, a blinking text cursor included. The
  parity suite watches a page with fields through every kind of picture.
- **F356 (low, by arithmetic, fixed after 2.2.0):** a navigation's PDF was
  not bounded by its caller's time, as a flow's is: after a slow screenshot,
  a print that waits for its images could pass the server's 25 s of slack.
  It waits for them no longer than 20 s past the navigation's time. A print
  that never begins still has its own 18 s.
- **F357 (low, measured beside F282, fixed after 2.2.0):** in Chrome, a letter
  of a text can be lost while a tab or a window opens, and the step says `ok`.
  With a tab, 10 of 126 texts lost one with F282's fix and 11 of 126 without it;
  with a window, 20 of 126 on both. The letter whose own `keydown` opens a
  window is lost each time (6 of 6). Measured again on its own (599 texts in
  which something opened): 124 lost one letter or two, always the last keys sent
  before the news of the tab, and Kage can tell each time. The owner chose on
  2026-12-23: Kage types on where the page never noticed the lost key, and else
  the step fails, in both browsers.

What the lanes found beside their work (2026-12-23):

- **F358 (low, fixed; in 2.2.0 and earlier):** at
  level 0 a `GET` lost its `Content-Type` at a `303`, and a `POST` that
  became a `GET` kept three of the four headers that describe a body. Both
  levels have one rule now, the one captured for level 1 (F32).
- **F359 (low, fixed; in 2.2.0 and earlier):** loading
  and saving a cookie jar had no limit of its own. The store bounds the wait
  for a connection (`database.connect_timeout`, 10 s) and nothing after it:
  with the table locked, a load still waited after 25 s, and held the lock
  that every client of the http path is made under. A load and a save now
  have 10 s each. Two older faults beside it are fixed too: a jar the
  database could not give ended the attempt `http_client`, which costs a
  retry, and not `store_unavailable` (the fix of #98's review sat where
  that error never comes); and a save that was cancelled lost the mark that
  the jar had changed.
- **F360 (low, fixed; in 2.2.0 and earlier):** a crawl that expired with
  pages left to read ended `succeeded` when none of its items had failed,
  even with no page read, and its webhook said so. It ends `failed`, or
  `partial` when a page succeeded, with `expired: waiting` as its `error`.
- **F361 (low, fixed; in 2.2.0 and earlier):** a flow that could not be
  planned any more when it was ended (its policy refuses it now) ended its
  job, but its request kept no end in the store. The API told the reason all
  the same. The request is ended with the pages its stored steps name, so
  that none is counted twice for the persona. So is the request of a flow
  that is taken up again and refused, with nothing else ending it, and its
  result names the pacing the flow asked for.
- **F362 (low, fixed):** a late or cancelled job whose run failed inside was
  taken up again at once when a place was free, each time. It waits its 30 s
  as any other does.
- **F363 (low, fixed; in 2.2.0 and earlier):** the advisory counted all
  items of each of a key's open crawls at every fetch above level 0: 6 to
  7 ms with 100 000 of them. It takes the crawl's own count: 0.2 ms.
- **F364 (low, fixed after 2.2.0):** the end of a job and its webhook event
  were two writes. Where the server died between them the job had ended and
  its last event was never sent. They are one transaction now.
- **F365 (low, fixed after 2.2.0):** a query that was given up kept its
  connection until Postgres answered. With a table locked and a pool of four,
  three loads of a jar that were given up left every other query waiting.
  Postgres ends a statement of the store's after 30 s now. What is written of
  a site's answer has 10 minutes; a migration, and work whose size nothing
  bounds, has no limit on its run (spec §18).
- **F366 (low, fixed after 2.2.0):** a database that was away altogether could
  still end an attempt `persona_error`, which costs a retry, since the
  persona's route is read before its jar. It is `store_unavailable` now.
- **F367 (low, fixed after 2.2.0):** the cookies a browser hands back have the
  limit of 2,048 characters for a path that an import has. One longer path
  failed the whole export for that host, each time. That cookie is left out
  now, and so is one Firefox lists without a path and sends nowhere.
- **F368 (low, fixed after 2.2.0):** the sidecar contract's pattern of an
  origin took no IPv6 address and no host with `_`: their cookies were never
  handed over between the levels (contract 1.16.0).
- **F370 (low, fixed; cookies are F373):** half a character pair in a line of
  the console made the sidecar's answer unreadable where `console` is
  captured, as one in the document did. The sidecar writes U+FFFD for one in
  every text of a page now, and leaves the answer about an origin's state
  (its cookies) as it was.
- **F372 (medium, measured beside F357, fixed after 2.2.0):** in Chrome, an
  accent typed with two keys (`é`) can leave its sign alone in the field
  (`a´bcd`) where a tab opens just then, and the step says `ok`: 37 of 83 texts
  aimed at that moment. Goes with F357.
- **F373 (low, fixed after 2.2.0):** a script can set a cookie with half
  a character pair in it, which Chrome keeps. Kage could not read the answer
  that hands the host's cookies over then, and none of them moved between
  the browser and the http path. That one cookie is left out now (the owner,
  2026-12-24), and the browser's stands.
- **F374 (medium, fixed after 2.2.0):** a flow that finished ran a second
  time where the server stopped while the flow's steps were written down.
  They end in one write now, and a flow that is over is not run again
  because its result is missing. What stays is F388.
- **F375 (low, fixed after 2.2.0):** a click on a consent dialog that starts
  a download counted as a new page. The hand goes on from where it is now.
- **F376 (low, tests only, fixed after 2.2.0):** two sidecar suites at once in
  one container could pick the same X display, and fail.
- **F377 (low, fixed after 2.2.0):** the configuration took an IPv6 address
  for `forwarder.advertise`, and every start of a browser was refused then.
  The configuration refuses it now.
- **F378 (low, fixed after 2.2.0):** `kage cookies list` and `clear` refused
  an IPv6 address as `--domain`.
- **F379 (low, fixed after 2.2.0):** `GET /v1/policies/domains/{host}`, a
  site's scout and an origin in the configuration refused a host with `_`.
- **F380 (closed, no fault):** the http path's cookies for a host written with
  a dot at its end are not handed to the browser. Browsers take such a host
  for one of its own, and Kage drops the dot from every address it asks for.
- **F381 (low, fixed after 2.2.0):** `response_cache.result_id` had no
  index, so each result the retention deleted read the whole cache: 500
  requests took 10 to 13 s with 500,000 cached entries, and 0.03 s with the
  index (migration 0030).
- **F382 (low, measured beside F357, fixed after 2.2.0):** in Firefox a tab that
  a page opens and that closes itself as it loads can take a letter of a text,
  and the step says `ok`: 14 of 69 texts aimed at that moment. A window does
  not.
- **F383 (low, fixed after 2.2.0):** the request of a flow that was ended
  stayed open for good, with nothing in the log, where the store failed as the
  request, its result or its attempts were read.
- **F384 (low, fixed after 2.2.0):** for a disabled key, where ending the
  flow's request failed, a site that a step names could be counted twice for
  the persona.
- **F385 (low, fixed after 2.2.0):** a flow that failed or was ended in its
  first run had items that did not name its request.
- **F386 (low, fixed after 2.2.0):** two workers that took one attempt up at
  the same moment could both count the page it was led to.
- **F388 (medium, decided on 2026-12-24, fixed with D63):** a flow that has
  already clicked or typed is begun again after a wall, a timeout or a failed
  connection (D42, spec §16.6), where the sidecar's answer broke off, and where
  its server went away while it ran. What it sent is sent twice then. The owner
  chose that such a flow never runs again by itself and ends with a clear
  reason; one that only opened or read pages still does. It changes D42.
- **F389 (medium, fixed after 2.2.0):** in Firefox a visit to a file whose
  download breaks off waited out the request's time and ended as `timeout`,
  not as `navigation_failed`. Before F225 it ended as `aborted` after some
  10 s. A message of Firefox's own stays open, and the driver is not told of
  the end: the sidecar now sees by itself that the file broke off, unless
  another file is under way or an earlier one left its message in the tab.
- **F390 (low, older than F225, fixed after 2.2.0):** a flow's step that
  clicks to such a file failed after some 2.7 s in Firefox, for the same
  reason. The persona closes the message now, after a pause drawn from the
  flow's seed, with Escape, and the flow goes on.
- **F391 (low, fixed after 2.2.0):** the item of a batch or a crawl could end
  although the store failed as its request was ended. The request stayed open
  then, as a flow's did (F383).
- **F393 (low, fixed after 2.2.0):** an item whose page was read and whose
  result was stored, but which could not be written itself, ended as
  `cancelled` or `expired` when its job was cancelled or ran out before its
  next claim. It ends by its result now.
- **F394 (low, fixed after 2.2.0):** the request of a crawl's page that
  failed inside Kage was never ended.
- **F395 (low, by reading, fixed with D63):** where the items of a flow that failed cannot be
  written either, its job is given back, and a flow with no attempt on record
  runs again. It goes with F388.
- **F396 (low, narrow, by reading, fixed for 3.0.0):** a page a persona was led to is counted
  twice where the worker that lost the job counts it after the one that took
  the job over (F386). Not simple: the count is made after the persona was
  given back and is tied to no attempt, and one that is left out by a guess
  could drop a real page. It needs a record of what each attempt counted, or
  the count before the persona is given back.
- **F397 (low, fixed after 2.2.0):** an item of a job that was given back
  could say `expired: waiting` without what it waited for.
- **F398 (low, fixed after 2.2.0):** a flow's save that Postgres cut at its
  limit was tried again, up to four times, and behind a long lock its persona
  was held for some 40 minutes (F365). The persona is given back once its
  bookings are made; the write is tried beside them, so the flow still does not
  run a second time (F374).
- **F399 (low, fixed after 2.2.0):** a cookie of Firefox whose name is not
  written in ASCII was handed to the http path under a wrong name, and one
  the http path had renewed went into Firefox beside the old one. A name in
  Latin-1 stays with the browser.
- **F400 (closed, no fault):** a Firefox that ends as it starts does not
  hold its open, as Chrome did (F285): none of 736 ends by a kill and 216 cut
  after a chosen message of the driver did, the slowest answer after 4.1 s.
  To be measured again when the driver's pin moves (`playwright-core` 1.62.1).
- **F404 (low, fixed after 2.2.0):** `GET /v1/jobs/{id}` could list the event
  of a job's end at a job it showed as not ended: it reads the job first and
  the deliveries later.
- **F405 (low, fixed after 2.2.0):** in Firefox the visit to a page whose
  print loads images (F345) failed where the page or a frame of it had
  written itself anew (`document.open()`), and another browser did no better.
  The page is now kept without its PDF, and `capture_notes` says why. The
  visit still fails where a page before it in the same tab did so, where a
  tab opened and went, and where a document does not answer: another browser
  may do better there.
- **F406 (low, fixed after 2.2.0):** a cancel sent a second time waited for
  the end of the job to be written, and was answered `500 internal` while a
  table was locked. A cancel and the reads of a job and of a result are
  `503 unavailable` when the database cannot answer now.
- **F407 (low, fixed after 2.2.0):** a job's lease is renewed to a time worked
  out before the write. One that waited for a lock longer than the lease was
  over as it was written, and the server's own next claim took the job while
  its pages were under way. A server claims no job it works itself now.
- **F408 (low, fixed after 2.2.0):** the store's 10 connections are shared by
  up to 24 pages at once, so a lock on one table could take them all. The
  writes after a site's answer have a share of the pool now, of which the
  records may take a part only: what paces the next visits does not wait for
  them. The renewals of leases go one at a time.
- **F409 (low, fixed after 2.2.0):** the http path read a `Set-Cookie` written
  in Latin-1 as text, and sent other bytes back. A cookie it cannot send as the
  persona's browser does is left out now, and the log counts them.
- **F410 (low, fixed after 2.2.0):** Chrome lists a cookie without the bytes
  that are no UTF-8, so level 1 got another name and value. Such a cookie stays
  with the browser now.
- **F411 (closed, the owner's decision of 2026-12-24):** a cookie that was
  written into a Firefox profile under a wrong name before F399 stays there
  until it expires. To take it out is something a site can see as well.
- **F413 (low, measured beside F390, fixed after 2.2.0):** after a flow opened
  an app's link (`tel:`, `zoommtg:`), Chrome's question over the page took every
  later click and key, and the steps said `ok`. Such a step fails now and says
  why. In Firefox a `mailto:` link opens the browser's own chooser, and the step
  of the click fails. Kage does not close such a question to go on (the owner's
  decision of 2026-12-24).
- **F414 (low, by reading, fixed after 2.2.0):** the site of an opened tab
  whose address has more than 8192 characters was not counted as read: the
  words in its place (F293) named no site, and the persona could go on as the
  scout of that site's `robots.txt` (D46). The words end on the tab's origin
  now, and Kage counts that site (contract 1.17.0).
- **F415 (low, documents, fixed after 2.2.0):** the descriptions of
  `opened_tabs`, in the sidecar's contract and in the API's, spoke of
  addresses only, not of the words.
- **F416 (medium, fixed after 2.2.0):** where the database cut the write of
  one item, a batch or a crawl stopped at once and dropped its other pages
  under way, whose sites were asked again when the job went on. They are
  finished first now.
- **F417 (accepted):** a crawl whose key was disabled ends a page it had read
  as `succeeded` without taking its links: nobody reads on for that key.
- **F418 (accepted, documented after 2.2.0):** an item can be `cancelled` while
  its result says `expired`, where the cancel came between two claims. No page
  is lost or asked for twice, and an item that went by its result could end a
  cancelled job `failed` or `partial`.
- **F419 (low, fixed after 2.2.0):** a crawl could be shown as `running` with
  `crawl.ended` set, for the moment between two writes.
- **F420 (low, fixed after 2.2.0):** the lists of jobs, the artifacts, the
  sessions and the admin reads answered `500 internal` when the database could
  not answer now. Every `GET` under `/v1` is `503 unavailable` then (F406).
- **F421 (low, measured beside F357; decided on 2026-12-24, fixed):** Chrome
  drops the mouse on a new document until its first paint, or for about half a
  second. A flow's click or `press` on a page that shows nothing yet can fall
  into that time: it is lost and the step says `ok`. A step is to wait until the
  page has painted something, 2 s at most.
- **F422 (low, fixed after 2.2.0; seen in tests):** a start that failed before
  its browser was open did not give back a paused site's trial, nor the
  persona's page of that day, and held a seat on the site. All three go back
  now; the attempt still counts as failed and spends a retry. Camoufox did not
  start in 3 of 161 cases of one full run: the machine could start no process
  for a while, most likely since all containers share some 32,000 process
  numbers (not proven).
- **F426 (low, measured beside F421, fixed after 2.2.0):** a click on an element
  one pixel high can land one pixel below it, and the step says `ok` (16 of 36).
- **F427 (low, fixed after 2.2.0):** a job whose runner panicked kept its
  lease, so nobody could claim it until a restart. The lease ends with the
  runner now, and a fetch that is carried on as a job with whoever waits for
  it.
- **F428 (low, measured beside F409, fixed):** Chrome lists a cookie's `Path` without
  the bytes that are no UTF-8, so level 1 sends it to more pages than Chrome.
- **F429 (low, fixed after 2.2.0):** for `Set-Cookie: x` Firefox sends `x=`
  and level 1 sent `x`; Firefox drops `=x`, which level 1 kept. Level 1 reads
  such a header as its persona's browser does now, Chrome's refusals included.
- **F430 (low, fixed after 2.2.0):** Chrome drops a cookie with a tab in its
  value, and level 1 kept it.
- **F432 (low, fixed after 2.2.0):** a database that went away just after a
  flow's attempt was stored took what the attempt says of its persona with it:
  a wall's cooldown, the breaker's block, the pages of other sites. That is
  tried again for 40 s now, whatever becomes of the attempt's own write.
- **F434 (medium, fixed after 2.2.0):** a job whose runner was lost each time
  was claimed again after every lease until its deadline (7 days), and asked for
  its open pages again each time. After five lost workers in a row, with none of
  its items ended in between, it is ended: what is left fails with `worker_lost`
  (migration 0031).
- **F435 (low, fixed after 2.2.0):** a flow's result was lost though its attempt
  was stored, where the bookings after it failed for good. It is kept now, and
  the log says what was lost.
- **F436 (accepted):** after a panic of a job's runner the browser finishes the
  step it is in, so the next claim can ask for the same page meanwhile.
- **F437 (accepted):** where the server stops while the database is away, a flow
  that ends just before `jobs.wind_down` is over can still be at its bookings.
  Its job waits for its lease then.
- **F439 (low, by reading, fixed after 2.2.0):** an attempt at level 1 whose
  proxy cannot be used does not give its turn back, as one at levels 2 and 3
  does since F422. It does now.
- **F440 (low, by reading, fixed after 2.2.0):** a paused site's trial that is
  given back after more than `scheduler.breaker_trial_timeout` can release a
  later request's. A trial is given back by the request that holds it only.
- **F441 (accepted):** `read_today` of the API counts an attempt whose browser
  never opened. An exact count needs a stored column, and it serves an advisory
  only.
- **F442 (low, tests only, fixed after 2.2.0):** where a browser could not
  start, the sidecar's test run never ended: the clean-up failed before it
  stopped the fixture site, and vitest waited for the output that the site
  still held. The site ends with the process that started it now.
- **F443 (low, fixed after 2.2.0):** Firefox's window to choose a file in
  stayed over the page that a visit's own click led to, and the visit's later
  clicks and wheel were lost. A visit closes it as a flow does (F292).
- **F304 (low, fixed after 2.2.0):** an answer of the sidecar of more than 128
  MiB was taken for a failure of the sidecar and tried again twice, with a
  flow's clicks. It ends after one attempt as `answer_too_large` now.
- **F444 (tests only, fixed after 2.2.0):** the `node` job of the pull requests
  reached its limit on a slow runner. The print suite, half of it, is a part of
  its own. It reached it again on 2026-12-26, every test passed; the sessions'
  suite is a part of its own since.
- **F445 (medium, fixed for 3.0.0):** the PDF of a page could be that of a
  frame that wrote itself anew and printed itself, where the page's own print
  waited for an image and the frame's file landed first. In 2.2.0 and earlier
  too. The pinned browser gives a print of its own shortcut, which only Kage
  presses, a file of another name (the owner's word of 2026-12-24, ADR 0021).
  What only told one print from another is gone with it: the listener in
  every document, the end of the processes before, and the refusals of F262,
  F345, F346 and F405. What is left: one print at a time, and the open
  document says that it was printed (spec §10.5).
- **F446 (documents, fixed after 2.2.0):** what an upgrade from 2.2 and the way
  back need, found by a rehearsal with work under way.
- **F447 (low, fixed after 2.2.0):** a persona's cookies had one order in its
  browser and another at level 1. They keep one now, in both directions
  (migration 0032, contract 1.18.0).
- **F448 (low, fixed after 2.2.0):** level 0 and level 1 took a cookie named
  `__Http-` or `__Host-Http-` without `Secure` and `HttpOnly`, which both
  browsers refuse.
- **F449 (medium, fixed after 2.2.0):** a job that kills its server takes a
  worker from every job beside it, so sound ones would have reached F434's limit
  with it. A job on its last chance is worked before any other and never beside
  one that lost a worker too.
- **F450 (low, fixed after 2.2.0):** an attempt at level 1 whose proxy refused
  the login was booked as if its site had been asked.
- **F451 (low, fixed after 2.2.0):** two servers could each send a trial to one
  paused site at the same moment.
- **F454 (low, fixed after 2.2.0):** level 0 and level 1 skipped a no-break
  space around a cookie's attributes, which both browsers take for a character.
- **F455 (low, by reading, fixed for 3.0.0):** a page whose server goes away between its attempt
  and its result is fetched once more, though its end was final. For flows it is
  asked before.
- **F456 (medium, fixed after 2.2.0):** a page whose fetch panics inside Kage
  was asked for again every half minute until the job's deadline. It ends as
  `internal` after one try, and its job goes on.
- **F457 (accepted, documented after 2.2.0):** F434 counts by job, so in a large
  batch a page that kills the server can cost about as many restarts as other
  items still end. The log names the job each time.
- **F458 (tests only, fixed after 2.2.0):** one test of Firefox's prints
  (`held?isolated&leave`) reached its limit of 180 s now and then: the page was
  gone before its print began.
- **F459 (low, fixed after 2.2.0):** an attempt whose proxy could not be
  connected to, or that ran in a browser, was still booked to the site though
  nothing had reached it.
- **F460 (low, fixed after 2.2.0):** a request whose trial could not be booked
  did not leave and still counted as a page of the persona's day.
- **F461 (accepted):** a flow that takes one paused site's trial and finds the
  next site's taken gives the first back a moment later. A request in that
  moment waits for up to `scheduler.breaker_trial_timeout`.
- **F462 (accepted):** a turn that is refused or dropped keeps its place in the
  planner's pacing memory, which costs a short extra wait.
- **F463 (low, by reading, fixed after 2.2.1):** a print that waits in vain for
  an image leaves the page without its PDF only after 10 s of waiting. What it
  waited before its keys did not count, so with less than 10 s left the whole
  visit failed. It counts now.
- **F464 (low, by reading, fixed after 2.2.1):** `missing` said `timeout` of a
  raw body that was left out at once where the picture and the PDF then took
  long. It says so only where the body did not come in time.
- **F465 (tests only, fixed after 2.2.0):** Firefox gives up a silent connection
  when the machine's network changes, as when a container starts beside it, and
  two parity tests waited for a silent page. Kage stopped nothing it should not.
- **F466 (low, by reading, fixed after 2.2.0):** one job row that could not be
  read back failed the whole claim, and the sound jobs claimed with it waited
  for their lease and counted a lost worker. The others are worked now, and the
  log names the row.
- **F467 (accepted):** a claim reads and sorts all open jobs since F449. To be
  measured where somebody keeps tens of thousands open.
- **F468 (low, by reading, fixed after 2.2.0):** a sitemap that was put off was
  charged to the key's day again at each try. Its request goes on now, counted
  once.
- **F471 (low, by reading, fixed after 2.2.0):** a stored `robots.txt` of an
  older version that could not be parsed kept its origin from being read until
  its row was deleted. It is asked for again now.
- **F472 (accepted):** a cancelled job that lost five workers can be ended
  beside one on its last chance.
- **F474 (low, fixed after 2.2.0):** Chrome's question whether to open an app
  (F413) went unnoticed where a frame of the page had opened the link. Such a
  link counts as the page's own does.
- **F475 (tests only, fixed after 2.2.0):** a test of a crawl's retry took for
  granted that both visitors were on the site when the page failed. On a slow
  machine the retry found a free seat, and the crawl ended where the test waits
  for its pause.
- **F476 (low, by reading, fixed before it was released):** where Firefox's
  message of a broken download (F390) stayed over the page of a visit that
  answered a consent dialog, the whole visit failed. It goes on behind it now.
- **F477 (low, fixed after 2.2.0):** a visit never closed that message, and its
  later clicks and wheel were lost. It closes it as a flow does (F390).
- **F478 (tests only, fixed after 2.2.0):** the suites with real browsers left
  their temporary folders behind, four to five gigabytes after one part on
  Firefox. They remove them as they end.
- **F479 (low, fixed after 2.2.0):** a step of a flow lost a millisecond of its
  time now and then to a look at the clock, and a test that names the time
  failed. A host that watches no input takes none of it.
- **F480 (low, by reading, open):** Firefox's message of a broken download
  (F390) that an earlier visit of the tab left is not closed by the next one,
  as no file stands still then.
- **F481 (tests only, fixed after 2.2.0):** a test of Firefox's prints allowed
  4,801 ms and got 4,801.03. It asks for about 200 ms less than the whole time
  now.
- **F482 (accepted):** since F459, a tunnel its browser has closed counts as
  open until the proxy closes it or `forwarder.idle_timeout` (10 min) ends it.
  After a proxy vanishes in the middle of a visit, that persona's browser pages
  count as before for that long.
- **F483 (accepted):** a request refused because another holds a paused site's
  trial is written as a page and taken back in a second write. Where the
  database's answer to a commit is lost, the page and the trial stay booked.
- **F484 (accepted):** where the sidecar cannot stop Chrome's own reload of a
  failed page, which it logs, a request can follow an attempt whose turn was
  given back.
- **F485 (accepted):** a page over plain `http` whose proxy failed counts, at
  every level: nothing there shows for certain how far it went.
- **F488 (low, fixed):** `kage proxy health` probes a proxy with
  one configured profile, `chrome_149`, where the server probes as the
  persona behind it. The command is to do the same, and to use
  `proxies.health.profile` only where no persona lives or its browser has no
  http path, as Chrome 155 has none.
- **F489 (low, fixed):** level 1 asked for a page's stylesheets and
  scripts otherwise than Firefox: the same `Priority` for all, no request of
  CORS for a module or `crossorigin`, so that a visitor's cookie went to
  another host of the site, no `modulepreload`, and another place of `Referer`
  after a redirect. Held against six recordings of the pinned browser. It
  concerns `http.fetch_subresources` only, which is off by default.
- **F490 (low, fixed):** a sitemap's name is checked like a
  page's before it is asked for.
- **F491 (low, by reading, fixed):** a sitemap that was put off
  and whose address is then refused left its request open in the database, as
  one that finds no scout did, and one that waits as its crawl is cancelled or
  expires. The request ends with the reason now.
- **F492 (low, fixed):** a sitemap whose fetch the server's stop cut
  off is asked for again under a new request, and the old one stayed open in the
  database. It ends as `interrupted` now, before the site is asked again.
- **F493 (low, fixed):** level 1 gave every request of a
  connection the HTTP/2 weight of a navigation (42). The pinned Firefox gives
  22 to stylesheets, scripts, the icon and `fetch()`, and 42, 32 or 12 by
  `fetchpriority` and preload (recorded with F489). The HTTP library takes one
  weight for each connection; with a patch of Kage's (ADR 0022, amendment) a
  request carries its own.
- **F494 (low, fixed):** the request of a sitemap stayed open in the
  database in three rarer cases: the server is killed during the file's first
  fetch, since the crawl has not written down which request it is; the crawl
  ends while the file waits, because its key was disabled or it lost its
  workers; and the fetch fails inside Kage, for example by a panic. It ends in
  each of them now: as `interrupted`, with the crawl's reason, as `internal`.
- **F495 (low, measured, fixed with D65):** the time zones Kage reckoned with
  were of 2025 (`chrono-tz` 0.10.4, data 2025b), and 15 zones are kept
  otherwise by now: western and central Canada keeps its summer time all year
  since November 2026. The hours a persona of such a zone is awake were an
  hour off. The browsers have zones of their own. `jiff` brings the data of
  2026f (ADR 0028); `the_time_zone_data_is_the_one_that_was_chosen` in
  `kage-core` holds its version and Vancouver's time in December 2026.
- **F496 (low, measured, open, not for 3.0.0):** on Chrome, a page whose click
  opens a tab or a window hears nothing of it. One that nobody drives hears
  `blur`, that it is hidden, that it is visible, and `focus`. A first change
  was measured beside such a Chrome and left out: the page then heard `focus`
  without a `blur`, now and then while it was still hidden, which
  contradicts itself.
- **F497 (low, by reading, fixed):** a worker that stalls can write
  the row of any request of a job after the next one to take the job has ended
  the open ones, and that row stays open. A request begins only while its job
  is held now.
- **F498 (low, by reading, fixed):** the result of a request and
  its end were two transactions. A kill between them left the request open.
  They are one write now.
- **F499 (low, by reading, fixed):** a crawl that ended as a whole
  still showed the sitemaps it never read as `waiting`. They are `not_read`.
- **F500 (low, by reading, fixed):** a sitemap that was put off
  and then killed during its first fetch went on with its old request, and its
  two visits counted as one page. It counts anew now, even where its site was
  not asked yet, as a file asked for the first time does. Accepted: where two
  writes in a row fail, one page too many is counted.
- **F501 (low, by reading, fixed):** the request of a page that a
  flow captured stayed open where the server was killed before the page's
  result was written. It is stored as one that has ended now.
- **F502 (low, by reading, fixed):** `crawl.ended` stayed null for
  a crawl that could not go on, after its job had ended. It is `failed` now.
- **F503 (accepted):** a request that a database outage kept from ending says
  `interrupted` afterwards, whatever its fetch brought. Accepted with it:
  purging a key while its flow stores a capture deletes that capture's
  request; `crawl.fetching` can stay at one or more for a crawl that was
  killed while it read and then ended; and a worker that stalls with a sitemap
  that was put off can ask its site once more.
- **F504 (low, seen once in CI, fixed):** a runner heard that its
  server stops only from the task that renews its job's lease, and that task
  hears nothing while a renewal is with the database. A page or a sitemap that
  the stop had cut came back to a runner that still went on, which asked for it
  again. In `kage serve` the scheduler refuses that, except while it is giving
  out turns as the signal comes. The runner hears the stop itself now, as the
  signal comes and before anything is cut, and the worker begins no claim after
  it. Left as it is: a turn that was given as the signal came is still used, and
  a page or a flow of a job that the scheduler sends back just then can wait a
  minute after the restart.
- **F505 (low, measured, nothing changed):** a page's first script now and
  then reads the outer window of Kage's Chrome as 0 by 0 at 0, 0, and the right
  values some milliseconds later. A stock Chrome that nothing drives says the
  same, under two window managers, in a Wayland session and on a bare display:
  Chrome's page may run before it is told where its window is. No page can tell
  Kage by it. Over many visits one could: where a site answered late, a used tab
  read it on 18 of 45 pages in Kage and on 7 of 106 in the stock one. Kage's
  switches alone do part of that: a stock Chrome with all of them read it on 125 of 400
  such pages, without the three that choose how it draws (`--use-gl`,
  `--use-angle`, `--ignore-gpu-blocklist`) on 54, and with none on 53. WebGL
  needs them where there is no graphics card, so they stay.
- **F506 (medium, measured, fixed):** in Kage's Chrome a popup opened as large as
  the work area whatever size its page asked for, and `moveTo` moved nothing.
  Chrome gives `--window-size` and `--window-position` to every window it opens:
  a stock Chrome with the two switches does the same, and without them it opens
  a popup as asked. The window's place is in the profile now, where Chrome keeps
  it itself. Left as it is: with no window manager a popup has no title bar, so
  its page can be at the very top of the work area (`screenY` 32), where GNOME's
  and Xfce's window managers put it 24 to 37 pixels lower.
- **F507 (low, measured, open):** a page that opened a window in Kage's Chrome
  and looked at it at once read an outer size of 0 by 0, every time (24 of 24),
  where a Chrome that nothing drives says the size (0 of 24). The driver has
  Chrome hold a new window until it has prepared it, and lets it go before the
  window's page was told its place. A fix that held the window until its page
  had answered (5 to 60 ms) is not in: a visit whose click on a link also
  opened such a window then typed the address in place of following the link,
  in 64 of 96 runs, and in none of 96 without it.
- **F512 (high, seen in the QA round, fixed):** in Chrome a persona that filled
  a form a second time typed a text into the wrong field, and the step said
  `ok`. Chrome's own list of earlier entries opened over the next field, took
  the click meant for it and filled in what had been typed before, whoever the
  caller was. The setting is off in the profile now, as Camoufox has it.
- **F508 (medium, measured, fixed):** a declared list's file that was cut to
  nothing counted as no list. A command then had no provider, and `kage proxy
  retire`, new in 3.0.0, offered every live proxy with its persona as a former
  provider's; with `--confirm` they ended for good. A server that started on
  such a file never read it again. A file the operator names is a declared list
  now, whatever is in it: nothing is retired on an empty one's word, the start
  and `kage config check` say that it names no proxy, and the next sync reads
  it again. An empty variable is still not set.
- **F509 (medium, measured, fixed):** a declared list saved with a byte order
  mark got a first proxy with the mark in its host. The real one was missing
  from the list from then on, and was retired with its persona after three
  syncs. In the YAML form the mark, a comment above `proxies:` or a `---` made
  the list one of lines, refused with "the port is not a number". All three
  are read now. Beside it, low: a comment behind an entry was part of its
  password. It is refused, since a password may hold a `#`.
- **F510 (low, by reading, fixed):** without a provider and with every proxy
  retired, the server started nothing that looks after personas. Those of the
  retired proxies stayed active and their profiles were kept, though `kage
  proxy retire` says that a server ends them as it starts. It runs as long as a
  persona is to be ended or a profile to be deleted now. Until then the API
  answers as it does for a provider whose list is empty.
- **F511 (low, by reading, fixed):** the refusal of a setting repeated the text
  it was given, against F133: a missing space in `kage.yaml` makes a whole
  section one text. A refusal of the configuration or of a policy file now
  says the key and the kind of what was found and expected, never the value;
  so do the checks after it, which name an entry of a list by its place. And
  a section of the file that is none was dropped without a word where a
  variable sets one of its keys: it is refused.
- **F513 (medium, seen in the QA round, fixed):** a caller's `Cookie` or
  `Authorization` was stored readable when its name had white space around
  it, or when it stood in a batch's `defaults.headers`. Names are now taken
  as written or refused, and a batch's defaults are checked by themselves.
- **F514 (medium, measured, fixed):** a fetch of a session that outlasted its wall
  time was written down as a job of no session. As long as the server that had
  accepted it held it, the session's persona made it; whoever took the job up
  after a wait or a restart sent any persona, without the session's cookies, and
  also once the session had ended. The job's spec names the session now, as a
  batch's does.
- **F515 (high, seen in the QA round, fixed):** a persona whose Chromium
  sidecar's container was replaced with its browser open never opened its
  browser again: Chrome's lock in the profile named the former container,
  and Chrome ended with 21. A plain stop left the lock as well, since the
  driver closed the browser at the signal and killed it at the server's own
  close. The server alone answers the signals now, and Chrome's wrapper
  holds a lock of the kernel's beside the profile while the browser runs and
  clears what one that is gone left. With it: a stop waited for the visits
  under way, and up to 72 s for the connections they were answered on, until
  Docker killed the sidecar after 10 s. It ends and answers them now, and
  has 45 s.
- **F516 (medium, measured, fixed):** a page whose connection ended half way
  was `ok` with half its content in Firefox, and in Chrome `timeout` after
  the request's whole time. Firefox shows what came as if it were whole, and
  of an answer short of its `Content-Length` its driver even says that it
  ended well. Chrome fails the request but never fires `load`. Both are
  `navigation_failed` now, soon after the connection ended. A head that
  broke off gave an empty page in Firefox, and in Chrome over plain `http`:
  the bytes that came are held against the head the browser read. Left as it
  is: Chrome takes a page that an HTTP/2 server ends short of its stated
  length for whole.
- **F517 (medium, seen in the QA round, fixed):** a proxy that takes the
  connection and never answers the `CONNECT` is told by the forwarder after
  20 s, and the client of levels 0 and 1 gave up after 15 s: the attempt was
  the site's `timeout`, and the pool was not told, so the proxy was probed
  only when it was due. `http.connect_timeout` is 25 s by default, and a
  configuration in which it is not longer than `forwarder.connect_timeout`
  is refused. An attempt whose whole time is shorter than the forwarder's
  limit still ends `timeout`, and so does a plain `http://` page; F569 is
  what became of those.
- **F518 (medium, fixed):** the pages a flow captured counted towards the key's day
  when the count was read from the database (after a restart or two idle minutes)
  and not while it was held in memory. A flow is one page of the day, as the runbook
  said. Beside it, by reading: a server whose job had been taken over stored a
  flow's captures before the first write that its lease guards. It asks for the
  lease first now. The store leaves out requests whose spec names a flow and a
  step.
- **F519 (medium, fixed):** a disabled key only stopped authenticating. Its running
  jobs went on, a paused one kept its place until its time came, and a queued one
  waited behind `jobs.max_running`. The worker looks at the key with each renewal
  of the lease and stops the job as a cancel does; the claims take a job of a
  disabled key as they take a cancelled one. One that is paused because its last run
  failed inside still waits its half a minute.
- **F520 (medium, seen in the QA round, fixed), the crawl's half:** the
  unique index of a crawl's frontier held the address itself, and an index
  entry holds 2704 bytes at most. It is over the SHA-256 of the address now.
- **F520 (medium, fixed), the cancel's half:** a crawl whose frontier the
  database refuses was given back for half a minute again and again, and its
  cancel was never carried out. Once such a try has failed, a crawl that is
  cancelled or past its deadline ends as it stands in the store. The first cancel of
  a job also ends the half a minute it waits after such a failure; a second failure
  brings it back, so that no job is claimed over and over.
- **F521 (medium, seen in the QA round, fixed):** a status of 600 to 999, or
  U+0000 in a page's JSON-LD, XHR body or console, failed the write of the
  record. The status checks go to 999, and the store replaces the character
  in every document it writes.
- **F522 (medium, measured, fixed):** the write that counts a page before it leaves
  (the daily cap, the trial of a breaker) failed the page when the database held it
  up. Nothing had been asked of the site. A job's page waits a minute as for any
  other reason to wait; a synchronous fetch is refused with the reason `store`.
- **F523 (medium, measured, fixed):** a server that took over the job of one that
  stood still met that one's browsers, which are open under other parameters, and
  used up its pages' attempts on `context_conflict`: 11 of 12 pages. Such an attempt
  counts against nothing, and the page waits a minute longer each time, ten at
  most, until the browser is closed. A synchronous fetch waits as before.
- **F524 (medium, seen in the QA round, fixed):** a flow's job cancelled
  while its browser started left a browser in the sidecar that Kage did not
  know. After three of them every other persona of that engine was refused
  `context_limit`, until the sidecar's idle limit six minutes later. A
  context is opened and closed in a task of its own now, which books how it
  ended. With it: a caller that hung up while its context closed left the
  place taken until that persona's next use.
- **F525 (medium, seen in the QA round, fixed):** of two browsers that
  started at once on an engine whose places were all kept by idle personas,
  one was refused `context_limit`, 10 of 10. Kage counted a context once it
  was open, the sidecar from the moment it was asked. A start has its place
  now as soon as it is found, and the second one makes room of its own.
- **F534 (low, seen in the QA round, fixed):** `kage proxy retire` counted
  only the sites whose own plain exit a proxy is, so one that is a site's
  level 0 exit as its scout's showed 0. The sites whose scout its persona is
  are counted beside them.
- **F535 (low, seen in the QA round, fixed):** levels 0 and 1 read a
  `Location` that is no UTF-8 with replacement characters and asked for an
  address the site does not have. Each byte past ASCII is now
  percent-encoded as it came, for a page's redirect and an asset's. Beside
  it, documented: a plain `http://` request whose proxy ended the connection
  without an answer is `connection_failed` at levels 0 and 1, and the pool
  is not told.
- **F536 (low, fixed):** a carried fetch with a caller's credential was put off like
  any job's page, and the next claim ended it `interrupted`, though no server had
  stopped. The credential is stored nowhere (D50), so nobody could go on with it: it
  ends at once with the reason it would have waited for. `results.visit` keeps
  `retry_at` for it, and with it for every other result.
- **F537 (low, fixed):** where a persona that is ready may read a site only hours
  later, a job was told that moment, though another persona's proxy was to be back
  in minutes. That one counts now. One of whom nobody knows when it is back (a
  warm-up, a failed self-test) still does not, so that the job says until when it
  waits (F130).
- **F538 (low, fixed):** a visitor on the last page of its burst counted as gone, so
  a job sent another persona to the site beside it. With one seat on the domain it
  could not happen.
- **F539 (low, fixed):** a persona whose proxy failed a moment ago is set aside for
  another one that can start, and one that is asleep counted as such: a page woke
  it for a single failed connection.
- **F540 (low, seen in the QA round, fixed):** a mistake in the YAML form of
  a declared list, or in the sources of a list at a URL, was answered with
  the description of the whole form, though the runbook promises the entry;
  and a list file that cannot be read was said not to parse. The refusal
  names the entry and the key, or the line, and never a value or an unknown
  key. The alert says which of the two it was. The runbook says that a file
  mounted alone is written into and not replaced: after `sed -i` the
  container goes on reading the old one.
- **F511, the rest (low, seen in the QA round, fixed):** a secret written
  into the variable that names its file was repeated as the path that cannot
  be read. The refusal names the variable and the reason.
- **F547 (low, seen in the QA round, documented):** the main content leaves
  out `role="alert"` as Firefox's reader view does. The spec and `api.md`
  say so.
- **F548 (seen in the QA round, documented):** a page's `confirm` is
  answered no and its `prompt` with nothing, and no document said so. A step
  that answers them otherwise is not part of 3.0.0.
- **F549 (low, by reading, fixed):** a page whose wait was over lost its reason
  when it was given to the scheduler again, and a server that stopped then put it
  back with none: at the job's deadline it said `expired: waiting`. It is put back
  with the reason now. After a kill it still has none. With it, in the documents:
  `plain_exit_unavailable` is a reason a job is paused for; a wait that is known
  to end within five minutes leaves the job `running`; and a crawl that is
  cancelled has an item for a page it had taken up and not asked for yet.
- **F550 (low, seen in the QA round, fixed):** level 1 of a Firefox persona
  read `Expires` by RFC 6265 and kept cookies that Firefox ends. It has a
  reader of its own for Firefox now; Chrome personas and level 0 keep the
  RFC's, without its refusal of years before 1601.
- **F551 (low, seen in the QA round, a limit):** a host's own cookies and
  its domain's reach the browser in two parts when another host of the
  domain is opened first. Spec 6.4 says so.
- **F552 (low, seen in the QA round, fixed):** an attempt without an answer
  was stored with `total_ms` 0. The pipeline now fills in the time from its
  start to its end.
- **F554 (seen in the QA round, documented):** the documents said that a PDF
  of a Firefox persona always has a note. It has one where paper,
  orientation or backgrounds are not what was asked for.
- **F526 (medium, seen in the QA round, fixed):** a step could say `ok`
  though its element was covered, out of sight or had moved. The hand now
  looks at what shows of it before it moves and before it presses.
- **F527 (medium, seen in the QA round, fixed):** an element in the page but
  not displayed yet failed its step after 0.35 s. It is now waited for until
  the step's time is over.
- **F528 (medium, seen in the QA round, fixed):** a `select` counted its
  arrow keys over every option and never looked at what was chosen. It
  counts what an open list stops at, clicks the option itself in a list box
  (beside the scroll bar that Firefox draws over it), fails before it acts
  for an option that is disabled or hidden, and fails where the select has
  another option afterwards. A choice the page heard counts, also where the
  page then sets the select back or draws it again.
- **F529 (medium, seen in the QA round, fixed):** a `type` into a read-only
  field, or into no field, said `ok` and the text was lost. The step looks
  where the keys go after its click and gives the page two seconds to change
  that. Where the element is only the frame of a field, the hand clicks the
  field in it. A field that holds a text gets the new one in its place (the
  owner's decision): the hand selects the old one with Ctrl+A, a Firefox
  persona with a Mac with Cmd+A, and types, or presses `Backspace` for an
  empty `text`. The step fails where the page does not let the text be
  selected.
- **F530 (low-medium, seen in the QA round, fixed):** a flow's `scroll` to a
  place above did nothing and said `ok`, and so did one on a page that
  scrolls in a box; a box under the resting pointer ended a scrolling early.
  The hand turns the wheel either way, over the box the page is read in, and
  takes the pointer off what took the wheel after a flick that moved
  nothing. A visit still only scrolls down. With `human: false` a scroll
  goes all the way in Firefox too, where one turn of the wheel moves such a
  box by no more than its own height.
- **F531 (medium, seen in the QA round, fixed):** in Chrome a named tab used
  again took the flow's input, `ok`. The flow's page is now put in front
  before every acting step and every press while it has a tab open, and keys
  it did not hear fail the step.
- **F532 (low, seen in the QA round, fixed):** a field that refused a typo's
  wrong key lost a right letter to the `Backspace`. The hand looks whether
  the field changed, and takes back only what is there.
- **F533 (medium, seen in the QA round, fixed):** in Firefox a tab whose
  site answered late stayed in front of the flow's page after the persona
  went back to it once, and the step ended after about four seconds. The
  page had been put in front while Firefox was still changing to a tab, and
  was left shown and without the focus. The persona looks at every tab the
  page opened for the moment it looks at an empty one (F280: 0.7 to 2 s, of
  the flow's seed; the owner's decision), in both browsers, and Firefox puts
  the page in front only once it has hidden it for the tab. A tab that stays
  all the same is gone back from again, 0.6 to 1.5 s after each look, until
  the step's time is over. A visit, which has no step, goes back once.
- **F541 (low-medium, seen in the QA round, fixed):** a `type` or a `press`
  said `ok` though the browser had ended: the display takes the keys all the
  same. The step asks for that at its end.
- **F542 (medium, measured, fixed):** `network_idle` went by the driver's
  word, which is said once per document and stands from then on, so a wait
  ended while requests ran. The session counts the running requests itself
  (`running-requests.ts`); idle is none for 500 ms from the start of the
  wait.
- **F543 (low, measured, fixed):** Chrome tells no end of a `no-store`
  answer to a `fetch` the page never reads, so the wait ran out of time.
  Such an answer counts for 5 s at most, which the API's text says; a read
  one that takes longer is cut there too.
- **F544 (low-medium, seen in the QA round, fixed):** a date or a time was
  typed from the part of the field the click met. The hand clicks the first
  part, and the step fails where the field does not hold the value. The
  window Chrome opens for a colour is shut with `Escape` before the next
  step that acts on an element.
- **F545 (low, seen in the QA round, fixed):** a click on a disabled button
  said `ok`. A `click`, a `type` and a `select` wait until the control takes
  a press, then fail with `<selector> is disabled`. A `hover` does not wait.
- **F546 (low, seen in the QA round, fixed):** Chrome called a file
  `download` whose name has a letter outside ASCII, where Firefox has
  `résumé.bin`. `LANG` named a locale the image does not have, so the C
  library fell back to ASCII. Chrome's start script now gives it a UTF-8
  locale of that name. The character type is set without a language, since a
  Thai locale would bring an input method of its own. With it: the documents
  said that `file_name` is null where the site names none; it is the last
  part of the address, or the browser's own name.
- **F553 (low, seen in the QA round, fixed):** a tab a flow's page opened
  that closed itself before the step ended was in no step's `opened_tabs`:
  the list was read from the tabs still open. A tab is noted as the browser
  reports it. One that closed before it had an address is not named, and a
  step names a hundred at most, as the contract bounds the list. With it,
  the error of a failed step names no time spent at a tab or a window where
  there was none; that a clock's tick counted as such a time was F575.
- **F555 (low, seen in the QA round, fixed):** a `press` on a page whose
  stylesheet was on its way said `ok` and the page heard no key, in both
  browsers. No key is pressed before the page has painted, loaded or drawn a
  frame, for as long as the step has time; then the step fails and says so.
  In Chrome the wait had ended after 2 s (F421), Firefox had none.
- **F556 (low, found by reading in the QA round, fixed):** an open answered
  `context_busy` counted as `failed`, though nothing was opened and nothing
  failed. It counts as `refused` now. The place that a self-test kept when
  its caller hung up during the close went with F524.
- **F557 (low, seen in the QA round, fixed):** the capture of a flow's step
  that ran out of time went on: its file was written though nobody would
  fetch it, and it could say of the flow's last page that its documents were
  cut. It stops at the next look at the page.
- **F558 (low, seen in the QA round, fixed):** nothing made the sidecar
  contract's version move when the contract changed, and Kage knows its
  sidecars by that version alone. `just contract-check` asks the releases
  and fails when one has another document of the same version.
- **F559 (closed, no fault):** each start of Chrome leaves a 4 MB
  `BrowserMetrics-*.pma` in the profile, and Chrome deletes them all about 5
  s into its next run.
- **F560 (low-medium, seen in the QA round, fixed):** a context left open by
  a killed server was reused by the next one at another address, and its
  browser went on asking for the forwarder at the old one. The sidecar looks
  up the proxy's name at every open (2 s at most) and replaces the browser,
  the way a worn one goes, when none of the addresses it was started with is
  left.
- **F561 (low, seen in the QA round, fixed):** a request refused beside a
  trial chosen in the same pass was told no moment. It is told the end of
  the trial's time now, for the site itself and for a flow's later sites.
- **F562 (low, seen in the QA round, fixed):** a cache hit's XHR responses
  named the first visit's artifacts, because the code expected a list where
  the stored value is an object. They name the hit's own rows now. With it,
  the documents on a job's artifacts (they go after
  `artifacts.retention_days`, before the job where it runs longer), a
  purge's files and its counts.
- **F563 (low, found by reading in the QA round, fixed):** `regenerate`
  retired the old persona first, so a failed call left the proxy with none
  until a later sweep could generate one. The new persona is generated first
  now.
- **F564 (low, found beside F529, fixed):** a Firefox persona with a Mac
  printed with Ctrl+P. It prints with Cmd+P.
- **F565 (medium, seen in the QA round, fixed):** Chrome's driver gives a
  page as text already read, and the server read it again in the page's own
  encoding. The engine now asks Chrome for the bytes as sent; where there
  are none, a byte order mark says the text is UTF-8.
- **F566 (medium, seen in the QA round, fixed):** the sidecar's text decoder
  dropped a UTF-8 byte order mark, so the artifact was three bytes short and
  a page with no declared encoding, or a wrong one, was garbled in
  `raw_body`.
- **F567 (low, seen in the QA round, fixed):** levels 0 and 1 chose another
  encoding than both browsers for two `Content-Type` lines, an unknown
  `charset` before a known one, and HTML with only an XML declaration. They
  now decide as the browsers do. The rest of a preflight's or a redirect's
  answer is read for at most a second, so a body that never ends no longer
  keeps the next request from being sent. The stored artifact's type and a
  sitemap's encoding, which also took the first `Content-Type` line, now go
  by the same one.
- **F568 (low, seen in the QA round, fixed):** a list that is not believed
  did not end a proxy's row of missed syncs; a `Retry-After` given as a date
  was taken for 60 s; `kage proxy list --sync` synced the idle pool in
  direct mode. A replacement without an answer is still given up after 5
  minutes; the runbook says so and what follows.
- **F569 (low-medium, seen in the QA round, fixed):** what was left of F517:
  an attempt whose time was up before the forwarder gave a silent proxy up
  ended as the site's `timeout`, and the pool was not told. The pool is told
  now. The attempt is `proxy_failed` only where the proxy had not taken the
  connection: a proxy that took it may wait for a silent site, and
  `proxy_failed` sets the persona aside for five minutes.
- **F570 (low, by reading, fixed):** the redirect check of a flow's page
  began at the address the page was read at, behind its redirects, and
  counted the way back to the first as one more. It begins at the first
  address that redirected. The address a page had at last, where no redirect
  led to it, is judged and no longer counted.
- **F571 (low, by reading, fixed):** no test noticed if a refused page kept
  `download` or `missing`; one does now. Files that a sidecar wrote and Kage
  never took stayed for good; the retention job removes them after an hour.
- **F572 (medium, measured, fixed):** a window or a tab that came as the
  keys of a print went out took the `p`: 25 of 32 prints had no PDF, and the
  browser printed nothing more. The `p` is kept back where a window came
  since the page had the keys. Where one took it, which the browser's own
  count of the page's keys says, the keys go out once more 1.5 s later. 32
  of 32 have their PDF, and so they do with the second press alone.
- **F573 (low, measured, fixed):** in Firefox a click with `human: false` on
  a link redirected to `mailto:` waited out its time (16 of 16). It ends
  once the tab waits for that navigation no more and the page was given the
  click.
- **F574 (low, found by reading while fixing F563, fixed):** an admin call
  was dropped when its caller hung up or after `server.request_timeout`. A
  persona retired halfway kept its sessions and http cookies, and the trail
  had no event or only the `408`. The call and its event run in a task of
  their own now.
- **F575 (low, seen in the QA round, fixed):** the error of a failed step
  could name a millisecond spent at a tab or a window that never was. It
  names one only where there was one.
- **F576 (low, found beside F529, fixed):** a Firefox persona with a Mac
  went back with Alt and the left arrow. It presses Cmd+[ where its layout
  has the bracket without another key; limit: with a layout that has not,
  such as the German one, it goes back as before.
- **F580 (medium, seen in the QA round, fixed):** after a Chrome that did
  not end by itself, "Restore pages?" lay over the page's top right at every
  later start and took the clicks there. `--hide-crash-restore-bubble` joins
  Kage's switches (D53, ADR 0014).
- **F585 (high, seen in the QA round, fixed):** Chrome's offer to translate
  a page opened by itself over the top right of a page in another language
  than the persona's and took every click and text there, while the step
  said `ok`. The profile's `translate.enabled` is off now, the setting a
  person has.
- **F612 (low, by reading, new with F516, fixed):** a whole but empty page
  over HTTP/1 with neither a length nor chunks was `navigation_failed` in
  Firefox where its head repeated a line (two `Set-Cookie`, two `Vary`),
  instead of being judged as an empty page: `soft_block` for HTML, `ok` for
  other types such as `text/plain`. Firefox tells the two lines as one, and
  the head was counted too short. A head without the space after a colon
  failed too, and in both browsers one whose lines end with a bare line
  feed. The page fails now only where as many bytes are missing as a break
  leaves out, and not where the way the head is written explains the number.
  Left as it is: a head that broke off inside a header's name is an empty
  page in Firefox, which leaves that line out.
- **F618 (low-medium, seen in the QA round, new with F538, fixed):** whether
  a visitor on its break was still on a page was asked of the persona and
  not of the site, so a synchronous request waited for an attempt on another
  site. The same held for the seats of a flow's later site, before F538 too.
- **F619 (low, seen in the QA round, new with F539, fixed):** a persona
  whose proxy had failed was not set aside for healthy sleepers where it
  slept itself. Sleepers are left out only while a suspect that is awake
  could start before its five minutes end.
- **F621 (low-medium, by reading, new with F516, fixed):** at levels 2 and 3
  an `https` `4xx` other than `403` and `429` whose body broke off was `ok`
  with its status, no content and no word why. The rule for the site's empty
  error answer took it, as nothing of such a page is read. It is
  `navigation_failed` now. The other way round, an empty error answer that a
  click led to was said to have broken off in Chrome; it is told as an empty
  one again. Left as it is: Firefox looks for the last chunk of a `2xx`
  only, so an answer in chunks of any other status that ends without it is
  the page as far as it came.
- **F622 (low-medium, by reading, new with F516, fixed):** a visit
  redirected to a page that broke off gave the address asked for as
  `final_url`, beside the other page's status and head, and between two
  sites the first was held to have failed. The address is the answer's now.
  A flow's was right before.
- **F578 (medium, seen in the QA round, fixed):** Chrome draws at most
  16,384 pixels a side and says nothing where a page is larger. The engine
  asks for the first part only, 16,383 for a WebP and 48,000,000 pixels in
  all, and says `cut`.
- **F579 (medium, seen in the QA round, fixed):** a page that calls
  `window.print()` stood still behind Chrome's print preview, and the next
  step failed after ten seconds. The persona closes it with Escape after a
  short look, in a flow and in a visit that scrolls or dwells, also in a
  window the page opened; three at most a step. A fetch without such a
  behavior sends no input: its error names the preview. Two tabs with the
  same title cannot be told apart.
- **F581 (low, seen in the QA round, fixed):** in Firefox a file that was
  only named and then broke off counted as under way for good, so the next
  broken file ended as `timeout`. A file now counts beside those of its own
  tab alone, however soon the next request begins. In a tab that is kept, as
  a crawl's, a later broken file still ends as `timeout`.
- **F582 (low, seen in the QA round, fixed):** the state that begins with an
  answer after a click did not note where the tab was sent, so a page Chrome
  replaced with its own was named by the browser's address. It is noted as
  after a typed address.
- **F583 (low, seen in the QA round, fixed):** the result kept for a flow's
  step left out the `side_effects` the sidecar had named. They are stored
  with the step's own result.
- **F584 (documented):** the texts said that a flow in a session is not
  tried again after a block. D42 says never, and the code does so.
- **F587 (low, seen in the QA round, fixed):** a persona kept from a site
  (cooling, a redirect's wall, the daily cap) kept its visit, and so its
  seat, until `visit_idle`. The planner ends such visits as it plans.
- **F588 (low, seen in the QA round, fixed):** on tables without a record of
  migrations `migrate` ended with the database's raw error, and every other
  command advised `migrate`. All of them say what is in the way.
- **F589 (low, seen in the QA round, fixed):** the hours of a persona's day
  were looked at for the moment of the look only, so a wait that ended after
  bedtime was named as it was. It ends in the morning now, where the site's
  hours hold the request.
- **F590 (low, by reading, fixed):** eleven indexes were written with every
  fetch, page or admin call and read by no query. They are gone, with the
  handling of a case that only an older server could leave.
- **F591 (low, by reading, fixed):** the end of a job's waiting items
  counted nothing in the metric, and a flow's end wrote its older copy of
  the items, without a `started_at`, over the stored time.
- **F592 (low, by reading, fixed):** `kage job end-flows` ended a flow's
  items without the reason and the job with a second write, and its error
  went out before the event and the output.
- **F593 (low, by reading, fixed):** a crawl taken up again gave the end of
  a redirect to the first entry by position, also where that one is a
  duplicate.
- **F594 (low, by reading, fixed):** `jobs.idempotency_ttl` had a lower
  bound only, while the sweep deletes a job and its key after
  `jobs.retention_days`.
- **F595 (low, by reading, fixed):** `bandwidth_usage` and `health_events`
  only grew. The retention job sweeps them and keeps what the budget and the
  way back from a browser upgrade ask for.
- **F596 (low, seen in the QA round, fixed):** a flow that failed on a later
  site's page without being turned away kept that site's trial until its
  timeout. It gives it back, as §14 says.
- **F597 (low, seen in the QA round, fixed):** the alert of a failed trial
  counted the threshold's attempts; comments still spoke of an escalation.
- **F598 (medium, seen in the QA round, fixed):** a pass of the planner
  waited for each unused turn to be written back, and one lock held it up
  for every site. Each is given back in a task of its own, and a pass waits
  at most a second for it.
- **F599 (low, by reading, fixed):** a pass planned with facts read before
  an attempt ended. The sites where one has just ended are read again, at
  most twice.
- **F600 (low, by reading, fixed):** a wait drawn past the last date there
  is ended the planner. It ends at that date.
- **F601 to F603 (low, seen in the QA round, fixed):** webhooks: a
  `Retry-After` given as a date was ignored; a `410` and a given-up event
  held up the receiver's others, and only these two do so no longer, as a
  receiver stays its origin; `last_attempt_at` was promised by two documents
  and there in no answer.
- **F604 (documented):** a test compares the runbook's table of a refusal's
  members with what the code gives.
- **F605 (low, seen in the QA round, fixed):** two purges of one key at once
  could deadlock, and a purge took the results of a job that still ran or
  had just ended. A job's requests go only with their job.
- **F606 (low, seen in the QA round, fixed):** a fetch answered `500` stayed
  "running" for its id. Its request is ended, once the database takes it.
- **F607 (low-medium, seen in the QA round, fixed):** a job found its
  session by key and id only. It takes the one that was opened before the
  job was made. The bound on `sessions.idle_ttl` is the whole lease, so that
  one late renewal ends no session.
- **F608 (low, seen in the QA round, fixed):** `key_disabled` was written
  whenever the key was off as the job ended, and `crawl.ended` of a crawl
  that its key stopped was `cancelled`, not `failed` as documented.
- **F609 (low-medium, seen in the QA round, fixed):** for a PDF Chrome gives
  its tab a page of its own, and `raw_body` was that page. The engine waits
  for the file, which the viewer of this Chrome always loads whole. One
  above 16 MB and one with a `Content-Encoding` are `not_kept`.
- **F610 (low, measured, fixed):** the result kept for a flow's step left
  out the log the sidecar had sent, so what the pages before the last one
  logged was lost without a word.
- **F611 (documented):** `redirects` was described as every URL visited, the
  text on `flow_acted` did not say that Chrome may send a form again by
  itself, and an empty `extract` of a `204` at levels 0 and 1 was not
  mentioned.
- **F613 (medium, seen in the QA round, fixed):** the check of a host's name
  refused `nas.home.arpa`, the runbook's own example, before
  `egress.direct.private_names` was asked. A listed name passes that check
  under `direct`, exactly as listed, wherever a target's name is judged. Its
  addresses are judged as before, and under `proxies` nothing changes.
- **F614 (low, seen in the QA round, fixed):** a cut body was tried as UTF-8
  without its last one to three bytes, which lost the end of a page in
  another encoding. Only an unfinished UTF-8 character is dropped, and only
  where the text before it shows that the body is UTF-8.
- **F615 (low, seen in the QA round, fixed):** an empty `4xx` over `https`,
  which the browser replaces with its own page, is the site's answer, but
  `missing` was empty. Over plain `http` it stays a failed navigation.
- **F616 (low, seen in the QA round, fixed):** `/readyz` asked the store
  three times in a row, each time waiting up to `database.connect_timeout`.
  One bound of three seconds holds for all of it.
- **F617 (low, seen in the QA round, fixed):** `"pacing": {}` was taken and
  ignored, though the API document asks for `profile` or `custom`.
- **F620 (low, measured, fixed):** each capture asked for the protocol of
  the page's answer, which Firefox tells only once the answer has ended, and
  waited up to 10 s for it. No capture waits for it alone now; it is `null`
  until the browser has told it.
- **F623 (low, by reading, fixed):** idle browsers are looked at again
  before each close, under the persona's lock; so is that of a retired
  persona.
- **F624, F647 (low, seen in the QA round, fixed):** a `wait_for` with `ms`
  or `url`, `extra_ms` and a dwell went on without a tab. They end as it
  closes.
- **F625 (low, by reading, fixed):** the server ends a flow 10 s past its
  time, and the last capture could take longer, so every step's result was
  lost. The captures end 7 s past the flow's time, and `missing` says what
  was not read.
- **F626 (low, by reading, fixed):** the sidecar cut a fixed dwell to what
  `timeout_ms` had left, against §8.4. The dwell follows in full.
- **F627 (low, seen in the QA round, fixed):** a failed `POST /v1/fetch`
  said `timing.total_ms: 0`, while a later read of the same result had the
  real time. Both show the last attempt's times.
- **F630 (low, measured, fixed):** the hand counted the lines a list or a
  box hides as text to read, and a `scroll` step ran out of time on its way
  through a page with long lists.
- **F631 (low-medium, seen in the QA round, fixed):** an attempt that Kage
  ended itself, as it stopped or because a flow was not let act in time,
  counted as one its persona was tried in, and the retry left that persona
  out. It spends a retry as before, and its persona may make the next.
- **F632 (low, seen in the QA round, fixed):** after a click that closed the
  flow's own tab the engine wanted the tab in front again, and failed the
  step for it, against §10.5. A text typed by hand still counts as cut short
  then.
- **F633 (low, by reading, fixed):** an unreadable document was an empty
  text where the contract says null, and a flow with no page gave the reason
  `unreadable`. It is null, and the reason is `no_document`.
- **F634 (low, by reading, fixed):** Chrome's refusal of a picture or a
  print at a flow's end was thrown as a fault and lost every step's result.
  The engine names it as a refusal, as Firefox's does.
- **F635 (medium, measured, fixed):** "Save password?" and the download's
  bubble took clicks and keys at the page's top right.
  `credentials_enable_service` and `download_bubble.partial_view_enabled`
  are off in the profile.
- **F639 (low, by reading, fixed):** a served list with a transfer coding
  other than `chunked` ends where its connection does, and a cut one passed
  as whole; a `429` with a wait of 0 or 1 s brought the next tries faster
  than the source's rate; a wrong country named neither entry nor field. The
  last coding is looked at, a wait is never shorter than the rate allows,
  and the error names both.
- **F640 (low, by reading, fixed):** `replaced_with` stood unredacted in a
  logged alert, and the start line and failed lookups held the operator's
  URLs whole. The key is redacted, the line names hosts, and the lookups'
  errors name no URL.
- **F641 (low, seen in the QA round, fixed):** the forwarder turned a
  proxy's reset into a clean end, so half of a plain `http://` page without
  a length passed as whole. The client's connection is reset too, after 250
  ms to read what had come.
- **F642 (low, seen in the QA round, fixed):** an HTTP/2 answer reset with
  `NO_ERROR` before its end passed as whole and could be cached. The bytes
  received are held against `Content-Length`. An answer without a length
  still cannot be told from a whole one.
- **F643 (low, seen in the QA round, fixed):** at levels 0 and 1 only one
  content coding, named exactly, was undone. Both clients undo them as the
  browsers do: names in any case, `x-gzip`, several codings, and `deflate`
  with or without zlib's header, within the size limits there were.
- **F644 (low, seen in the QA round, fixed):** a level-0 hop that failed at
  its own exit was reported to the pool as the first hop's exit.
- **F645 (low, measured, new with F516, fixed):** the Firefox sidecar takes
  39 bytes off for the answer that opens a tunnel, but the forwarder passed
  on the proxy's own. Behind a proxy with another answer the first empty
  page without a length failed. The forwarder always uses its own words.
- **F646 (low, measured, fixed; one limit stated):** Firefox drops the head
  of a `2xx` with a length of which no byte came. Over plain `http` the
  sidecar took that for a proxy that had refused the credentials. It is
  `navigation_failed`; that status and headers are missing stands in spec
  10.2.
- **F628 (medium, seen in the QA round, fixed; breaking):** a `POST` without
  `max_retries` was repeated by the site's policy, though the first may have
  arrived. It is sent once at levels 0 and 1 (D66). `requests.acted_at` is
  written before it goes out, by one worker only, so that one whose server
  died counts; the HTTP client has a body it cannot copy and does not repeat
  it after `REFUSED_STREAM` or `GOAWAY`. Several lost attempts in a row
  count as one, and a restored backup knows nothing of what was sent after
  it.
- **F636, F637 (medium, measured, fixed):** Chrome's permission question at
  the page's top left and its passkey window took a flow's clicks, and
  nothing told of either. Before the button goes down the hand asks whether
  the page knows of the pointer; if not, it closes what lies there with
  Escape, twice at most. Not covered: a lone `press`, a `scroll`, `human:
  false` and a visit. "Save card?" does not go by Escape: the step fails and
  says so.
- **F648 (medium, seen in the QA round, fixed):** after a change of
  `egress.mode`, sessions and `/readyz` took any ready persona, and only the
  scheduler went by the mode. One rule, `EgressMode::serves`, holds for all
  of them now, and a session on a persona of the other mode ends. `ready` of
  `GET /v1/admin/pool` still counts both modes, and says so.
- **F649 (low-medium, seen in the QA round, fixed):** `Contexts::close_of`
  passed over a browser in use, and the attempt that held it kept it open;
  the command line's retire knew of no browser of the server's. `Contexts`
  remembers who is gone and who used a proxy last (`PersonaManager::egress`,
  for browser and HTTP alike). The page under way is not cut. A level 1
  request of the old persona that is under way is waited for as well (F674).
  Not covered: a browser that a killed server left open, whose persona is
  retired before the new server used it, is closed by the sidecar's idle
  limit: the contract has no list of open contexts.
- **F650 (low, seen in the QA round, fixed):** the sidecar hears stop
  signals to the end, and only the first one counts. A browser that hangs is
  still killed after 30 s.
- **F651 (low, seen in the QA round, fixed):** a probe was compared with the
  address an older proxy had at its last probe, though the addresses may
  have moved since; the later proxy was marked `exit_shared_with` and its
  persona retired for good. The health checker probes the older one again
  and applies the result before the two are compared.
- **F652 (low, seen in the QA round, fixed):** `up --detach --wait` with the
  profile `echo` ended with 1, since the echo's health check was switched
  off. `kage echo healthcheck` opens a connection and waits for the echo to
  end it; the end-to-end test starts the stack that way.
- **F653 (low, seen in the QA round, fixed):** `pool_capacity_low` left out
  a proxy whose backoff had run out before a probe had passed, so a dead one
  ended the shortage and began it anew at each cycle. It counts by the
  reported state, as the gauge does.
- **F654 (documented):** a fix release from a branch as old as 2.1 needs
  files of main, and leaves one step out: `docs/runbooks/repo.md` names
  them.
- **F656 (low, seen in the QA round, fixed):** a delivery that fails before
  it is sent says nothing about its receiver: a secret that cannot be read,
  a target that is no longer allowed, a job or a receiver that is gone. Only
  the first is tested.
- **F657 (low-medium, seen in the QA round, fixed):** a proxy whose
  replacement was refused stayed due, so every pass of the pool asked the
  provider again and raised `replacement_failed`: nine requests and nine
  alerts in 80 s. The pool keeps, per proxy, how often it was refused and
  when it may ask again, in memory only, and alerts once per episode. An
  operator's own request never waits.
- **F658 (low, measured, new with F516, fixed; one limit stated):** Firefox
  calls the request of an empty error answer with `Content-Length: 0`
  failed, under a name of its own for a `4xx` and one for a `5xx`, and the
  engine took both for a connection that had ended. The site's headers were
  kept, and after a click over `https` the answer counted as a failed load.
  The two names are left out now, and a click's wait ends at Firefox's own
  error page. An error answer that promised a page and sent none, at a typed
  address, is said to have broken off. Left as it is: Chrome has one name
  for both, so there such an answer is told as an empty one (spec 10.2).
- **F659 (low-medium, seen in the QA round, fixed):** the scheduler looked
  only at personas that exist, so work that only a persona still to be made
  could take was refused without a moment and failed for good. It reads
  which personas live proxies have still to get as well, by the mix, the
  country and the mode. A job's page that every other persona has tried
  waits for a proxy that has never answered, too.
- **F660 (low, seen in the QA round, fixed; two limits stated):** the page
  is counted before the pipeline finds the equal request, and
  `Limits::give_page_back` takes it off its own day: for a fetch, a fetch
  that is carried on and a job's page. Not covered: a caller that hangs up
  while it waits, whose page stays counted until the count is read from the
  store again, and a job that met the used-up budget in that moment, which
  waits until midnight UTC.
- **F661 (low, seen in the QA round, fixed):** `SiteFiles::add` drops the
  fragment, and `Crawl::seed` lists through it as well.
- **F662 (low, by reading, fixed):** `end_batch` ended a page of a job that
  is over so that the next claim would ask again, and its request stayed
  open. It ends where the job is over; while a server stops, the next claim
  still asks. The crawl had the same gap. A flow is as it was.
- **F663 (low, by reading, fixed):** a `POST` without a body had no
  `Content-Length` over HTTP/1.1, at level 0 and for all but Firefox's
  scripts at level 1. It says 0, at level 1 where Chrome 155 and Firefox 156
  were captured saying it. The capture tool records these requests now.
- **F664 (low, by reading, new with F532, fixed):** with `behavior.typos`
  the hand waited up to a second for what a busy page said of a wrong key,
  with the letter before still down. The keyboard repeated that letter and
  the step failed. The keys that are down come up in their time now; where
  the page answers at once they overlap as before.
- **F665 (low, by reading, left by F572, fixed):** the windows that had come
  were counted up to 20 ms after the last look that saw the page have the
  keys of a print. One that came in between took the `p`, no second one went
  out, and there was no PDF after 18 s. They are counted before that look
  now, and the page is put in front again where one came meanwhile, three
  times at most before the keys go out.
- **F666 (by reading, not shown):** a step back in Chrome from the answer to
  a form at the page's own address gave that page's own answer each time,
  without a change. Chrome had not kept the page there (2 of 2), though it
  does for a form to another address; why is not known. The test stays, the
  code is as it was.
- **F667 (low, measured, fixed):** the places of a form's `POST` came from
  published captures, and one without fields had neither `Origin` nor
  `Content-Type`. Both follow Kage's own captures now. That of Chrome is of
  155, while level 1's Chrome profiles end at 149.
- **F668 (medium, shown by two tries, fixed):** in Firefox a tab behind the
  flow's page whose site answers late, with a field that asks for the focus,
  took it from the page, and putting the page in front again did not bring
  it back. The persona goes to another window for a drawn moment and comes
  back, only as a step asks and with no key down. Limits: Firefox's choice
  of an app for a `mailto:` link can be taken for this where a tab with a
  field is behind it, and the step then fails as before. During a `wait_for`
  the focus comes back with the next step that acts. Where another open tab
  does not answer within half a second nothing is done, and the step fails
  as before. A print during which this happens is not tested. Tests: parity
  (three cases), session, Firefox context, display.
- **F669 (medium, by reading, new with F526, fixed):** a `hover` on a
  picture failed as covered where its card has a tint over it or shows
  something there as the pointer comes. It is enough now that the pointer is
  on the element and that what lies there is its own card's: wholly in the
  box around both, which is no more than three times as large as the element
  and smaller than the window. A veil, a bar, an open menu and a veil over a
  row of three cards still cover it, and a click there still presses
  nothing. Limit: a small thing in a large card, such as its title, stays
  covered; a veil over a list of two cards may pass for one of the card.
- **F670 (low-medium, by reading, new with F545, fixed):** a link in the
  label of a disabled field counted as disabled. A link or a summary is
  pressed for itself; the words beside it stay the label's.
- **F671 (low-medium, by reading, new with F526, fixed):** an element whose
  middle its box cuts off for good, as a cropped picture, was not shown. It
  shows by the part that is seen: 24 pixels of its height, or half of a
  lower one. A closed panel and a narrower edge stay not shown.
- **F672 (low-medium, by reading, new with F529, fixed):** a `type` into a
  line of an editor that had the keys already failed with `takes no text`.
  The editor a line is in counts as its field, so the text takes the place
  of all that is in the editor, as it did where the click brought the keys.
- **F673 (medium, shown by two tries, fixed):** with `artifacts` full or not
  writable a fetch was `ok` with no artifact and an empty `missing`, a job's
  item succeeded with nothing in it, and the next call was answered from the
  cache without the body. What could not be stored is in `missing` as
  `not_kept` (`xhr` for the body of a script's answer), for a fetch, a job's
  page and a flow's capture, and the page stays out of the cache. A picture
  or a PDF the sidecar cannot write costs that file and not the page. What
  is left: a sidecar's file that Kage could not store stays on the full
  volume until the hourly sweep.
- **F674 (medium, shown by a try, fixed):** the forwarder refused every
  persona that was not `active`, so a page that was under way when its
  persona was retired or regenerated lost what it had not loaded.
  `PoolRoutes::look_up` answers for one retired as `operator` or
  `regenerated`, not where its proxy is `exit_shared`. Any other refusal for
  the persona's state is noted, and an attempt without the site's answer
  ends `provider_error`, `persona_gone`. Nothing new starts for such a
  persona, a browser that was given up is relayed no more, and the next
  persona waits for the level 1 requests under way as for the browser
  (F649).
- **F675 (low to medium, shown by a try, fixed):** `kage fetch` had no
  signal handler, so Ctrl-C left its request open, wrote no audit event and
  left its browser to the sidecar's idle limit. It cuts the page as a
  stopping server does, writes both down, and closes the browser once it
  runs nothing.
- **F676 (low, shown by a try, fixed):** the self-test of a proxy without a
  persona judged a run by the pages it had read alone. It goes by the
  persona's rule now: a hard failure fails, and a page unread is
  inconclusive.
- **F677 (low, shown by a try, fixed):** the origin of a refused key was
  looked for at or above its path only. A variable below it is named now,
  unless the file holds the section itself.
- **F678 (low, shown by a try, fixed):** only `kage config check` asked the
  proxy and http crates whether this build can do what the configuration
  says. `kage serve` asks both before it opens anything.
- **F679 (low, shown by a try, fixed):** `scripts/dev-secrets.sh` took a key
  with an empty value for one that is set.
- **F680 (low to medium, measured, open; a limit of 3.0.0):** in Chrome a
  window that a click opens, that prints as it loads and has the page's own
  title, keeps its preview: that is told from the page by its title (F579).
  The click is `ok` or a `timeout`, and a next step fails with "its renderer
  is stuck".
- **F681 (medium, seen in the QA round, new with F542 and F543, fixed):**
  where a page went back by itself, by its own button for example, to one
  Chrome had kept, no answer said that the tab had left it, and what it
  still waited for counted on: `wait_for` with `network_idle` ran out of
  time on a page at rest. Chrome names such a return, and the requests of
  the page that was left are let go of there. An address a script gives the
  page, or a fragment, lets go of nothing. Firefox loads the page anew and
  was right.
- **F682 (medium, fixed):** the forwarder refused a cooling persona, the
  self-test that ends its cooling included, so one that had failed a
  self-test, or whose address had moved to another country, never came back
  by itself. No test had the real forwarder between a self-test and its
  page. `look_up` answers for a persona whose cooling only a self-test ends,
  and a page still wants the persona `active`. Test:
  `kage-scheduler/tests/selftest.rs`.
- **F683 (low, shown by a try, fixed):** only a fetch with `cache_ttl_s` had
  its site's scout looked up where a lost database is `503`. Any other met
  it inside the pipeline, whose failures are all `500`. The pipeline says
  when nothing was asked yet, and makes all lookups of a new fetch before it
  stores it.
- **F684 (high, new with F636 and never released; its second half low; fixed):**
  a page without a doctype is in the browser's quirks mode, where a `:hover`
  that stands alone is of links only. In Chrome every step on a field or a
  button of such a page failed. The look asks with `:is(:hover)`. Such a page
  scrolls its body, so what was asked of the document's own element was
  wrong where the content is placed absolutely: `document.scrollingElement`
  is asked now, in both engines. No fixture page lacked a doctype; four
  tests in each engine use one now.
- **F685 (low, seen once in CI; no fault of Kage's):** where Firefox's choice
  of an app comes over the page right before the driver presses, the driver
  waits 5 s for the press and 5 s for the release, which the page never
  hears (one of 48 such clicks). The step ends in its time and says why.
  F573's test allows it now.
- **F686 (low, shown by a try, fixed):** a result's extraction is read as
  text and parsed by one reader of its own, for a single result and for the
  items of a job.
- **F687 (medium, shown by a try, 2.2.1 the same, fixed):** in Firefox a
  flow's `wait_for` an element ended with the read limit, 10 s after the
  click that led to the page, and not with its step's time (3 of 3; in
  Chrome 0 of 3). It waits as long as its step has. What no step's time
  bounds keeps the read limit.

### Left open after the QA round for 3.0.0

Known in 3.0.0 and left for a later release. All are low but where a line
says otherwise.

**API and jobs**

- `POST /v1/fetch` gives a zero character that a page's JSON-LD holds as it
  is. `GET /v1/results/{id}` of the same fetch has U+FFFD in its place.
- A wrong member in a batch's `defaults` is accepted where every item gives
  a value of its own for it. Only `url`, `session_id` and `headers` are
  checked by themselves.
- A crawl's `max_pages` is written after the crawl itself. Where the
  caller's connection breaks between the two, the crawl shows
  `max_pages: 0` and counts as `jobs.max_items` pages until a worker takes
  it up, so that other jobs of the key may be refused `429 jobs_limited`.
- A flow that acted, and whose attempt was stored as `captcha` or `timeout`
  but not its result, ends as `provider_error` with `flow_acted` where the
  job's deadline or a lost worker ends it. The attempt's own outcome should
  stay.
- Where the database notes that a flow acts, and both that answer and the
  note's removal are lost, the flow is tried again, refused each time and
  ends `flow_not_permitted`. Nothing is sent twice.
- A job that Kage ends as a whole, because its key is disabled or it lost
  its worker again and again, is not given back where that write fails. It
  waits out its lease, and the next claim counts one more lost worker.
- A fetch that is carried on as a job, panics inside Kage and cannot have
  its end written is asked of the site again by the next claim.
- A fetch that is carried on as a job and meets any other error inside
  Kage is asked of the site once more. A job's page ends `internal` after
  one try.
- Where the database goes away right after the end of an item was written,
  that `job.progress` event is lost, and the job waits half a minute before
  it goes on.
- The attempts of a fetch that is carried on as a job are not counted for
  the volume advisory: `read_today` of the next one is too low.
- A flow whose job another worker took over still stores its captures. No
  item names them, and they count against the key's day until the retention
  job removes them.
- Where the reading of a page's document fails inside Kage, the answer is
  `ok` with `extract: null`, only the log says why, and the page is kept in
  the cache like that. No page is known that does it.
- Where a webhook delivery fails inside Kage, and not at its receiver,
  nothing more goes to that receiver until a restart. No way to it is known.
- A new session whose own write the database cuts off is `500 internal`.
  §16.1 names the codes for a job, a fetch and a cancel, and none for the
  opening or the end of a session.

**HTTP path and proxies**

- A connection that gets no route because the database does not answer is
  told as `proxy_failed`, though the proxy is healthy.
- Where a page in a browser leads to a host written with a dot at its end,
  and the proxy refuses the tunnel to it, the failure may be told as the
  site's and not as `proxy_refused`.
- An entry of a declared list that keeps its `id` and gets another address
  is a new proxy at the next sync: the old one and its persona are retired
  at once, not after `proxies.missing_syncs`. §7.3 does not name the case.
- At levels 0 and 1 the answer to a `HEAD` for a page the site sends coded
  has neither `Content-Encoding` nor `Content-Length`, though there is no
  body to undo.
- Where the database goes away between the end of a persona and the removal
  of its http cookies and assets, these stay, and nothing tries again.
- Where a site's scout leaves by an address that another proxy has too, only
  the forwarder refuses its level 0, so the reason is another one than for a
  plain exit of the site's own.
- Where the pool has plain exits of its own and none of them can be used, a
  site's first request at level 0 leaves by its scout, and a later one by a
  plain exit. That is two addresses for one site, against D50. Whether level
  0 waits instead is to be decided.
- A debug line of the HTTP path writes the host as `Some("...")`.

**Flows and browsers**

- **F680 (low-medium, a limit):** in Chrome, a window that a click opens,
  that prints as it loads and has the page's own title, keeps its preview.
  The click is `ok`; the next step fails with "its renderer is stuck", and
  the flow ends `provider_error`, `flow_step_failed`.
- **F655:** in Chrome the `pdf` of an address that is a PDF itself differs
  in size from one run to the next, 1 to 19 KB.
- In a flow a site that does not answer is `connection_failed` or
  `navigation_failed`, by whether the browser names the site or the proxy.
- A redirect that leads round in a circle is `navigation_failed` in a
  browser, and may be tried again. §9 says `too_many_redirects`, not tried
  again, for every level.
- `redirects` lists the page itself where a browser was answered with a
  `300` that has a `Location`, and in Chrome also with an empty `Location`,
  though the browser followed neither.
- `back` that only closes a layer of the page, such as a drawer or a large
  picture the page gave an entry of the history but no address of its own,
  fails with "there is no page to go back to" and ends the flow, though the
  layer closed.
- A `click` on a link or a button that has `pointer-events: none` of its own
  is `ok`, though the press goes to what lies behind it and nothing opens.
- An element beyond a long list that scrolls by itself may fail as
  `element_not_reachable`: the wheel turns the list, and the hand does not
  move off it as it does for a `scroll`.
- In Firefox, once a page went by a script to an address that redirects to
  `mailto:`, a later `wait_for` for an element runs out its time though the
  element is there. Why is not known. Chrome finds it.

**Sidecar contract**

- Chrome's start waits without a limit of its own for the first tab. One
  that hung there would hold its persona and a place until the sidecar is
  started again. None is known to.
- After a visit or a flow that failed, the answer waits until the browser is
  closed. Where the sidecar hangs, that takes up to `sidecar.timeout`
  (330 s): a fetch becomes a `202`, and a flow's job ends minutes late.
- Each browser that wrote a picture, a PDF or a large body leaves an empty
  folder below `sidecar/` on the artifacts volume. The retention job removes
  the files there and not the folders.
- Where Kage hangs up on the sidecar during a visit, the visit goes on to
  its end and keeps the browser busy until then. A flow ends after the step
  under way.
- A server that stops closes only the browsers that are free. One that is
  still busy stays open until the sidecar's idle limit closes it.

**Operator commands and documents**

- `kage fetch --output` notices only after the site was asked that the file
  is read-only, refuses `/dev/null`, and overwrites the file of an earlier
  run also where the fetch failed.
- `selftest.http.echo_ca_file` with a file that holds no certificate at all
  passes `kage config check`.
- `kage proxy health --id` with a retired proxy prints "0 checked", does not
  say why, and exits with 0.
- `kage selftest http --persona` takes `--platform`, and
  `kage selftest browser --persona` takes `--idle-before`; neither does
  anything there.
- Ctrl-C ends the self-test commands at once: a browser they opened stays
  open until the sidecar's idle limit. `kage fetch` closes its own (F675).
- A page that is being read while the policies are reloaded is judged by the
  new ones.
- `kage serve` and `kage config check` warn about entries and sources
  without a country also where another provider is in force.
- With `just dev`, `KAGE_FIREFOX_GENERATOR` in `deploy/.env` reaches the
  sidecar and not `kage serve`.
- A declared entry whose `host` is an IPv6 address in brackets is accepted,
  and no connection to it can be made. As a `url` it works.
- `/readyz` says `sidecar: false` while no provider is chosen, though both
  sidecars answer. No document says so.
- "Re-run failed jobs" of a release keeps the first run's decision on
  `latest`, also where a higher version was released since.
- The release workflow does not check that the changelog has a section for
  the tag.
- Of two reloads of the policies at the same moment the older reading can
  win, and stays in force until the next change.
- An image built from a checkout made under `umask 077` has policy files
  that its user cannot read.

---

## After 2.0.0

3.0.0 (2026-12-27) is the version to run. The field campaign's first round
is done (M13 above), and QA rounds one to four are reported and fixed
(their sections above) but for what is listed below.

### What was done after 2.0.0

No gate is open (F91 is fixed, 2026-12-17; F82, F93 and F55 by
[Serpe-nt/Kage#31](https://github.com/Serpe-nt/Kage/pull/31) and
[Serpe-nt/Kage#32](https://github.com/Serpe-nt/Kage/pull/32); F92,
the CI badge, by
[Serpe-nt/Kage#25](https://github.com/Serpe-nt/Kage/pull/25); F149, the
minimatch and glob alerts, by [Serpe-nt/Kage#40](https://github.com/Serpe-nt/Kage/pull/40)).

QA round one's critical and high items: F96,
F97 and F98 are fixed by [Serpe-nt/Kage#37](https://github.com/Serpe-nt/Kage/pull/37), [Serpe-nt/Kage#36](https://github.com/Serpe-nt/Kage/pull/36) and [Serpe-nt/Kage#35](https://github.com/Serpe-nt/Kage/pull/35)
(2026-10-31), F110 and F111 by [Serpe-nt/Kage#39](https://github.com/Serpe-nt/Kage/pull/39) (2026-11-02), and F99
to F109 by three sessions by area, each a pull request of its own,
started 2026-11-02 and merged 2026-11-03 after a review of each: the
scheduler (F106 to F109, [Serpe-nt/Kage#42](https://github.com/Serpe-nt/Kage/pull/42)), the http path at level 0 (F99,
F100 and F104, [Serpe-nt/Kage#43](https://github.com/Serpe-nt/Kage/pull/43)), the browsers and the sidecar (F101 to F103
and F105, [Serpe-nt/Kage#44](https://github.com/Serpe-nt/Kage/pull/44)); every fix keeps the report's reproduction as its
regression test, and the OpenAPI document and the runbooks move with
it. F146 to F165, what the fix sessions, their reviews, the nightly
and the merges found, go with the area they belong to. QA round two
(2026-11-03, [Serpe-nt/Kage#46](https://github.com/Serpe-nt/Kage/pull/46)) added F166 to F191 and raised F57 to critical:
F57 first, then the nine high items by area (the forwarder and the
guard F167, F166; the scheduler and the pool F168, F169, F188; the
browsers and the sidecar F184, F185, F189), then the medium and low
ones, each a pull request of its own. Round C (2026-11-05 and 06):
the nine high items by [Serpe-nt/Kage#50](https://github.com/Serpe-nt/Kage/pull/50), [Serpe-nt/Kage#51](https://github.com/Serpe-nt/Kage/pull/51) and [Serpe-nt/Kage#55](https://github.com/Serpe-nt/Kage/pull/55) (with F165 and F192);
two upstream advisories of the day by [Serpe-nt/Kage#53](https://github.com/Serpe-nt/Kage/pull/53) (Trivy's CVE-2026-109518 in
`apt`, the engine images take Debian's security updates at build) and
[Serpe-nt/Kage#54](https://github.com/Serpe-nt/Kage/pull/54) (RUSTSEC-2026-0440 accepted, F91); the suite that passes at any
hour by [Serpe-nt/Kage#56](https://github.com/Serpe-nt/Kage/pull/56) (F154, F81), [Serpe-nt/Kage#57](https://github.com/Serpe-nt/Kage/pull/57) (F164) and [Serpe-nt/Kage#61](https://github.com/Serpe-nt/Kage/pull/61) (F80 and three
load-sensitive tests); round one's API, keys, CLI and config items by
[Serpe-nt/Kage#58](https://github.com/Serpe-nt/Kage/pull/58), the pool's and observability's by [Serpe-nt/Kage#59](https://github.com/Serpe-nt/Kage/pull/59) (with F193), level 0's
by [Serpe-nt/Kage#60](https://github.com/Serpe-nt/Kage/pull/60). Round D (2026-11-06 and 07) fixed round one's
scheduler and jobs items ([Serpe-nt/Kage#65](https://github.com/Serpe-nt/Kage/pull/65)), extraction ([Serpe-nt/Kage#66](https://github.com/Serpe-nt/Kage/pull/66)), the crawl and
the classifier ([Serpe-nt/Kage#72](https://github.com/Serpe-nt/Kage/pull/72)), the browsers' follow-ups ([Serpe-nt/Kage#64](https://github.com/Serpe-nt/Kage/pull/64), [Serpe-nt/Kage#69](https://github.com/Serpe-nt/Kage/pull/69));
2.0.4 shipped on 2026-11-07 ([Serpe-nt/Kage#67](https://github.com/Serpe-nt/Kage/pull/67), [Serpe-nt/Kage#68](https://github.com/Serpe-nt/Kage/pull/68), [Serpe-nt/Kage#71](https://github.com/Serpe-nt/Kage/pull/71); F216 by [Serpe-nt/Kage#70](https://github.com/Serpe-nt/Kage/pull/70)).
Round E closed F57 ([Serpe-nt/Kage#74](https://github.com/Serpe-nt/Kage/pull/74), [Serpe-nt/Kage#77](https://github.com/Serpe-nt/Kage/pull/77)) and the small items and the
document sweep ([Serpe-nt/Kage#73](https://github.com/Serpe-nt/Kage/pull/73), [Serpe-nt/Kage#80](https://github.com/Serpe-nt/Kage/pull/80), [Serpe-nt/Kage#81](https://github.com/Serpe-nt/Kage/pull/81)); rounds E and F fixed QA
round three's 47 findings (its section above). Rounds F and G fixed QA round four
(2026-11-09; their sections above). 2.1.0 shipped on 2026-12-21, once
F262, F264 and F280 were fixed (the owner's condition of 2026-12-20).

The list that stood here before 2.1.0 was out of date, and an audit of
every F number on 2026-12-21 corrected it:
- **Fixed, though listed as open:** F57, F58, F80, F81, F86 and F274.
- **Closed in substance, though never marked:**
  - F2 (M3);
  - F5 (both engines are browser-only for level 1, with the reason);
  - F12 (M5);
  - F22 (the Camoufox 156 line);
  - F223 (its last test, by [Serpe-nt/Kage#120](https://github.com/Serpe-nt/Kage/pull/120));
  - F7, but for its persisted asset cache, which is F26.
- **Open, though no list named them:** F127 (medium), F235 (medium), F236,
  F90's second half, and the backlog F8, F14, F18, F23, F24, F26, F30, F32,
  F40, F63 and F64.

### The owner's decision on F64 (2026-12-25)

On 2026-12-24 the owner wanted the hand to type addresses as a person does,
measured first. The measurement put Kage beside stock Chrome 155 and stock
Firefox 156.0.1 that nobody drives, and beside an address typed in Kage's own
browsers (GitHub, 2026-12-25; 270 loads and starts per engine; fixture pages
only):
- **What a page could tell from Kage's way:** in Chrome only the first tab of a
  browser, whose address bar kept the keys. Every later tab is as a new tab a
  person typed into. In Firefox the page has the focus and the keys already; it
  has them earlier than a person's page only where the answer comes before
  Enter is up.
- **What typing would cost:** Chrome asks its search engine about once per
  character as an address is typed, from the persona's address. It completes
  an address to a longer one that was visited. And it takes some 4.5 seconds
  for 32 characters.

The owner's decision: only the first tab is fixed, and no address is typed.
Chrome's first page is a tab the driver opens, as Firefox's is since F282.

That tab is one more at each start, and Chrome asks for `www.google.com` with
every tab: six connections until the second page instead of four (the median
of 24 starts each; no new host). The proxy and Google can see them, a site
cannot. A start takes 0.1 to 0.4 seconds longer. The start of an ordinary
Chrome was not counted beside it. Asked again with these numbers, the owner
agreed on the same day.

### The owner's decisions of 2026-12-21

- **Level 1 (F30, and with it F18, F26 and F32):** Kage measures its own
  profiles.
  - Firefox 156 is built now on the current pins.
  - Chrome 155 stays browser-only until a published wreq and btls send
    its ML-DSA signature algorithms and its `trust_anchors` extension.
  - ADR 0017 and D55 record it.
- **F282:** match real Firefox. A flow's page hears what a page in a
  person's Firefox hears when another tab was in front.
- **F89:** answer a consent dialog, rejecting non-essential by default
  (item 3 below). ADR 0018 and D56 record it.
- **F228:** type dead keys as a person does, measured, in a pull request
  of its own.
- **F89, three more answers once the lane asked:**
  - Where a dialog shows no reject control on its first layer, the persona
    opens its settings by hand. There it clicks a plain "Reject all", or a
    "Save" with every non-essential choice off, and never toggles one
    itself. With neither control, it leaves the dialog.
  - Only level 3 answers, warm-up visits included.
  - No pause waits for a late dialog. One that shows up later is answered
    between scrolls.
- **F282's means:** stock Firefox's events come from removing the two lines
  of Camoufox's Juggler that keep every page focused and visible. They are
  removed from the pinned `omni.ja` at install, in a pull request of its
  own with ADR 0021, as ADR 0010 patched Juggler before. On 2026-12-22 the
  owner added one line, which gives a page its focus back from a window it
  opened ("Add the statement"; ADR 0021).
- **F277's retries:** Firefox's own retries at a site that hangs up stay as
  a real Firefox makes them, and are documented. Nothing a site sees
  changes.
- **F225:** a download at levels 2 and 3 returns the file. It is capped by
  `max_body_bytes` and marked truncated past it.
- **F40:** build it now:
  - `GET /v1/jobs`, paged, listing only the key's own jobs;
  - `kage job list`;
  - the job's items read in one query.
- **F205:** plain `http://` keeps leaving as it does. Closed as decided.
- **F14:** a milestone of its own, to be built when a Windows host exists.
  Dropped on 2026-12-24: Kage is hosted in containers. ADR 0020 and D58, kept
  for it, stay unused.
- **F63:** the official `camoufox` launcher as a second generator, behind a
  setting (ADR 0019, D57).
- **F25:** the spread of processor counts is documented, not sized away.
  Closed once the runbook says it.
- **The fix waves** start at once and merge only after 2.1.0 is out.

### What remains

1. **Released as 2.2.0 on 2026-12-23:**
   - [Serpe-nt/Kage#123](https://github.com/Serpe-nt/Kage/pull/123): F87, F67, F76 and F79. F87 follows the owner's ruling of
     2026-10-25: no limits per persona per query; the caller decides, and
     is told. The accept response says when the asked volume is more than
     its visitors read in a day at the pacing in force.
   - [Serpe-nt/Kage#133](https://github.com/Serpe-nt/Kage/pull/133), with [Serpe-nt/Kage#134](https://github.com/Serpe-nt/Kage/pull/134) in it: F281, F271, F279 and F287; F235,
     F276, F273, F265, F226, and F277 in part.
   - [Serpe-nt/Kage#128](https://github.com/Serpe-nt/Kage/pull/128), with [Serpe-nt/Kage#135](https://github.com/Serpe-nt/Kage/pull/135) and [Serpe-nt/Kage#124](https://github.com/Serpe-nt/Kage/pull/124) in it: F146's cure (ADR 0016);
     F228; F53's redirect check, F59's floor ("Yes, put it in") and F83
     ("Yes, and note it in D35"; the owner, 2026-12-20).
   - [Serpe-nt/Kage#137](https://github.com/Serpe-nt/Kage/pull/137), with [Serpe-nt/Kage#136](https://github.com/Serpe-nt/Kage/pull/136) in it: F127, F227, F267, F269, F8 and F236;
     F229 and F270.
   - [Serpe-nt/Kage#138](https://github.com/Serpe-nt/Kage/pull/138), with [Serpe-nt/Kage#131](https://github.com/Serpe-nt/Kage/pull/131) in it: consent dialogs (F89, ADR 0018, D56);
     level 1 for Firefox with F30 and F18 (ADR 0017, D55), and its patch
     of BoringSSL (ADR 0022).
   - [Serpe-nt/Kage#140](https://github.com/Serpe-nt/Kage/pull/140): F288 and F291.
   - [Serpe-nt/Kage#141](https://github.com/Serpe-nt/Kage/pull/141): F53's second part. Kage judges the documents a tab reaches
     by a script, too, and a crawl does not go back in a tab over an
     address it may not ask for (contract 1.11.0).
   - [Serpe-nt/Kage#142](https://github.com/Serpe-nt/Kage/pull/142): what the last reviews of [Serpe-nt/Kage#141](https://github.com/Serpe-nt/Kage/pull/141) found.
   - [Serpe-nt/Kage#143](https://github.com/Serpe-nt/Kage/pull/143): rel-01 and F296.
   - [Serpe-nt/Kage#144](https://github.com/Serpe-nt/Kage/pull/144): what the release review found (F306, F309 to F312, rel-02),
     F300, and F53's limit of five files.
   - [Serpe-nt/Kage#145](https://github.com/Serpe-nt/Kage/pull/145): limits on what one page can cost, and the release.
2. **After 2.2.0:**
   - Merged: [Serpe-nt/Kage#146](https://github.com/Serpe-nt/Kage/pull/146) (F299); [Serpe-nt/Kage#148](https://github.com/Serpe-nt/Kage/pull/148) (F40, F230, F268, F289, F317,
     F319, F320; F284, F78, F275, F294, F347, F25, F199); [Serpe-nt/Kage#149](https://github.com/Serpe-nt/Kage/pull/149) (F70 with
     D60 and ADR 0023, F72, F73, F74, F341).
   - [Serpe-nt/Kage#150](https://github.com/Serpe-nt/Kage/pull/150) (merged): `kage proxy retire` (F343, F344; the owner,
     2026-12-23: by command, and a proxy both providers name keeps its
     persona), one set of cookies for the http path and the browser whatever
     the page's scheme (F326), which sessions level 1 resumes (ADR 0017),
     what a level-0 redirect to another origin takes along (F307), F88's
     first step, and F90's second half.
   - [Serpe-nt/Kage#139](https://github.com/Serpe-nt/Kage/pull/139) (merged): F282 (ADR 0021, D59). The owner allowed a
     third driver statement on 2026-12-22 ("Add the statement"), and then had
     it wait: where a page opens a window that closes as it loads, the page
     heard nothing of it once in about 45 openings, which a stock Firefox
     never showed ("Close the gap first"). What it leaves is F295.
   - [Serpe-nt/Kage#151](https://github.com/Serpe-nt/Kage/pull/151) (merged): F283 and the rest of F285; F338, F339 and
     F346.
   - [Serpe-nt/Kage#152](https://github.com/Serpe-nt/Kage/pull/152) (merged): F13, F84 and F94; F298, a part of F302, and
     F303; F314, F318, F337 and the rest of F310; F26 and F32 (Firefox);
     F316, F321 to F323 and F358 to F363; F88's second step.
   - [Serpe-nt/Kage#153](https://github.com/Serpe-nt/Kage/pull/153) (merged): F225, F231, F260 and F266; F351 to F353; F23 and
     F77; F332; F370; F374 and the rest of F361; and level 1 takes two
     stored TLS sessions for each connection, as Firefox does behind a proxy
     (ADR 0017; the owner's decision of 2026-12-23).
   - [Serpe-nt/Kage#154](https://github.com/Serpe-nt/Kage/pull/154) (merged): F364; F63 (ADR 0019); F333, F345, F354, F356
     and F340's documents; F376 and F285's Chrome that dies as it starts;
     F367, F368, F373 and F377 to F379; F375; F365, F366 and F381; F383 to
     F386 and F391.
   - [Serpe-nt/Kage#155](https://github.com/Serpe-nt/Kage/pull/155) (merged): F393, F394, F397, F404, F406, F416, F419 and
     F420; F399; the first part of F336; F293 and F389.
   - [Serpe-nt/Kage#156](https://github.com/Serpe-nt/Kage/pull/156): F398, F407, F427 and F432; F405; F409, F410,
     F429 and F430; F292 in Firefox; F408 and F422.
3. **What the field campaign found:**
   - **F89 (done):** the behaviour engine answers a consent dialog by hand
     before its first scroll:
     - it rejects non-essential by default, or accepts where a site's
       policy says so;
     - the answer is kept in the persona's profile, so the next visit
       sees no dialog;
     - the result says what it saw and what it answered;
     - loading an address, which needs no click on the page, stays the fallback;
     - built by the consent lane: ADR 0018, D56, contract 1.10.0. Left as
       follow-ups: dialogs in frames and closed shadow roots, the settings
       layers of platforms other than OneTrust (Usercentrics' in part), a
       dialog that reloads its page, level 2's crawl clicks, and flows.
   - **F90's second half (done at level 0):** with nothing stored, a `304`
     to the robots.txt scout is asked once more, past the caches on the way
     (`Cache-Control: no-cache`, `Pragma: no-cache`). Only that failing is
     unreachable. In the scout's browser the first `304` still is (F297).
   - **F88 (done):**
     - Rules that count visible text, body bytes or shown frames abstain on
       a body that was cut, where the missing part could change the count.
     - `max_body_bytes` bounds the regex scan only.
     - At levels 2 and 3 a page is judged by what the operator's limit lets
       in, and cut to the caller's `max_body_bytes` after the verdict. This
       took the place of a text count by the sidecar.
     - Accepted: at levels 0 and 1, with `raw`, and in a flow with a step
       that captures a page, a wall that only its little text gives away,
       cut by a caller's own small cap, is `ok` at status 200 and a
       `generic` block at 403 or 429 (spec §12).
4. **Wave 2, in work since 2026-12-22, merged after 2.2.0:**
   - The http path: F26 and F32 are done for Firefox; Chrome has no http path
     yet.
   - What F277, F278 and F300 leave open, F295 and F480.
   - Results: F285's `Tab` into the address bar.
   - Jobs and the store: F388 with F395 and what is left of F336; F396; F455.
   - What the release review leaves: F315, F334 (done) and F340's paper.
   - Beside it: F313, F421, F428 and F445.
   - F64 (done): Chrome's first page is a tab the driver opens, and no address
     is typed (the owner, 2026-12-25; "The owner's decision on F64", below).
   - F62: `maxTouchPoints` and the macOS colour gamut, for stored personas too
     (the owner, 2026-12-24).
   - `chrono` and `chrono-tz`, no longer maintained, give way to `jiff` (the
     owner, 2026-12-24): last, with an ADR, in a pull request of its own.
   - The Camoufox and Chrome majors, as upstream publishes them.
5. **Waiting for what Kage cannot make itself:**
   - **Real-site data:** F31, F41, F56, F59's first look, F61 and F222.
   - **A live run on the owner's pool:** F24.
   - **Machines we lack:** F272.
   - **Upstream releases:** F199, and Chrome's level 1.
   - **The owner's `deploy/.env`:** F3, with no code to write.
6. **Findings of the milestones, looked through on 2026-12-24.** Their entries
   above still read as open; these are done, each with the commit that did it:
   - F1 and F16 `1b43373b`, F2 `b330822d`, F5 `b30e87ac`, F6 `8005b467`,
     F10 `42133587`, F11 `5e018a5f`, F17 `9732459e` and `5b92b307`,
     F19 `f1475b90`, F21 `9c5c48b6`, F27 `cce4bb72`, F28 `9238ee54` and
     `3aa5f92d`, F29 `d078e4da`, F30 `ed42bf7c`.
   - F33 `ea201e70`, F34 `88cb1275`, F35 `222c3341`, F36 `1f7cc816`,
     F37 `decf4f63`, F38 `ded853d0`, F39 `facdb0c6`, F42 `2166b3e9`,
     F43 `3cc5503c`, F44 `038c2baf`, F45 `4f262f6b`, F46 `da4f568e`,
     F47 `90c4bff9`, F49 `ef813f35`, F50 `2503eef2`, F51 `f0f0c30d`.
   - F71 `4310d17b`, F72 `30ce0a77`, F74 `b99a0ed6`, F75 `9e28ea85`,
     F138 `0a035eb6`; of F285 the Chrome that ends as it starts `16f46719`;
     of F59 `min_dwell` `72e96c9b`.
   - F7, F9, F12, F15, F20 and F22 are in the code and the documents (spec
     §7.4, `audio.ts`, `display.ts`, `persona/mix.rs`, `selftest_browser.rs`,
     `docs/evidence/camoufox-156-prefs-audit.tsv`); F4 is decided (D31); F57
     says itself that it is closed.
   - In part: F48 (`a4dd7666`) and F52 (`5a6cdeb4`); what is left is in the
     spec under "known and not solved in 1.0" and "Not built".
   - After a hard block a persona keeps the site's cookies and storage (M7's
     question; the owner, 2026-12-24).

A second field round runs whenever the owner wants it. It runs on the
released images, by a session the owner starts, with F94 (the runner's
review) fixed first:
- return visits for the clean sites;
- a second pass for the three sites refused at page 1;
- the consent answer (F89).

F31, F41, F56, F59's first look and F61 still wait for its data.

The owner's items of 2.0.1 were done on 2026-10-30:
- the repository settings of `docs/runbooks/repo.md`;
- the two Actions secrets;
- the nightly live suite, whose first scheduled run passed on 2026-10-31;
- the sentence in `SECURITY.md` that promises an answer within two weeks.

---

## Session brief template

```
Milestone: M<N> <title>
Read first: CLAUDE.md, docs/00-decisions.md, docs/01-spec.md §…, docs/versions.md
Branch: m<N>-<slug>
Scope: <copy from plan>
Deliverables: <copy from plan>
Acceptance: <copy from plan>
Out of scope: <copy from plan or "nothing beyond deliverables">
Known constraints: <anything learned in earlier milestones>
Done when: just ci green, PR open with acceptance evidence, versions.md and CHANGELOG updated
```
