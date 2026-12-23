# Release review, the server side, 2026-12-22

Commit under review: `66c5aafe` (`main` on 2026-12-22), against the tag
`v2.1.0`: 94 commits, `crates/`, `policies/`, `deploy/`, `.github/`, `tests/`
and the documents that go with them. The sidecar is another session's
review; here it is read only where the server depends on the contract. No
code was changed.

**May this be released?** Not at this commit. What had to come first is on
`main` since, at `15f906d1`: rel-01 and rel-02 are fixed and were tested
again, and the upgrade and the way back were walked by the new texts. Of this
report nothing stands in the way any more; "Tested again" below has the runs.

## How it was done

The whole diff was read by topic, three topics by an agent each (level 1 and
personas; consent and the policy reload; the documents against the code).
The high and medium findings were checked again in the code before they
entered this report; of the low ones, not every line was. What was suspected
was then run in one container of 8 CPUs and 10 GB, removed with its volumes
afterwards:

- the `kage` binaries of 2.1.0 and of this commit, both debug builds, on one
  Postgres 17.11 with 200 000 attempts, 500 000 audit events, 300 000 ended
  and 20 open jobs, and 100 000 waiting items;
- throwaway tests in the scheduler's lab (real http clients, a local site,
  a mock sidecar) and on `kage-core`, not kept;
- the zod schema of 2.1.0's sidecar contract with the consent options this
  commit sends.

In a second round, in a container of the same size:

- the `kage` binary of this commit under `egress.mode: direct` with Postgres
  and a local site, all in a network that has a loopback only, while the
  database was frozen for 20 s, restarted, and stopped for good (level 0
  only, no sidecar);
- the audit sweep's own statement on trails of up to 2.2 million events;
- three more throwaway tests in the scheduler's lab;
- every log line, error text and metric the diff adds, read one by one.

No real site, proxy or key was used and `KAGE_LIVE` was never set. In these
two rounds no image of the stack was built, and **no real browser and no
compose stack ran**; both did when the fixes were tested again (2026-12-23).
"Confirmed" below means one of the runs above, "by reading" means that
nothing was run.

**Result:** 13 findings: 2 high, 4 medium, 7 low. What
`docs/02-plan.md` already lists was left out. The line numbers are those of
`66c5aafe`. Fixed since: rel-01 to rel-03, rel-05 and rel-06, and of rel-04
the texts. In `docs/02-plan.md` rel-03 to rel-10 are F309 to F316, rel-12 is
F317 and rel-13 is F318.

## High

### rel-01: at level 1 a caller's `Authorization` is taken, and goes to every site a redirect leads to

- **Where:** `crates/kage-http/src/headers.rs:435` (`denied_reason` has no
  arm for `authorization`); `crates/kage-http/src/fetch.rs:880` (`follow`
  gives every hop the same caller headers, and drops only `Content-Type`,
  line 935).
- **What happens:** D50 says that a caller's `Authorization` is sent at
  level 0 only and never across origins. Level 1 takes it, and the site
  behind a redirect receives it. The rule is older than 2.1.0, but there no
  shipped browser major has level 1 (nor in any release before it); D55 now
  gives it to the Firefox personas. Jobs refuse the header at every level,
  and the stored request hides its value at every level.
- **How to see it:** confirmed. A fetch with `Authorization` to a page that
  answers `302` to a second site. Level 0: the first site gets the header,
  the second does not. Level 1: both get it.
- **Smallest fix:** refuse `authorization` in `denied_reason`, turn round
  the test that expects it to be taken
  (`crates/kage-api/src/fetch/request.rs:1778`), and name the header in
  `docs/runbooks/api.md`, "What only the http path sends".
- **Fixed** in `48221c93`, tested again at `894cdc03` with cases of this
  review's own, over the real API and http clients, with local sites on http,
  https and a second port. Level 1 refuses the header with `header_denied`
  for a fetch, a session, a script's request, a job and a crawl, however it
  is spelled. Levels 2 and 3 and a request without a level refuse it too. No
  refused request reached a site. Level 0 sends it to its own origin and
  drops it at another host, another port, and from https to http or back.
  Neither an answer nor a stored request held the value.

### rel-02: a Firefox persona's browser gets old cookies back before every page, with no level 1 request at all

- **Where:** `crates/kage-persona/src/handoff.rs` (`http_to_browser`,
  `browser_to_http`), called at
  `crates/kage-scheduler/src/executor.rs:2712` and `:2833`.
- **What happens:** before each level 2 or 3 page or flow the whole http jar
  for the site is put into the browser, and a cookie there of the same name
  is replaced. The jar is filled from the browser only after a page that
  succeeded, and nothing takes a cookie out that the browser no longer has.
  So a cookie the site deleted comes back, and one that was renewed after
  the last export (by a background request, a blocked or failed page, a page
  of a sibling host) goes back to its old value. A site can see that. Spec
  §6.4 speaks of cookies "set by the http path" only. The code is not new:
  the profile `firefox_156` switches it on for every Firefox persona. In
  2.1.0 no shipped persona has an http path: its Chrome 155 and Firefox 156
  are both listed as browser-only. The CHANGELOG says that a persona
  changes once a caller asks for level 1.
- **How to see it:** confirmed with the mock sidecar and a persona that has
  an http path (Chromium 149), not with a real Firefox. Three fetches at
  level 3. After the first the browser holds `sid=v1`. Then it holds
  `sid=v2`: Kage imports `sid=v1` before the second page. Then it holds
  none: Kage imports `sid=v1` before the third.
- **Smallest fix:** import only what the http path itself stored since the
  last export, and on an export take the site's cookies out of the jar that
  the browser no longer has. The second half alone brings deleted cookies to
  rest, not renewed ones.
- **Fixed** by [Serpe-nt/Kage#144](https://github.com/Serpe-nt/Kage/pull/144),
  tested again at `3b17cf08` with a real Firefox; see "Tested again".

## Medium

### rel-03: the CHANGELOG describes a way back to 2.1.0 that does not exist

- **Where:** `CHANGELOG.md:25-30` (F87, "Going back to an earlier release").
- **What happens:** it offers to let the jobs end, or cancel them, *or* to
  restore the backup, and says that only 2.0.4 and earlier do not start on
  this schema. Migration 0023 keeps 2.1.0 from starting as well. Whoever
  drains the jobs and takes no backup cannot go back. `fetching.md`,
  "Upgrading Kage", has it right.
- **How to see it:** confirmed. 2.1.0 on the migrated database: `kage
  migrate` ends with "migration 23 was previously applied but is missing in
  the resolved migrations", `kage migrate --check` with "the database has
  migrations [23] that this version of kage does not know"; exit code 1 both
  times. `kage serve` makes the same check.
- **Smallest fix:** "2.1.0 and earlier do not start on this schema: the only
  way back is the backup taken before the upgrade", and no word of draining.

### rel-04: with the Firefox sidecar of 2.1.0 every level 3 page and warm-up visit fails, and no upgrade step says to rebuild it

- **Where:** `docs/runbooks/fetching.md`, "Upgrading Kage", step 3, and
  line 185; `CHANGELOG.md:351`; `crates/kage-persona/src/warmup.rs:327`.
- **What happens:** Kage now sends `behavior.consent` with every level 3
  page and warm-up visit (unless the policy says `leave`), and 2.1.0's
  contract (1.9.0) refuses a member it does not know. The Firefox image is
  not published: whoever upgrades by the published digests keeps the old
  `kage-browser-firefox:dev` unless they build it. The pages end
  `provider_error`, `sidecar_error`, while `/readyz` stays ready, and
  nothing reads the sidecar's `contract_version`. A refused warm-up visit
  counts as made, so a new persona is ready without having visited anything.
  Two texts say that an older sidecar merely "names no documents". Spec
  §10.2 does say that both are upgraded together.
- **How to see it:** that 2.1.0's schema does not know the member is
  confirmed: it answers `unrecognized_keys: consent`. (The test's request
  lacked three other members, so the one without `consent` was refused too,
  but not for this.) No 2.1.0 sidecar was run; what follows is by reading.
- **Smallest fix:** `docker compose --file deploy/compose.yaml build
  browser-firefox` in step 3; both texts say that a sidecar of before 1.10.0
  refuses these visits; a visit refused with `invalid_request` is not
  counted. Later: a warning at start when a sidecar's contract is older than
  the server's.

### rel-05: an emptied `consent-dialogs.yaml` turns the answers off without a word

- **Where:** `crates/kage-core/src/policy/store.rs:189-216` (`load_over`).
- **What happens:** F127 made a reload refuse an empty `domains.yaml`,
  because a writer that truncates first leaves it so for a moment. The new
  file does not have that rule: empty, `null` or with comments alone it
  loads as "no recogniser". The reload succeeds, no alert is raised, and
  personas leave every dialog unanswered.
- **How to see it:** confirmed. The shipped file gives 8 platforms; after it
  is emptied, or left with a comment or `null`, the reload is `Ok` with 0
  platforms and 0 alerts. A deleted file does the same, which is documented.
- **Smallest fix:** refuse an empty document while recognisers are in force;
  `{}` still clears them.

### rel-06: the going-back steps miss what 2.1.0 refuses, and the deletion of old audit events is missing from the upgrade steps

- **Where:** `docs/runbooks/fetching.md`, "Upgrading Kage" and "Going back";
  `docs/runbooks/first-start.md`; `deploy/kage.example.yaml:77-78`.
- **What happens:**
  - 2.1.0 does not start with a configuration that has
    `server.audit_retention_days`, nor with a policy directory whose
    `domains.yaml` has `consent:`, as the shipped one has.
  - The steps back run `up` without `--build`. An installation with images
    of its own then starts the new release's `:dev` images again, and their
    `migrate` takes the restored database forward. One on digests is not
    told to set the old ones.
  - The first start deletes audit events older than 400 days. The CHANGELOG
    says so clearly, and `api.md` that the job runs at start. The upgrade
    steps do not, and the example configuration names only the interval.
- **How to see it:** the first point is confirmed: `kage config check` of
  2.1.0 ends with "unknown field: found `audit_retention_days`" and "found
  `consent`". The others are by reading.
- **Smallest fix:** two sentences and `--build` under "Going back"; one
  sentence before step 3 (export the trail, or set the key first); "at start
  and" in the example.

## Low

| Id | Finding | Where | Seen | Smallest fix |
|---|---|---|---|---|
| rel-07 | After a redirect to another host the consent answer of the host that was asked applies, so a persona can accept on a site whose own policy says refuse. `robots.txt` is judged per site. | `crates/kage-scheduler/src/pipeline.rs:1314` | by reading | Say it in spec §17 and `fetching.md`; whether it is wanted is the owner's to say |
| rel-08 | A policy directory kept from 2.1.0 has no `consent-dialogs.yaml`, so no dialog is answered. That is documented, but the start log and the reload answer do not count the platforms, and the policy view says `consent: reject`. | `crates/kage/src/serve.rs:234`, `crates/kage-api/src/admin.rs:1050` | by reading | Name `consent_platforms` in both; tell operators with a directory of their own to copy the file |
| rel-09 | A Firefox persona still stored on an older major ends level 1 with `level_unavailable`, "waiting changes nothing", though it gains level 1 once its browser is opened. Needs every fitting persona to be such a one. | `crates/kage-scheduler/src/backend.rs:266` | by reading | Judge by the configured major when it is newer, or say so in the runbook |
| rel-10 | The advisory reads all waiting items of a key at every fetch of level 1 or higher that is no cache hit: 64 ms and 11 ms for 100 000 items in 20 open jobs, five times the default limit of a key. The table held no ended items, so a real one may take longer. | `crates/kage-api/src/advisory.rs:435` | confirmed (`EXPLAIN ANALYZE`) | None now; an index on `(job_id, site)` of open items if a key's limit is raised far |
| rel-11 | Texts that are wrong, listed below. | | by reading | One line each |
| rel-12 | A site's scout that a browser led to a page of the site can stay its scout, against D46. (a) The server dies after the attempt is stored and before the way is judged: the request taken up again judges the way, but neither takes the seat nor books the page. (b) A flow whose redirect or click leads there: `landing` leaves flows out, and spec §14 does not say so for the scout. In 2.1.0 a page's redirect never cost the seat. | `crates/kage-scheduler/src/pipeline/landing.rs:182` and `:293` | confirmed (lab, scripted browser) | Call `read_on_the_way` in `known_landing` with the stored persona and way, and for flows before the early return |
| rel-13 | Two log lines write a whole address, path and query included: at `warn` when a browser reached a name whose address the SSRF guard refuses, at `debug` when a crawl skips a page `robots.txt` disallows. Two more at `warn` do so when the address cannot be read as one. `observability.md` promises the origin only for a redirect's target. Not new: 2.1.0 has all four. | `crates/kage-scheduler/src/executor.rs:2205`, `:2661`, `:2821`; `crates/kage-api/src/jobs/worker/crawl.rs:1126` | by reading | Log `sent_origin` there, and the reason as `loggable` words it |

rel-11, the texts:

- `docs/runbooks/levels-and-egress.md:86` ("**1** waits for a verified
  major") and `:534` ("level 1, which is not available") contradict the
  section above them.
- `docs/runbooks/levels-and-egress.md:76` quotes a log line that is not in
  the code; the log has `persona event` with
  `event=persona_http_profile_gained`.
- `docs/runbooks/fetching.md:88`: `session_persona_conflict` says "nothing
  was asked of the site". After a redirect at level 1 the first address was
  asked, a `POST` included.
- `crates/kage-api/src/jobs/request.rs:178` and spec line 4258: a job
  "counts as use of the session while it has items left". Spec line 4634 and
  `api.md` say that a paused job does not.
- `README.md:309` lists three policy files, without `consent-dialogs.yaml`,
  and "D1–D53" is now D56.
- `docs/runbooks/fingerprint-echo.md:361`: "differed until 2.1" is until
  2.2.
- `crates/kage-api/src/error.rs:125`: the title of `level_unavailable` says
  that no persona has the level; it is also given where only the request's
  engines lack it.

## Looked at and found right

- **Upgrade.** Migration 0023 took 0.1 s with 200 000 attempts, and a second
  run changes nothing (run). It adds a column with a constant default, which
  rewrites no row, so 2.1.0 can go on writing attempts beside it (by
  reading). This commit reads 2.1.0's example configuration and policies
  (run). Requests taken up again have no stored redirects and are judged as
  such, and results of 2.1.0 read back without the new members (by reading).
- **Redirects.** At levels 0 and 1 the SSRF guard is asked before
  `robots.txt` and `deny`, and all of them before anything is sent; a
  browser's documents pass the guard before they are judged. Level 0 keeps
  `Authorization` on the first origin (run), and `Cookie` by the same line.
- **Keys.** Advisories count only the calling key's own jobs, fetches and
  crawls. The limit on carried jobs counts the calling key's alone and is
  asked before a fetch is accepted, so none is refused in its wait.
- **Consent.** The bounds of the file match the contract's; the time a
  dialog may take is in the attempt's bound; the metric's labels cannot be
  grown by a page.
- **Pacing.** Level 1 passes the same planner as the browser: one attempt of
  a persona at a time, the same daily cap, cooldowns and breaks.
- **One persona, two requests.** Asked for at level 1 and level 3 at once, a
  lone persona made one attempt after the other (run).
- **The database goes away** (run, level 0). A request that comes meanwhile
  is `503 unavailable` after 10 s; one whose page was being read ends
  `500 internal`, as documented, and no page was asked for twice. After a
  freeze of 20 s and after a restart the same server went on. With the
  database gone for good it stopped with exit code 75 after 33 s.
- **Secrets.** Neither the API key nor the database's password was in the log
  of those runs. No log line, error text or metric the diff adds holds a
  secret, a cookie's value or a proxy's address (by reading).
- **The host's own address.** The diff adds no HTTP client, connection or
  name lookup: the list of places is the same as in 2.1.0 (by reading).
- **The first audit sweep.** 0.5, 1 and 2 million old events were gone in 7,
  12 and 63 s on a machine under heavy load from other work. The longest
  batch, a transaction of its own, took 1.7 s (the statement run in SQL, not
  by the server).
- **Failure.** With the database away the advisory is left out and the
  request goes on; the stop for the lock and the store's own test of an idle
  connection fit together.

All but the lines marked "run" are by reading.

## Tested again, 2026-12-23

At `3b17cf08`, whose files `main` has at `15f906d1`. One container of 6 CPUs
and 10 GB with a Docker daemon of its own; local test pages only.

- **rel-02, with a real Firefox.** The stack had Kage (a debug build of this
  commit), the Firefox sidecar's image, Postgres, one local proxy and a local
  site over http and https. A relay before the sidecar could lose an import's
  answer, or drop the import. Judged by what the site was sent: a cookie
  renewed or deleted by the site, changed, deleted or set by level 1, an
  answer lost whether or not the import arrived, a page that changes the
  cookie in between, a restart of the server alone and with Firefox, and a
  `Secure` flag changed by level 1 with an http page in between. Of 189
  checks 181 passed. The other 8 were asked before the new stack had a
  persona; the two cases they belong to passed when they were run again. The
  pages were read at level 2.
- **The same rule against a stand-in browser.** 14 000 random steps on both
  sides: no old cookie took the place of a newer one the browser showed.
  With the check switched off, 407 did. One came back 25 times where the
  browser held none, as spec §6.4 allows.
- **What is left of it.** One limit of the cookie handoff between http and
  https pages remains. It is followed up on its own.
- **F306**, a crawl's headers, found beside rel-01 and fixed. A link and a
  sitemap entry on another port of the seed's host got no `X-Api-Key` at
  levels 0 and 1. A page taken up again got none at level 1. With the fix
  taken out, the link and the sitemap entry got it.
- **The upgrade and the way back** (rel-03, rel-04, rel-06), by
  `fetching.md` as written, with the whole stack and release images: once
  with 2.1.0 built from its tag, once with its published images and an
  override file. The database had 200 000 attempts, 300 020 jobs and 500 000
  audit events, all made up. The start of the new version took 12 and 13 s.
  It deleted the 300 000 audit events older than 400 days, and kept them
  where the override file set 3650 days. 2.1.0 refused the newer database.
  After the restore the counts of six tables were those of before. No page
  was under way.
- **The warning about an old sidecar** (rel-04). With 2.1.0's Firefox sidecar
  a level 3 page ended `provider_error`, `sidecar_error`, levels 1 and 2
  were served, and `/readyz` said `ready`. With the new one level 3 was
  served.

rel-05 is fixed too (F311), but was not tested again here.

## Not covered

- Chrome with the server, and more of a real Firefox than "Tested again"
  names.
- Pages under way across an upgrade, and a kill in the middle of a
  migration.
- A sidecar going away while requests run, and the database going away under
  a job, a crawl or a browser's page.
- A stop in the middle of each new step, one by one; only the one of rel-12
  was run.
- A capture of the traffic under `egress.mode: proxies`.
- Load, and the live suite.
